//! One command from a checkout to a report: copy, rewrite, build, run, report.

use crate::evidence::{self, Kind, Process};
use crate::project::{copy, is_unit, list, parallel, Config, Project, State};
use crate::rewrite::Mode;
use crate::yard::Yard;
use object::{Object, ObjectSection};
use serde::Serialize;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, RwLock};
use std::time::{Duration, Instant};

#[derive(Clone, Default)]
pub struct Options {
    pub source: PathBuf,
    pub out: PathBuf,
    pub product: Vec<String>,
    pub exclude: Vec<String>,
    pub cc: String,
    pub cxx: String,
    pub generator: String,
    pub ctest: Vec<String>,
    pub jobs: usize,
    pub configure: Vec<String>,
    pub sample: usize,
}

#[derive(Clone, Debug)]
pub struct Test {
    pub name: String,
    pub command: Vec<String>,
    pub directory: PathBuf,
    pub environment: Vec<(String, String)>,
}

pub struct Built {
    pub project: Project,
    pub state: State,
    pub build: PathBuf,
    pub times: Vec<(String, f64)>,
    pub tests: Vec<Test>,
    pub dropped: HashSet<u32>,
}

const RUNTIME: &str = include_str!("../runtime/sc_rt.h");
const HOOK: &str = include_str!("../runtime/sc_hook.h");

fn step(times: &mut Vec<(String, f64)>, name: &str, started: Instant) {
    let took = started.elapsed().as_secs_f64();
    eprintln!("{name}: {took:.2} s");
    times.push((name.to_string(), took));
}

fn run(command: &mut Command, log: &Path) -> bool {
    let file = std::fs::OpenOptions::new().create(true).append(true).open(log).unwrap();
    command.stdout(file.try_clone().unwrap()).stderr(file).status().is_ok_and(|s| s.success())
}

fn tail(log: &Path) -> String {
    let text = String::from_utf8_lossy(&std::fs::read(log).unwrap_or_default()).to_string();
    let lines: Vec<&str> = text.lines().collect();
    lines[lines.len().saturating_sub(60)..].join("\n")
}

pub fn build(options: &Options, mode: Mode) -> Result<Built, String> {
    let mut times = Vec::new();
    let started = Instant::now();
    let source = std::fs::canonicalize(&options.source).map_err(|e| e.to_string())?;
    std::fs::create_dir_all(&options.out).map_err(|e| e.to_string())?;
    let out = std::fs::canonicalize(&options.out).map_err(|e| e.to_string())?;
    let (work, state_dir, build) = (out.join("src"), out.join("state"), out.join("build"));
    std::fs::create_dir_all(&state_dir).map_err(|e| e.to_string())?;
    let files = list(&source, &[out.clone()]);
    copy(&source, &work, &files).map_err(|e| e.to_string())?;
    step(&mut times, "copy", started);

    let started = Instant::now();
    let config = Config { original: source, work: work.clone(), state: state_dir.clone(), mode, product: options.product.clone(), exclude: options.exclude.clone() };
    let project = Project::open(config.clone());
    let mut state = project.plan();
    for file in &project.others {
        if is_unit(&file.to_string_lossy()) {
            let path = work.join(file);
            let mut text = std::fs::read(&path).unwrap_or_default();
            text.extend_from_slice(format!("\n#include \"{}\"\n", state_dir.join("sc_hook.h").display()).as_bytes());
            std::fs::write(&path, text).map_err(|e| e.to_string())?;
            state.hooked += 1;
        }
    }
    let size = (state.hits as usize).div_ceil(16384).max(1) * 16384;
    std::fs::write(state_dir.join("sc_size.h"), format!("#define SC_N {size}\n")).unwrap();
    std::fs::write(state_dir.join("sc_rt.h"), RUNTIME).unwrap();
    std::fs::write(state_dir.join("sc_hook.h"), HOOK).unwrap();
    std::fs::write(state_dir.join("config.json"), serde_json::to_vec(&config).unwrap()).unwrap();
    std::fs::write(state_dir.join("plan.json"), serde_json::to_vec(&state).unwrap()).unwrap();
    step(&mut times, "rewrite", started);

    let started = Instant::now();
    let log = out.join("build.log");
    let launcher = format!("{};cc;{}", std::env::current_exe().unwrap().display(), state_dir.display());
    let mut command = Command::new("cmake");
    command.args(["-G", &options.generator, "-S"]).arg(&work).arg("-B").arg(&build).args([
        "-DCMAKE_BUILD_TYPE=Debug".to_string(),
        format!("-DCMAKE_C_COMPILER={}", options.cc),
        format!("-DCMAKE_CXX_COMPILER={}", options.cxx),
        format!("-DCMAKE_C_COMPILER_LAUNCHER={launcher}"),
        format!("-DCMAKE_CXX_COMPILER_LAUNCHER={launcher}"),
    ]);
    if !run(command.args(&options.configure), &log) {
        return Err(format!("the configure step failed\n{}", tail(&log)));
    }
    step(&mut times, "configure", started);
    let started = Instant::now();
    if !run(Command::new("cmake").arg("--build").arg(&build).args(["-j", &options.jobs.to_string()]), &log) {
        return Err(format!("the build failed\n{}", tail(&log)));
    }
    step(&mut times, "build", started);
    let started = Instant::now();
    let tests = tests(options, &build)?;
    step(&mut times, "list tests", started);
    let dropped = std::fs::read(state_dir.join("dropped.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    Ok(Built { project, state, build, times, tests, dropped })
}

fn tests(options: &Options, build: &Path) -> Result<Vec<Test>, String> {
    let output = Command::new("ctest").arg("--test-dir").arg(build).arg("--show-only=json-v1").args(&options.ctest).output().map_err(|e| e.to_string())?;
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).map_err(|e| format!("ctest listed no tests: {e}"))?;
    let mut out = Vec::new();
    for test in value["tests"].as_array().into_iter().flatten() {
        let property = |name: &str| test["properties"].as_array().into_iter().flatten().find(|p| p["name"] == name).map(|p| p["value"].clone());
        let command: Vec<String> = test["command"].as_array().into_iter().flatten().filter_map(|c| c.as_str().map(String::from)).collect();
        if command.is_empty() || property("DISABLED").is_some_and(|v| v == true) {
            continue;
        }
        let environment = property("ENVIRONMENT").and_then(|v| v.as_array().cloned()).unwrap_or_default();
        out.push(Test {
            name: test["name"].as_str().unwrap_or("").to_string(),
            command,
            directory: property("WORKING_DIRECTORY").and_then(|v| v.as_str().map(PathBuf::from)).unwrap_or(build.to_path_buf()),
            environment: environment.iter().filter_map(|e| e.as_str()?.split_once('=')).map(|(a, b)| (a.to_string(), b.to_string())).collect(),
        });
    }
    Ok(out)
}

/// The project's tests through ctest, each process leaving what it reached
pub fn baseline(options: &Options, built: &mut Built) -> Result<Vec<Process>, String> {
    let started = Instant::now();
    let evidence = built.project.config.state.join("evidence");
    let _ = std::fs::remove_dir_all(&evidence);
    std::fs::create_dir_all(&evidence).map_err(|e| e.to_string())?;
    let log = built.build.join("ctest.log");
    let _ = std::fs::remove_file(&log);
    let mut command = Command::new("ctest");
    command.arg("--test-dir").arg(&built.build).args(["-j", &options.jobs.to_string(), "--output-on-failure"]).args(&options.ctest).env("SC_OUT", &evidence);
    if !run(&mut command, &log) {
        eprintln!("some tests fail before any mutant is active\n{}", tail(&log));
    }
    step(&mut built.times, "tests", started);
    let started = Instant::now();
    let processes = evidence::read(&evidence);
    step(&mut built.times, "read evidence", started);
    Ok(processes)
}

// ---- mutation runs ----

/// One test program as ctest starts it, with the tests found in it
struct Program {
    test: Test,
    framework: u32,
    cases: Vec<Case>,
    /// Reached outside any test: settled by running everything
    outside: HashSet<u32>,
    /// What starting it costs before the first test
    start: f64,
    whole: f64,
    whole_cpu: f64,
}

struct Case {
    name: String,
    wall: f64,
    cpu: f64,
    hits: Vec<u32>,
}

fn same(path: &str, directory: &Path, other: &str) -> bool {
    let resolve = |p: &str| std::fs::canonicalize(if p.starts_with('/') { PathBuf::from(p) } else { directory.join(p) }).ok();
    path == other || resolve(path).is_some_and(|a| Some(a) == resolve(other))
}

/// Which of ctest's tests a process belongs to
pub fn owner(tests: &[Test], process: &Process) -> Option<usize> {
    let name = process.arguments.first()?;
    let program = |t: &Test| same(&t.command[0], &t.directory, name);
    tests.iter().position(|t| t.command[1..] == process.arguments[1..] && program(t)).or_else(|| tests.iter().position(program))
}

fn programs(built: &Built, processes: &[Process]) -> (Vec<Program>, usize) {
    let mut out: Vec<Program> = built
        .tests
        .iter()
        .map(|t| Program { test: t.clone(), framework: 0, cases: vec![], outside: HashSet::new(), start: 0.0, whole: 0.0, whole_cpu: 0.0 })
        .collect();
    let mut unknown = 0;
    for process in processes {
        if process.arguments.is_empty() {
            continue;
        }
        let Some(position) = owner(&built.tests, process) else {
            // A program that some test started: any test may depend on it
            unknown += 1;
            for program in &mut out {
                program.outside.extend(process.records.iter().flat_map(|r| r.hits.iter().copied()));
            }
            continue;
        };
        let program = &mut out[position];
        program.framework = program.framework.max(process.framework);
        let mut suites: HashMap<&str, Vec<u32>> = HashMap::new();
        for record in &process.records {
            let seconds = |n: u64| n as f64 / 1e9;
            program.whole += seconds(record.wall);
            program.whole_cpu += seconds(record.cpu);
            match record.kind {
                Kind::Test => program.cases.push(Case { name: record.name.clone(), wall: seconds(record.wall), cpu: seconds(record.cpu), hits: record.hits.clone() }),
                Kind::Outside if !record.name.is_empty() && process.framework == 1 => suites.entry(&record.name).or_default().extend(&record.hits),
                _ => {
                    if program.cases.is_empty() {
                        program.start += seconds(record.wall);
                    }
                    program.outside.extend(record.hits.iter().copied());
                }
            }
        }
        // What a suite's set-up reaches counts for each of its tests
        for case in &mut program.cases {
            if let Some(hits) = case.name.split_once('.').and_then(|(suite, _)| suites.get(suite)) {
                case.hits.extend(hits);
            }
        }
    }
    (out, unknown)
}

/// The numbers of the sites that made it into the test programs
pub fn compiled(built: &Built) -> HashSet<u32> {
    let mut paths: HashSet<PathBuf> = HashSet::new();
    for test in &built.tests {
        let path = PathBuf::from(&test.command[0]);
        paths.insert(if path.is_absolute() { path } else { test.directory.join(path) });
    }
    for file in list(&built.build, &[]) {
        let name = file.to_string_lossy().to_string();
        if name.ends_with(".so") || name.contains(".so.") || name.ends_with(".dylib") {
            paths.insert(built.build.join(file));
        }
    }
    let mut out = HashSet::new();
    for path in paths {
        let Ok(bytes) = std::fs::read(&path) else { continue };
        let Ok(file) = object::File::parse(&*bytes) else { continue };
        for section in file.sections() {
            if matches!(section.name(), Ok(".sc_sites" | "__sc_sites")) {
                if let Ok(data) = section.data() {
                    out.extend(data.chunks_exact(4).map(|b| u32::from_le_bytes(b.try_into().unwrap())));
                }
            }
        }
    }
    out
}

#[derive(Clone, Debug, Serialize)]
pub struct Verdict {
    pub mutator: String,
    pub file: String,
    pub line: usize,
    pub column: usize,
    pub status: &'static str,
    pub by: String,
    pub runs: usize,
    pub ms: f64,
}

/// Kills what runs past its limit: a sleeping process uses no CPU time to stop it by
#[derive(Default)]
struct Watch {
    running: Mutex<HashMap<i32, Instant>>,
    stop: std::sync::atomic::AtomicBool,
}

impl Watch {
    fn patrol(&self) {
        while !self.stop.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_millis(10));
            let now = Instant::now();
            for (pid, _) in self.running.lock().unwrap().iter().filter(|(_, d)| **d < now) {
                unsafe { libc::kill(-pid, libc::SIGKILL) };
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Ended {
    Passed,
    Failed,
    TimedOut,
}

/// Names a framework's filter takes, `None` to run everything
fn arguments(program: &Program, cases: Option<&[usize]>) -> (Vec<String>, Option<(String, String)>) {
    let mut rest: Vec<String> = program.test.command[1..].to_vec();
    let Some(cases) = cases else { return (rest, None) };
    let names: Vec<&str> = cases.iter().map(|c| program.cases[*c].name.as_str()).collect();
    match program.framework {
        1 => {
            rest.retain(|a| !a.starts_with("--gtest_filter"));
            rest.push(format!("--gtest_filter={}", names.join(":")));
        }
        2 => {
            let escaped: Vec<String> = names
                .iter()
                .map(|n| n.chars().flat_map(|c| if matches!(c, '\\' | ',' | '[' | ']' | '"' | '*' | '~') { vec!['\\', c] } else { vec![c] }).collect())
                .collect();
            rest.push(escaped.join(","));
        }
        3 => {
            let escaped: Vec<String> = names.iter().map(|n| n.replace('\\', "\\\\").replace(',', "\\,")).collect();
            rest.push(format!("--test-case={}", escaped.join(",")));
        }
        _ => return (rest, Some(("SC_TESTS".into(), names.join("\n")))),
    }
    (rest, None)
}

thread_local! {
    static YARD: std::cell::RefCell<Option<Yard>> = const { std::cell::RefCell::new(None) };
}

/// Runs a program in the worker's own copy of its directory, or in the real one
fn execute(program: &Program, cases: Option<&[usize]>, mutant: Option<u32>, watch: &Watch, yards: &Path, real: bool) -> Ended {
    static WORKERS: AtomicUsize = AtomicUsize::new(0);
    YARD.with_borrow_mut(|yard| {
        let yard = yard.get_or_insert_with(|| Yard::new(yards.join(WORKERS.fetch_add(1, Ordering::Relaxed).to_string())));
        let directory = if real { program.test.directory.clone() } else { yard.enter(&program.test.directory) };
        let ended = start(program, cases, mutant, watch, &directory, &yard.temporary());
        yard.restore(&program.test.directory);
        ended
    })
}

fn start(program: &Program, cases: Option<&[usize]>, mutant: Option<u32>, watch: &Watch, directory: &Path, temporary: &Path) -> Ended {
    let (rest, extra) = arguments(program, cases);
    let (wall, cpu) = match cases {
        Some(c) => (c.iter().map(|c| program.cases[*c].wall).sum::<f64>() + program.start, c.iter().map(|c| program.cases[*c].cpu).sum::<f64>() + program.start),
        None => (program.whole, program.whole_cpu),
    };
    // Mull's rule, ten times the plain run and 30 ms at least, in CPU time: other work on the machine does not count
    let limit = (cpu * 10.0).max(0.03);
    let mut command = Command::new(&program.test.command[0]);
    command.args(rest).current_dir(directory).envs(["TMPDIR", "TEST_TMPDIR", "TEMP", "TMP"].map(|n| (n, temporary)));
    command.envs(program.test.environment.iter().cloned()).envs(extra);
    command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    command.env("SC_MUTANT", mutant.unwrap_or(u32::MAX >> 1).to_string());
    unsafe {
        command.pre_exec(move || {
            libc::setpgid(0, 0);
            let seconds = limit.floor();
            let timer = libc::itimerval {
                it_interval: libc::timeval { tv_sec: 0, tv_usec: 0 },
                it_value: libc::timeval { tv_sec: seconds as _, tv_usec: ((limit - seconds) * 1e6) as _ },
            };
            libc::setitimer(libc::ITIMER_PROF, &timer, std::ptr::null_mut());
            #[cfg(target_os = "linux")]
            {
                let memory = libc::rlimit { rlim_cur: 4 << 30, rlim_max: 4 << 30 };
                libc::setrlimit(libc::RLIMIT_AS, &memory);
                let none = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
                libc::setrlimit(libc::RLIMIT_CORE, &none);
            }
            Ok(())
        });
    }
    let Ok(child) = command.spawn() else { return Ended::Failed };
    let pid = child.id() as i32;
    watch.running.lock().unwrap().insert(pid, Instant::now() + Duration::from_secs_f64((wall * 10.0).max(limit * 4.0).max(0.3)));
    let mut status = 0;
    unsafe {
        let mut info: libc::siginfo_t = std::mem::zeroed();
        libc::waitid(libc::P_PID, pid as _, &mut info, libc::WEXITED | libc::WNOWAIT);
        watch.running.lock().unwrap().remove(&pid);
        libc::kill(-pid, libc::SIGKILL);
        libc::waitpid(pid, &mut status, 0);
    }
    std::mem::forget(child);
    if libc::WIFSIGNALED(status) && matches!(libc::WTERMSIG(status), libc::SIGPROF | libc::SIGKILL) {
        Ended::TimedOut
    } else if libc::WIFEXITED(status) && libc::WEXITSTATUS(status) == 0 {
        Ended::Passed
    } else {
        Ended::Failed
    }
}

fn program_name(program: &Program) -> String {
    program.test.name.clone()
}

/// Runs mutants and says whether a failure is the mutant's doing
struct Judge<'a> {
    programs: &'a [Program],
    watch: &'a Watch,
    yards: &'a Path,
    /// Whether these tests pass with no mutant, by program and tests; no tests stands for all
    controls: Mutex<HashMap<(usize, Vec<usize>, bool), bool>>,
    locks: Vec<RwLock<()>>,
    /// Programs that only pass with no other copy of them running, in their real directory
    alone: Vec<std::sync::atomic::AtomicBool>,
    runs: AtomicUsize,
    controlled: AtomicUsize,
    unstable: AtomicUsize,
}

impl Judge<'_> {
    fn execute(&self, p: usize, cases: Option<&[usize]>, mutant: Option<u32>, alone: bool) -> Ended {
        let program = &self.programs[p];
        if alone {
            let _held = self.locks[p].write().unwrap();
            return execute(program, cases, mutant, self.watch, self.yards, true);
        }
        let _held = self.locks[p].read().unwrap();
        execute(program, cases, mutant, self.watch, self.yards, false)
    }

    fn sound(&self, p: usize, cases: Option<&[usize]>, alone: bool) -> bool {
        let key = (p, cases.map_or(vec![], |c| c.to_vec()), alone);
        if let Some(known) = self.controls.lock().unwrap().get(&key).copied() {
            return known;
        }
        self.controlled.fetch_add(1, Ordering::Relaxed);
        let sound = self.execute(p, cases, None, alone) == Ended::Passed;
        self.controls.lock().unwrap().insert(key, sound);
        sound
    }

    /// How the tests end with the mutant, and whether the program had to run alone
    fn run(&self, p: usize, cases: Option<&[usize]>, mutant: u32) -> (Ended, bool) {
        let mut alone = self.alone[p].load(Ordering::Relaxed);
        self.runs.fetch_add(1, Ordering::Relaxed);
        let ended = self.execute(p, cases, Some(mutant), alone);
        if ended == Ended::Passed || self.sound(p, cases, alone) {
            return (ended, alone);
        }
        self.unstable.fetch_add(1, Ordering::Relaxed);
        // Tests that lean on others fail by themselves: then the whole program can tell
        if cases.is_some() {
            let ended = self.execute(p, None, Some(mutant), alone);
            if ended == Ended::Passed || self.sound(p, None, alone) {
                return (ended, alone);
            }
        }
        if !alone {
            self.alone[p].store(true, Ordering::Relaxed);
            alone = true;
            let ended = self.execute(p, None, Some(mutant), alone);
            if ended == Ended::Passed || self.sound(p, None, alone) {
                return (ended, alone);
            }
        }
        // Fails without a mutant as well: it shows nothing
        (Ended::Passed, alone)
    }
}

pub fn mutants(options: &Options) -> Result<serde_json::Value, String> {
    let mut built = build(options, Mode { coverage: false, mutants: true })?;
    let processes = baseline(options, &mut built)?;
    let started = Instant::now();
    let (programs, unknown) = programs(&built, &processes);
    let compiled = compiled(&built);
    // Which tests reach each site
    let mut reach: HashMap<u32, Vec<(usize, Option<usize>)>> = HashMap::new();
    for (p, program) in programs.iter().enumerate() {
        for (c, case) in program.cases.iter().enumerate() {
            for hit in &case.hits {
                reach.entry(*hit).or_default().push((p, Some(c)));
            }
        }
        for hit in &program.outside {
            reach.entry(*hit).or_default().push((p, None));
        }
    }
    let mut work = Vec::new();
    let mut verdicts = Vec::new();
    let mut absent = 0;
    for file in &built.state.files {
        let mut firsts: HashMap<u32, u32> = HashMap::new();
        for mutant in &file.plan.mutants {
            let first = *firsts.entry(mutant.hit).or_insert(mutant.id);
            if built.dropped.contains(&mutant.hit) || !compiled.contains(&first) {
                absent += 1;
                continue;
            }
            let verdict = Verdict {
                mutator: mutant.mutator.clone(), file: file.path.clone(), line: mutant.line, column: mutant.column,
                status: "uncovered", by: String::new(), runs: 0, ms: 0.0,
            };
            if reach.contains_key(&mutant.hit) {
                work.push((mutant.id, mutant.hit, verdict));
            } else {
                verdicts.push(verdict);
            }
        }
    }
    if options.sample > 0 && work.len() > options.sample {
        let every = work.len() as f64 / options.sample as f64;
        work = (0..options.sample).map(|i| work[(i as f64 * every) as usize].clone()).collect();
    }
    step(&mut built.times, "plan runs", started);

    let started = Instant::now();
    let watch = Watch::default();
    let yards = built.project.config.state.join("yards");
    let judge = Judge { programs: &programs, watch: &watch, yards: &yards, controls: Mutex::default(), locks: programs.iter().map(|_| RwLock::new(())).collect(),
        alone: programs.iter().map(|_| Default::default()).collect(), runs: AtomicUsize::new(0), controlled: AtomicUsize::new(0), unstable: AtomicUsize::new(0) };
    let settled = std::thread::scope(|scope| {
        scope.spawn(|| watch.patrol());
        let settle = |i: usize| {
            let (id, hit, mut verdict) = work[i].clone();
            let began = Instant::now();
            verdict.status = "survived";
            let mut shared = false;
            for (p, cases) in chunks(&programs, &reach[&hit]) {
                verdict.runs += 1;
                let (ended, alone) = judge.run(p, cases.as_deref(), id);
                shared |= !alone;
                if ended != Ended::Passed {
                    verdict.status = if ended == Ended::TimedOut { "timeout" } else { "killed" };
                    verdict.by = program_name(&programs[p]);
                    shared = !alone;
                    break;
                }
            }
            verdict.ms = began.elapsed().as_secs_f64() * 1000.0;
            (verdict, shared)
        };
        let mut settled = parallel(work.len(), options.jobs, settle);
        // Kills from before a program turned out to need the machine to itself count for nothing
        let alone: HashSet<String> = programs.iter().zip(&judge.alone).filter(|(_, a)| a.load(Ordering::Relaxed)).map(|(p, _)| program_name(p)).collect();
        let again: Vec<usize> = settled.iter().enumerate().filter(|(_, (v, shared))| *shared && alone.contains(&v.by)).map(|(i, _)| i).collect();
        for (i, new) in again.iter().zip(parallel(again.len(), options.jobs, |k| settle(again[k]))) {
            settled[*i] = new;
        }
        watch.stop.store(true, Ordering::Relaxed);
        settled.into_iter().map(|(v, _)| v).collect::<Vec<_>>()
    });
    let (runs, controlled, unstable) = (judge.runs.into_inner(), judge.controlled.into_inner(), judge.unstable.into_inner());
    let alone = judge.alone.iter().filter(|a| a.load(Ordering::Relaxed)).count();
    verdicts.extend(settled);
    step(&mut built.times, "mutant runs", started);
    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
    for verdict in &verdicts {
        *counts.entry(verdict.status).or_default() += 1;
    }
    let total: f64 = built.times.iter().map(|t| t.1).sum();
    std::fs::write(options.out.join("verdicts.json"), serde_json::to_vec(&verdicts).unwrap()).unwrap();
    Ok(serde_json::json!({
        "times": built.times, "total": total, "counts": counts, "planned": built.state.mutants, "not_compiled": absent,
        "dropped": built.dropped.len(), "runs": runs, "controls": controlled, "unstable": unstable, "alone": alone,
        "tests": programs.iter().map(|p| p.cases.len()).sum::<usize>(), "programs": programs.len(), "unknown_processes": unknown,
        "parse_errors": built.state.files.iter().map(|f| f.plan.parse_errors).sum::<usize>(),
    }))
}

/// The runs that can settle a mutant, cheapest first
fn chunks(programs: &[Program], reached: &[(usize, Option<usize>)]) -> Vec<(usize, Option<Vec<usize>>)> {
    let mut by: BTreeMap<usize, (Vec<usize>, bool)> = BTreeMap::new();
    for (p, case) in reached {
        let entry = by.entry(*p).or_default();
        match case {
            Some(c) => entry.0.push(*c),
            None => entry.1 = true,
        }
    }
    let mut out: Vec<(f64, usize, Option<Vec<usize>>)> = Vec::new();
    for (p, (mut cases, outside)) in by {
        let program = &programs[p];
        if outside {
            // Reached before the first test or after the last: any test may show it
            cases = (0..program.cases.len()).collect();
        }
        cases.sort_by(|a, b| program.cases[*a].wall.total_cmp(&program.cases[*b].wall));
        cases.dedup();
        let start = program.start + 0.003;
        let mut chunk = Vec::new();
        let (mut cost, mut limit) = (0.0, start * 2.0);
        let mut done = Vec::new();
        for case in cases {
            let wall = program.cases[case].wall;
            if cost + wall > limit && !chunk.is_empty() {
                done.push((start + cost, std::mem::take(&mut chunk)));
                limit = (limit * 4.0).max(wall);
                cost = 0.0;
            }
            chunk.push(case);
            cost += wall;
        }
        if !chunk.is_empty() {
            done.push((start + cost, chunk));
        }
        let length = |c: &Vec<usize>| c.iter().map(|c| program.cases[*c].name.len() + 2).sum::<usize>();
        for (cost, mut chunk) in done {
            chunk.sort_unstable();
            let whole = chunk.len() == program.cases.len() || length(&chunk) > 100_000;
            out.push((cost, p, if whole { None } else { Some(chunk) }));
        }
        if outside {
            out.push((start + program.whole, p, None));
        }
    }
    out.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut seen = HashSet::new();
    out.retain(|(_, p, c)| c.is_some() || seen.insert(*p));
    out.into_iter().map(|(_, p, c)| (p, c)).collect()
}
