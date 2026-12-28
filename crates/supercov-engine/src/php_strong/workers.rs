//! The processes that run mutants: the project's own command, once in each
//! copy of the project. Where it has PHPUnit begin its tests, that process
//! asks here for what to do (`runtime/php/supercov_strong.php`), one line of
//! JSON after another.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::ffi::OsString;
use std::io::{BufRead, BufReader, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::process::{Child, Stdio};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use super::Pass;
use super::schedule::{Answer, Job, Listed, Needs, Next, Outcome, Round};
use crate::child_signal_guard::{kill_tree, process_group, register_group};
use crate::fault_fs as fs;
use crate::fault_process::Launch;
use crate::process_supervision::CommandSpec;

/// How often something waited for is looked at again.
const OFTEN: Duration = Duration::from_millis(20);

/// One copy of the project and what runs there.
pub(super) struct Worker {
    pub(super) number: usize,
    pub(super) workspace: PathBuf,
    /// Ways to say where the copy is, and where the project is.
    pub(super) places: Vec<(String, String)>,
    pub(super) log: PathBuf,
}

/// A suite that is being tested by one process or several.
pub(super) struct Session {
    /// The tests' ids.
    keys: Vec<String>,
    round: Mutex<Round>,
    changed: Condvar,
}

/// The suites the command's processes said they have.
#[derive(Default)]
pub(super) struct Sessions(Mutex<Vec<Arc<Session>>>);

/// What a process says first.
#[derive(Deserialize)]
struct Hello {
    token: String,
    /// Where it has the copy.
    root: String,
    tests: Vec<(String, String, u32)>,
    forks: bool,
}

#[derive(Deserialize)]
struct Loaded {
    loaded: HashSet<String>,
}

/// How a job went.
#[derive(Deserialize)]
struct Said {
    outcome: String,
    #[serde(default)]
    why: String,
    ran: Vec<i64>,
    failed: Vec<i64>,
    times: Vec<(u64, u64, u64)>,
    #[serde(default)]
    strict: bool,
    #[serde(default, deserialize_with = "classes")]
    classes: BTreeMap<String, bool>,
    #[serde(default)]
    memory: i64,
    ms: u64,
}

/// An empty map is an empty list to PHP.
fn classes<'de, D: serde::Deserializer<'de>>(from: D) -> Result<BTreeMap<String, bool>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Classes {
        Map(BTreeMap<String, bool>),
        List([bool; 0]),
    }
    Classes::deserialize(from).map(|classes| match classes {
        Classes::Map(classes) => classes,
        Classes::List([]) => BTreeMap::new(),
    })
}

/// The command as it runs in one copy.
struct Running {
    child: Child,
    listener: TcpListener,
    token: String,
}

impl Drop for Running {
    fn drop(&mut self) {
        kill_tree(&mut self.child);
        let _ = self.child.wait();
    }
}

impl Worker {
    /// Has the command run in the copy, and mutants where it has tests run.
    pub(super) fn work(&self, pass: &Pass<'_>, sessions: &Sessions) -> Result<(), String> {
        let mut running = self.start(pass)?;
        let _registered = register_group(&running.child);
        let mut since = Instant::now();
        while let Some(stream) = running.asked(pass) {
            // Another process of this machine's may ask.
            if let Some((mut line, hello)) = Line::open(stream, pass, &running.token) {
                let _ = self.serve(pass, sessions, &mut line, hello, since.elapsed());
            }
            since = Instant::now();
        }
        Ok(())
    }

    fn start(&self, pass: &Pass) -> Result<Running, String> {
        let said = |error: std::io::Error| format!("could not run the tests: {error}");
        // fault-site: php-strong.listen
        let listener = crate::fault::io("php-strong-listen", std::io::ErrorKind::Other, || {
            let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0));
            listener.and_then(|listener| {
                let ready = listener.set_nonblocking(true);
                let address = ready.and_then(|()| listener.local_addr());
                address.map(|address| (address.port(), listener))
            })
        });
        let (port, listener) = listener.map_err(said)?;
        let seed = format!("{:?}{:?}", Instant::now(), std::thread::current().id());
        let id = std::process::id().to_string();
        let token = crate::stable_ids::digest(&[&seed, &id, &self.workspace.to_string_lossy()]);
        let command = CommandSpec {
            program: pass.request.command[0].clone().into(),
            arguments: pass.request.command[1..]
                .iter()
                .map(OsString::from)
                .collect(),
            cwd: self.workspace.clone(),
            environment: Some(self.environment(&format!("{port}:{token}"))),
            captured_output: Some(self.log.clone()),
            keep_failed_output: false,
            console: None,
        };
        let mut command = command.command().map_err(|error| error.to_string())?;
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            // It is not one that waits to be put into a job.
            command.creation_flags(0);
        }
        process_group(&mut command);
        // fault-site: php-strong.start
        let child = command.stdin(Stdio::null()).launch().map_err(said)?;
        Ok(Running {
            child,
            listener,
            token,
        })
    }

    fn environment(&self, driver: &str) -> Vec<(OsString, OsString)> {
        let number = (self.number + 1).to_string();
        let own = [
            ("SUPERCOV_PHP_DRIVER", driver),
            // What the command measures of its tests is not wanted.
            ("XDEBUG_MODE", "off"),
            // As ParaTest tells processes that run beside each other.
            ("TEST_TOKEN", &number),
            ("UNIQUE_TEST_TOKEN", &format!("supercov_{number}")),
        ]
        .map(|(name, value)| (name.into(), value.into()));
        std::env::vars_os()
            .filter(|(name, _)| own.iter().all(|(other, _)| name != other))
            .filter(|(name, _)| name != "SUPERCOV_PHP_TEST")
            .chain(own.clone())
            .collect()
    }

    /// Gives a process that has a suite one job after another.
    fn serve<'p>(
        &self,
        pass: &'p Pass<'p>,
        sessions: &Sessions,
        line: &mut Line<'p>,
        hello: Hello,
        took: Duration,
    ) -> Option<()> {
        let theirs = hello
            .tests
            .iter()
            .map(|(name, file, _)| self.id(pass, &hello.root, name, file))
            .collect::<Vec<_>>();
        let session = sessions.of(pass, &theirs, &hello);
        let mut talk = Talk {
            worker: self,
            pass,
            line,
            session: &session,
            to_theirs: matching(&session.keys, &theirs),
            from_theirs: matching(&theirs, &session.keys),
            told: HashSet::new(),
            loaded: HashSet::new(),
            has_dependencies: false,
            has_all: false,
            forks: hello.forks,
            took,
        };
        talk.loaded = talk.load(Vec::new())?;
        while let Some((id, job)) = session.next(pass) {
            let answer = talk.does(&job);
            let there = answer.is_some();
            let mut round = session.round.lock().expect("round");
            let found = match answer {
                Some(answer) => round.done(id, answer),
                None => round.lost(id),
            };
            drop(round);
            session.changed.notify_all();
            pass.judge(&session.keys, found);
            if !there {
                return None;
            }
        }
        talk.line.say(&json!({ "end": true }));
        Some(())
    }

    /// What the run calls a test that a process calls by `name`, or by
    /// `file` where it has none.
    fn id(&self, pass: &Pass, root: &str, name: &str, file: &str) -> String {
        let (package, name) =
            crate::php_evidence::identity(&pass.files, &self.places, root, name, file);
        format!("{package}::{name}")
    }
}

/// Where each of `keys` is in `others`, which are the same in another order.
fn matching(keys: &[String], others: &[String]) -> Vec<usize> {
    let places = others.iter().enumerate();
    let places = places.map(|(at, key)| (key, at)).collect::<HashMap<_, _>>();
    keys.iter().map(|key| places[key]).collect()
}

impl Running {
    /// A process that asks, unless the command ends or the pass is stopped.
    fn asked(&mut self, pass: &Pass) -> Option<TcpStream> {
        loop {
            if let Ok((stream, _)) = self.listener.accept() {
                return Some(stream);
            }
            if pass.stopped() || !matches!(self.child.try_wait(), Ok(None)) {
                return None;
            }
            std::thread::sleep(OFTEN);
        }
    }
}

impl Sessions {
    /// The suite with these tests, new if no process had it yet.
    fn of(&self, pass: &Pass, keys: &[String], hello: &Hello) -> Arc<Session> {
        let mut sessions = self.0.lock().expect("sessions");
        let mut same = keys.iter().collect::<Vec<_>>();
        same.sort_unstable();
        let known = sessions.iter().find(|session| {
            let mut theirs = session.keys.iter().collect::<Vec<_>>();
            theirs.sort_unstable();
            theirs == same
        });
        if let Some(session) = known {
            return session.clone();
        }
        let listed = keys
            .iter()
            .zip(&hello.tests)
            .map(|(key, (_, _, class))| Listed {
                class: *class,
                expected: pass.expected(key),
            });
        let round = Round::new(listed.collect(), pass.wanted(keys), pass.limits);
        let session = Arc::new(Session {
            keys: keys.to_vec(),
            round: Mutex::new(round),
            changed: Condvar::new(),
        });
        sessions.push(session.clone());
        session
    }
}

impl Sessions {
    /// Whether the tests of one could not run beside each other.
    pub(super) fn one_at_a_time(&self) -> bool {
        let sessions = self.0.lock().expect("sessions");
        let mut sessions = sessions.iter();
        sessions.any(|session| session.round.lock().expect("round").one_at_a_time)
    }
}

impl Session {
    /// The next thing to do, waited for.
    fn next(&self, pass: &Pass) -> Option<(u64, Job)> {
        let mut round = self.round.lock().expect("round");
        while !pass.stopped() {
            match round.next() {
                Next::Do(id, job) => return Some((id, job)),
                Next::Know(found) => pass.judge(&self.keys, found),
                Next::Wait => {
                    let waited = self.changed.wait_timeout(round, OFTEN * 10);
                    round = waited.expect("round").0;
                }
                Next::Done => return None,
            }
        }
        None
    }
}

/// What is said to a process that runs tests, and what it says.
struct Talk<'t, 'p> {
    worker: &'t Worker,
    pass: &'t Pass<'p>,
    line: &'t mut Line<'p>,
    session: &'t Session,
    /// The process's number for each of the suite's tests, and back.
    to_theirs: Vec<usize>,
    from_theirs: Vec<usize>,
    /// The lists of tests it knows.
    told: HashSet<usize>,
    /// The files that a fork of it has already.
    loaded: HashSet<String>,
    /// Whether it has loaded the classes the tests need, the dependencies'
    /// first and then all.
    has_dependencies: bool,
    has_all: bool,
    forks: bool,
    /// How long the command takes to get to its tests.
    took: Duration,
}

impl Talk<'_, '_> {
    /// Has the process load classes, and says which files with mutants it
    /// has by then.
    fn load(&mut self, classes: Vec<String>) -> Option<HashSet<String>> {
        let files = self.pass.with_own_files();
        self.line.say(&json!({ "load": classes, "files": files }));
        let answer = self.line.hear::<Loaded>(self.pass.patience * 10);
        answer.map(|answer| answer.loaded)
    }

    fn does(&mut self, job: &Job) -> Option<Answer> {
        let own = job.mutant;
        let own = own.and_then(|mutant| self.pass.alone(mutant, &self.worker.workspace));
        let (needs, begun, strict, classes) = {
            let round = self.session.round.lock().expect("round");
            let tests = round.lists.tests(job.list).to_vec();
            let needs = tests.into_iter().map(|test| (test, round.may_take(test)));
            let begun = round.has_begun();
            // Where a mutant has a file of its own, nobody may have loaded
            // the original before it.
            let missing = begun
                && if own.is_some() {
                    !self.has_dependencies
                } else {
                    !self.has_all
                };
            let classes = missing.then(|| {
                let classes = round.classes.iter();
                let wanted = classes.filter(|(_, theirs)| own.is_none() || **theirs);
                wanted.map(|(class, _)| class.clone()).collect()
            });
            (needs.collect::<Vec<_>>(), begun, round.strict, classes)
        };
        if let Some(classes) = classes {
            // Each fork has them then, and no longer loads its own.
            self.loaded = self.load(classes)?;
            self.has_dependencies = true;
            self.has_all = own.is_none();
        }
        let list = job.list * 2 + usize::from(begun);
        if self.told.insert(list) {
            self.tell(list, &needs);
        }
        let Some((file, text)) = own else {
            return self.ask(job, list, strict, None);
        };
        let place = self.worker.workspace.join(file);
        let there = std::fs::read(&place);
        // fault-site: php-strong.own-file.write
        let there = there.and_then(|there| fs::write(&place, text).map(|()| there));
        let there = there.ok()?;
        let answer = self.ask(job, list, strict, Some(file));
        // fault-site: php-strong.own-file.restore
        fs::write(&place, there).ok()?;
        answer
    }

    /// Tells of a list of tests, with the turns of loops each takes and the
    /// seconds it may.
    fn tell(&mut self, list: usize, tests: &[(usize, (u64, u64))]) {
        let theirs = tests.iter();
        let theirs = theirs.map(|(test, needs)| (self.to_theirs[*test], *needs));
        let (tests, needs): (Vec<_>, Vec<_>) = theirs.unzip();
        let (turns, most): (Vec<_>, Vec<_>) = needs.into_iter().unzip();
        self.line
            .say(&json!({ "list": list, "tests": tests, "turns": turns, "most": most }));
    }

    fn ask(&mut self, job: &Job, list: usize, strict: bool, own: Option<&str>) -> Option<Answer> {
        // Where PHP cannot fork, every process is a new one.
        let cold = job.cold || !self.forks || own.is_some_and(|file| self.loaded.contains(file));
        let seconds = job.seconds + if cold { 3 * self.took.as_secs() + 3 } else { 0 };
        self.line.say(&json!({
            "job": true,
            "mutant": job.mutant.map_or(0, |mutant| self.pass.number(mutant)),
            "tests": list,
            "until": job.until.map(|test| self.to_theirs[test]),
            "baseline": job.baseline,
            "strict": strict,
            "limit": self.pass.limits.turns,
            "seconds": seconds,
            "memory": job.memory,
            "cold": cold,
            "files": own.into_iter().collect::<Vec<_>>(),
        }));
        let most = Duration::from_secs(seconds) + self.pass.patience;
        let said = self.line.hear::<Said>(most)?;
        let on = match (job.mutant, own, cold) {
            (None, ..) => "withoutMutants",
            (_, _, true) => "started",
            (_, Some(_), _) => "forkedWithFiles",
            _ => "forked",
        };
        self.pass.spent(on, said.ms);
        Some(self.understood(said, cold))
    }

    fn understood(&self, said: Said, cold: bool) -> Answer {
        // One it has no number for is one the suite did not have before.
        let known = |test: &i64| {
            let test = usize::try_from(*test).unwrap_or(usize::MAX);
            self.from_theirs.get(test).copied()
        };
        let outcome = match said.outcome.as_str() {
            "passed" => Outcome::Passed,
            "failed" => Outcome::Failed,
            "timeout" => Outcome::Timeout,
            _ => Outcome::Died,
        };
        let needs = said.times.iter().map(|(time, turns, before)| Needs {
            time: *time,
            before: *before,
            turns: *turns,
        });
        Answer {
            outcome,
            why: said.why,
            ran: said.ran.iter().map(known).collect(),
            failed: said.failed.iter().filter_map(known).collect(),
            needs: needs.collect(),
            strict: said.strict,
            classes: said.classes,
            memory: said.memory,
            ms: said.ms,
            cold,
        }
    }
}

/// A connection to a process, on which each says one line after another.
struct Line<'p> {
    from: BufReader<TcpStream>,
    to: TcpStream,
    pass: &'p Pass<'p>,
}

impl<'p> Line<'p> {
    /// The connection and what is said first on it, if that is by a process
    /// with the token.
    fn open(stream: TcpStream, pass: &'p Pass<'p>, token: &str) -> Option<(Self, Hello)> {
        // fault-site: php-strong.line
        let to = crate::fault::io("php-strong-line", std::io::ErrorKind::Other, || {
            let ready = stream.set_nonblocking(false);
            let ready = ready.and_then(|()| stream.set_nodelay(true));
            let ready = ready.and_then(|()| stream.set_read_timeout(Some(OFTEN * 10)));
            ready.and_then(|()| stream.try_clone())
        });
        let mut line = Self {
            to: to.ok()?,
            from: BufReader::new(stream),
            pass,
        };
        let hello = line.hear::<Hello>(pass.patience)?;
        (hello.token == token).then_some((line, hello))
    }

    /// Whoever is gone does not hear it, and says nothing after it.
    fn say(&mut self, message: &Value) {
        let _ = self.to.write_all(format!("{message}\n").as_bytes());
    }

    /// What the next line says, unless the process is gone, takes longer than
    /// `most`, or the pass is stopped.
    fn hear<T: DeserializeOwned>(&mut self, most: Duration) -> Option<T> {
        let since = Instant::now();
        let mut line = Vec::new();
        loop {
            match self.from.read_until(b'\n', &mut line) {
                Ok(_) => return serde_json::from_slice(&line).ok(),
                Err(error) if waits(&error) => {}
                Err(_) => return None,
            }
            if since.elapsed() > most || self.pass.stopped() {
                return None;
            }
        }
    }
}

/// Whether nothing was there to read yet.
fn waits(error: &std::io::Error) -> bool {
    use std::io::ErrorKind::{Interrupted, TimedOut, WouldBlock};
    matches!(error.kind(), Interrupted | TimedOut | WouldBlock)
}

#[cfg(all(test, unix))]
mod tests;
