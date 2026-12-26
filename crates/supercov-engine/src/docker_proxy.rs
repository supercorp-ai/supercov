//! Containers a suite starts, through any Docker client.
//!
//! The suite's `DOCKER_HOST` points at a socket of Supercov's that relays the
//! Docker Engine API to the daemon the user's own client would reach. Every
//! request passes through unchanged but one: creating a container. A
//! container whose image holds the copy's instrumented code is given the
//! run's settings and Supercov's directory, mounted at the path it has
//! outside, so the code in it writes its evidence where the run reads it.
//! `docker compose`, `docker run`, testcontainers and the SDKs all create
//! containers this way, so one place serves them all.
//!
//! Which images hold the copy's code:
//! - a compose service whose build context is in the copy, which the relay
//!   builds from the copy before the container is created: an image left
//!   over from an earlier run is never used;
//! - any image created while the run was going: the suite built it, from the
//!   copy it runs in;
//! - an image an earlier run recorded as built from source identical to this
//!   run's: a build that found everything cached returns it, unchanged.
//!
//! A container the copy is mounted into holds its code too, whatever its
//! image: a `node` or Playwright image with `.:/workspace`. It is measured
//! the same way, with each of the run's paths into the copy moved to where
//! the container sees it. A command `docker exec` starts in such a container
//! -- a test runner, most often -- is given the test command's own settings,
//! moved the same way, so it runs as it would have run beside the run.
//!
//! An image built from an earlier copy is left alone, and the run says so: its
//! probes were placed in other source. At the end the run stops the
//! containers it measured, and the rest of their compose projects, so each
//! writes its last evidence; it never removes them.

use crate::fault_fs as fs;
use crate::fault_process::Launch;
use std::os::unix::fs::MetadataExt;
use std::{
    collections::{BTreeMap, BTreeSet},
    io::{self, BufRead, BufReader, Read, Write},
    os::unix::net::{UnixListener, UnixStream},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        Arc, Mutex, OnceLock, PoisonError,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use serde_json::{Value, json};
use sha2::Digest;

/// Set in each measured container: its runtime runs in an image of the copy.
pub const CONTAINER_VARIABLE: &str = "SUPERCOV_CONTAINER";

/// Where a measured container's runtime leaves a mark once it can write its
/// evidence: one that never does -- a server stopped at its first probe, a
/// directory it may not write -- is said to have sent nothing back.
pub const MARK_VARIABLE: &str = "SUPERCOV_CONTAINER_MARK";

/// How long Docker Desktop keeps a path it looked up pointing at what was
/// there: about a second, measured; the copy goes in by a rename just before
/// the relay starts.
const SETTLE_MS: i64 = 1_500;

/// Numbers each container's mark within a run.
static MARKS: AtomicUsize = AtomicUsize::new(0);

/// What the relay gives the containers it measures.
#[derive(Debug, Clone)]
pub struct ProxySettings {
    /// Supercov's copy: a compose build context in it is the copy's.
    pub copy: PathBuf,
    /// Mounted into each measured container at the same path.
    pub mount: PathBuf,
    /// What the copy's links point into (the project's `node_modules`):
    /// mounted, read-only and at the same path, into a container the copy
    /// is mounted into, so the copy's dependencies resolve there.
    pub links: Vec<PathBuf>,
    /// The run's variables each measured container is given.
    pub environment: Vec<(String, String)>,
    /// The test command's own variables, which a command `docker exec`
    /// starts in a container the copy is mounted into is given.
    pub exec_environment: Vec<(String, String)>,
    /// The source the run's servers were instrumented from.
    pub fingerprint: String,
    /// Images earlier runs recorded, by id, with their source fingerprint.
    pub registry: PathBuf,
    /// Where the relay records what it did, one JSON line per container.
    pub state: PathBuf,
}

/// Where a daemon listens, and a client looks for it, unless told otherwise.
const USUAL_SOCKET: &str = "/var/run/docker.sock";

/// The daemon a client would reach without Supercov, as a socket path. None
/// when it is not a local socket (a TCP or SSH daemon), which the relay does
/// not stand in for.
pub fn upstream_socket(environment: &BTreeMap<String, String>) -> Option<PathBuf> {
    let host = given(environment, "DOCKER_HOST").or_else(|| context_host(environment));
    match host {
        Some(host) => host.strip_prefix("unix://").map(PathBuf::from),
        None => {
            let usual = PathBuf::from(USUAL_SOCKET);
            usual.exists().then_some(usual)
        }
    }
}

/// A variable of `environment`, where it is not empty.
fn given(environment: &BTreeMap<String, String>, name: &str) -> Option<String> {
    let value = environment.get(name)?;
    (!value.is_empty()).then(|| value.clone())
}

/// The host of the context Docker's own command uses: what `docker context
/// inspect` says, read where the command keeps it. None without the command,
/// or where there is no such context. Started for this, on a machine that
/// had not run it before, it kept the tests waiting for up to a second.
fn context_host(environment: &BTreeMap<String, String>) -> Option<String> {
    let path = environment.get("PATH").map(std::ffi::OsString::from);
    if !crate::process_supervision::is_program_with("docker", Path::new("."), path) {
        return None;
    }
    let directory = given(environment, "DOCKER_CONFIG").map_or_else(
        || {
            // No home known, the command looks where it is started.
            let home = given(environment, "HOME").map(PathBuf::from);
            home.or_else(std::env::home_dir)
                .unwrap_or_default()
                .join(".docker")
        },
        PathBuf::from,
    );
    let read = |path: PathBuf| -> Option<Value> {
        // fault-site: docker-proxy.context-host.read
        serde_json::from_slice(&fs::read(path).ok()?).ok()
    };
    let context = given(environment, "DOCKER_CONTEXT").or_else(|| {
        let config = read(directory.join("config.json"))?;
        Some(config["currentContext"].as_str()?.to_owned())
    });
    let context = context.filter(|name| !name.is_empty() && name != "default");
    let Some(name) = context else {
        return Some(format!("unix://{USUAL_SOCKET}"));
    };
    let named = format!("{:x}", sha2::Sha256::digest(&name));
    let meta = read(
        directory
            .join("contexts/meta")
            .join(named)
            .join("meta.json"),
    )?;
    let host = meta["Endpoints"]["docker"]["Host"].as_str();
    Some(host.unwrap_or_default().to_owned())
}

/// The daemon's socket as a container sees it from the daemon's side: what
/// testcontainers mounts into Ryuk, its reaper. Docker Desktop, Colima and
/// the like run the daemon in a VM, where it is /var/run/docker.sock whatever
/// the host calls it; on Linux the daemon shares the host's paths.
#[cfg(target_os = "linux")]
fn daemon_side_socket(upstream: &Path) -> PathBuf {
    upstream.to_owned()
}

#[cfg(not(target_os = "linux"))]
fn daemon_side_socket(_upstream: &Path) -> PathBuf {
    PathBuf::from("/var/run/docker.sock")
}

/// Where the relay listens: in the run's own directory when the path fits a
/// socket address (104 bytes on macOS, 108 on Linux), or else in a private
/// directory of its own under /tmp.
pub fn socket_path(state: &Path) -> io::Result<PathBuf> {
    let preferred = state.join("docker.sock");
    if preferred.as_os_str().len() < 100 {
        // fault-site: docker-proxy.socket-path.create-dir-all
        fs::create_dir_all(state)?;
        return Ok(preferred);
    }
    let directory = PathBuf::from("/tmp").join(format!(
        "supercov-docker-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|elapsed| elapsed.as_nanos())
            .unwrap_or(0)
    ));
    // fault-site: docker-proxy.socket-path.create-private-dir
    fs::create_private_dir(&directory)?;
    Ok(directory.join("docker.sock"))
}

/// Remove the socket, and the private directory it was given when it had
/// one.
fn remove_socket(socket: &Path) {
    let _ = fs::remove_file(socket);
    if let Some(parent) = socket.parent()
        && parent.starts_with("/tmp")
        && parent
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.starts_with("supercov-docker-"))
    {
        let _ = fs::remove_dir(parent);
    }
}

/// A running relay.
pub struct DockerProxy {
    socket: PathBuf,
    upstream: PathBuf,
    shared: Arc<Shared>,
    stop: Arc<AtomicBool>,
    thread: Option<crate::threads::Thread<()>>,
}

/// What every connection's handler reads and records.
struct Shared {
    settings: ProxySettings,
    upstream: PathBuf,
    socket: PathBuf,
    started_ms: i64,
    /// Whether the daemon is Docker Desktop's, asked once.
    desktop: OnceLock<bool>,
    /// Containers created through the relay, as recorded.
    created: Mutex<Vec<CreatedContainer>>,
    /// Compose services already built from the copy in this run.
    built: Mutex<BTreeSet<(String, String)>>,
    /// The Docker CLI compose is asked through.
    docker: PathBuf,
}

#[derive(Debug, Clone)]
struct CreatedContainer {
    id: String,
    measured: bool,
    project: Option<String>,
}

impl DockerProxy {
    /// Listen on `socket` and relay to `upstream`.
    pub fn start(socket: &Path, upstream: &Path, settings: ProxySettings) -> io::Result<Self> {
        if let Some(parent) = socket.parent() {
            // fault-site: docker-proxy.start.create-dir-all-1
            fs::create_dir_all(parent)?;
        }
        let _ = fs::remove_file(socket);
        let listener = UnixListener::bind(socket)?;
        listener
            .set_nonblocking(true)
            .expect("a listening socket just bound can be made nonblocking");
        if let Some(parent) = settings.state.parent() {
            // fault-site: docker-proxy.start.create-dir-all-2
            fs::create_dir_all(parent)?;
        }
        // The marks containers leave (`MARK_VARIABLE`) go in a directory made
        // here, open to every user: one a container's root made could not be
        // emptied by the run. Without it a container leaves no mark, and is
        // said to have sent nothing.
        let marks = settings.state.with_file_name("marks");
        let _ = std::fs::create_dir_all(&marks);
        let _ =
            std::fs::set_permissions(&marks, std::os::unix::fs::PermissionsExt::from_mode(0o777));
        let shared = Arc::new(Shared {
            settings,
            upstream: upstream.to_owned(),
            socket: socket.to_owned(),
            started_ms: now_ms(),
            desktop: OnceLock::new(),
            created: Mutex::new(Vec::new()),
            built: Mutex::new(BTreeSet::new()),
            docker: PathBuf::from("docker"),
        });
        let stop = Arc::new(AtomicBool::new(false));
        let thread = {
            let shared = Arc::clone(&shared);
            let stop = Arc::clone(&stop);
            crate::threads::spawn_named("supercov-docker-relay", move || {
                accept(&listener, &shared, &stop)
            })
            .expect("a thread for the relay starts")
        };
        Ok(Self {
            socket: socket.to_owned(),
            upstream: upstream.to_owned(),
            shared,
            stop,
            thread: Some(thread),
        })
    }

    /// What the suite's environment needs: its clients reach the relay, and
    /// a reaper a library starts mounts the daemon's own socket, which the
    /// relay's could not stand in for inside a VM.
    pub fn environment(&self, ambient: &BTreeMap<String, String>) -> BTreeMap<String, String> {
        let mut environment = BTreeMap::from([(
            "DOCKER_HOST".to_owned(),
            format!("unix://{}", self.socket.display()),
        )]);
        if !ambient.contains_key("TESTCONTAINERS_DOCKER_SOCKET_OVERRIDE") {
            environment.insert(
                "TESTCONTAINERS_DOCKER_SOCKET_OVERRIDE".into(),
                daemon_side_socket(&self.upstream).display().to_string(),
            );
        }
        environment
    }

    /// Stop what the run measured, and the rest of their compose projects, so
    /// each writes its last evidence; then stop relaying. Never removed: the
    /// containers are the suite's.
    pub fn finish(mut self) {
        let created = self
            .shared
            .created
            .lock()
            .map(|created| created.clone())
            .unwrap_or_default();
        let projects = created
            .iter()
            .filter(|container| container.measured)
            .filter_map(|container| container.project.clone())
            .collect::<BTreeSet<_>>();
        for container in &created {
            let ours = container.measured
                || container
                    .project
                    .as_ref()
                    .is_some_and(|project| projects.contains(project));
            if ours {
                let _ = daemon_request(
                    &self.upstream,
                    "POST",
                    &format!("/containers/{}/stop?t=10", container.id),
                    None,
                );
            }
        }
        // The run's user is the copy's owner.
        if let Ok(copy) = std::fs::metadata(&self.shared.settings.copy) {
            open_what_containers_wrote(&self.upstream, &self.shared.settings, copy.uid());
        }
        self.stop.store(true, Ordering::Release);
        let _ = std::os::unix::net::UnixStream::connect(&self.socket);
        // Always there: only `finish`, which takes the relay, takes it.
        let _ = self.thread.take().map(crate::threads::Thread::join);
        remove_socket(&self.socket);
    }
}

impl Drop for DockerProxy {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if self.thread.is_some() {
            remove_socket(&self.socket);
        }
    }
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as i64)
        .unwrap_or(0)
}

fn accept(listener: &UnixListener, shared: &Arc<Shared>, stop: &AtomicBool) {
    // Looked at once at least, so a relay stopped as soon as it started ends
    // the same way as one stopped later.
    loop {
        match listener.accept() {
            Ok((client, _)) => {
                let _ = client.set_nonblocking(false);
                let shared = Arc::clone(shared);
                let _ = crate::threads::background_named("supercov-docker-connection", move || {
                    let _ = relay_connection(client, &shared);
                });
            }
            // Nothing waiting, or a connection that failed before it was
            // taken: wait for the next one. Looking again every 10 ms woke
            // the relay a hundred times a second for the whole run, most
            // runs never using it; `finish` wakes it with a connection, and
            // the wait ends by itself in case that connection cannot be made.
            // The relay stops on the check below, before taking that
            // connection.
            Err(_) => wait_readable(listener, Duration::from_millis(250)),
        }
        if stop.load(Ordering::Acquire) {
            break;
        }
    }
}

/// Until `listener` has a connection to take, or `limit` has passed.
fn wait_readable(listener: &UnixListener, limit: Duration) {
    use std::os::fd::AsRawFd;
    let mut descriptor = libc::pollfd {
        fd: listener.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    let milliseconds = libc::c_int::try_from(limit.as_millis()).unwrap_or(libc::c_int::MAX);
    // SAFETY: one valid pollfd, for the call's length. Whatever it answers,
    // the relay tries to take a connection next: a poll that was interrupted
    // only ends a wait early.
    unsafe { libc::poll(&mut descriptor, 1, milliseconds) };
}

/// An HTTP/1.1 message head: the start line and its headers, as sent.
#[derive(Debug, Clone, PartialEq)]
struct Head {
    start: String,
    headers: Vec<(String, String)>,
}

impl Head {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }

    fn without(&mut self, name: &str) {
        self.headers
            .retain(|(key, _)| !key.eq_ignore_ascii_case(name));
    }

    fn set(&mut self, name: &str, value: String) {
        self.without(name);
        self.headers.push((name.to_owned(), value));
    }

    fn chunked(&self) -> bool {
        self.header("transfer-encoding")
            .is_some_and(|value| value.to_ascii_lowercase().contains("chunked"))
    }

    fn content_length(&self) -> Option<u64> {
        self.header("content-length")?.trim().parse().ok()
    }

    fn write(&self, out: &mut impl Write) -> io::Result<()> {
        let mut text = String::with_capacity(256);
        text.push_str(&self.start);
        text.push_str("\r\n");
        for (key, value) in &self.headers {
            text.push_str(key);
            text.push_str(": ");
            text.push_str(value);
            text.push_str("\r\n");
        }
        text.push_str("\r\n");
        out.write_all(text.as_bytes())
    }
}

/// The next message head, or None at a clean end of the stream.
fn read_head(reader: &mut impl BufRead) -> io::Result<Option<Head>> {
    let mut start = String::new();
    loop {
        start.clear();
        if reader.read_line(&mut start)? == 0 {
            return Ok(None);
        }
        // Blank lines between messages are tolerated, as RFC 9112 allows.
        if !start.trim().is_empty() {
            break;
        }
    }
    let mut headers = Vec::new();
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line)? == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "head cut short",
            ));
        }
        let line = line.trim_end_matches(['\r', '\n']);
        if line.is_empty() {
            break;
        }
        let (key, value) = line
            .split_once(':')
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "malformed header"))?;
        headers.push((key.trim().to_owned(), value.trim().to_owned()));
    }
    Ok(Some(Head {
        start: start.trim_end_matches(['\r', '\n']).to_owned(),
        headers,
    }))
}

/// Copy a body framed by `head` from `reader` to `out`, flushing as it goes:
/// a stream (events, logs, build progress) reaches the client as it comes.
fn relay_body(head: &Head, reader: &mut impl BufRead, out: &mut impl Write) -> io::Result<()> {
    if head.chunked() {
        loop {
            let mut size_line = String::new();
            if reader.read_line(&mut size_line)? == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "chunk cut short",
                ));
            }
            out.write_all(size_line.as_bytes())?;
            let size =
                usize::from_str_radix(size_line.trim().split(';').next().unwrap_or("").trim(), 16)
                    .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "bad chunk size"))?;
            if size == 0 {
                // Trailers, then the blank line that ends the body.
                loop {
                    let mut trailer = String::new();
                    if reader.read_line(&mut trailer)? == 0 {
                        break;
                    }
                    out.write_all(trailer.as_bytes())?;
                    if trailer.trim().is_empty() {
                        break;
                    }
                }
                out.flush()?;
                return Ok(());
            }
            copy_exact(reader, out, size as u64 + 2)?;
            out.flush()?;
        }
    } else if let Some(length) = head.content_length() {
        copy_exact(reader, out, length)?;
        out.flush()
    } else {
        Ok(())
    }
}

fn copy_exact(reader: &mut impl Read, out: &mut impl Write, mut remaining: u64) -> io::Result<()> {
    let mut buffer = [0_u8; 64 * 1024];
    while remaining > 0 {
        let want = buffer.len().min(remaining as usize);
        let read = reader.read(&mut buffer[..want])?;
        if read == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "body cut short",
            ));
        }
        out.write_all(&buffer[..read])?;
        remaining -= read as u64;
    }
    Ok(())
}

/// A whole body, decoded.
fn read_body(head: &Head, reader: &mut impl BufRead) -> io::Result<Vec<u8>> {
    let mut encoded = Vec::new();
    relay_body(head, reader, &mut encoded)?;
    if !head.chunked() {
        return Ok(encoded);
    }
    // `relay_body` read every size line as text and copied every chunk
    // whole, so what it wrote decodes.
    let mut decoded = Vec::new();
    let mut cursor = io::Cursor::new(encoded);
    loop {
        let mut size_line = String::new();
        cursor
            .read_line(&mut size_line)
            .expect("each size line was read as text");
        let size =
            usize::from_str_radix(size_line.trim().split(';').next().unwrap_or("").trim(), 16)
                .expect("each chunk size was read");
        if size == 0 {
            return Ok(decoded);
        }
        let mut chunk = vec![0; size + 2];
        cursor
            .read_exact(&mut chunk)
            .expect("each chunk was copied whole");
        decoded.extend_from_slice(&chunk[..size]);
    }
}

/// Whether a response ends with the stream handed over to raw bytes both
/// ways: `101` for a request that asked to upgrade (`attach`, `exec`,
/// BuildKit's session), or Docker's raw stream types without a length, the
/// older hijack.
fn hijacked(request: &Head, response: &Head) -> bool {
    let status = response.start.split_whitespace().nth(1).unwrap_or("");
    let asked = request.header("upgrade").is_some()
        || request
            .header("connection")
            .is_some_and(|value| value.to_ascii_lowercase().contains("upgrade"));
    if status == "101" && asked {
        return true;
    }
    let raw = response.header("content-type").is_some_and(|value| {
        value.starts_with("application/vnd.docker.raw-stream")
            || value.starts_with("application/vnd.docker.multiplexed-stream")
    });
    raw && status == "200" && !response.chunked() && response.content_length().is_none()
}

/// Whether a response carries no body whatever its headers say.
fn bodiless(request: &Head, response: &Head) -> bool {
    let status = response.start.split_whitespace().nth(1).unwrap_or("");
    request.start.starts_with("HEAD ")
        || status.starts_with('1')
        || status == "204"
        || status == "304"
}

/// The path of a request, past an API version prefix and before the query.
fn endpoint(head: &Head) -> (&str, &str) {
    let mut parts = head.start.split_whitespace();
    let method = parts.next().unwrap_or("");
    let target = parts.next().unwrap_or("");
    let path = target.split('?').next().unwrap_or("");
    let path = match path.strip_prefix("/v") {
        Some(rest) if rest.starts_with(|c: char| c.is_ascii_digit()) => {
            rest.find('/').map_or(path, |index| &rest[index..])
        }
        _ => path,
    };
    (method, path)
}

fn relay_connection(client: UnixStream, shared: &Shared) -> io::Result<()> {
    let upstream = UnixStream::connect(&shared.upstream)?;
    // A connected socket's descriptor duplicates.
    let mut client_reader = BufReader::new(client.try_clone().expect("a socket duplicates"));
    let mut client_writer = client;
    let mut upstream_reader = BufReader::new(upstream.try_clone().expect("a socket duplicates"));
    let mut upstream_writer = upstream;
    if relay_messages(
        &mut client_reader,
        &mut client_writer,
        &mut upstream_reader,
        &mut upstream_writer,
        shared,
    )? {
        return splice(
            client_reader,
            client_writer,
            upstream_reader,
            upstream_writer,
        );
    }
    Ok(())
}

/// Each request from the client and the daemon's answer to it, until either
/// side is done; true when both agreed to hand the connection over to a
/// stream, which the caller splices.
fn relay_messages(
    client_reader: &mut impl BufRead,
    client_writer: &mut impl Write,
    upstream_reader: &mut impl BufRead,
    upstream_writer: &mut impl Write,
    shared: &Shared,
) -> io::Result<bool> {
    loop {
        let Some(mut request) = read_head(client_reader)? else {
            return Ok(false);
        };
        let (method, path) = endpoint(&request);
        let creating = method == "POST" && path == "/containers/create";
        let exec = (method == "POST")
            .then(|| on_container(path, "exec"))
            .flatten()
            .map(str::to_owned);
        // A client that waits on a container -- `docker run` in the
        // foreground, `docker compose run` -- hears how it ended.
        let waited = (method == "POST")
            .then(|| on_container(path, "wait"))
            .flatten()
            .map(str::to_owned);
        let mut created_context = None;
        if let Some(container) = exec {
            let body = read_body(&request, client_reader)?;
            let body = match serde_json::from_slice::<Value>(&body) {
                Ok(config) => {
                    serde_json::to_vec(&shared.instrument_exec(&container, config)).unwrap_or(body)
                }
                Err(_) => body,
            };
            request.without("transfer-encoding");
            request.set("Content-Length", body.len().to_string());
            request.write(upstream_writer)?;
            upstream_writer.write_all(&body)?;
            upstream_writer.flush()?;
        } else if creating {
            let body = read_body(&request, client_reader)?;
            let (body, context) = match serde_json::from_slice::<Value>(&body) {
                Ok(config) => {
                    let (config, context) = shared.instrument(config);
                    (serde_json::to_vec(&config).unwrap_or(body), Some(context))
                }
                Err(_) => (body, None),
            };
            created_context = context;
            request.without("transfer-encoding");
            request.set("Content-Length", body.len().to_string());
            request.write(upstream_writer)?;
            upstream_writer.write_all(&body)?;
            upstream_writer.flush()?;
        } else {
            request.write(upstream_writer)?;
            upstream_writer.flush()?;
            if request
                .header("expect")
                .is_some_and(|value| value.eq_ignore_ascii_case("100-continue"))
            {
                // The daemon answers `100 Continue` (or refuses) before the
                // body is sent.
                let Some(interim) = read_head(upstream_reader)? else {
                    return Ok(false);
                };
                interim.write(client_writer)?;
                client_writer.flush()?;
                if !interim.start.contains(" 100") {
                    if !bodiless(&request, &interim) {
                        relay_body(&interim, upstream_reader, client_writer)?;
                    }
                    continue;
                }
            }
            relay_body(&request, client_reader, upstream_writer)?;
        }
        let Some(response) = read_head(upstream_reader)? else {
            return Ok(false);
        };
        response.write(client_writer)?;
        client_writer.flush()?;
        if hijacked(&request, &response) {
            return Ok(true);
        }
        if bodiless(&request, &response) {
            continue;
        }
        if let Some(context) = created_context {
            let body = read_body(&response, upstream_reader)?;
            // Recorded before the client hears of it: a client that has its
            // answer may end the run, and the run's end reads the record.
            if let Ok(created) = serde_json::from_slice::<Value>(&body)
                && let Some(id) = created.get("Id").and_then(Value::as_str)
            {
                shared.record(id, context);
            }
            send_body(&response, &body, client_writer)?;
            continue;
        }
        if let Some(container) = waited {
            let body = read_body(&response, upstream_reader)?;
            if let Ok(ended) = serde_json::from_slice::<Value>(&body)
                && let Some(status) = ended.get("StatusCode").and_then(Value::as_i64)
            {
                shared.record_exit(&container, status);
            }
            send_body(&response, &body, client_writer)?;
            continue;
        }
        if !response.chunked() && response.content_length().is_none() {
            // Delimited by the connection closing.
            io::copy(upstream_reader, client_writer)?;
            return Ok(false);
        }
        relay_body(&response, upstream_reader, client_writer)?;
    }
}

/// A body read whole, sent as it came: chunked re-framed as one chunk.
fn send_body(response: &Head, body: &[u8], out: &mut impl Write) -> io::Result<()> {
    if response.chunked() {
        write!(out, "{:x}\r\n", body.len())?;
        out.write_all(body)?;
        out.write_all(b"\r\n0\r\n\r\n")?;
    } else {
        out.write_all(body)?;
    }
    out.flush()
}

/// Raw bytes both ways until either side closes: what was already read into
/// a reader's buffer goes first.
fn splice(
    mut client_reader: BufReader<UnixStream>,
    mut client_writer: UnixStream,
    mut upstream_reader: BufReader<UnixStream>,
    mut upstream_writer: UnixStream,
) -> io::Result<()> {
    let buffered = client_reader.buffer().to_vec();
    client_reader.consume(buffered.len());
    upstream_writer.write_all(&buffered)?;
    let to_daemon = crate::threads::spawn(move || {
        let _ = io::copy(&mut client_reader, &mut upstream_writer);
        let _ = upstream_writer.shutdown(std::net::Shutdown::Write);
    });
    let _ = io::copy(&mut upstream_reader, &mut client_writer);
    let _ = client_writer.shutdown(std::net::Shutdown::Write);
    let _ = to_daemon.join();
    Ok(())
}

/// One request to the daemon, made by the relay itself: the body of the
/// answer when it succeeded.
fn daemon_request(socket: &Path, method: &str, path: &str, body: Option<&[u8]>) -> Option<Vec<u8>> {
    let stream = UnixStream::connect(socket).ok()?;
    // A connected socket takes a timeout: only an unconnected one refuses.
    let _ = stream.set_read_timeout(Some(Duration::from_secs(60)));
    daemon_exchange(stream, method, path, body)
}

/// [`daemon_request`] over a stream already open to the daemon.
fn daemon_exchange(
    mut stream: impl Read + Write,
    method: &str,
    path: &str,
    body: Option<&[u8]>,
) -> Option<Vec<u8>> {
    let body = body.unwrap_or_default();
    write!(
        stream,
        "{method} {path} HTTP/1.1\r\nHost: docker\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n",
        body.len()
    )
    .ok()?;
    stream.write_all(body).ok()?;
    let mut reader = BufReader::new(stream);
    let head = read_head(&mut reader).ok()??;
    let status = head.start.split_whitespace().nth(1).unwrap_or("");
    if !status.starts_with('2') {
        return None;
    }
    if head.chunked() || head.content_length().is_some() {
        read_body(&head, &mut reader).ok()
    } else {
        let mut rest = Vec::new();
        reader.read_to_end(&mut rest).ok()?;
        Some(rest)
    }
}

/// What deciding about one container found, kept until it is created.
#[derive(Debug, Clone, PartialEq)]
struct CreateContext {
    measured: bool,
    image: String,
    project: Option<String>,
    service: Option<String>,
    /// Why it was left alone, when it was.
    note: Option<String>,
    /// Where its runtime marks that it could write, when it was measured.
    mark: Option<PathBuf>,
}

impl Shared {
    /// A create request's configuration, with the run's settings when its
    /// image holds the copy's code.
    fn instrument(&self, mut config: Value) -> (Value, CreateContext) {
        let image = config
            .get("Image")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        let labels = config.get("Labels").cloned().unwrap_or(Value::Null);
        let label = |name: &str| labels.get(name).and_then(Value::as_str).map(str::to_owned);
        let project = label("com.docker.compose.project");
        let service = label("com.docker.compose.service");
        self.rewrite_socket_mounts(&mut config);
        let mounted = mounted_copy(&create_binds(&config), &self.settings.copy);
        if mounted.is_some() {
            self.settle();
        }
        let mut context = CreateContext {
            measured: false,
            image: image.clone(),
            project: project.clone(),
            service: service.clone(),
            note: None,
            mark: None,
        };
        // A compose service built from the copy is built from it now, so the
        // container holds the copy as it is.
        let compose_built = match (&project, &service) {
            (Some(project), Some(service)) => self.build_compose_service(
                project,
                service,
                label("com.docker.compose.project.config_files"),
                label("com.docker.compose.project.working_dir"),
            ),
            _ => None,
        };
        let Some(inspected) = daemon_request(
            &self.upstream,
            "GET",
            &format!("/images/{}/json", url_path_segment(&image)),
            None,
        )
        .and_then(|body| serde_json::from_slice::<Value>(&body).ok()) else {
            return (config, context);
        };
        let id = inspected
            .get("Id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        let created_ms = inspected
            .get("Created")
            .and_then(Value::as_str)
            .and_then(parse_rfc3339_ms)
            .unwrap_or(0);
        let mut registry = read_registry(&self.settings.registry);
        let decision = if compose_built == Some(true) || created_ms >= self.started_ms {
            registry.insert(id.clone(), self.settings.fingerprint.clone());
            write_registry(&self.settings.registry, &registry);
            Some(true)
        } else if let Some(fingerprint) = registry.get(&id) {
            if *fingerprint == self.settings.fingerprint {
                Some(true)
            } else {
                context.note = Some(format!(
                    "image {image} was built from an earlier copy of the project; build it in the test command to measure it"
                ));
                Some(false)
            }
        } else {
            None
        };
        if decision != Some(true) && mounted.is_none() {
            return (config, context);
        }
        // What runs is the copy mounted over whatever the image holds.
        if mounted.is_some() {
            context.note = None;
        }
        let image_environment = inspected
            .get("Config")
            .and_then(|config| config.get("Env"))
            .and_then(Value::as_array)
            .map(|values| {
                values
                    .iter()
                    .filter_map(Value::as_str)
                    .filter_map(|entry| entry.split_once('='))
                    .map(|(key, value)| (key.to_owned(), value.to_owned()))
                    .collect::<BTreeMap<_, _>>()
            })
            .unwrap_or_default();
        add_settings(
            &mut config,
            &self.settings,
            &image_environment,
            mounted.as_deref(),
        );
        // Under the run's own directory, mounted at its path: never moved.
        let mark = self
            .settings
            .state
            .with_file_name("marks")
            .join(MARKS.fetch_add(1, Ordering::Relaxed).to_string());
        let mut environment = string_array(config.get("Env"));
        environment.push(format!("{MARK_VARIABLE}={}", mark.display()));
        config["Env"] = json!(environment);
        context.measured = true;
        context.mark = Some(mark);
        (config, context)
    }

    /// Docker Desktop shares the host's files into its machine and, for about
    /// a second after it last looked a path up, keeps it pointing at what was
    /// there. The run's copy is put in place by a rename, so a container that
    /// mounted it at once saw the previous run's copy -- emptied, or gone --
    /// and its tests found nothing to run. Such a container is created once
    /// that second has passed.
    fn settle(&self) {
        let waited = now_ms() - self.started_ms;
        if waited >= SETTLE_MS || !self.desktop() {
            return;
        }
        std::thread::sleep(Duration::from_millis((SETTLE_MS - waited) as u64));
    }

    fn desktop(&self) -> bool {
        *self.desktop.get_or_init(|| {
            daemon_request(&self.upstream, "GET", "/info", None)
                .and_then(|body| serde_json::from_slice::<Value>(&body).ok())
                .is_some_and(|info| info["OperatingSystem"] == "Docker Desktop")
        })
    }

    /// An exec's configuration, with the test command's settings when the
    /// container it runs in has the copy mounted. Settings the exec names
    /// itself are replaced; `NODE_OPTIONS` joins the container's own.
    fn instrument_exec(&self, container: &str, mut config: Value) -> Value {
        let Some(inspected) = daemon_request(
            &self.upstream,
            "GET",
            &format!("/containers/{}/json", url_path_segment(container)),
            None,
        )
        .and_then(|body| serde_json::from_slice::<Value>(&body).ok()) else {
            return config;
        };
        let Some(seen_at) = mounted_copy(&inspected_binds(&inspected), &self.settings.copy) else {
            return config;
        };
        let mut environment = string_array(config.get("Env"));
        let own = |environment: &[String], name: &str| {
            environment
                .iter()
                .chain(&string_array(inspected["Config"].get("Env")))
                .find_map(|entry| {
                    entry
                        .split_once('=')
                        .filter(|(key, _)| *key == name)
                        .map(|(_, value)| value.to_owned())
                })
        };
        for (name, value) in &self.settings.exec_environment {
            let value = moved(value, &self.settings.copy, &seen_at);
            let value = match (name.as_str(), own(&environment, name)) {
                ("NODE_OPTIONS", Some(theirs)) if !theirs.is_empty() => {
                    format!("{theirs} {value}")
                }
                _ => value,
            };
            environment.retain(|entry| entry.split_once('=').is_none_or(|(key, _)| key != name));
            environment.push(format!("{name}={value}"));
        }
        // The runtime there writes for the run, a user of its own: one in a
        // container the run did not create learns it is in one here.
        environment.retain(|entry| {
            entry
                .split_once('=')
                .is_none_or(|(key, _)| key != CONTAINER_VARIABLE)
        });
        environment.push(format!("{CONTAINER_VARIABLE}=1"));
        config["Env"] = json!(environment);
        let line = json!({
            "exec": container,
            "id": inspected["Id"],
            "image": inspected["Config"]["Image"],
            "measured": true,
        });
        // Under the lock the creations' lines are written under: execs run
        // side by side, and so do creations.
        let _created = self.created.lock().unwrap_or_else(PoisonError::into_inner);
        if let Ok(mut file) = fs::open_with(
            fs::OpenOptions::new().create(true).append(true),
            &self.settings.state,
        ) {
            let _ = writeln!(file, "{line}");
        }
        config
    }

    /// A bind of the relay's own socket is a bind of the daemon's: inside a
    /// VM the relay's path is no socket at all.
    fn rewrite_socket_mounts(&self, config: &mut Value) {
        let ours = self.socket.display().to_string();
        let theirs = daemon_side_socket(&self.upstream).display().to_string();
        let Some(host) = config.get_mut("HostConfig").and_then(Value::as_object_mut) else {
            return;
        };
        if let Some(binds) = host.get_mut("Binds").and_then(Value::as_array_mut) {
            for bind in binds.iter_mut() {
                if let Some(text) = bind.as_str()
                    && let Some(rest) = text.strip_prefix(&ours)
                    && rest.starts_with(':')
                {
                    *bind = json!(format!("{theirs}{rest}"));
                }
            }
        }
        if let Some(mounts) = host.get_mut("Mounts").and_then(Value::as_array_mut) {
            for mount in mounts.iter_mut() {
                if mount.get("Source").and_then(Value::as_str) == Some(ours.as_str()) {
                    mount["Source"] = json!(theirs);
                }
            }
        }
    }

    /// Build a compose service from the copy when its build context is in
    /// it. Some(true) when it was built (now or earlier in this run), Some
    /// (false) when it builds from somewhere else, None when compose could
    /// not say.
    fn build_compose_service(
        &self,
        project: &str,
        service: &str,
        config_files: Option<String>,
        working_dir: Option<String>,
    ) -> Option<bool> {
        if self
            .built
            .lock()
            .is_ok_and(|built| built.contains(&(project.to_owned(), service.to_owned())))
        {
            return Some(true);
        }
        let mut arguments = vec!["compose".to_owned(), "-p".into(), project.to_owned()];
        config_files
            .iter()
            .flat_map(|files| files.split(','))
            .filter(|file| !file.is_empty())
            .for_each(|file| arguments.extend(["-f".into(), file.to_owned()]));
        if let Some(directory) = &working_dir {
            arguments.extend(["--project-directory".into(), directory.clone()]);
        }
        let mut config = Command::new(&self.docker);
        config
            .args(&arguments)
            .args(["config", "--format", "json"])
            .env("DOCKER_HOST", format!("unix://{}", self.upstream.display()))
            .stdin(Stdio::null())
            .stderr(Stdio::null());
        let output = config.launch_output().ok()?;
        if !output.status.success() {
            return None;
        }
        let resolved = serde_json::from_slice::<Value>(&output.stdout).ok()?;
        let context = resolved["services"][service]["build"]["context"].as_str()?;
        if crate::fault::or(
            "compose-context-outside",
            || true,
            || !Path::new(context).starts_with(&self.settings.copy),
        ) {
            return Some(false);
        }
        let built = crate::fault::or(
            "compose-build",
            || Some(false),
            || {
                Command::new(&self.docker)
                    .args(&arguments)
                    .args(["build", service])
                    .env("DOCKER_HOST", format!("unix://{}", self.upstream.display()))
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .launch_status()
                    .ok()
                    .map(|status| status.success())
            },
        )?;
        if built {
            // Never poisoned: nothing that holds it can panic.
            self.built
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .insert((project.to_owned(), service.to_owned()));
        }
        Some(built)
    }

    /// How a container a client waited on ended.
    fn record_exit(&self, id: &str, status: i64) {
        let _created = self.created.lock().unwrap_or_else(PoisonError::into_inner);
        self.append(&json!({"id": id, "exited": status}));
    }

    fn append(&self, line: &Value) {
        if let Ok(mut file) = fs::open_with(
            fs::OpenOptions::new().create(true).append(true),
            &self.settings.state,
        ) {
            let _ = writeln!(file, "{line}");
        }
    }

    fn record(&self, id: &str, context: CreateContext) {
        // Keep the journal append under the same lock as the insertion.
        // JSON Display writes several fragments, which concurrent container
        // creations must not interleave and silently lose their diagnostics.
        let mut created = self.created.lock().unwrap_or_else(PoisonError::into_inner);
        created.push(CreatedContainer {
            id: id.to_owned(),
            measured: context.measured,
            project: context.project.clone(),
        });
        let line = json!({
            "id": id,
            "image": context.image,
            "measured": context.measured,
            "project": context.project,
            "service": context.service,
            "note": context.note,
            "mark": context.mark,
        });
        self.append(&line);
    }
}

/// A measured container's settings: the run's variables, the mount, and a
/// Python or Ruby runtime in front of what the image itself sets.
fn add_settings(
    config: &mut Value,
    settings: &ProxySettings,
    image_environment: &BTreeMap<String, String>,
    mounted: Option<&Path>,
) {
    let mut environment = string_array(config.get("Env"));
    let own = |environment: &Vec<String>, name: &str| {
        environment
            .iter()
            .any(|entry| entry.split_once('=').is_some_and(|(key, _)| key == name))
    };
    for (name, value) in &settings.environment {
        let value = &mounted.map_or_else(
            || value.clone(),
            |seen_at| moved(value, &settings.copy, seen_at),
        );
        let value = match name.as_str() {
            "PYTHONPATH" | "RUBYOPT" => {
                joined_with_image(name, value, image_environment.get(name).map(String::as_str))
            }
            _ => value.clone(),
        };
        environment.retain(|entry| entry.split_once('=').is_none_or(|(key, _)| key != name));
        environment.push(format!("{name}={value}"));
    }
    environment.retain(|entry| {
        entry
            .split_once('=')
            .is_none_or(|(key, _)| key != CONTAINER_VARIABLE)
    });
    environment.push(format!("{CONTAINER_VARIABLE}=1"));
    // Python writes the bytecode of Supercov's runtime beside it, in the
    // mounted directory, as the container's root: the run could not remove
    // it. A container's own setting stays.
    if !own(&environment, "PYTHONPYCACHEPREFIX")
        && !image_environment.contains_key("PYTHONPYCACHEPREFIX")
    {
        environment.push("PYTHONPYCACHEPREFIX=/tmp/supercov-pycache".into());
    }
    config["Env"] = json!(environment);
    let mount = settings.mount.display().to_string();
    if !config.get("HostConfig").is_some_and(Value::is_object) {
        config["HostConfig"] = json!({});
    }
    let host = &mut config["HostConfig"];
    let mut binds = vec![json!(format!("{mount}:{mount}"))];
    if let Some(seen_at) = mounted {
        binds.extend(settings.links.iter().map(|link| {
            let link = link.display();
            json!(format!("{link}:{link}:ro"))
        }));
        // What the run's processes write -- evidence, logs -- is under the
        // copy's own `.supercov`, and its paths are moved to where the
        // container sees the copy. A copy mounted read-only (`.:/workspace:ro`,
        // a sealed worker) made the first probe fail with EROFS: Supercov's
        // directory is writable there, whatever the rest of the mount is.
        binds.push(json!(format!(
            "{}:{}",
            settings.copy.join(".supercov").display(),
            seen_at.join(".supercov").display()
        )));
    }
    match host.get_mut("Binds").and_then(Value::as_array_mut) {
        Some(existing) => existing.extend(binds),
        None => host["Binds"] = json!(binds),
    }
}

/// What the measured containers wrote into the copy and the run's own
/// directory, opened to every user. A container runs as root, as sealed
/// workers do, and what it makes there -- its evidence, a test runner's
/// `test-results` -- the run, as another user, could neither read nor
/// remove: 4.24.1 recorded no run, "Permission denied". A container of each
/// image that ran opens them, `chmod`, not `chown`: under rootless Docker a
/// container's root is the user already, and a chown would hand the files to
/// another. The suite's own containers may be gone by now; these are new, and
/// removed once done. An image with no `chmod` leaves things as they were.
///
/// Only when something there belongs to a user other than `owner`, the
/// run's: Docker Desktop gives a container's files to the user already, and
/// there a container that mounted the copy just before the next run replaced
/// it showed that run the old, emptied copy.
fn open_what_containers_wrote(upstream: &Path, settings: &ProxySettings, owner: u32) {
    let Ok(text) = fs::read_to_string(&settings.state) else {
        return;
    };
    let paths = [
        Some(settings.copy.as_path()),
        settings.state.parent().and_then(Path::parent),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>();
    if !paths.iter().any(|path| another_owns_something(path, owner)) {
        return;
    }
    let images = text
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|line| line["measured"] == true)
        .filter_map(|line| line["image"].as_str().map(str::to_owned))
        .collect::<BTreeSet<_>>();
    let paths = paths
        .iter()
        .map(|path| path.display().to_string())
        .collect::<Vec<_>>();
    let command = ["-R", "a+rwX"]
        .into_iter()
        .map(str::to_owned)
        .chain(paths.iter().cloned())
        .collect::<Vec<_>>();
    let binds = paths
        .iter()
        .map(|path| format!("{path}:{path}"))
        .collect::<Vec<_>>();
    for image in images {
        let config = json!({
            "Image": image,
            "User": "0:0",
            "Entrypoint": ["chmod"],
            "Cmd": command,
            "HostConfig": {"Binds": binds},
        })
        .to_string();
        let Some(id) = daemon_request(
            upstream,
            "POST",
            "/containers/create",
            Some(config.as_bytes()),
        )
        .and_then(|body| serde_json::from_slice::<Value>(&body).ok())
        .and_then(|created| created["Id"].as_str().map(str::to_owned)) else {
            continue;
        };
        let _ = daemon_request(upstream, "POST", &format!("/containers/{id}/start"), None);
        let _ = daemon_request(upstream, "POST", &format!("/containers/{id}/wait"), None);
        let _ = daemon_request(
            upstream,
            "DELETE",
            &format!("/containers/{id}?force=true"),
            None,
        );
    }
}

/// Whether anything at or below `path`, links not followed, belongs to a user
/// other than `owner`; it stops at the first that does.
fn another_owns_something(path: &Path, owner: u32) -> bool {
    let Ok(metadata) = std::fs::symlink_metadata(path) else {
        return false;
    };
    metadata.uid() != owner
        || (metadata.is_dir()
            && std::fs::read_dir(path).is_ok_and(|entries| {
                entries
                    .filter_map(Result::ok)
                    .any(|entry| another_owns_something(&entry.path(), owner))
            }))
}

/// The container a `POST /containers/{id}/<action>` acts on: an exec is
/// created in it, or it is waited on.
fn on_container<'p>(path: &'p str, action: &str) -> Option<&'p str> {
    path.strip_prefix("/containers/")?
        .strip_suffix(action)?
        .strip_suffix('/')
        .filter(|container| !container.is_empty() && !container.contains('/'))
}

/// A create request's bind mounts, as (host path, container path): the
/// `Binds` the CLI sends and the `Mounts` compose and the SDKs send. A named
/// volume is no host path, and is left out.
fn create_binds(config: &Value) -> Vec<(PathBuf, PathBuf)> {
    let host = &config["HostConfig"];
    string_array(host.get("Binds"))
        .iter()
        .filter_map(|bind| {
            let (source, rest) = bind.split_once(':')?;
            let target = rest.split_once(':').map_or(rest, |(target, _)| target);
            Some((source.to_owned(), target.to_owned()))
        })
        .chain(bind_mounts(host.get("Mounts"), "Target"))
        .filter(|(source, _)| source.starts_with('/'))
        .map(|(source, target)| (PathBuf::from(source), PathBuf::from(target)))
        .collect()
}

/// A container's bind mounts as the daemon reports them.
fn inspected_binds(inspected: &Value) -> Vec<(PathBuf, PathBuf)> {
    bind_mounts(inspected.get("Mounts"), "Destination")
        .map(|(source, target)| (PathBuf::from(source), PathBuf::from(target)))
        .collect()
}

/// The bind mounts of a `Mounts` list, whose container path is `target`
/// (`Target` in a create request, `Destination` in an inspection).
fn bind_mounts<'v>(
    mounts: Option<&'v Value>,
    target: &'v str,
) -> impl Iterator<Item = (String, String)> + 'v {
    mounts
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|mount| mount.get("Type").and_then(Value::as_str) == Some("bind"))
        .filter_map(move |mount| {
            let text = |name: &str| mount.get(name).and_then(Value::as_str).map(str::to_owned);
            Some((text("Source")?, text(target)?))
        })
}

/// Where a container with these binds sees the copy: under the deepest
/// bind that holds it, the copy itself or a directory above it. A bind of
/// one directory inside the copy holds part of its code and none of its
/// `.supercov`, and is not the copy.
fn mounted_copy(binds: &[(PathBuf, PathBuf)], copy: &Path) -> Option<PathBuf> {
    // The daemon may name the copy by its resolved path (`/private/var` for
    // macOS's `/var`).
    let resolved = copy.canonicalize().ok();
    binds
        .iter()
        .filter_map(|(source, target)| {
            [Some(copy), resolved.as_deref()]
                .into_iter()
                .flatten()
                .find_map(|copy| copy.strip_prefix(source).ok())
                .map(|inside| {
                    // `/workspace`, not `/workspace/`, for the copy itself.
                    let seen_at = if inside.as_os_str().is_empty() {
                        target.clone()
                    } else {
                        target.join(inside)
                    };
                    (source.components().count(), seen_at)
                })
        })
        .max_by_key(|(depth, _)| *depth)
        .map(|(_, seen_at)| seen_at)
}

/// A setting's value with each path into the copy moved to where a
/// container sees the copy.
fn moved(value: &str, copy: &Path, seen_at: &Path) -> String {
    value.replace(&copy.display().to_string(), &seen_at.display().to_string())
}

fn string_array(value: Option<&Value>) -> Vec<String> {
    value
        .and_then(Value::as_array)
        .map(|values| {
            values
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

/// What a variable a runtime needs is in a container whose image sets it
/// too: the runtime's part of ours first, then the image's. Ours was made
/// for the run's own processes and carries the host's value after it.
fn joined_with_image(name: &str, ours: &str, image: Option<&str>) -> String {
    let (runtime, separator) = match name {
        // `<runtime>:<host's PYTHONPATH>`.
        "PYTHONPATH" => (ours.split(':').next().unwrap_or(ours).to_owned(), ":"),
        // `-r<runtime> <host's RUBYOPT>`.
        _ => (
            ours.split_whitespace()
                .filter(|option| option.contains("supercov"))
                .collect::<Vec<_>>()
                .join(" "),
            " ",
        ),
    };
    match image.filter(|value| !value.is_empty()) {
        Some(image) => format!("{runtime}{separator}{image}"),
        None => runtime,
    }
}

/// An image name as one segment of a request path: `/` stays (the daemon
/// takes `repo/name:tag` as written), the rest of the reserved set does not.
fn url_path_segment(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    for byte in name.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~/:@".contains(&byte) {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// Milliseconds since the epoch of an RFC 3339 time the daemon prints:
/// `2026-10-17T21:05:37.497328719Z` or with an offset.
fn parse_rfc3339_ms(text: &str) -> Option<i64> {
    let (date, rest) = text.split_once('T')?;
    let mut date_parts = date.split('-');
    // A split's first piece is always there; an empty one parses as nothing.
    let year: i64 = date_parts.next().unwrap_or_default().parse().ok()?;
    let month: i64 = date_parts.next()?.parse().ok()?;
    let day: i64 = date_parts.next()?.parse().ok()?;
    let (time, offset_seconds) = if let Some(time) = rest.strip_suffix('Z') {
        (time, 0)
    } else {
        let index = rest.rfind(['+', '-'])?;
        let (time, offset) = rest.split_at(index);
        let sign = if offset.starts_with('-') { -1 } else { 1 };
        let mut parts = offset[1..].split(':');
        let hours: i64 = parts.next().unwrap_or_default().parse().ok()?;
        let minutes: i64 = parts.next().unwrap_or("0").parse().ok()?;
        (time, sign * (hours * 3600 + minutes * 60))
    };
    let (clock, fraction) = time.split_once('.').unwrap_or((time, "0"));
    let mut clock_parts = clock.split(':');
    let hour: i64 = clock_parts.next().unwrap_or_default().parse().ok()?;
    let minute: i64 = clock_parts.next()?.parse().ok()?;
    let second: i64 = clock_parts.next()?.parse().ok()?;
    // By characters: a fraction that is not digits is no time, not a panic.
    let millis: i64 = format!("{fraction:0<3}").get(..3)?.parse().ok()?;
    // Days from the civil date (Howard Hinnant's algorithm).
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let year_of_era = year - era * 400;
    let month_index = (month + 9) % 12;
    let day_of_year = (153 * month_index + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    let days = era * 146_097 + day_of_era - 719_468;
    Some(((days * 86_400 + hour * 3600 + minute * 60 + second - offset_seconds) * 1000) + millis)
}

fn read_registry(path: &Path) -> BTreeMap<String, String> {
    fs::read(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

fn write_registry(path: &Path, registry: &BTreeMap<String, String>) {
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let bytes =
        serde_json::to_vec_pretty(registry).expect("serializing a map of strings cannot fail");
    let temporary = path.with_extension("json.tmp");
    if fs::write(&temporary, bytes).is_ok() {
        let _ = fs::rename(temporary, path);
    }
}

/// What the relay recorded, read once at the run's end.
#[derive(Debug, Default)]
pub struct Journal {
    /// Why each container left alone was.
    pub notes: Vec<String>,
    /// Each command `docker exec` started with the run's settings: tests,
    /// most often, whose results the run reads.
    pub execs: Vec<String>,
    /// Each container given the run's settings that nothing was `docker
    /// exec`ed in -- a server, whose coverage the run reads -- and whose
    /// runtime never marked that it could write, by its compose service or
    /// image. One that ran to its own end, as an install or a migration
    /// does, and exited 0 had nothing to send.
    pub silent: Vec<String>,
}

pub fn journal(state: &Path) -> Journal {
    let Ok(text) = fs::read_to_string(state) else {
        return Journal::default();
    };
    let (lines, exits) = text
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .partition::<Vec<_>, _>(|line| line.get("exited").is_none());
    let lines = lines
        .into_iter()
        .filter(|line| line.get("measured").and_then(Value::as_bool).is_some())
        .collect::<Vec<_>>();
    let text = |line: &Value, name: &str| line.get(name).and_then(Value::as_str).map(str::to_owned);
    // Each container a client waited on that exited 0: it ran to its end.
    let finished = exits
        .iter()
        .filter(|line| line["exited"] == 0)
        .filter_map(|line| text(line, "id"))
        .collect::<BTreeSet<_>>();
    let sorted = |mut items: Vec<String>| {
        items.sort();
        items.dedup();
        items
    };
    let measured = |line: &&Value| line["measured"] == true;
    let exec_targets = lines
        .iter()
        .filter(|line| text(line, "exec").is_some())
        .filter_map(|line| text(line, "id"))
        .collect::<BTreeSet<_>>();
    Journal {
        notes: sorted(lines.iter().filter_map(|line| text(line, "note")).collect()),
        execs: sorted(
            lines
                .iter()
                .filter(measured)
                .filter_map(|line| text(line, "exec"))
                .map(|container| format!("`docker exec` in {container}"))
                .collect(),
        ),
        silent: sorted(
            lines
                .iter()
                .filter(measured)
                .filter(|line| text(line, "exec").is_none())
                .filter(|line| text(line, "id").is_none_or(|id| !exec_targets.contains(&id)))
                .filter(|line| text(line, "id").is_none_or(|id| !finished.contains(&id)))
                .filter(|line| text(line, "mark").is_none_or(|mark| !Path::new(&mark).exists()))
                .filter_map(|line| text(line, "service").or_else(|| text(line, "image")))
                .collect(),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    fn temporary(name: &str) -> PathBuf {
        // Short: a socket address has room for about a hundred bytes. The
        // counter keeps two tests that read the same clock tick apart.
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let path = PathBuf::from("/tmp").join(format!(
            "scv-dp-{}-{}-{}-{name}",
            std::process::id(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
                % 1_000_000_000
        ));
        fs::create_dir(&path).unwrap();
        path
    }

    /// A daemon that answers what these tests ask, and reports each
    /// container configuration it was asked to create.
    fn fake_daemon(socket: &Path) -> mpsc::Receiver<Value> {
        let listener = UnixListener::bind(socket).unwrap();
        let socket_directory = socket.parent().unwrap().to_owned();
        let (sender, receiver) = mpsc::channel();
        crate::threads::background(move || {
            for stream in listener.incoming() {
                let Ok(stream) = stream else { break };
                let sender = sender.clone();
                let socket_directory = socket_directory.clone();
                crate::threads::background(move || {
                    let mut reader = BufReader::new(stream.try_clone().unwrap());
                    let mut writer = stream;
                    while let Ok(Some(head)) = read_head(&mut reader) {
                        let (method, path) = endpoint(&head);
                        let path = path.to_owned();
                        if head.header("expect").is_some() {
                            // Refused before the body is sent, or let go on.
                            if path == "/refuse" {
                                writer
                                    .write_all(b"HTTP/1.1 417 Expectation Failed\r\nContent-Length: 4\r\n\r\nnope")
                                    .unwrap();
                                continue;
                            }
                            if path == "/decline" {
                                writer
                                    .write_all(b"HTTP/1.1 204 No Content\r\n\r\n")
                                    .unwrap();
                                continue;
                            }
                            writer.write_all(b"HTTP/1.1 100 Continue\r\n\r\n").unwrap();
                        }
                        let body = read_body(&head, &mut reader).unwrap_or_default();
                        if method == "HEAD" {
                            writer
                                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n")
                                .unwrap();
                            continue;
                        }
                        if path == "/logs-close" {
                            // No length, no chunks: the close ends it.
                            writer
                                .write_all(b"HTTP/1.1 200 OK\r\n\r\nall of it")
                                .unwrap();
                            return;
                        }
                        let respond = |writer: &mut UnixStream, status: &str, body: &str| {
                            write!(
                                writer,
                                "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
                                body.len()
                            )
                            .unwrap();
                        };
                        if path == "/info" {
                            // Docker Desktop's, where the test asks for it.
                            if socket_directory.join("desktop").exists() {
                                respond(
                                    &mut writer,
                                    "200 OK",
                                    r#"{"OperatingSystem":"Docker Desktop"}"#,
                                );
                            } else {
                                respond(&mut writer, "200 OK", "OK");
                            }
                        } else if path.starts_with("/images/") {
                            // Built during the run, pulled long ago, or
                            // built by an earlier run.
                            let (id, created) = if path.contains("pulled") {
                                ("sha256:pulled", "2020-01-01T00:00:00Z")
                            } else if path.contains("stale") {
                                ("sha256:stale", "2020-01-01T00:00:00Z")
                            } else {
                                ("sha256:fresh", "2099-01-01T00:00:00.000Z")
                            };
                            respond(
                                &mut writer,
                                "200 OK",
                                &json!({"Id": id, "Created": created, "Config": {"Env": ["PYTHONPATH=/srv/app"]}}).to_string(),
                            );
                        } else if method == "GET"
                            && let Some(container) = path
                                .strip_prefix("/containers/")
                                .and_then(|rest| rest.strip_suffix("/json"))
                        {
                            // The suite's test container has the copy
                            // mounted, a bare one has it beside mounts of
                            // no use, and any other has nothing mounted;
                            // a container that is gone is not found.
                            let copy = socket_directory.join("copy");
                            let (mounts, environment) = match container {
                                "tests" => (
                                    json!([{"Type": "bind", "Source": copy, "Destination": "/workspace"}]),
                                    json!(["NODE_OPTIONS=--max-old-space-size=4096"]),
                                ),
                                "bare" => (
                                    json!([
                                        {"Type": "volume", "Source": "data", "Destination": "/data"},
                                        {"Type": "bind", "Source": "/etc/hosts"},
                                        {"Type": "bind", "Source": copy, "Destination": "/workspace"},
                                    ]),
                                    Value::Null,
                                ),
                                _ => (json!([]), Value::Null),
                            };
                            if container == "gone" {
                                respond(
                                    &mut writer,
                                    "404 Not Found",
                                    r#"{"message":"no such container"}"#,
                                );
                            } else {
                                respond(
                                    &mut writer,
                                    "200 OK",
                                    &json!({
                                        "Mounts": mounts,
                                        "Config": {"Image": "playwright", "Env": environment},
                                    })
                                    .to_string(),
                                );
                            }
                        } else if method == "POST" && path.ends_with("/wait") {
                            // Ended, gone, or answered with no status.
                            match path.as_str() {
                                "/containers/gone/wait" => respond(
                                    &mut writer,
                                    "404 Not Found",
                                    r#"{"message":"no such container"}"#,
                                ),
                                "/containers/odd/wait" => respond(&mut writer, "200 OK", "odd"),
                                _ => respond(
                                    &mut writer,
                                    "200 OK",
                                    r#"{"StatusCode":0,"Error":null}"#,
                                ),
                            }
                        } else if method == "POST" && path.ends_with("/exec") {
                            sender
                                .send(serde_json::from_slice(&body).unwrap_or_else(|_| {
                                    Value::String(String::from_utf8_lossy(&body).into_owned())
                                }))
                                .unwrap();
                            respond(&mut writer, "201 Created", r#"{"Id":"e1"}"#);
                        } else if method == "POST" && path == "/containers/create" {
                            let config: Value = serde_json::from_slice(&body).unwrap();
                            let image = config["Image"].as_str().unwrap_or("").to_owned();
                            sender.send(config).unwrap();
                            // Refused, failed without JSON, chunked, or
                            // created plainly.
                            if image.starts_with("refused") {
                                respond(
                                    &mut writer,
                                    "409 Conflict",
                                    r#"{"message":"name in use"}"#,
                                );
                            } else if image.starts_with("broken") {
                                respond(&mut writer, "500 Internal Server Error", "boom");
                            } else if image.starts_with("chunky") {
                                let body = r#"{"Id":"c0ffee","Warnings":[]}"#;
                                write!(
                                    writer,
                                    "HTTP/1.1 201 Created\r\nTransfer-Encoding: chunked\r\n\r\n{:x}\r\n{body}\r\n0\r\n\r\n",
                                    body.len()
                                )
                                .unwrap();
                            } else {
                                respond(
                                    &mut writer,
                                    "201 Created",
                                    r#"{"Id":"c0ffee","Warnings":[]}"#,
                                );
                            }
                        } else if path == "/events" {
                            writer
                                .write_all(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n")
                                .unwrap();
                            for event in ["first", "second"] {
                                write!(writer, "{:x}\r\n{event}\r\n", event.len()).unwrap();
                                writer.flush().unwrap();
                            }
                            writer.write_all(b"0\r\n\r\n").unwrap();
                        } else if path.ends_with("/attach") {
                            writer
                                .write_all(b"HTTP/1.1 101 UPGRADED\r\nConnection: Upgrade\r\nUpgrade: tcp\r\n\r\n")
                                .unwrap();
                            // Echo raw bytes until the client closes.
                            let mut buffer = [0_u8; 64];
                            loop {
                                let read = reader.read(&mut buffer).unwrap_or(0);
                                if read == 0 {
                                    break;
                                }
                                writer.write_all(&buffer[..read]).unwrap();
                            }
                            return;
                        } else {
                            respond(&mut writer, "200 OK", "OK");
                        }
                    }
                });
            }
        });
        receiver
    }

    fn settings(directory: &Path) -> ProxySettings {
        ProxySettings {
            copy: directory.join("copy"),
            mount: directory.join("mount"),
            links: vec![directory.join("project/node_modules")],
            environment: vec![
                ("SUPERCOV_RUN".into(), "run_1".into()),
                ("PYTHONPATH".into(), "/runtime/python:/host/path".into()),
            ],
            exec_environment: vec![
                (
                    "NODE_OPTIONS".into(),
                    format!(
                        "--import=file://{}/.supercov/node_modules/register.mjs",
                        directory.join("copy").display()
                    ),
                ),
                (
                    "SUPERCOV_PROJECT_ROOT".into(),
                    directory.join("copy").display().to_string(),
                ),
            ],
            fingerprint: "source-a".into(),
            registry: directory.join("registry.json"),
            state: directory.join("state/containers.jsonl"),
        }
    }

    fn exchange(
        stream: &mut UnixStream,
        reader: &mut BufReader<UnixStream>,
        request: &str,
    ) -> (Head, Vec<u8>) {
        stream.write_all(request.as_bytes()).unwrap();
        let head = read_head(reader).unwrap().unwrap();
        let body = read_body(&head, reader).unwrap();
        (head, body)
    }

    #[test]
    fn requests_pass_through_and_a_created_container_from_the_run_gets_the_settings() {
        let directory = temporary("relay");
        let daemon = directory.join("d.sock");
        let created = fake_daemon(&daemon);
        let proxy =
            DockerProxy::start(&directory.join("p.sock"), &daemon, settings(&directory)).unwrap();
        let mut stream = UnixStream::connect(directory.join("p.sock")).unwrap();
        let mut reader = BufReader::new(stream.try_clone().unwrap());

        // Plain requests on one kept-alive connection.
        let (head, body) = exchange(
            &mut stream,
            &mut reader,
            "GET /_ping HTTP/1.1\r\nHost: docker\r\n\r\n",
        );
        assert!(head.start.contains("200"), "{head:?}");
        assert_eq!(body, b"OK");
        // A stream arrives as it comes, framed as sent.
        stream
            .write_all(b"GET /v1.47/events HTTP/1.1\r\nHost: docker\r\n\r\n")
            .unwrap();
        let head = read_head(&mut reader).unwrap().unwrap();
        assert!(head.chunked());
        assert_eq!(read_body(&head, &mut reader).unwrap(), b"firstsecond");

        // Created from an image the run built: settings, a joined
        // PYTHONPATH, the mount, and a bind of the relay's socket moved to
        // the daemon's.
        let socket = directory.join("p.sock").display().to_string();
        let config = json!({
            "Image": "app-api",
            "Env": ["MODE=test"],
            "HostConfig": {"Binds": [format!("{socket}:/var/run/docker.sock")]},
        })
        .to_string();
        let (head, body) = exchange(
            &mut stream,
            &mut reader,
            &format!(
                "POST /v1.47/containers/create?name=api HTTP/1.1\r\nHost: docker\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{config}",
                config.len()
            ),
        );
        assert!(head.start.contains("201"), "{head:?}");
        assert_eq!(
            serde_json::from_slice::<Value>(&body).unwrap()["Id"],
            "c0ffee"
        );
        let sent = created.recv_timeout(Duration::from_secs(5)).unwrap();
        let environment = sent["Env"]
            .as_array()
            .unwrap()
            .iter()
            .map(|value| value.as_str().unwrap().to_owned())
            .collect::<Vec<_>>();
        assert!(
            environment.contains(&"MODE=test".to_owned()),
            "{environment:?}"
        );
        assert!(
            environment.contains(&"SUPERCOV_RUN=run_1".to_owned()),
            "{environment:?}"
        );
        assert!(
            environment.contains(&"PYTHONPATH=/runtime/python:/srv/app".to_owned()),
            "{environment:?}"
        );
        assert!(
            environment.contains(&"SUPERCOV_CONTAINER=1".to_owned()),
            "{environment:?}"
        );
        let binds = sent["HostConfig"]["Binds"].as_array().unwrap();
        let mount = directory.join("mount").display().to_string();
        assert!(
            binds.contains(&json!(format!("{mount}:{mount}"))),
            "{binds:?}"
        );
        assert!(
            binds.contains(&json!(format!(
                "{}:/var/run/docker.sock",
                daemon_side_socket(&daemon).display()
            ))),
            "{binds:?}"
        );
        assert_eq!(
            read_registry(&directory.join("registry.json"))
                .get("sha256:fresh")
                .map(String::as_str),
            Some("source-a")
        );

        // A pulled image is the image's own: nothing added.
        let config = json!({"Image": "pulled/postgres:16"}).to_string();
        exchange(
            &mut stream,
            &mut reader,
            &format!(
                "POST /containers/create HTTP/1.1\r\nHost: docker\r\nContent-Length: {}\r\n\r\n{config}",
                config.len()
            ),
        );
        let sent = created.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(sent.get("Env").is_none(), "{sent}");

        // An upgraded stream is spliced both ways.
        let mut attach = UnixStream::connect(directory.join("p.sock")).unwrap();
        attach
            .write_all(b"POST /containers/c0ffee/attach?stream=1 HTTP/1.1\r\nHost: docker\r\nConnection: Upgrade\r\nUpgrade: tcp\r\nContent-Length: 0\r\n\r\n")
            .unwrap();
        let mut attach_reader = BufReader::new(attach.try_clone().unwrap());
        let head = read_head(&mut attach_reader).unwrap().unwrap();
        assert!(head.start.contains("101"), "{head:?}");
        attach.write_all(b"ping").unwrap();
        let mut echoed = [0_u8; 4];
        attach_reader.read_exact(&mut echoed).unwrap();
        assert_eq!(&echoed, b"ping");
        drop(attach);
        drop(stream);
        proxy.finish();
        let state = fs::read_to_string(directory.join("state/containers.jsonl")).unwrap();
        assert_eq!(state.lines().count(), 2, "{state}");
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn concurrent_container_creation_keeps_every_note_as_a_complete_record() {
        let directory = temporary("concurrent-records");
        fs::create_dir_all(directory.join("state")).unwrap();
        let shared = Arc::new(Shared {
            settings: settings(&directory),
            upstream: directory.join("d.sock"),
            socket: directory.join("p.sock"),
            started_ms: now_ms(),
            desktop: OnceLock::new(),
            created: Mutex::default(),
            built: Mutex::default(),
            docker: PathBuf::from("docker"),
        });
        let start = Arc::new(std::sync::Barrier::new(8));
        std::thread::scope(|scope| {
            let writers = (0..8).map(|worker| {
                let shared = Arc::clone(&shared);
                let start = Arc::clone(&start);
                crate::threads::spawn_scoped(scope, move || {
                    start.wait();
                    for index in 0..32 {
                        let id = format!("container-{worker}-{index}");
                        shared.record(
                            &id,
                            CreateContext {
                                measured: false,
                                image: format!("image-{worker}-{index}"),
                                project: Some("parallel-compose".into()),
                                service: Some(format!("service-{worker}")),
                                note: Some(format!(
                                    "{id}: image was built from an earlier copy {}",
                                    "x".repeat(2048)
                                )),
                                mark: None,
                            },
                        );
                    }
                })
            });
            writers
                .collect::<Vec<_>>()
                .into_iter()
                .for_each(|writer| writer.join().unwrap_or_else(crate::threads::rethrow));
        });
        let text = fs::read_to_string(&shared.settings.state).unwrap();
        let records = text
            .lines()
            .map(serde_json::from_str::<Value>)
            .collect::<Result<Vec<_>, _>>()
            .expect("every container must publish a complete JSON record");
        assert_eq!(records.len(), 256);
        let ids = records
            .iter()
            .map(|record| record["id"].as_str().unwrap())
            .collect::<BTreeSet<_>>();
        assert_eq!(ids.len(), 256);
        assert_eq!(journal(&shared.settings.state).notes.len(), 256);
        assert_eq!(shared.created.lock().unwrap().len(), 256);
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn an_image_built_from_an_earlier_copy_is_left_alone_and_said_to_be() {
        let directory = temporary("stale");
        let daemon = directory.join("d.sock");
        let created = fake_daemon(&daemon);
        write_registry(
            &directory.join("registry.json"),
            &BTreeMap::from([("sha256:stale".to_owned(), "source-old".to_owned())]),
        );
        let proxy =
            DockerProxy::start(&directory.join("p.sock"), &daemon, settings(&directory)).unwrap();
        let mut stream = UnixStream::connect(directory.join("p.sock")).unwrap();
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        let config = json!({"Image": "stale-app"}).to_string();
        exchange(
            &mut stream,
            &mut reader,
            &format!(
                "POST /containers/create HTTP/1.1\r\nHost: docker\r\nContent-Length: {}\r\n\r\n{config}",
                config.len()
            ),
        );
        let sent = created.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(sent.get("Env").is_none(), "{sent}");
        drop(stream);
        proxy.finish();
        let notes = journal(&directory.join("state/containers.jsonl")).notes;
        assert_eq!(notes.len(), 1, "{notes:?}");
        assert!(notes[0].contains("earlier copy"), "{notes:?}");
        fs::remove_dir_all(directory).unwrap();
    }

    /// A Playwright image with the copy mounted at `/workspace`, and the
    /// suite's tests started in it with `docker exec`: the container holds
    /// the copy's code, and the tests run as the command would, each path
    /// into the copy moved to where the container sees it.
    #[test]
    fn a_container_the_copy_is_mounted_into_is_measured_and_an_exec_in_it_runs_as_the_command() {
        let directory = temporary("mounted");
        let daemon = directory.join("d.sock");
        let created = fake_daemon(&daemon);
        let copy = directory.join("copy");
        let settings = ProxySettings {
            environment: vec![("SUPERCOV_PROJECT_ROOT".into(), copy.display().to_string())],
            ..settings(&directory)
        };
        let proxy = DockerProxy::start(&directory.join("p.sock"), &daemon, settings).unwrap();
        let mut stream = UnixStream::connect(directory.join("p.sock")).unwrap();
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        let mut post = |path: &str, body: Value| {
            let body = body.to_string();
            exchange(
                &mut stream,
                &mut reader,
                &format!(
                    "POST {path} HTTP/1.1\r\nHost: docker\r\nContent-Length: {}\r\n\r\n{body}",
                    body.len()
                ),
            );
            created.recv_timeout(Duration::from_secs(5)).unwrap()
        };
        let environment = |sent: &Value| string_array(sent.get("Env"));

        let binds = |sent: &Value| string_array(sent["HostConfig"].get("Binds"));
        let own = copy.join(".supercov").display().to_string();
        // A pulled image runs the copy mounted over it, read-only as a sealed
        // worker mounts it: Supercov's own directory is writable there.
        let sent = post(
            "/containers/create",
            json!({"Image": "pulled-playwright", "HostConfig": {"Mounts": [
                {"Type": "bind", "Source": copy, "Target": "/workspace", "ReadOnly": true},
            ]}}),
        );
        assert!(
            binds(&sent).contains(&format!("{own}:/workspace/.supercov")),
            "{sent}"
        );
        assert!(
            environment(&sent).contains(&"SUPERCOV_PROJECT_ROOT=/workspace".to_owned()),
            "{sent}"
        );
        assert!(environment(&sent).contains(&format!("{CONTAINER_VARIABLE}=1")));
        let project = directory.join("project/node_modules").display().to_string();
        assert!(
            sent["HostConfig"]["Binds"]
                .as_array()
                .unwrap()
                .contains(&json!(format!("{project}:{project}:ro"))),
            "{sent}"
        );
        // A directory above the copy holds it too, further down.
        let sent = post(
            "/containers/create",
            json!({"Image": "pulled-outer", "HostConfig": {"Binds": [
                format!("{}:/outer", directory.display()),
            ]}}),
        );
        assert!(
            environment(&sent).contains(&"SUPERCOV_PROJECT_ROOT=/outer/copy".to_owned()),
            "{sent}"
        );
        assert!(
            binds(&sent).contains(&format!("{own}:/outer/copy/.supercov")),
            "{sent}"
        );
        // A directory of the copy is some of its code and none of its
        // runtime: not the copy.
        let sent = post(
            "/containers/create",
            json!({"Image": "pulled-api", "HostConfig": {"Binds": [
                format!("{}/src:/app/src:ro", copy.display()),
                "data:/var/lib/data",
            ]}}),
        );
        assert!(sent.get("Env").is_none(), "{sent}");

        // The tests, started in the container: the command's settings join
        // the exec's own, and the container's `NODE_OPTIONS`.
        let sent = post(
            "/v1.45/containers/tests/exec",
            json!({"Cmd": ["npx", "playwright", "test"], "Env": ["CI=1"]}),
        );
        let exec = environment(&sent);
        assert!(exec.contains(&"CI=1".to_owned()), "{sent}");
        assert!(
            exec.contains(&"SUPERCOV_PROJECT_ROOT=/workspace".to_owned()),
            "{sent}"
        );
        assert!(
            exec.contains(
                &"NODE_OPTIONS=--max-old-space-size=4096 --import=file:///workspace/.supercov/node_modules/register.mjs"
                    .to_owned()
            ),
            "{sent}"
        );
        // A container with no options of its own, or empty ones: ours alone.
        let ours = "NODE_OPTIONS=--import=file:///workspace/.supercov/node_modules/register.mjs";
        let sent = post("/containers/bare/exec", json!({"Env": ["NODE_OPTIONS="]}));
        assert!(environment(&sent).contains(&ours.to_owned()), "{sent}");
        let sent = post("/containers/bare/exec", json!({"Cmd": ["true"]}));
        assert!(environment(&sent).contains(&ours.to_owned()), "{sent}");
        // An exec where the copy is not mounted, in a container that is
        // gone, or that is not JSON is passed on as it came.
        for container in ["db", "gone"] {
            let sent = post(
                &format!("/containers/{container}/exec"),
                json!({"Cmd": ["psql"]}),
            );
            assert_eq!(sent, json!({"Cmd": ["psql"]}));
        }
        let body = "not json";
        exchange(
            &mut stream,
            &mut reader,
            &format!(
                "POST /containers/tests/exec HTTP/1.1\r\nHost: docker\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            ),
        );
        assert_eq!(
            created.recv_timeout(Duration::from_secs(5)).unwrap(),
            json!(body)
        );
        drop(stream);
        proxy.finish();
        // Everything there is the run's user's: nothing is opened.
        let chmods = |created: &mpsc::Receiver<Value>| {
            std::iter::from_fn(|| created.recv_timeout(Duration::from_secs(2)).ok())
                .filter(|sent| sent["Entrypoint"] == json!(["chmod"]))
                .collect::<Vec<_>>()
        };
        assert!(chmods(&created).is_empty());
        // Something another user's -- a container's root -- and a container of
        // each image that ran, as root, opens the copy and the run's directory
        // to every user.
        let mine = std::fs::metadata(&directory).unwrap().uid();
        open_what_containers_wrote(
            &daemon,
            &crate::docker_proxy::tests::settings(&directory),
            mine + 1,
        );
        let opened = chmods(&created);
        assert_eq!(
            opened
                .iter()
                .map(|sent| sent["Image"].as_str().unwrap())
                .collect::<Vec<_>>(),
            ["playwright", "pulled-outer", "pulled-playwright"]
        );
        let copied = copy.display().to_string();
        assert_eq!(opened[0]["User"], "0:0");
        assert_eq!(
            opened[0]["Cmd"],
            json!(["-R", "a+rwX", copied, directory.display().to_string()])
        );
        assert_eq!(
            opened[0]["HostConfig"]["Binds"][0],
            json!(format!("{copied}:{copied}"))
        );
        let journal = journal(&directory.join("state/containers.jsonl"));
        assert_eq!(
            journal.execs,
            ["`docker exec` in bare", "`docker exec` in tests"]
        );
        // The daemon here names no container it was asked about, and no
        // runtime ran in one: each created one served, and marked nothing.
        assert_eq!(journal.silent, ["pulled-outer", "pulled-playwright"]);
        fs::remove_dir_all(directory).unwrap();
    }

    /// A container the run's settings were given to serves, unless a
    /// command was `docker exec`ed in it: that one ran the tests. One whose
    /// runtime marked that it could write sent something back, and one that
    /// ran to its end and exited 0 -- an install -- had nothing to.
    #[test]
    fn a_container_tests_were_run_in_is_not_a_server() {
        let directory = temporary("journal");
        let state = directory.join("containers.jsonl");
        let marked = directory.join("marks/1");
        fs::create_dir_all(marked.parent().unwrap()).unwrap();
        fs::write(&marked, "").unwrap();
        fs::write(
            &state,
            [
                json!({"id": "a1", "image": "app-api", "service": "api", "measured": true, "mark": directory.join("marks/0")}),
                json!({"id": "d4", "image": "app-web", "service": "web", "measured": true, "mark": marked}),
                json!({"id": "e5", "image": "app-web", "measured": true, "mark": directory.join("marks/2")}),
                json!({"id": "e5", "exited": 0}),
                json!({"id": "f6", "image": "app-worker", "measured": true, "mark": directory.join("marks/3")}),
                json!({"id": "f6", "exited": 137}),
                json!({"id": "b2", "image": "playwright", "measured": true}),
                json!({"id": "c3", "image": "postgres:16", "measured": false, "note": "left alone"}),
                json!({"exec": "tests", "id": "b2", "image": "playwright", "measured": true}),
            ]
            .map(|line| line.to_string())
            .join("\n"),
        )
        .unwrap();
        let journal = journal(&state);
        assert_eq!(journal.notes, ["left alone"]);
        assert_eq!(journal.execs, ["`docker exec` in tests"]);
        assert_eq!(journal.silent, ["api", "app-worker"]);
        fs::remove_dir_all(directory).unwrap();
    }

    /// On Docker Desktop a container that mounts the copy is created once a
    /// second and more has passed since the copy went in; elsewhere, and
    /// after that, at once.
    #[test]
    fn on_docker_desktop_a_container_of_the_copy_waits_for_the_copy_to_show() {
        for desktop in [true, false] {
            let directory = temporary("settle");
            let daemon = directory.join("d.sock");
            if desktop {
                fs::write(directory.join("desktop"), "").unwrap();
            }
            let _created = fake_daemon(&daemon);
            let proxy =
                DockerProxy::start(&directory.join("p.sock"), &daemon, settings(&directory))
                    .unwrap();
            let mut stream = UnixStream::connect(directory.join("p.sock")).unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let body = format!(
                r#"{{"Image": "app", "HostConfig": {{"Binds": ["{}:/workspace"]}}}}"#,
                directory.join("copy").display()
            );
            let mut create = || {
                let begun = std::time::Instant::now();
                let (head, _) = exchange(
                    &mut stream,
                    &mut reader,
                    &format!(
                        "POST /containers/create HTTP/1.1\r\nHost: docker\r\nContent-Length: {}\r\n\r\n{body}",
                        body.len()
                    ),
                );
                assert!(head.start.contains(" 201"), "{head:?}");
                begun.elapsed()
            };
            let first = create();
            let second = create();
            assert_eq!(first >= Duration::from_millis(1_200), desktop, "{first:?}");
            assert!(second < Duration::from_millis(1_200), "{second:?}");
            drop(stream);
            proxy.finish();
            fs::remove_dir_all(directory).unwrap();
        }
    }

    /// Nothing is opened when no measured container ran, and an image whose
    /// container the daemon refuses is passed over for the next.
    #[test]
    fn what_another_owns_is_opened_only_by_a_container_the_daemon_makes() {
        let directory = temporary("opened");
        let daemon = directory.join("d.sock");
        let created = fake_daemon(&daemon);
        let settings = settings(&directory);
        fs::create_dir_all(&settings.copy).unwrap();
        fs::create_dir_all(settings.state.parent().unwrap()).unwrap();
        let theirs = std::fs::metadata(&directory).unwrap().uid() + 1;
        fs::write(&settings.state, "").unwrap();
        open_what_containers_wrote(&daemon, &settings, theirs);
        fs::write(
            &settings.state,
            [
                json!({"id": "a1", "image": "refused-api", "measured": true}),
                json!({"id": "b2", "image": "worker", "measured": true}),
            ]
            .map(|line| line.to_string())
            .join("\n"),
        )
        .unwrap();
        open_what_containers_wrote(&daemon, &settings, theirs);
        let sent = std::iter::from_fn(|| created.recv_timeout(Duration::from_secs(2)).ok())
            .map(|sent| sent["Image"].as_str().unwrap_or_default().to_owned())
            .collect::<Vec<_>>();
        assert_eq!(sent, ["refused-api", "worker"]);
        fs::remove_dir_all(directory).unwrap();
    }

    /// A container a client waited on and that exited 0 ran to its end -- an
    /// install, a migration -- and had nothing to send back; a wait the
    /// daemon answered with no status records nothing.
    #[test]
    fn a_container_that_ran_to_its_end_is_not_said_to_have_sent_nothing() {
        let directory = temporary("waited");
        let daemon = directory.join("d.sock");
        let _created = fake_daemon(&daemon);
        let proxy =
            DockerProxy::start(&directory.join("p.sock"), &daemon, settings(&directory)).unwrap();
        let mut stream = UnixStream::connect(directory.join("p.sock")).unwrap();
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        let mut post = |path: &str, body: &str| {
            exchange(
                &mut stream,
                &mut reader,
                &format!(
                    "POST {path} HTTP/1.1\r\nHost: docker\r\nContent-Length: {}\r\n\r\n{body}",
                    body.len()
                ),
            )
        };
        let mounted = format!(
            r#"{{"Image": "install", "HostConfig": {{"Binds": ["{}:/workspace"]}}}}"#,
            directory.join("copy").display()
        );
        let (head, _) = post("/v1.47/containers/create", &mounted);
        assert!(head.start.contains(" 201"), "{head:?}");
        let (head, body) = post("/v1.47/containers/c0ffee/wait?condition=next-exit", "");
        assert!(head.start.contains(" 200"), "{head:?}");
        assert_eq!(body, br#"{"StatusCode":0,"Error":null}"#);
        for container in ["gone", "odd"] {
            post(&format!("/containers/{container}/wait"), "");
        }
        drop(stream);
        proxy.finish();
        let state = directory.join("state/containers.jsonl");
        let journal = journal(&state);
        assert!(journal.silent.is_empty(), "{journal:?}");
        let exits = fs::read_to_string(&state)
            .unwrap()
            .lines()
            .filter(|line| line.contains("exited"))
            .map(str::to_owned)
            .collect::<Vec<_>>();
        assert_eq!(exits, [r#"{"id":"c0ffee","exited":0}"#]);
        fs::remove_dir_all(directory).unwrap();
    }

    /// What the relay reads of a request it rewrites: an exec's container,
    /// and a create's binds, of any shape a client sends.
    #[test]
    fn an_exec_names_its_container_and_a_create_its_host_binds() {
        assert_eq!(
            on_container("/containers/tests/exec", "exec"),
            Some("tests")
        );
        assert_eq!(
            on_container("/containers/c0ffee/wait", "wait"),
            Some("c0ffee")
        );
        for path in [
            "/containers//exec",
            "/containers/a/b/exec",
            "/containers/create",
            "/images/x/exec",
        ] {
            assert_eq!(on_container(path, "exec"), None, "{path}");
        }
        let binds = create_binds(&json!({"HostConfig": {
            "Binds": ["/host/app:/app:ro", "/host/data:/data", "cache:/cache", "/anonymous"],
            "Mounts": [
                {"Type": "bind", "Source": "/host/src", "Target": "/src"},
                {"Type": "bind", "Source": "/host/untargeted"},
                {"Type": "bind", "Target": "/unsourced"},
                {"Type": "volume", "Source": "named", "Target": "/named"},
            ],
        }}));
        assert_eq!(
            binds,
            [
                ("/host/app", "/app"),
                ("/host/data", "/data"),
                ("/host/src", "/src")
            ]
            .map(|(source, target)| (PathBuf::from(source), PathBuf::from(target)))
        );
        assert!(create_binds(&json!({})).is_empty());
    }

    #[test]
    fn times_the_daemon_prints_are_read_to_the_millisecond() {
        assert_eq!(parse_rfc3339_ms("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(parse_rfc3339_ms("1970-01-01T00:00:01.5Z"), Some(1500));
        assert_eq!(
            parse_rfc3339_ms("2026-10-17T21:05:37.497328719Z"),
            Some(1_792_271_137_497)
        );
        assert_eq!(
            parse_rfc3339_ms("2026-10-17T23:05:37.497+02:00"),
            Some(1_792_271_137_497)
        );
        assert_eq!(parse_rfc3339_ms("not a time"), None);
    }

    #[test]
    fn an_api_version_prefix_and_query_are_not_part_of_the_endpoint() {
        let head = |start: &str| Head {
            start: start.into(),
            headers: Vec::new(),
        };
        assert_eq!(
            endpoint(&head("POST /v1.47/containers/create?name=x HTTP/1.1")),
            ("POST", "/containers/create")
        );
        assert_eq!(
            endpoint(&head("POST /containers/create HTTP/1.1")),
            ("POST", "/containers/create")
        );
        assert_eq!(
            endpoint(&head("GET /volumes/v1/x HTTP/1.1")),
            ("GET", "/volumes/v1/x")
        );
    }

    #[test]
    fn continue_refusal_head_and_close_delimited_answers_cross_the_relay() {
        let directory = temporary("frames");
        let daemon = directory.join("d.sock");
        let _created = fake_daemon(&daemon);
        let proxy =
            DockerProxy::start(&directory.join("p.sock"), &daemon, settings(&directory)).unwrap();
        let mut stream = UnixStream::connect(directory.join("p.sock")).unwrap();
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        // A body that waits for `100 Continue` is sent only after it.
        stream
            .write_all(b"POST /build HTTP/1.1\r\nHost: docker\r\nExpect: 100-continue\r\nContent-Length: 4\r\n\r\n")
            .unwrap();
        let interim = read_head(&mut reader).unwrap().unwrap();
        assert!(interim.start.contains(" 100"), "{interim:?}");
        stream.write_all(b"body").unwrap();
        let head = read_head(&mut reader).unwrap().unwrap();
        assert!(head.start.contains(" 200"), "{head:?}");
        assert_eq!(read_body(&head, &mut reader).unwrap(), b"OK");
        // A refusal carries its own body, and the connection goes on.
        stream
            .write_all(b"POST /refuse HTTP/1.1\r\nHost: docker\r\nExpect: 100-continue\r\nContent-Length: 4\r\n\r\n")
            .unwrap();
        let refused = read_head(&mut reader).unwrap().unwrap();
        assert!(refused.start.contains(" 417"), "{refused:?}");
        assert_eq!(read_body(&refused, &mut reader).unwrap(), b"nope");
        // So does one without a body.
        stream
            .write_all(b"POST /decline HTTP/1.1\r\nHost: docker\r\nExpect: 100-continue\r\nContent-Length: 4\r\n\r\n")
            .unwrap();
        let declined = read_head(&mut reader).unwrap().unwrap();
        assert!(declined.start.contains(" 204"), "{declined:?}");
        // A HEAD answer names a length it does not send.
        stream
            .write_all(b"HEAD /_ping HTTP/1.1\r\nHost: docker\r\n\r\n")
            .unwrap();
        let head = read_head(&mut reader).unwrap().unwrap();
        assert!(head.start.contains(" 200"), "{head:?}");
        let (after, body) = exchange(
            &mut stream,
            &mut reader,
            "GET /_ping HTTP/1.1\r\nHost: docker\r\n\r\n",
        );
        assert!(after.start.contains(" 200"), "{after:?}");
        assert_eq!(body, b"OK");
        // No length and no chunks: everything until the daemon closes.
        stream
            .write_all(b"GET /logs-close HTTP/1.1\r\nHost: docker\r\n\r\n")
            .unwrap();
        let closing = read_head(&mut reader).unwrap().unwrap();
        assert!(closing.start.contains(" 200"), "{closing:?}");
        let mut rest = Vec::new();
        reader.read_to_end(&mut rest).unwrap();
        assert_eq!(rest, b"all of it");
        drop(stream);
        proxy.finish();
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn settings_go_into_any_config_shape_and_a_container_s_own_cache_prefix_stays() {
        let directory = PathBuf::from("/tmp/scv-settings");
        let mount = format!("{0}:{0}", directory.join("mount").display());
        let environment = |config: &Value| -> Vec<String> {
            config["Env"]
                .as_array()
                .unwrap()
                .iter()
                .map(|value| value.as_str().unwrap().to_owned())
                .collect()
        };
        // No HostConfig at all, and a cache prefix of the container's own.
        let mut bare = json!({"Image": "app", "Env": ["PYTHONPYCACHEPREFIX=/mine", "KEEP=1", "SUPERCOV_CONTAINER=0"]});
        add_settings(&mut bare, &settings(&directory), &BTreeMap::new(), None);
        let env = environment(&bare);
        assert!(
            env.contains(&"PYTHONPYCACHEPREFIX=/mine".to_owned()),
            "{env:?}"
        );
        assert!(
            !env.iter()
                .any(|entry| entry == "PYTHONPYCACHEPREFIX=/tmp/supercov-pycache")
        );
        assert!(
            env.contains(&"KEEP=1".to_owned()) && env.contains(&"SUPERCOV_CONTAINER=1".to_owned())
        );
        assert!(!env.contains(&"SUPERCOV_CONTAINER=0".to_owned()), "{env:?}");
        assert_eq!(bare["HostConfig"]["Binds"], json!([mount]));
        // A HostConfig that is not an object, and one without Binds.
        let mut odd = json!({"HostConfig": null});
        add_settings(&mut odd, &settings(&directory), &BTreeMap::new(), None);
        assert_eq!(odd["HostConfig"]["Binds"], json!([mount]));
        let mut unbound = json!({"HostConfig": {"Binds": "not a list", "Privileged": true}});
        add_settings(&mut unbound, &settings(&directory), &BTreeMap::new(), None);
        assert_eq!(unbound["HostConfig"]["Binds"], json!([mount]));
        assert_eq!(unbound["HostConfig"]["Privileged"], json!(true));
        // The image's own prefix stays too.
        let mut imaged = json!({});
        add_settings(
            &mut imaged,
            &settings(&directory),
            &BTreeMap::from([("PYTHONPYCACHEPREFIX".to_owned(), "/image".to_owned())]),
            None,
        );
        assert!(
            !environment(&imaged)
                .iter()
                .any(|entry| entry.starts_with("PYTHONPYCACHEPREFIX="))
        );
    }

    #[test]
    fn a_bind_or_mount_of_the_relay_s_socket_becomes_one_of_the_daemon_s() {
        let directory = temporary("binds");
        let daemon = directory.join("d.sock");
        let created = fake_daemon(&daemon);
        let ours = directory.join("p.sock");
        let proxy = DockerProxy::start(&ours, &daemon, settings(&directory)).unwrap();
        let theirs = daemon_side_socket(&daemon).display().to_string();
        let ours = ours.display().to_string();
        let mut stream = UnixStream::connect(&ours).unwrap();
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        // An image from before the run: only the socket binds change.
        let config = json!({
            "Image": "pulled-app",
            "HostConfig": {
                "Binds": [7, "/data:/data", format!("{ours}:/var/run/docker.sock"), format!("{ours}x:/x")],
                "Mounts": [{"Source": ours, "Target": "/var/run/docker.sock"}, {"Source": "/data"}],
            },
        })
        .to_string();
        exchange(
            &mut stream,
            &mut reader,
            &format!(
                "POST /containers/create HTTP/1.1\r\nHost: docker\r\nContent-Length: {}\r\n\r\n{config}",
                config.len()
            ),
        );
        let sent = created.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(
            sent["HostConfig"]["Binds"],
            json!([
                7,
                "/data:/data",
                format!("{theirs}:/var/run/docker.sock"),
                format!("{ours}x:/x")
            ])
        );
        assert_eq!(sent["HostConfig"]["Mounts"][0]["Source"], json!(theirs));
        assert_eq!(sent["HostConfig"]["Mounts"][1]["Source"], json!("/data"));
        assert!(sent.get("Env").is_none(), "{sent}");
        drop(stream);
        proxy.finish();
        fs::remove_dir_all(directory).unwrap();
    }

    fn head(start: &str, headers: &[(&str, &str)]) -> Head {
        Head {
            start: start.into(),
            headers: headers
                .iter()
                .map(|(key, value)| ((*key).into(), (*value).into()))
                .collect(),
        }
    }

    #[test]
    fn a_head_skips_blank_lines_before_it_and_refuses_a_cut_or_malformed_one() {
        let read = |text: &str| read_head(&mut io::Cursor::new(text.as_bytes().to_vec()));
        let parsed = read("\r\n\r\nGET /_ping HTTP/1.1\r\nHost: docker\r\n\r\n")
            .unwrap()
            .unwrap();
        assert_eq!(parsed.start, "GET /_ping HTTP/1.1");
        assert_eq!(parsed.header("host"), Some("docker"));
        assert!(read("").unwrap().is_none());
        assert!(read("\r\n").unwrap().is_none());
        assert_eq!(
            read("GET / HTTP/1.1\r\nHost: docker\r\n")
                .unwrap_err()
                .kind(),
            io::ErrorKind::UnexpectedEof
        );
        assert_eq!(
            read("GET / HTTP/1.1\r\nno colon here\r\n\r\n")
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidData
        );
    }

    #[test]
    fn a_body_is_relayed_by_its_framing_and_a_cut_one_is_an_error() {
        let relay = |head: &Head, body: &str| {
            let mut out = Vec::new();
            relay_body(
                head,
                &mut io::Cursor::new(body.as_bytes().to_vec()),
                &mut out,
            )
            .map(|()| String::from_utf8(out).unwrap())
        };
        let chunked = head("HTTP/1.1 200 OK", &[("Transfer-Encoding", "chunked")]);
        // Trailers are passed on, through the blank line that ends them.
        assert_eq!(
            relay(&chunked, "3;ext=1\r\nabc\r\n0\r\nX-Trailer: 1\r\n\r\nNEXT").unwrap(),
            "3;ext=1\r\nabc\r\n0\r\nX-Trailer: 1\r\n\r\n"
        );
        // A stream that ends inside the trailers ends the body there.
        assert_eq!(
            relay(&chunked, "0\r\nX-Trailer: 1\r\n").unwrap(),
            "0\r\nX-Trailer: 1\r\n"
        );
        assert_eq!(
            relay(&chunked, "").unwrap_err().kind(),
            io::ErrorKind::UnexpectedEof
        );
        assert_eq!(
            relay(&chunked, "zz\r\n").unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        let sized = head("HTTP/1.1 200 OK", &[("Content-Length", "5")]);
        assert_eq!(relay(&sized, "hello, more").unwrap(), "hello");
        assert_eq!(
            relay(&sized, "hel").unwrap_err().kind(),
            io::ErrorKind::UnexpectedEof
        );
        // Neither framing: the caller decides (a request has no body).
        assert_eq!(relay(&head("GET / HTTP/1.1", &[]), "ignored").unwrap(), "");
    }

    #[test]
    fn a_chunked_body_is_decoded_whole() {
        let chunked = head("HTTP/1.1 201 Created", &[("Transfer-Encoding", "Chunked")]);
        let body = read_body(
            &chunked,
            &mut io::Cursor::new(b"4\r\n{\"Id\r\n6;x\r\n\":\"c\"}\r\n0\r\n\r\n".to_vec()),
        )
        .unwrap();
        assert_eq!(body, br#"{"Id":"c"}"#);
    }

    #[test]
    fn a_stream_is_handed_over_only_when_both_sides_agreed_to_it() {
        let get = head("POST /containers/c/attach HTTP/1.1", &[]);
        let upgrade = head("POST /exec/e/start HTTP/1.1", &[("Upgrade", "tcp")]);
        let connection = head("POST /session HTTP/1.1", &[("Connection", "Upgrade")]);
        let switching = head("HTTP/1.1 101 UPGRADED", &[]);
        assert!(hijacked(&upgrade, &switching));
        assert!(hijacked(&connection, &switching));
        // A 101 nobody asked for is not a hand-over.
        assert!(!hijacked(&get, &switching));
        let raw = |status: &str, extra: &[(&str, &str)]| {
            let mut headers = vec![("Content-Type", "application/vnd.docker.raw-stream")];
            headers.extend_from_slice(extra);
            head(&format!("HTTP/1.1 {status}"), &headers)
        };
        assert!(hijacked(&get, &raw("200 OK", &[])));
        assert!(hijacked(
            &get,
            &head(
                "HTTP/1.1 200 OK",
                &[("Content-Type", "application/vnd.docker.multiplexed-stream")]
            )
        ));
        assert!(!hijacked(&get, &raw("404 Not Found", &[])));
        assert!(!hijacked(
            &get,
            &raw("200 OK", &[("Transfer-Encoding", "chunked")])
        ));
        assert!(!hijacked(&get, &raw("200 OK", &[("Content-Length", "2")])));
        assert!(!hijacked(
            &get,
            &head("HTTP/1.1 200 OK", &[("Content-Type", "application/json")])
        ));
    }

    #[test]
    fn a_response_to_head_or_a_1xx_204_or_304_carries_no_body() {
        let get = head("GET /images/json HTTP/1.1", &[]);
        let ok = head("HTTP/1.1 200 OK", &[("Content-Length", "2")]);
        assert!(bodiless(&head("HEAD /_ping HTTP/1.1", &[]), &ok));
        assert!(bodiless(&get, &head("HTTP/1.1 100 Continue", &[])));
        assert!(bodiless(&get, &head("HTTP/1.1 204 No Content", &[])));
        assert!(bodiless(&get, &head("HTTP/1.1 304 Not Modified", &[])));
        assert!(!bodiless(&get, &ok));
    }

    #[test]
    fn an_image_name_keeps_its_slashes_and_tag_and_escapes_the_rest() {
        assert_eq!(
            url_path_segment("ghcr.io/org/app:1.2@sha256"),
            "ghcr.io/org/app:1.2@sha256"
        );
        assert_eq!(url_path_segment("a b?c#d"), "a%20b%3Fc%23d");
        assert_eq!(url_path_segment(""), "");
    }

    #[test]
    fn a_time_west_of_utc_is_moved_east() {
        assert_eq!(
            parse_rfc3339_ms("2026-10-17T16:05:37.497-05:00"),
            Some(1_792_271_137_497)
        );
        assert_eq!(
            parse_rfc3339_ms("2026-10-17T22:05:37+01"),
            Some(1_792_271_137_000)
        );
    }

    /// The daemon a client would reach, by `DOCKER_HOST`: a local socket is
    /// stood in for, a TCP daemon is not. The relay's own socket sits in the
    /// run's directory when it fits an address, and in a private directory
    /// under /tmp, removed with it, when it does not.
    #[test]
    fn the_upstream_and_relay_sockets_are_chosen_by_their_paths() {
        let host = |value: &str| {
            upstream_socket(
                &[("DOCKER_HOST".to_owned(), value.to_owned())]
                    .into_iter()
                    .collect(),
            )
        };
        assert_eq!(
            host("unix:///run/user/docker.sock"),
            Some(PathBuf::from("/run/user/docker.sock"))
        );
        assert_eq!(host("tcp://127.0.0.1:2375"), None);
        // A base short enough for a socket address; the system temporary
        // directory on macOS is nearly too long on its own.
        let base = PathBuf::from("/tmp").join(format!(
            "sc-relay-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let short = base.join("s");
        assert_eq!(socket_path(&short).unwrap(), short.join("docker.sock"));
        let long = base.join("x".repeat(120));
        let private = socket_path(&long).unwrap();
        assert!(private.starts_with("/tmp"), "{}", private.display());
        let directory = private.parent().unwrap().to_owned();
        assert!(directory.is_dir());
        fs::write(&private, b"").unwrap();
        remove_socket(&private);
        assert!(!directory.exists());
        fs::remove_dir_all(base).unwrap();
    }

    fn create(
        stream: &mut UnixStream,
        reader: &mut BufReader<UnixStream>,
        config: &Value,
    ) -> (Head, Vec<u8>) {
        let config = config.to_string();
        exchange(
            stream,
            reader,
            &format!(
                "POST /containers/create HTTP/1.1\r\nHost: docker\r\nContent-Length: {}\r\n\r\n{config}",
                config.len()
            ),
        )
    }

    #[test]
    fn a_create_the_daemon_refuses_is_passed_on_and_not_recorded() {
        let directory = temporary("refused");
        let daemon = directory.join("d.sock");
        let _created = fake_daemon(&daemon);
        let proxy =
            DockerProxy::start(&directory.join("p.sock"), &daemon, settings(&directory)).unwrap();
        let mut stream = UnixStream::connect(directory.join("p.sock")).unwrap();
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        let (head, body) = create(&mut stream, &mut reader, &json!({"Image": "refused-app"}));
        assert!(head.start.contains(" 409"), "{head:?}");
        assert_eq!(body, br#"{"message":"name in use"}"#);
        let (head, body) = create(&mut stream, &mut reader, &json!({"Image": "broken-app"}));
        assert!(head.start.contains(" 500"), "{head:?}");
        assert_eq!(body, b"boom");
        // A chunked answer reaches the client chunked, and is recorded.
        let (head, body) = create(&mut stream, &mut reader, &json!({"Image": "chunky-app"}));
        assert!(head.chunked(), "{head:?}");
        assert_eq!(
            serde_json::from_slice::<Value>(&body).unwrap()["Id"],
            "c0ffee"
        );
        drop(stream);
        proxy.finish();
        let state = fs::read_to_string(directory.join("state/containers.jsonl")).unwrap();
        assert_eq!(state.lines().count(), 1, "{state}");
        assert!(state.contains("chunky-app"), "{state}");
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn an_image_an_earlier_run_built_from_the_same_source_is_measured() {
        let directory = temporary("same");
        let daemon = directory.join("d.sock");
        let created = fake_daemon(&daemon);
        write_registry(
            &directory.join("registry.json"),
            &BTreeMap::from([("sha256:stale".to_owned(), "source-a".to_owned())]),
        );
        let proxy =
            DockerProxy::start(&directory.join("p.sock"), &daemon, settings(&directory)).unwrap();
        let mut stream = UnixStream::connect(directory.join("p.sock")).unwrap();
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        create(&mut stream, &mut reader, &json!({"Image": "stale-app"}));
        let sent = created.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(
            sent["Env"]
                .as_array()
                .is_some_and(|env| env.contains(&json!("SUPERCOV_RUN=run_1"))),
            "{sent}"
        );
        drop(stream);
        proxy.finish();
        assert!(
            journal(&directory.join("state/containers.jsonl"))
                .notes
                .is_empty()
        );
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn a_compose_service_built_earlier_in_the_run_is_measured_without_building_again() {
        let directory = temporary("built");
        let daemon = directory.join("d.sock");
        let created = fake_daemon(&daemon);
        let proxy =
            DockerProxy::start(&directory.join("p.sock"), &daemon, settings(&directory)).unwrap();
        proxy
            .shared
            .built
            .lock()
            .unwrap()
            .insert(("shop".to_owned(), "api".to_owned()));
        let mut stream = UnixStream::connect(directory.join("p.sock")).unwrap();
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        // Pulled long ago, but the service was built from the copy.
        create(
            &mut stream,
            &mut reader,
            &json!({
                "Image": "pulled-api",
                "Labels": {"com.docker.compose.project": "shop", "com.docker.compose.service": "api"},
            }),
        );
        let sent = created.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(sent.get("Env").is_some(), "{sent}");
        assert_eq!(
            read_registry(&directory.join("registry.json"))
                .get("sha256:pulled")
                .map(String::as_str),
            Some("source-a")
        );
        drop(stream);
        proxy.finish();
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn a_compose_project_compose_cannot_read_is_not_built() {
        let directory = temporary("unread");
        let shared = Shared {
            settings: settings(&directory),
            upstream: directory.join("d.sock"),
            socket: directory.join("p.sock"),
            started_ms: now_ms(),
            desktop: OnceLock::new(),
            created: Mutex::default(),
            built: Mutex::default(),
            docker: PathBuf::from("docker"),
        };
        // An empty name in the list is skipped; the file named is missing.
        let files = format!("{},", directory.join("missing.yml").display());
        assert_eq!(
            shared.build_compose_service("shop", "api", Some(files), None),
            None
        );
        assert!(shared.built.lock().unwrap().is_empty());
        // Compose that cannot be started, that says something other than
        // JSON, or that can be asked but not built with: none of it builds.
        let stand_in = |name: &str, script: &str| {
            let path = directory.join(name);
            fs::write(&path, script).unwrap();
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
            Shared {
                docker: path,
                settings: settings(&directory),
                upstream: directory.join("d.sock"),
                socket: directory.join("p.sock"),
                started_ms: now_ms(),
                desktop: OnceLock::new(),
                created: Mutex::default(),
                built: Mutex::default(),
            }
        };
        let absent = Shared {
            docker: directory.join("no-docker"),
            ..stand_in("unused", "#!/bin/sh\n")
        };
        let context = directory.join("copy/api").display().to_string();
        for shared in [
            absent,
            stand_in("garbled", "#!/bin/sh\necho not json\n"),
            stand_in(
                "unbuildable",
                &format!(
                    "#!/bin/sh\nrm \"$0\"\necho '{{\"services\":{{\"api\":{{\"build\":{{\"context\":\"{context}\"}}}}}}}}'\n"
                ),
            ),
        ] {
            assert_eq!(
                shared.build_compose_service("shop", "api", None, None),
                None
            );
            assert!(shared.built.lock().unwrap().is_empty());
        }
        // Empty binds and mounts have nothing to rewrite, and no settings
        // add only what marks the container as the run's.
        let mut config = json!({"HostConfig": {"Binds": [], "Mounts": []}});
        shared.rewrite_socket_mounts(&mut config);
        assert_eq!(config, json!({"HostConfig": {"Binds": [], "Mounts": []}}));
        let bare = ProxySettings {
            environment: Vec::new(),
            ..settings(&directory)
        };
        let mut config = json!({});
        add_settings(&mut config, &bare, &BTreeMap::new(), None);
        assert_eq!(
            config["Env"],
            json!([
                "SUPERCOV_CONTAINER=1",
                "PYTHONPYCACHEPREFIX=/tmp/supercov-pycache"
            ])
        );
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn a_reaper_socket_the_suite_sets_itself_is_kept() {
        let directory = temporary("reaper");
        let proxy = DockerProxy::start(
            &directory.join("p.sock"),
            &directory.join("d.sock"),
            settings(&directory),
        )
        .unwrap();
        let ambient = BTreeMap::from([(
            "TESTCONTAINERS_DOCKER_SOCKET_OVERRIDE".to_owned(),
            "/mine.sock".to_owned(),
        )]);
        let environment = proxy.environment(&ambient);
        assert!(environment.contains_key("DOCKER_HOST"));
        assert!(!environment.contains_key("TESTCONTAINERS_DOCKER_SOCKET_OVERRIDE"));
        assert!(
            proxy
                .environment(&BTreeMap::new())
                .contains_key("TESTCONTAINERS_DOCKER_SOCKET_OVERRIDE")
        );
        proxy.finish();
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn a_relay_answers_when_its_record_cannot_be_written_but_needs_a_socket_path() {
        let directory = temporary("unrecorded");
        let daemon = directory.join("d.sock");
        let _created = fake_daemon(&daemon);
        assert!(DockerProxy::start(Path::new("/"), &daemon, settings(&directory)).is_err());
        // The root directory: no parent to make, and no file to append to.
        let unwritable = ProxySettings {
            state: PathBuf::from("/"),
            exec_environment: Vec::new(),
            ..settings(&directory)
        };
        let proxy = DockerProxy::start(&directory.join("p.sock"), &daemon, unwritable).unwrap();
        let mut stream = UnixStream::connect(directory.join("p.sock")).unwrap();
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        let (head, _) = create(&mut stream, &mut reader, &json!({"Image": "app"}));
        assert!(head.start.contains(" 201"), "{head:?}");
        let body = json!({"Cmd": ["true"]}).to_string();
        let (head, _) = exchange(
            &mut stream,
            &mut reader,
            &format!(
                "POST /containers/tests/exec HTTP/1.1\r\nHost: docker\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            ),
        );
        assert!(head.start.contains(" 201"), "{head:?}");
        drop(stream);
        proxy.finish();
        assert!(journal(Path::new("/")).notes.is_empty());
        fs::remove_dir_all(directory).unwrap();
    }

    /// The relay's own directories that cannot be made refuse it, and a
    /// daemon gone after it started leaves a client with no answer.
    #[test]
    fn a_relay_whose_directories_cannot_be_made_or_whose_daemon_is_gone_says_so() {
        let directory = temporary("relay-steps");
        let daemon = directory.join("d.sock");
        let _created = fake_daemon(&daemon);
        assert!(
            crate::fault::during(
                "fs.create_dir_all#docker-proxy.socket-path.create-dir-all",
                || { socket_path(&directory.join("state")) }
            )
            .is_err()
        );
        // A run directory too deep for a socket address gets a private
        // directory under /tmp instead, which can fail to be made too.
        assert!(
            crate::fault::during(
                "fs.create_dir#docker-proxy.socket-path.create-private-dir",
                || { socket_path(&directory.join("state").join("d".repeat(120))) }
            )
            .is_err()
        );
        assert!(
            crate::fault::during(
                "fs.create_dir_all#docker-proxy.start.create-dir-all-2",
                || { DockerProxy::start(&directory.join("p.sock"), &daemon, settings(&directory)) }
            )
            .is_err()
        );
        let gone = directory.join("gone.sock");
        let proxy =
            DockerProxy::start(&directory.join("q.sock"), &gone, settings(&directory)).unwrap();
        let mut stream = UnixStream::connect(directory.join("q.sock")).unwrap();
        // The relay can find the daemon gone and close the connection before
        // the request is written: the write then fails with a broken pipe
        // (or a reset), as it should, and the answer is still nothing.
        if let Err(error) = stream.write_all(b"GET /_ping HTTP/1.1\r\nHost: docker\r\n\r\n") {
            assert!(
                matches!(
                    error.kind(),
                    std::io::ErrorKind::BrokenPipe | std::io::ErrorKind::ConnectionReset
                ),
                "{error}"
            );
        }
        let mut answer = Vec::new();
        let _ = stream.read_to_end(&mut answer);
        assert!(answer.is_empty(), "{}", String::from_utf8_lossy(&answer));
        proxy.finish();
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn a_registry_that_cannot_be_written_is_left_alone() {
        let directory = temporary("registry");
        let registry = BTreeMap::from([("sha256:a".to_owned(), "source-a".to_owned())]);
        // No parent at all, and a parent that is a file.
        write_registry(Path::new("/"), &registry);
        fs::write(directory.join("file"), b"").unwrap();
        let under_file = directory.join("file/registry.json");
        write_registry(&under_file, &registry);
        assert!(read_registry(&under_file).is_empty());
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn a_relay_socket_outside_a_private_directory_leaves_its_directory() {
        // Named like a private directory, but not under /tmp.
        let directory = PathBuf::from(format!("supercov-docker-{}-kept", std::process::id()));
        fs::create_dir(&directory).unwrap();
        let socket = directory.join("docker.sock");
        fs::write(&socket, b"").unwrap();
        remove_socket(&socket);
        let kept = directory.is_dir();
        let socket_gone = !socket.exists();
        fs::remove_dir_all(&directory).unwrap();
        assert!(kept && socket_gone);
        // A path with no parent removes nothing else.
        remove_socket(Path::new("/"));
        assert!(Path::new("/").is_dir());
    }

    /// The daemon Docker's own command would reach, read from where it keeps
    /// its contexts: the one its settings or a variable name, or the usual
    /// socket. Without the command, or without such a context, that socket
    /// only where there is one.
    #[test]
    fn the_context_of_dockers_own_command_says_where_its_daemon_is() {
        use std::os::unix::fs::PermissionsExt;
        let home = crate::test_directory::TestDirectory::adopt(std::env::temp_dir().join(format!(
            "supercov-docker-context-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        )));
        let bin = home.join("bin");
        fs::create_dir_all(&bin).unwrap();
        fs::write(bin.join("docker"), "").unwrap();
        let executable = std::fs::Permissions::from_mode(0o755);
        fs::set_permissions(bin.join("docker"), executable).unwrap();
        let config = home.join(".docker");
        let context = |name: &str, meta: &str| {
            let id = format!("{:x}", sha2::Sha256::digest(name));
            let directory = config.join("contexts/meta").join(id);
            fs::create_dir_all(&directory).unwrap();
            fs::write(directory.join("meta.json"), meta).unwrap();
        };
        let at = |host: &str| format!(r#"{{"Endpoints":{{"docker":{{"Host":"{host}"}}}}}}"#);
        context("desktop", &at("unix:///run/desktop.sock"));
        context("far", &at("tcp://10.0.0.1:2375"));
        context("empty", "{}");
        let text = |path: &Path| path.to_str().unwrap().to_owned();
        let of = |variables: &[(&str, String)]| {
            let set = [("PATH", text(&bin)), ("HOME", text(&home))];
            let all = set.iter().chain(variables);
            let all = all.map(|(name, value)| ((*name).to_owned(), value.clone()));
            upstream_socket(&all.collect())
        };
        let named = |name: &str| of(&[("DOCKER_CONTEXT", name.to_owned())]);
        let usual = PathBuf::from(USUAL_SOCKET);
        let where_there_is_one = usual.exists().then(|| usual.clone());
        // Nothing set, and what its settings may say.
        assert_eq!(of(&[]), Some(usual.clone()));
        for (settings, socket) in [
            ("{}", USUAL_SOCKET),
            (r#"{"currentContext":""}"#, USUAL_SOCKET),
            (r#"{"currentContext":"default"}"#, USUAL_SOCKET),
            (r#"{"currentContext":"desktop"}"#, "/run/desktop.sock"),
        ] {
            fs::write(config.join("config.json"), settings).unwrap();
            assert_eq!(of(&[]), Some(PathBuf::from(socket)), "{settings}");
        }
        // A variable goes before them.
        assert_eq!(named("default"), Some(usual));
        assert_eq!(named("far"), None);
        assert_eq!(named("empty"), None);
        assert_eq!(named("gone"), where_there_is_one);
        let elsewhere = ("DOCKER_CONFIG", text(&home.join("other")));
        assert_eq!(of(&[elsewhere]), Some(PathBuf::from(USUAL_SOCKET)));
        let without = ("PATH", text(&home));
        assert_eq!(of(&[without]), where_there_is_one);
    }

    /// A time written any other way is no time: never a panic, whatever is
    /// where a number belongs.
    #[test]
    fn a_time_written_wrong_is_no_time() {
        for text in [
            "2026-10-17",
            "x-10-17T21:05:37Z",
            "2026-10-17T",
            "2026-x-17T21:05:37Z",
            "2026-10T21:05:37Z",
            "2026T21:05:37Z",
            "2026-10-xT21:05:37Z",
            "2026--T21:05:37Z",
            "2026-10-17T21:05:37",
            "2026-10-17T21:05:37+x",
            "2026-10-17T21:05:37+05:x",
            "2026-10-17Tx:05:37Z",
            "2026-10-17T21Z",
            "2026-10-17T21:x:37Z",
            "2026-10-17T21:05Z",
            "2026-10-17T21:05:xZ",
            "2026-10-17T21:05:37.xZ",
            "2026-10-17T21:05:37.\u{e9}\u{e9}Z",
        ] {
            assert_eq!(parse_rfc3339_ms(text), None, "{text}");
        }
        assert!(parse_rfc3339_ms("2026-10-17T21:05:37+05Z").is_none());
        assert!(parse_rfc3339_ms("2026-10-17T21:05:37.5+05").is_some());
    }

    /// A stream that fails at its `n`th read or write, as a socket the other
    /// side closed does.
    struct Faulty<T> {
        inner: T,
        left: std::rc::Rc<std::cell::Cell<usize>>,
    }

    impl<T> Faulty<T> {
        fn count_call(&self) -> io::Result<()> {
            match self.left.get() {
                // Spent: from now on every call fails, and says it did by
                // leaving the count at its largest.
                0 | usize::MAX => {
                    self.left.set(usize::MAX);
                    Err(io::Error::other("closed"))
                }
                left => {
                    self.left.set(left - 1);
                    Ok(())
                }
            }
        }
    }

    impl<T: Read> Read for Faulty<T> {
        fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
            self.count_call()?;
            // A byte at a time, so each line takes many reads.
            let end = buffer.len().min(1);
            self.inner.read(&mut buffer[..end])
        }
    }

    impl<T: Write> Write for Faulty<T> {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.count_call()?;
            self.inner.write(bytes)
        }

        fn flush(&mut self) -> io::Result<()> {
            self.count_call()?;
            self.inner.flush()
        }
    }

    /// One connection's messages, relayed over streams that each fail at
    /// the `left`th call any of them makes; what the daemon was sent and the
    /// client answered, or the relay's error.
    fn relay_with(
        shared: &Shared,
        client: &[u8],
        daemon: &[u8],
        left: usize,
    ) -> (io::Result<bool>, Vec<u8>, Vec<u8>, bool) {
        let calls = std::rc::Rc::new(std::cell::Cell::new(left));
        let faulty = |inner| Faulty {
            inner,
            left: calls.clone(),
        };
        let mut client_reader = BufReader::new(faulty(client));
        let mut upstream_reader = BufReader::new(faulty(daemon));
        let mut client_writer = Faulty {
            inner: Vec::new(),
            left: calls.clone(),
        };
        let mut upstream_writer = Faulty {
            inner: Vec::new(),
            left: calls.clone(),
        };
        let relayed = relay_messages(
            &mut client_reader,
            &mut client_writer,
            &mut upstream_reader,
            &mut upstream_writer,
            shared,
        );
        let failed = calls.get() == usize::MAX;
        (relayed, upstream_writer.inner, client_writer.inner, failed)
    }

    /// Both ends of a connection in memory: what the other side sends, and
    /// what is sent to it.
    struct Duplex<'a> {
        input: &'a [u8],
        output: Vec<u8>,
    }

    impl Read for Duplex<'_> {
        fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
            self.input.read(buffer)
        }
    }

    impl Write for Duplex<'_> {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.output.write(bytes)
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    /// The relay's own request to the daemon, over a stream that fails at
    /// each call in turn: a failure is no answer, and with none the body of
    /// a sized or a close-delimited answer is the answer, a refusal none.
    #[test]
    fn a_request_of_the_relay_s_own_fails_to_no_answer() {
        for (answer, body) in [
            (
                &b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nOK"[..],
                Some(&b"OK"[..]),
            ),
            (b"HTTP/1.1 200 OK\r\n\r\nall of it", Some(b"all of it")),
            (b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n", None),
        ] {
            let mut nth = 0;
            loop {
                let left = std::rc::Rc::new(std::cell::Cell::new(nth));
                let stream = Faulty {
                    inner: Duplex {
                        input: answer,
                        output: Vec::new(),
                    },
                    left: left.clone(),
                };
                let answered = daemon_exchange(stream, "GET", "/images/x/json", Some(b"{}"));
                if left.get() != usize::MAX {
                    assert_eq!(answered.as_deref(), body);
                    break;
                }
                assert_eq!(answered, None, "{nth}");
                nth += 1;
            }
            assert!(nth > 3, "{nth}");
        }
        // A daemon that closes before it answers answers nothing.
        let silent = Duplex {
            input: b"",
            output: Vec::new(),
        };
        assert_eq!(daemon_exchange(silent, "GET", "/_ping", None), None);
    }

    /// Every kind of exchange on one connection -- a continue granted and
    /// one refused, a create the daemon answers chunked and one it answers
    /// sized, a create whose body is not JSON, and an answer the daemon's
    /// closing ends -- relayed once for each read or write with that one
    /// failing: each failure is the relay's error, never a panic.
    #[test]
    fn a_connection_whose_stream_fails_anywhere_ends_with_an_error() {
        let directory = temporary("relay-faults");
        let shared = Shared {
            settings: settings(&directory),
            upstream: directory.join("d.sock"),
            socket: directory.join("p.sock"),
            started_ms: now_ms(),
            desktop: OnceLock::new(),
            created: Mutex::default(),
            built: Mutex::default(),
            docker: PathBuf::from("docker"),
        };
        let create = br#"{"Image":"shop"}"#;
        let exec = br#"{"Cmd":["true"]}"#;
        let client = [
            &b"POST /build HTTP/1.1\r\nExpect: 100-continue\r\nContent-Length: 4\r\n\r\nbody"[..],
            b"POST /refuse HTTP/1.1\r\nExpect: 100-continue\r\nContent-Length: 4\r\n\r\n",
            format!(
                "POST /containers/create HTTP/1.1\r\nContent-Length: {}\r\n\r\n",
                create.len()
            )
            .as_bytes(),
            create,
            format!(
                "POST /v1.43/containers/create HTTP/1.1\r\nContent-Length: {}\r\n\r\n",
                create.len()
            )
            .as_bytes(),
            create,
            format!(
                "POST /containers/tests/exec HTTP/1.1\r\nContent-Length: {}\r\n\r\n",
                exec.len()
            )
            .as_bytes(),
            exec,
            b"POST /containers/create HTTP/1.1\r\nContent-Length: 1\r\n\r\nx",
            b"POST /containers/one/wait HTTP/1.1\r\nContent-Length: 0\r\n\r\n",
            b"GET /logs HTTP/1.1\r\n\r\n",
        ]
        .concat();
        let daemon = [
            &b"HTTP/1.1 100 Continue\r\n\r\nHTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nOK"[..],
            b"HTTP/1.1 417 Expectation Failed\r\nContent-Length: 4\r\n\r\nnope",
            b"HTTP/1.1 201 Created\r\nTransfer-Encoding: chunked\r\n\r\nC\r\n{\"Id\":\"one\"}\r\n0\r\n\r\n",
            b"HTTP/1.1 201 Created\r\nContent-Length: 12\r\n\r\n{\"Id\":\"two\"}",
            b"HTTP/1.1 201 Created\r\nContent-Length: 11\r\n\r\n{\"Id\":\"e1\"}",
            b"HTTP/1.1 400 Bad Request\r\nContent-Length: 2\r\n\r\nno",
            b"HTTP/1.1 200 OK\r\nContent-Length: 16\r\n\r\n{\"StatusCode\":0}",
            b"HTTP/1.1 200 OK\r\n\r\nall of it",
        ]
        .concat();
        let mut nth = 0;
        loop {
            let (relayed, _, answered, failed) = relay_with(&shared, &client, &daemon, nth);
            if !failed {
                assert!(!relayed.unwrap());
                let answered = String::from_utf8(answered).unwrap();
                assert!(answered.ends_with("all of it"), "{answered}");
                assert!(
                    answered.contains("c\r\n{\"Id\":\"one\"}\r\n0\r\n\r\n"),
                    "{answered}"
                );
                assert!(answered.contains("{\"StatusCode\":0}"), "{answered}");
                break;
            }
            assert!(relayed.is_err(), "{nth}");
            nth += 1;
        }
        assert!(nth > 100, "{nth}");
        // A daemon gone before it answers ends the connection quietly, as
        // does a client that asked to hand it over to a stream.
        for client in [
            &b"GET /_ping HTTP/1.1\r\n\r\n"[..],
            b"POST /build HTTP/1.1\r\nExpect: 100-continue\r\nContent-Length: 4\r\n\r\n",
        ] {
            assert!(!relay_with(&shared, client, b"", usize::MAX - 1).0.unwrap());
        }
        let (handed, _, _, _) = relay_with(
            &shared,
            b"POST /attach HTTP/1.1\r\nConnection: Upgrade\r\nUpgrade: tcp\r\n\r\n",
            b"HTTP/1.1 101 UPGRADED\r\nConnection: Upgrade\r\nUpgrade: tcp\r\n\r\n",
            usize::MAX - 1,
        );
        assert!(handed.unwrap());
        fs::remove_dir_all(directory).unwrap();
    }

    /// Relaying a message whose stream fails at each read in turn, and then
    /// at each write: every failure is an error, and with none the message
    /// crosses whole.
    /// What the client sent ahead of a handed-over stream that the daemon,
    /// gone already, cannot take ends the stream with that error.
    #[test]
    fn a_handed_over_stream_whose_daemon_has_gone_ends_with_an_error() {
        let (client, mut sent) = UnixStream::pair().unwrap();
        sent.write_all(b"raw bytes").unwrap();
        let mut client_reader = BufReader::new(client.try_clone().unwrap());
        assert!(!client_reader.fill_buf().unwrap().is_empty());
        let (upstream, daemon) = UnixStream::pair().unwrap();
        drop(daemon);
        let upstream_reader = BufReader::new(upstream.try_clone().unwrap());
        assert!(splice(client_reader, client, upstream_reader, upstream).is_err());
    }

    #[test]
    fn a_stream_that_fails_anywhere_fails_the_relay_and_never_panics() {
        let chunked = head("HTTP/1.1 200 OK", &[("Transfer-Encoding", "chunked")]);
        let sized = head("HTTP/1.1 200 OK", &[("Content-Length", "5")]);
        let messages: [(&Head, &[u8]); 2] = [
            (
                &chunked,
                b"3\r\nabc\r\n2;x=1\r\nde\r\n0\r\nTrailer: t\r\n\r\n",
            ),
            (&sized, b"hello"),
        ];
        for (head, body) in messages {
            for failing_reads in [true, false] {
                let mut nth = 0;
                loop {
                    let left = std::rc::Rc::new(std::cell::Cell::new(nth));
                    let unlimited = std::rc::Rc::new(std::cell::Cell::new(usize::MAX - 1));
                    let (reads, writes) = if failing_reads {
                        (left.clone(), unlimited)
                    } else {
                        (unlimited, left.clone())
                    };
                    let mut reader = io::BufReader::with_capacity(
                        1,
                        Faulty {
                            inner: body,
                            left: reads,
                        },
                    );
                    let mut out = Faulty {
                        inner: Vec::new(),
                        left: writes,
                    };
                    let relayed = relay_body(head, &mut reader, &mut out);
                    if left.get() != usize::MAX {
                        relayed.unwrap();
                        assert_eq!(out.inner, body);
                        break;
                    }
                    assert!(relayed.is_err(), "{nth} {failing_reads}");
                    nth += 1;
                }
                assert!(nth > 2, "{nth}");
            }
            // Read whole, failing at each read in turn.
            let mut nth = 0;
            loop {
                let left = std::rc::Rc::new(std::cell::Cell::new(nth));
                let mut reader = io::BufReader::with_capacity(
                    1,
                    Faulty {
                        inner: body,
                        left: left.clone(),
                    },
                );
                let read = read_body(head, &mut reader);
                if left.get() != usize::MAX {
                    read.unwrap();
                    break;
                }
                assert!(read.is_err());
                nth += 1;
            }
        }
        // A head cut by a failing read, at each read.
        let text: &[u8] = b"\r\nGET / HTTP/1.1\r\nHost: docker\r\n\r\n";
        let mut nth = 0;
        loop {
            let left = std::rc::Rc::new(std::cell::Cell::new(nth));
            let mut reader = io::BufReader::with_capacity(
                1,
                Faulty {
                    inner: text,
                    left: left.clone(),
                },
            );
            let read = read_head(&mut reader);
            if left.get() != usize::MAX {
                assert!(read.unwrap().is_some());
                break;
            }
            assert!(read.is_err());
            nth += 1;
        }
        assert!(nth > 10, "{nth}");
    }
}
