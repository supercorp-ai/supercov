//! Processes that stay up and run the tests of one compiled program, and the
//! jobs that wait for a place in one.
//!
//! Each process starts with a few jobs at once. While they leave the processor
//! idle, because their tests wait, it is given more. A process that ends, or
//! that no longer answers, is replaced, and its jobs are tried again: whose
//! fault it was shows when each runs by itself.

use std::collections::{BTreeMap, VecDeque};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde_json::{Value, json};

use crate::fault_process::Launch;
use crate::threads::Thread;

/// Why no answer will come.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Ended {
    /// The pass was told to stop.
    Stopped,
    /// The program does not start.
    Broken(String),
}

/// How a test came out: its number in its file, its name, whether it passed,
/// how long it took in microseconds, whether it waited for anything outside its
/// isolate, and whether it saw what the garbage collector did.
pub(crate) type Row = (i64, String, bool, u64, bool, bool);

/// How a job came out.
#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
#[serde(default)]
pub(crate) struct Outcome {
    /// `passed`, `failed`, `loop`, `stuck`, `late` or `crash`.
    pub outcome: String,
    /// Whether the mutant's code ran.
    pub reached: bool,
    /// How often loops turned, and how often code of the tests ran.
    pub loops: u64,
    pub turns: u64,
    pub micros: u64,
    /// The longest silence with no timer due, in questions.
    pub quiet: u64,
    pub failed: Option<String>,
    pub message: Option<String>,
    pub ran: Vec<Row>,
}

impl Outcome {
    pub fn passed(&self) -> bool {
        self.outcome == "passed"
    }

    fn of(outcome: &str, message: String) -> Self {
        Self {
            outcome: outcome.into(),
            message: Some(message),
            ..Self::default()
        }
    }
}

/// What runs jobs and says how each came out.
pub(crate) trait Jobs: Send + Sync {
    fn run(&self, data: Value) -> Result<Outcome, Ended>;
    /// From now on only a few more jobs run at once than there are cores.
    fn calm(&self);
    /// How many processes were started.
    fn started(&self) -> usize;
}

/// How many processes there are, and what each may do at once.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Size {
    pub processes: usize,
    /// How many jobs a process starts with, and how many it may be given.
    pub width: usize,
    pub most: usize,
    /// How many cores one process can keep busy, and how many there are.
    pub each: f64,
    pub cores: usize,
}

impl Size {
    /// One process for one job after another.
    pub const ONE: Self = Self {
        processes: 1,
        width: 1,
        most: 1,
        each: 1.0,
        cores: 1,
    };

    /// How many jobs to allow after sampling the processor load. A busy
    /// process sheds work before another sample can give it more.
    fn next_limit(self, limit: usize, load: f64, free: f64, waits: bool, full: bool) -> usize {
        if limit > self.most {
            self.most
        } else if load > self.each * 0.95 {
            self.width.max(limit * 3 / 4)
        } else if waits && free.min(self.each * 0.75 - load) > 0.0 && full {
            let more = free.min(self.each - load) as usize;
            self.most.min(limit + more.max(1))
        } else {
            limit
        }
    }
}

type Answer = Result<Outcome, Ended>;

struct Job {
    id: u64,
    data: Value,
    wall: Duration,
    answer: Sender<Answer>,
    /// When a process was given it.
    given: Instant,
    /// How many processes ended with it.
    crashes: usize,
    /// Whether it did not end in time, also by its process's own clock.
    late: bool,
}

impl Job {
    /// Whether the end of its process, which was stopped or crashed, is its
    /// doing. Which of the jobs there did it is not known, only which were
    /// late: another may have held them all up. The code as it is runs next to
    /// many mutants that may do it, so it takes more to blame that.
    fn blamed(&mut self, alone: bool, stopped: bool) -> bool {
        if stopped && !self.late {
            return false;
        }
        self.crashes += 1;
        let mutant = self.data["mutant"] != 0;
        alone || self.crashes > if mutant { 1 } else { 5 } || mutant && self.late
    }
}

struct Runner {
    child: Child,
    _registered: crate::child_signal_guard::RegisteredChild,
    /// Where it is written to, once it has connected.
    socket: Option<Box<dyn Write + Send>>,
    flying: Vec<Job>,
    limit: usize,
    /// Its processor time so far, in milliseconds, and how many cores it kept
    /// busy lately.
    used: u64,
    load: f64,
    /// It takes one job, and ends.
    single: bool,
    /// It is given no more: it no longer answered, or did its one job.
    stopped: bool,
}

struct State {
    runners: BTreeMap<usize, Runner>,
    waiting: VecDeque<Job>,
    started: usize,
    ids: u64,
    failures: usize,
    calm: bool,
    ended: Option<Ended>,
}

/// Where processes connect to.
enum Listener {
    /// A socket's file, not a port: code under test may connect to any port
    /// that was free a moment ago.
    #[cfg(unix)]
    File(std::os::unix::net::UnixListener, PathBuf),
    /// Dart has no such sockets on Windows.
    #[cfg_attr(unix, allow(dead_code))]
    Port(std::net::TcpListener),
}

type Ends = (Box<dyn Read + Send>, Box<dyn Write + Send>);

/// Makes what processes connect to, in a folder of its own.
type Bind = fn(&Path) -> std::io::Result<Listener>;

/// How long a process may take to read what it is told.
const TOLD: Option<Duration> = Some(Duration::from_secs(5));

impl Listener {
    #[cfg(unix)]
    const HERE: Bind = Self::file;
    #[cfg(not(unix))]
    const HERE: Bind = Self::port;

    #[cfg(unix)]
    fn file(folder: &Path) -> std::io::Result<Self> {
        let file = folder.join("runner");
        let listener = std::os::unix::net::UnixListener::bind(&file)?;
        let made = listener.set_nonblocking(true);
        made.map(|()| Self::File(listener, file))
    }

    #[cfg_attr(unix, allow(dead_code))]
    fn port(_folder: &Path) -> std::io::Result<Self> {
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0));
        listener.and_then(|listener| {
            let made = listener.set_nonblocking(true);
            made.map(|()| Self::Port(listener))
        })
    }

    fn address(&self) -> std::io::Result<(PathBuf, u16)> {
        match self {
            #[cfg(unix)]
            Self::File(_, file) => Ok((file.clone(), 0)),
            Self::Port(listener) => {
                let address = listener.local_addr();
                address.map(|address| ("127.0.0.1".into(), address.port()))
            }
        }
    }

    /// The next process that asked for a connection, if one has.
    fn accept(&self) -> std::io::Result<Ends> {
        match self {
            #[cfg(unix)]
            Self::File(listener, _) => {
                let (stream, _) = listener.accept()?;
                let ready = stream.set_nonblocking(false);
                let ready = ready.and_then(|()| stream.set_write_timeout(TOLD));
                let read = ready.and_then(|()| stream.try_clone());
                read.map(|read| (Box::new(read) as _, Box::new(stream) as _))
            }
            Self::Port(listener) => {
                let (stream, _) = listener.accept()?;
                let ready = stream.set_nonblocking(false);
                let ready = ready.and_then(|()| stream.set_nodelay(true));
                let ready = ready.and_then(|()| stream.set_write_timeout(TOLD));
                let read = ready.and_then(|()| stream.try_clone());
                read.map(|read| (Box::new(read) as _, Box::new(stream) as _))
            }
        }
    }
}

/// How to start a process of the program, before it is told where to connect.
pub(crate) type Start = Box<dyn Fn() -> Result<Command, String> + Send + Sync>;

struct Shared {
    state: Mutex<State>,
    size: Size,
    start: Start,
    address: (PathBuf, u16),
    /// What a process shows to be one of these: any other on the machine can
    /// connect to a port.
    secret: String,
    /// There once the pass was told to stop.
    stop: PathBuf,
    log: PathBuf,
}

/// The processes of a program. They end when this is dropped.
pub(crate) struct Runners {
    shared: Arc<Shared>,
    clock: Option<Thread<()>>,
    _folder: tempfile::TempDir,
}

/// How often the processes are looked at, and every how many looks each is told
/// that time passes, and its load is read.
const LOOK: Duration = Duration::from_millis(5);
const TICK: usize = 5;
const MEASURE: usize = 20;

/// How much longer than its own limit a job may take: its process stops it by
/// itself, unless the job keeps its only thread busy.
const LATE: Duration = Duration::from_secs(3);

impl Runners {
    /// Starts the processes. What they print goes to `log`.
    pub fn start(size: Size, start: Start, stop: &Path, log: &Path) -> Result<Self, String> {
        Self::start_at(Listener::HERE, size, start, stop, log)
    }

    fn start_at(
        bind: Bind,
        size: Size,
        start: Start,
        stop: &Path,
        log: &Path,
    ) -> Result<Self, String> {
        let folder = tempfile::Builder::new().prefix("supercov").tempdir();
        let made = folder.and_then(|folder| {
            let listener = bind(folder.path())?;
            let address = listener.address();
            address.map(|address| (folder, listener, address))
        });
        let (folder, listener, address) =
            made.map_err(|error| format!("the connection to the tests: {error}"))?;
        let mut secret = [0u8; 16];
        getrandom::fill(&mut secret).expect("the system has random numbers");
        let shared = Arc::new(Shared {
            state: Mutex::new(State {
                runners: BTreeMap::new(),
                waiting: VecDeque::new(),
                started: 0,
                ids: 0,
                failures: 0,
                calm: false,
                ended: None,
            }),
            size,
            start,
            address,
            secret: secret.iter().map(|byte| format!("{byte:02x}")).collect(),
            stop: stop.to_path_buf(),
            log: log.to_path_buf(),
        });
        (0..size.processes).for_each(|_| shared.open(&mut shared.state()));
        let clock = {
            let shared = Arc::clone(&shared);
            crate::threads::spawn(move || shared.watch(&listener))
        };
        Ok(Self {
            shared,
            clock: Some(clock),
            _folder: folder,
        })
    }

    fn ask(&self, mut data: Value) -> Receiver<Answer> {
        let (answer, answered) = channel();
        let mut state = self.shared.state();
        if let Some(ended) = &state.ended {
            let _ = answer.send(Err(ended.clone()));
            return answered;
        }
        state.ids += 1;
        data["id"] = state.ids.into();
        let wall = data["wall"].as_u64().unwrap_or_default();
        let job = Job {
            id: state.ids,
            data,
            wall: Duration::from_millis(wall),
            answer,
            given: Instant::now(),
            crashes: 0,
            late: false,
        };
        state.waiting.push_back(job);
        self.shared.next(&mut state);
        answered
    }
}

impl Jobs for Runners {
    fn run(&self, data: Value) -> Answer {
        self.ask(data).recv().unwrap_or(Err(Ended::Stopped))
    }

    fn calm(&self) {
        self.shared.state().calm = true;
    }

    fn started(&self) -> usize {
        self.shared.state().started
    }
}

impl Drop for Runners {
    fn drop(&mut self) {
        self.shared.end(&mut self.shared.state(), Ended::Stopped);
        self.clock.take().map(Thread::join);
    }
}

impl Shared {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().expect("the state of the runners")
    }

    /// Ends every process and answers every job.
    fn end(&self, state: &mut State, why: Ended) {
        for (_, mut runner) in std::mem::take(&mut state.runners) {
            stop(&mut runner.child);
            let _ = runner.child.wait();
            for job in runner.flying {
                let _ = job.answer.send(Err(why.clone()));
            }
        }
        for job in std::mem::take(&mut state.waiting) {
            let _ = job.answer.send(Err(why.clone()));
        }
        state.ended.get_or_insert(why);
    }

    fn open(&self, state: &mut State) {
        let number = state.started;
        state.started += 1;
        let started = (self.start)().and_then(|mut command| {
            let mut options = std::fs::OpenOptions::new();
            options.create(true).append(true);
            // fault-site: dart-runners.open.log
            let log = crate::fault_fs::open_with(&options, &self.log);
            let log = log.map_err(|error| format!("{}: {error}", self.log.display()))?;
            command
                .env("SUPERCOV_SOCKET", &self.address.0)
                .env("SUPERCOV_PORT", self.address.1.to_string())
                .env("SUPERCOV_RUNNER", format!("{number}-{}", self.secret))
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(log);
            group(&mut command);
            // fault-site: dart-runners.open
            let child = command.launch();
            child.map_err(|error| format!("{}: {error}", command.get_program().display()))
        });
        match started {
            Ok(child) => {
                let runner = Runner {
                    _registered: crate::child_signal_guard::register_group(&child),
                    child,
                    socket: None,
                    flying: Vec::new(),
                    limit: self.size.width,
                    used: 0,
                    load: 0.0,
                    single: false,
                    stopped: false,
                };
                state.runners.insert(number, runner);
            }
            Err(error) => self.end(state, Ended::Broken(error)),
        }
    }

    /// Gives jobs to processes that have a place for them.
    fn next(&self, state: &mut State) {
        while !state.waiting.is_empty() {
            let free = state.runners.values_mut().filter(|runner| {
                runner.socket.is_some() && !runner.stopped && runner.flying.len() < runner.limit
            });
            let Some(runner) = free.min_by_key(|runner| runner.flying.len()) else {
                return;
            };
            let mut job = state.waiting.pop_front().expect("one waits");
            job.given = Instant::now();
            let line = format!("{}\n", job.data);
            let socket = runner.socket.as_mut().expect("it has connected");
            // One that ended is seen to have ended.
            let _ = socket.write_all(line.as_bytes());
            runner.flying.push(job);
        }
    }

    /// Looks after the processes until there are none to look after.
    fn watch(self: &Arc<Self>, listener: &Listener) {
        let mut readers = Vec::new();
        let mut measured = Instant::now();
        let mut look = 0;
        loop {
            look += 1;
            std::thread::sleep(LOOK);
            while let Ok((read, written)) = listener.accept() {
                let shared = Arc::clone(self);
                let mut written = Some(written);
                readers.push(crate::threads::spawn(move || {
                    shared.listen(read, &mut written);
                }));
            }
            let stopped = look % MEASURE == 0 && self.stop.exists();
            let mut state = self.state();
            if stopped {
                self.end(&mut state, Ended::Stopped);
            }
            if state.ended.is_some() {
                drop(state);
                for reader in readers {
                    let _ = reader.join();
                }
                return;
            }
            self.replace(&mut state);
            let tick = look % TICK == 0;
            state.runners.values_mut().for_each(|runner| {
                let flying = runner.flying.iter_mut();
                let late = flying
                    .filter(|job| job.given.elapsed() > job.wall + LATE)
                    .map(|job| job.late = true)
                    .count();
                if late > 0 {
                    runner.stopped = true;
                    stop(&mut runner.child);
                } else if let Some(socket) = runner.socket.as_mut()
                    && tick
                    && !runner.flying.is_empty()
                {
                    // A process cannot trust its own timers.
                    let _ = socket.write_all(b"\n");
                }
            });
            if look % MEASURE == 0 && self.size.most > self.size.width {
                self.measure(&mut state, measured.elapsed());
                measured = Instant::now();
            }
            self.next(&mut state);
        }
    }

    /// Takes away the processes that have ended, and starts others.
    fn replace(&self, state: &mut State) {
        let ended = state.runners.iter_mut().filter_map(|(number, runner)| {
            let status = runner.child.try_wait().ok().flatten();
            status.map(|status| (*number, status))
        });
        for (number, status) in ended.collect::<Vec<_>>() {
            let runner = state.runners.remove(&number).expect("it was just seen");
            if runner.socket.is_none() {
                state.failures += 1;
                if state.failures > 2 {
                    let said = crate::dart_project::text_of(&self.log);
                    let said = said.lines().take(20).collect::<Vec<_>>().join("\n");
                    let why = format!("the tests' program does not start ({status}): {said}");
                    return self.end(state, Ended::Broken(why));
                }
            }
            let alone = runner.flying.len() == 1;
            for mut job in runner.flying {
                if job.blamed(alone, runner.stopped) {
                    let outcome = if job.late { "late" } else { "crash" };
                    let outcome = Outcome::of(outcome, format!("the process ended: {status}"));
                    let _ = job.answer.send(Ok(outcome));
                } else {
                    job.late = false;
                    state.waiting.push_front(job);
                }
            }
            self.open(state);
        }
    }

    /// Lets processes that are not busy take more jobs.
    fn measure(&self, state: &mut State, since: Duration) {
        use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};
        let runners = state.runners.values();
        let pids = runners.map(|runner| Pid::from_u32(runner.child.id()));
        let pids = pids.collect::<Vec<_>>();
        let mut system = System::new();
        let kind = ProcessRefreshKind::nothing().with_cpu();
        system.refresh_processes_specifics(ProcessesToUpdate::Some(&pids), false, kind);
        let runners = state.runners.values_mut().zip(pids);
        let loads = runners.map(|(runner, pid)| {
            // One that has just ended is as busy as it was.
            let used = system
                .process(pid)
                .map(sysinfo::Process::accumulated_cpu_time);
            let more = used.map(|used| used.saturating_sub(runner.used));
            let load = more.map(|more| more as f64 / since.as_millis().max(1) as f64);
            runner.load = load.unwrap_or(runner.load);
            runner.used = used.unwrap_or(runner.used);
            runner.load
        });
        let all = loads.sum::<f64>();
        let mut size = self.size;
        let free = size.cores as f64 * 0.85 - all;
        if state.calm {
            size.most = size.width.max(4 * size.cores / size.processes);
        }
        let waits = !state.waiting.is_empty();
        state.runners.values_mut().for_each(|runner| {
            let full = runner.flying.len() >= runner.limit && !runner.single;
            runner.limit = size.next_limit(runner.limit, runner.load, free, waits, full);
        });
    }

    /// Takes the answers of one process.
    fn listen(&self, read: Box<dyn Read + Send>, written: &mut Option<Box<dyn Write + Send>>) {
        let mut number = None;
        for line in BufReader::new(read).lines() {
            let Ok(Ok(message)) = line.map(|line| serde_json::from_str::<Value>(&line)) else {
                return;
            };
            let mut state = self.state();
            let Some(known) = number else {
                let said = message["hello"].as_str().unwrap_or_default();
                let said = said.strip_suffix(self.secret.as_str());
                let said = said.and_then(|said| said.strip_suffix('-'));
                let said = said.and_then(|said| said.parse::<usize>().ok());
                let Some(runner) = said.and_then(|number| state.runners.get_mut(&number)) else {
                    return;
                };
                if message["single"] == json!(true) {
                    (runner.limit, runner.single) = (1, true);
                }
                runner.socket = written.take();
                number = said;
                self.next(&mut state);
                continue;
            };
            // What it did not answer for in time is asked of another.
            let job = state.runners.get_mut(&known).and_then(|runner| {
                let mut flying = runner.flying.iter();
                let place = flying.position(|job| message["id"] == job.id)?;
                runner.stopped |= runner.single;
                Some(runner.flying.remove(place))
            });
            if let Some(job) = job {
                let outcome = serde_json::from_value(message).unwrap_or_default();
                let _ = job.answer.send(Ok(outcome));
                self.next(&mut state);
            }
        }
    }
}

/// Puts a process in a group of its own, so that what its tests start can be
/// stopped with it.
#[cfg(unix)]
fn group(command: &mut Command) {
    use std::os::unix::process::CommandExt;
    command.process_group(0);
}

#[cfg(not(unix))]
fn group(_command: &mut Command) {}

#[cfg(unix)]
fn stop(child: &mut Child) {
    // SAFETY: kill(2) with a negative pid signals a process group; the group is
    // the child's own, made for it at spawn.
    unsafe {
        libc::kill(-(child.id() as i32), libc::SIGKILL);
    }
}

#[cfg(not(unix))]
fn stop(child: &mut Child) {
    let _ = child.kill();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_job_is_blamed_for_the_end_of_its_process_only_where_it_may_have_done_it() {
        let job = |mutant: usize, late| Job {
            id: 0,
            data: serde_json::json!({ "mutant": mutant }),
            wall: Duration::ZERO,
            answer: std::sync::mpsc::channel().0,
            given: Instant::now(),
            crashes: 0,
            late,
        };
        // Its process was stopped for another that was late.
        let mut beside = job(1, false);
        assert!((0..9).all(|_| !beside.blamed(false, true)));
        assert!(job(1, true).blamed(false, true));
        // Nobody knows which one crashed it: the second time tells.
        let mut one = job(1, false);
        assert_eq!([(); 2].map(|()| one.blamed(false, false)), [false, true]);
        assert!(job(1, false).blamed(true, false));
        // The code as it is.
        let mut plain = job(0, true);
        let said = [(); 6].map(|()| plain.blamed(false, true));
        assert_eq!(said, [false, false, false, false, false, true]);
        assert!(job(0, true).blamed(true, true));
    }

    /// A process that does what its jobs say, or, before that, what its own
    /// command does. A job says how it comes out, and after how long.
    const RUNNER: &str = r##"
import json, os, socket, sys, threading, time
does = sys.argv[1]
if does == "end":
    sys.stderr.write("no such program")
    sys.exit(3)
if does == "wait":
    time.sleep(60)
port = int(os.environ["SUPERCOV_PORT"])
there = os.environ["SUPERCOV_SOCKET"]
def connect():
    if port:
        return socket.create_connection((there, port))
    made = socket.socket(socket.AF_UNIX)
    made.connect(there)
    return made
me = os.environ["SUPERCOV_RUNNER"]
number, secret = me.split("-")
if does == "strangers":
    connect().close()
    for hello in ["no json", '{"hello": "0-wrong"}', '{"hello": "' + secret + '"}',
                  '{"hello": "x-' + secret + '"}', '{"hello": "99-' + secret + '"}']:
        other = connect()
        other.sendall((hello + "\n").encode())
        other.recv(1)
it = connect()
lock = threading.Lock()
def say(what):
    with lock:
        it.sendall((json.dumps(what) + "\n").encode())
say({"hello": me, "single": does == "single"})
def do(job):
    what = job["does"]
    if what == "crash" or what == "crash once" and number == "0":
        os._exit(7)
    if what == "hang":
        return
    if what == "nonsense":
        say({"id": 999, "outcome": "failed"})
        say({"id": job["id"], "outcome": 7})
        return
    if what == "spin":
        end = time.time() + job["seconds"]
        while time.time() < end:
            pass
    else:
        time.sleep(job.get("seconds", 0))
    say({"id": job["id"], "outcome": "passed", "message": number})
for line in it.makefile():
    if line.strip():
        threading.Thread(target=do, args=(json.loads(line),), daemon=True).start()
"##;

    struct Place(tempfile::TempDir);

    impl Place {
        fn new() -> Self {
            Self(tempfile::tempdir().unwrap())
        }

        fn stop(&self) -> PathBuf {
            self.0.path().join("stop")
        }

        fn started(&self, bind: Bind, size: Size, does: &'static str) -> Runners {
            let start = move || {
                let mut command = Command::new("python3");
                command.args(["-c", RUNNER, does]);
                Ok(command)
            };
            let log = self.0.path().join("log");
            Runners::start_at(bind, size, Box::new(start), &self.stop(), &log).unwrap()
        }

        fn one(&self, does: &'static str) -> Runners {
            self.started(Listener::HERE, Size::ONE, does)
        }
    }

    /// A job that `does` something with `mutant`, and may take two minutes.
    fn job(mutant: usize, does: &str) -> Value {
        json!({ "mutant": mutant, "does": does, "wall": 120_000 })
    }

    fn after(seconds: f64, mut job: Value) -> Value {
        job["seconds"] = seconds.into();
        job
    }

    fn said(answer: Answer) -> (String, String) {
        let answer = answer.unwrap();
        (answer.outcome, answer.message.unwrap_or_default())
    }

    fn passed_in(process: usize) -> (String, String) {
        ("passed".into(), process.to_string())
    }

    /// What connects and is none of the processes is not listened to, and
    /// what says nothing a job came to is passed over. A port does as well as
    /// a socket's file: it is what there is on Windows.
    #[test]
    fn a_process_answers_the_jobs_it_is_given() {
        let place = Place::new();
        let mut binds: Vec<Bind> = vec![Listener::port];
        if cfg!(unix) {
            binds.push(Listener::HERE);
        }
        for bind in binds {
            let runners = place.started(bind, Size::ONE, "strangers");
            assert_eq!(said(runners.run(job(1, "pass"))), passed_in(0));
            let odd = runners.run(job(1, "nonsense")).unwrap();
            assert_eq!(odd, Outcome::default());
            assert_eq!(said(runners.run(job(0, "pass"))), passed_in(0));
            assert_eq!(runners.started(), 1);
        }
    }

    /// One that takes a job and ends is replaced for the next.
    #[test]
    fn a_process_for_one_job_is_given_no_other() {
        let size = Size {
            most: 4,
            ..Size::ONE
        };
        let place = Place::new();
        let runners = place.started(Listener::HERE, size, "single");
        let long = after(0.4, job(1, "pass"));
        assert_eq!(said(runners.run(long)), passed_in(0));
        let next = runners.ask(job(1, "pass"));
        assert!(next.recv_timeout(Duration::from_millis(300)).is_err());
        drop(runners);
        assert_eq!(next.recv().unwrap(), Err(Ended::Stopped));
    }

    /// A job whose process ended with it alone did it. One that was there
    /// beside another is tried again.
    #[test]
    fn a_job_that_ends_its_process_is_a_crash() {
        let place = Place::new();
        let runners = place.one("run");
        let (outcome, message) = said(runners.run(job(1, "crash")));
        assert_eq!(outcome, "crash");
        assert!(message.starts_with("the process ended: "), "{message}");
        assert_eq!(said(runners.run(job(1, "pass"))), passed_in(1));
        drop(runners);
        let two = Size {
            width: 2,
            most: 2,
            ..Size::ONE
        };
        let runners = place.started(Listener::HERE, two, "run");
        let beside = runners.ask(after(1.0, job(1, "pass")));
        assert_eq!(said(runners.run(job(2, "crash once"))), passed_in(1));
        assert_eq!(said(beside.recv().unwrap()), passed_in(1));
    }

    /// A job that does not end in its time, and whose process does not say so
    /// either, takes its process with it, and not the job beside it.
    #[test]
    fn a_process_that_no_longer_answers_is_replaced() {
        let two = Size {
            width: 2,
            most: 2,
            ..Size::ONE
        };
        let place = Place::new();
        let runners = place.started(Listener::HERE, two, "run");
        let beside = runners.ask(after(30.0, job(1, "pass once")));
        let mut late = job(2, "hang");
        late["wall"] = 1.into();
        assert_eq!(said(runners.run(late)).0, "late");
        assert!(beside.try_recv().is_err());
        assert_eq!(runners.started(), 2);
        drop(runners);
        assert_eq!(beside.recv().unwrap(), Err(Ended::Stopped));
    }

    #[test]
    fn growth_needs_work_waiting_and_room_on_both_the_process_and_the_machine() {
        let size = Size {
            most: 8,
            ..Size::ONE
        };
        // A live process can go from idle to busy between samples
        // without ever being measured in the middle.
        assert_eq!(size.next_limit(4, 0.74, 1.0, true, true), 5);
        assert_eq!(size.next_limit(4, 0.75, 1.0, true, true), 4);
        assert_eq!(size.next_limit(4, 0.96, 1.0, true, true), 3);
        assert_eq!(size.next_limit(4, 0.0, 0.0, true, true), 4);
        assert_eq!(size.next_limit(4, 0.0, 1.0, false, true), 4);
        assert_eq!(size.next_limit(4, 0.0, 1.0, true, false), 4);
        assert_eq!(size.next_limit(9, 0.0, 1.0, true, true), 8);
    }

    /// Jobs that leave the processor idle make room for more, and those that
    /// keep it busy for fewer. At the end only a few more run than there are
    /// cores.
    #[test]
    fn a_process_that_waits_is_given_more_jobs() {
        let size = Size {
            most: 64,
            cores: 2,
            each: 2.0,
            ..Size::ONE
        };
        let place = Place::new();
        let runners = place.started(Listener::HERE, size, "run");
        let mut asked = Vec::new();
        reach(&runners, &mut asked, |limit| limit > 9);
        runners.calm();
        reach(&runners, &mut asked, |limit| limit <= 8);
        for one in asked {
            assert_eq!(said(one.recv().unwrap()), passed_in(0));
        }
        let size = Size {
            cores: 1,
            each: 0.1,
            ..size
        };
        let place = Place::new();
        let runners = place.started(Listener::HERE, size, "run");
        let mut asked = Vec::new();
        reach(&runners, &mut asked, |limit| limit >= 3);
        asked.push(runners.ask(after(3.0, job(1, "spin"))));
        reach(&runners, &mut asked, |limit| limit == 1);
        for one in asked {
            assert_eq!(said(one.recv().unwrap()).0, "passed");
        }
    }

    /// Asks for jobs, so that some always wait, until the only process may run
    /// as many as it is to.
    fn reach(runners: &Runners, asked: &mut Vec<Receiver<Answer>>, enough: fn(usize) -> bool) {
        let begun = Instant::now();
        loop {
            let (limit, waiting) = {
                let state = runners.shared.state();
                let limit = state.runners.values().map(|runner| runner.limit).max();
                (limit.unwrap_or_default(), state.waiting.len())
            };
            if enough(limit) {
                return;
            }
            assert!(begun.elapsed() < Duration::from_secs(60), "{limit}");
            (waiting..4).for_each(|_| asked.push(runners.ask(after(0.5, job(1, "pass")))));
            std::thread::sleep(LOOK);
        }
    }

    /// Told to stop, nothing is waited for: not what runs, not what waits, and
    /// not what is asked for afterwards.
    #[test]
    fn a_stop_answers_every_job() {
        let place = Place::new();
        let runners = place.one("run");
        let jobs = [(); 2].map(|()| runners.ask(job(1, "hang")));
        std::fs::write(place.stop(), "").unwrap();
        for one in jobs {
            assert_eq!(one.recv().unwrap(), Err(Ended::Stopped));
        }
        assert_eq!(runners.run(job(1, "pass")), Err(Ended::Stopped));
        drop(runners);
        std::fs::remove_file(place.stop()).unwrap();
        // One that has not connected yet.
        let runners = place.one("wait");
        let waits = runners.ask(job(1, "pass"));
        drop(runners);
        assert_eq!(waits.recv().unwrap(), Err(Ended::Stopped));
    }

    #[test]
    fn a_program_that_does_not_start_says_why() {
        let broken = |runners: Runners| match runners.run(job(1, "pass")) {
            Err(Ended::Broken(why)) => why,
            other => panic!("{other:?}"),
        };
        let place = Place::new();
        let why = broken(place.one("end"));
        assert!(
            why.starts_with("the tests' program does not start"),
            "{why}"
        );
        assert!(why.ends_with("no such program"), "{why}");

        let started = |start: Start, log: &Path| {
            Runners::start(Size::ONE, start, &place.stop(), log).unwrap()
        };
        let log = place.0.path().join("log");
        assert_eq!(broken(started(Box::new(|| Err("no".into())), &log)), "no");
        let nothing: fn() -> Result<Command, String> = || Ok(Command::new("supercov-no-such"));
        let why = broken(started(Box::new(nothing), &log));
        assert!(why.starts_with("supercov-no-such: "), "{why}");
        let nowhere = place.0.path().join("none/log");
        let why = broken(started(Box::new(nothing), &nowhere));
        assert!(why.starts_with(&nowhere.display().to_string()), "{why}");

        let refuses: Bind = |_| Err(std::io::Error::other("full"));
        let refused = Runners::start_at(refuses, Size::ONE, Box::new(nothing), &log, &log);
        let why = refused.err().unwrap();
        assert_eq!(why, "the connection to the tests: full");
        #[cfg(unix)]
        assert!(Listener::file(&nowhere).is_err());
    }
}
