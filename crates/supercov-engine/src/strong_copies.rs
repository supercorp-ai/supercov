//! A strong pass whose tests write files of the project, for the drivers
//! that fork the loaded suite (Python's and Ruby's).
//!
//! Those run the command once, in the project, and several mutants' tests at
//! a time there. Tests that write, read and delete a file of one name fail
//! for each other's work then, and a mutant is `killed` that no test caught.
//! What one mutant's failed test leaves behind fails the next one's too.
//!
//! So the first command says whether its tests wrote in the project while
//! they ran without a mutant. Most suites' do not, and the pass goes on as it
//! is. Otherwise the command runs again, once a worker, each in a copy of the
//! project, and takes mutants from the same plan until none is left; it puts
//! the copy's files back after every mutant. Where tests that passed in the
//! project fail in the copies, all of them at once, one copy runs the mutants
//! one at a time; where they fail in one copy too, the project does.
//!
//! The commands agree through files in one directory (`_Copies` in
//! `runtime/python/supercov_strong.py`, `Copies` in
//! `runtime/ruby/supercov_strong.rb`):
//!
//! - `wrote`: what the tests wrote, and the tests that passed.
//! - `<copies>/ready-<n>`, `<copies>/refused`: whether they pass in a copy.
//! - `<copies>/claims/<mutant>`: a mutant some command took.
//! - `<copies>/running`: locked by each command while its tests run, by one
//!   alone where a mutant's tests are to run with nothing beside them.

use std::ffi::{OsStr, OsString};
use std::io::Write;
use std::path::{Path, PathBuf};

use crate::fault_fs as fs;
use crate::orchestration::{
    ExecutionPhase, ExecutionPlan, ExecutionResult, PhaseKind, execute_plan_with_supervisor,
};
use crate::process_supervision::{CommandSpec, ProcessSupervisor, SupervisionOptions};
use crate::strong_driver::StrongPass;
use crate::workspace::Asked;

/// The directory the commands of a pass share.
const SHARED: &str = "SUPERCOV_STRONG_SHARED";
/// A command's number among those that run at once, and how many they are.
const COPY: &str = "SUPERCOV_STRONG_COPY";
/// The copy a command runs in.
const ROOT: &str = "SUPERCOV_STRONG_ROOT";
/// A copy no test runs in, which files are put back from.
const CLEAN: &str = "SUPERCOV_STRONG_CLEAN";
/// How many seconds the tests may take without a mutant, where they ran
/// before: what they left in the project can have them wait for ever.
const BASELINE: &str = "SUPERCOV_STRONG_BASELINE_LIMIT";
/// How many mutants a command runs at once, as each driver reads it.
const WORKERS: [&str; 2] = ["SUPERCOV_STRONG_JOBS", "SUPERCOV_STRONG_WORKERS"];

/// A pass's command, as it runs in the project.
pub(crate) struct Command<'a> {
    pub(crate) pass: &'a StrongPass,
    /// The project, as the file system spells it.
    pub(crate) root: &'a Path,
    pub(crate) environment: Vec<(OsString, OsString)>,
    /// Where what it prints in the project is held.
    pub(crate) log: Option<PathBuf>,
    /// How many mutants there are, and how many run at once.
    pub(crate) mutants: usize,
    pub(crate) workers: usize,
    /// Directories of dependencies, linked into a copy.
    pub(crate) linked: &'a [String],
    pub(crate) options: SupervisionOptions,
}

/// How many forks run at once: the first of `names` that says, or one a CPU.
pub(crate) fn workers(names: &[&str], variable: impl Fn(&str) -> Option<String>) -> usize {
    names
        .iter()
        .find_map(|name| variable(name)?.parse().ok())
        .unwrap_or_else(|| std::thread::available_parallelism().map_or(4, usize::from))
        .max(1)
}

/// `text` with each path of the project in it as the copy's. Supercov's own
/// files are the project's.
fn in_copy(text: &OsStr, root: &str, copy: &str) -> OsString {
    let Some(mut rest) = text.to_str() else {
        return text.to_owned();
    };
    let mut said = String::new();
    while let Some((before, after)) = rest.split_once(root) {
        said.push_str(before);
        let another =
            after.starts_with(|next: char| next.is_alphanumeric() || "-_.".contains(next));
        said.push_str(if another || after.starts_with("/.supercov") {
            root
        } else {
            copy
        });
        rest = after;
    }
    said.push_str(rest);
    said.into()
}

impl Command<'_> {
    /// Runs the pass, and returns how its command ended.
    pub(crate) fn run(&self, diagnostics: &mut dyn Write) -> Result<ExecutionResult, String> {
        let supervisor = ProcessSupervisor::new().map_err(|error| error.to_string())?;
        let shared = self.pass.strong.results.with_file_name("copies");
        // fault-site: strong-copies.shared
        fs::create_dir_all(&shared).map_err(|error| format!("{}: {error}", shared.display()))?;
        let started = std::time::Instant::now();
        let ran = self.in_project(&supervisor, &[(SHARED, shared.as_os_str())], diagnostics)?;
        // fault-site: strong-copies.wrote
        let Ok(wrote) = fs::read(shared.join("wrote")) else {
            return Ok(ran);
        };
        let limit = started.elapsed().as_secs() * 3 + 10;
        let limit = OsString::from(limit.to_string());
        let wrote = String::from_utf8_lossy(&wrote);
        let wrote = wrote.split('\0').next().unwrap_or_default();
        let _ = writeln!(
            diagnostics,
            "[supercov] the tests write in the project ({wrote}): mutants run in copies of it"
        );
        let mut count = self.workers.min(self.mutants);
        loop {
            match self.in_copies(&supervisor, &shared, (count, &limit), diagnostics) {
                Ok(ran) => return Ok(ran),
                Err(why) => {
                    let _ = writeln!(
                        diagnostics,
                        "[supercov] {count} {} not run the mutants: {why}",
                        if count == 1 {
                            "copy could"
                        } else {
                            "copies at once could"
                        },
                    );
                }
            }
            if count == 1 {
                break;
            }
            count = 1;
        }
        let _ = writeln!(
            diagnostics,
            "[supercov] the mutants run one at a time in the project; files one leaves there can change what the next one's tests say"
        );
        let [jobs, workers] = WORKERS.map(|name| (name, OsStr::new("1")));
        self.in_project(
            &supervisor,
            &[jobs, workers, (BASELINE, &limit)],
            diagnostics,
        )
    }

    fn in_project(
        &self,
        supervisor: &ProcessSupervisor,
        variables: &[(&str, &OsStr)],
        diagnostics: &mut dyn Write,
    ) -> Result<ExecutionResult, String> {
        let mut environment = self.environment.clone();
        set(&mut environment, variables);
        let arguments = self.pass.command.iter().map(OsString::from).collect();
        let cwd = self.root.to_owned();
        self.execute(
            supervisor,
            arguments,
            cwd,
            environment,
            self.log.clone(),
            diagnostics,
        )
    }

    /// Runs the mutants in `count` copies at once. An error says why they
    /// cannot, and none was judged.
    fn in_copies(
        &self,
        supervisor: &ProcessSupervisor,
        shared: &Path,
        (count, limit): (usize, &OsStr),
        diagnostics: &mut dyn Write,
    ) -> Result<ExecutionResult, String> {
        let here = shared.join(count.to_string());
        let claims = here.join("claims");
        // fault-site: strong-copies.claims
        fs::create_dir_all(&claims).map_err(|error| format!("{}: {error}", claims.display()))?;
        let names = (0..count).map(|number| number.to_string());
        let names = names.chain(["clean".to_owned()]).collect::<Vec<_>>();
        let asked = Asked {
            linked: self.linked,
            kept: &["build", "dist"],
        };
        let copies = crate::threads::parallel_map_up_to(&names, names.len(), |name| {
            let copy = here.join(format!("copy-{name}"));
            let copy = crate::workspace::copy_into(self.root, &copy, asked);
            copy.map_err(|error| error.to_string())
        });
        let mut copies = copies.into_iter().collect::<Result<Vec<_>, _>>()?;
        let clean = copies.pop().unwrap_or_default();
        let ran = std::thread::scope(|scope| {
            let commands = copies.iter().enumerate().map(|(number, copy)| {
                let (here, clean) = (&here, &clean);
                crate::threads::spawn_scoped(scope, move || {
                    let mut said = Vec::new();
                    let place = (here.as_path(), clean.as_path(), count, limit);
                    let ran = self.in_a_copy(supervisor, number, copy, place, &mut said);
                    if !here.join(format!("ready-{number}")).exists() {
                        // The others wait for it.
                        let why = "the command ended before its tests ran there";
                        // fault-site: strong-copies.refused
                        let _ = crate::fault_fs::open_with(
                            std::fs::OpenOptions::new().write(true).create_new(true),
                            here.join("refused"),
                        )
                        .and_then(|mut file| fs::write_all(&mut file, why.as_bytes()));
                    }
                    (ran, said)
                })
            });
            let commands = commands.collect::<Vec<_>>();
            let commands = commands.into_iter();
            let ended =
                commands.map(|command| command.join().unwrap_or_else(crate::threads::rethrow));
            ended.collect::<Vec<_>>()
        });
        let ended = ran.into_iter().map(|(ran, said)| {
            let _ = diagnostics.write_all(&said);
            ran
        });
        let ended = ended.collect::<Result<Vec<_>, _>>()?;
        // A stop is no refusal: what was judged by then is.
        let interrupted = |ran: &ExecutionResult| ran.interrupted_signal.is_some();
        let stopped = self.stopped() | ended.iter().any(interrupted);
        // fault-site: strong-copies.read-refused
        let refused = fs::read(here.join("refused")).ok();
        if let Some(why) = refused.filter(|_| !stopped) {
            return Err(String::from_utf8_lossy(&why).into_owned());
        }
        let ended = ended.into_iter();
        let ended = ended.max_by_key(|ran| (interrupted(ran), ran.exit_code != 0));
        ended.ok_or("there are none".into())
    }

    /// Whether the pass was told to stop.
    fn stopped(&self) -> bool {
        let results = &self.pass.strong.results;
        results
            .with_file_name(crate::strong_driver::STOPPED_AT)
            .exists()
    }

    fn in_a_copy(
        &self,
        supervisor: &ProcessSupervisor,
        number: usize,
        copy: &Path,
        (here, clean, count, limit): (&Path, &Path, usize, &OsStr),
        diagnostics: &mut dyn Write,
    ) -> Result<ExecutionResult, String> {
        let name = copy.to_string_lossy();
        // The project as the command may spell it, and as the system does.
        let mut spelled = vec![
            self.root.to_string_lossy(),
            self.pass.root.to_string_lossy(),
        ];
        spelled.dedup();
        let moved = |text: &OsStr| {
            spelled
                .iter()
                .fold(text.to_owned(), |text, root| in_copy(&text, root, &name))
        };
        let arguments = self.pass.command.iter().map(|part| moved(OsStr::new(part)));
        let variables = self.environment.iter();
        let variables = variables.map(|(name, value)| (name.clone(), moved(value)));
        let mut environment = variables.collect::<Vec<_>>();
        let number_of = OsString::from(format!("{number}/{count}"));
        set(
            &mut environment,
            &[
                (SHARED, here.as_os_str()),
                (COPY, &number_of),
                (ROOT, copy.as_os_str()),
                (CLEAN, clean.as_os_str()),
                (BASELINE, limit),
            ],
        );
        let log = self
            .pass
            .strong
            .results
            .with_file_name(format!("copy-{count}-{number}.log"));
        self.execute(
            supervisor,
            arguments.collect(),
            copy.to_owned(),
            environment,
            Some(log),
            diagnostics,
        )
    }

    fn execute(
        &self,
        supervisor: &ProcessSupervisor,
        mut arguments: Vec<OsString>,
        cwd: PathBuf,
        environment: Vec<(OsString, OsString)>,
        captured_output: Option<PathBuf>,
        diagnostics: &mut dyn Write,
    ) -> Result<ExecutionResult, String> {
        let program = arguments.remove(0);
        let plan = ExecutionPlan {
            preparation: Vec::new(),
            test: ExecutionPhase {
                name: "strong".into(),
                kind: PhaseKind::Test,
                command: CommandSpec {
                    program,
                    arguments,
                    cwd,
                    environment: Some(environment),
                    captured_output,
                    keep_failed_output: false,
                    console: None,
                },
            },
        };
        execute_plan_with_supervisor(supervisor, &plan, self.options, diagnostics, |_, _| Ok(()))
            .map_err(|error| error.to_string())
    }
}

/// `environment` with `variables`, in place of what it says of them.
fn set(environment: &mut Vec<(OsString, OsString)>, variables: &[(&str, &OsStr)]) {
    environment.retain(|(name, _)| variables.iter().all(|(other, _)| name != other));
    let variables = variables.iter();
    environment.extend(variables.map(|(name, value)| ((*name).into(), (*value).to_owned())));
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::strong_driver::{STOPPED_AT, StrongRun};

    /// A project, and what a pass over it said.
    struct Project(PathBuf);

    impl Drop for Project {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    impl Project {
        fn new(label: &str) -> Self {
            let root = std::env::temp_dir().join(format!(
                "supercov-strong-copies-{label}-{}-{:?}",
                std::process::id(),
                std::thread::current().id()
            ));
            let _ = std::fs::remove_dir_all(&root);
            std::fs::create_dir_all(root.join(".supercov/pass")).unwrap();
            std::fs::create_dir_all(root.join("target")).unwrap();
            std::fs::write(root.join("a.txt"), "a").unwrap();
            Self(root.canonicalize().unwrap())
        }

        fn at(&self, path: &str) -> PathBuf {
            self.0.join(path)
        }

        /// Runs `script` as the pass's command with `mutants` mutants, two at
        /// a time. Each command says a line in `said`.
        fn run(&self, mutants: usize, script: &str) -> (Result<ExecutionResult, String>, String) {
            let script = format!("say() {{ echo \"$1\" >> \"$SAID\"; }}\n{script}");
            let project = self.at("a.txt").display().to_string();
            self.run_as(mutants, &["sh", "-c", &script, "sh", &project])
        }

        fn run_as(
            &self,
            mutants: usize,
            command: &[&str],
        ) -> (Result<ExecutionResult, String>, String) {
            let pass = StrongPass {
                root: self.0.clone(),
                command: command.iter().map(|part| (*part).to_owned()).collect(),
                run_id: "r".into(),
                watchdog_program: None,
                strong: StrongRun {
                    plan: self.at(".supercov/pass/plan.json"),
                    results: self.at(".supercov/pass/results.jsonl"),
                },
            };
            let command = Command {
                pass: &pass,
                root: &self.0,
                environment: [
                    ("PATH", std::env::var("PATH").unwrap()),
                    ("SAID", self.at(".supercov/said").display().to_string()),
                    ("THERE", self.0.display().to_string()),
                ]
                .map(|(name, value)| (name.into(), value.into()))
                .to_vec(),
                log: None,
                mutants,
                workers: 2,
                linked: &[],
                options: SupervisionOptions::default(),
            };
            let mut diagnostics = Vec::new();
            let ran = command.run(&mut diagnostics);
            (ran, String::from_utf8(diagnostics).unwrap())
        }

        /// What the commands said, in order of the lines.
        fn said(&self) -> Vec<String> {
            let said = std::fs::read_to_string(self.at(".supercov/said")).unwrap_or_default();
            let mut said = said.lines().map(str::to_owned).collect::<Vec<_>>();
            said.sort();
            said
        }
    }

    /// The first command says its tests wrote; what a copy's does is `copy`.
    fn writing(copy: &str) -> String {
        format!(
            "if [ -n \"$SUPERCOV_STRONG_COPY\" ]; then\n{copy}\n\
             elif [ -n \"$SUPERCOV_STRONG_SHARED\" ]; then printf 'out.txt\\0t' > \"$SUPERCOV_STRONG_SHARED/wrote\"\n\
             else say \"alone $SUPERCOV_STRONG_JOBS $SUPERCOV_STRONG_WORKERS\"; exit 7; fi"
        )
    }

    const READY: &str = ": > \"$SUPERCOV_STRONG_SHARED/ready-${SUPERCOV_STRONG_COPY%/*}\"";

    #[test]
    fn a_pass_whose_tests_write_nothing_is_its_one_command() {
        let project = Project::new("quiet");
        let (ran, said) = project.run(9, "say once; exit 3");
        assert_eq!(ran.unwrap().exit_code, 3);
        assert_eq!((said.as_str(), project.said()), ("", vec!["once".into()]));
        let shared = "fs.create_dir_all#strong-copies.shared";
        let (ran, _) = crate::fault::during(shared, || project.run(9, "say never"));
        assert!(ran.unwrap_err().contains("copies"));
        assert_eq!(project.said(), ["once"]);
    }

    /// Each copy's command runs there, told of its copy wherever the project
    /// is named, and one that fails is the pass's.
    #[test]
    fn a_pass_whose_tests_write_runs_in_copies_at_once() {
        let project = Project::new("copies");
        let script = writing(&format!(
            "[ \"$1\" = \"$PWD/a.txt\" ] && [ \"$THERE\" = \"$PWD\" ] && [ \"$SUPERCOV_STRONG_ROOT\" = \"$PWD\" ] \
             && cmp -s a.txt \"$SUPERCOV_STRONG_CLEAN/a.txt\" && [ -d \"$SUPERCOV_STRONG_SHARED/claims\" ] \
             && say \"copy $SUPERCOV_STRONG_COPY\"\n{READY}\n[ \"$SUPERCOV_STRONG_COPY\" != 0/2 ] || exit 4"
        ));
        let (ran, said) = project.run(9, &script);
        assert_eq!(ran.unwrap().exit_code, 4, "{said}");
        assert!(said.contains("write in the project (out.txt)"), "{said}");
        assert_eq!(project.said(), ["copy 0/2", "copy 1/2"]);
        // No more copies than mutants.
        let project = Project::new("one");
        let (ran, _) = project.run(1, &script);
        assert_eq!(ran.unwrap().exit_code, 0);
        assert_eq!(project.said(), ["copy 0/1"]);
    }

    /// Tests that fail in several copies at once run in one, and those that
    /// fail there in the project, one mutant at a time.
    #[test]
    fn a_pass_whose_tests_fail_in_copies_runs_one_mutant_at_a_time() {
        let project = Project::new("beside");
        let refuse = "printf 't fails there' > \"$SUPERCOV_STRONG_SHARED/refused\"";
        let script = writing(&format!(
            "{READY}\n[ \"$SUPERCOV_STRONG_COPY\" = 0/1 ] && say one || {refuse}"
        ));
        let (ran, said) = project.run(9, &script);
        assert_eq!(ran.unwrap().exit_code, 0);
        assert!(
            said.contains("2 copies at once could not run the mutants: t fails there"),
            "{said}"
        );
        assert_eq!(project.said(), ["one"]);
        // Neither do they in one; and a command that ends before it says
        // whether they do stands for one where they do not.
        for (label, copy) in [("refused", refuse), ("ended", ":")] {
            let project = Project::new(label);
            let (ran, said) = project.run(9, &writing(copy));
            assert_eq!(ran.unwrap().exit_code, 7);
            assert!(
                said.contains("1 copy could not run the mutants") && said.contains("one at a time"),
                "{said}"
            );
            assert_eq!(project.said(), ["alone 1 1"]);
        }
        // A pass that was told to stop starts nothing more.
        let project = Project::new("stopped");
        std::fs::write(project.at(".supercov/pass").join(STOPPED_AT), "1").unwrap();
        let (ran, _) = project.run(9, &writing(&format!("{refuse}; exit 5")));
        assert_eq!(ran.unwrap().exit_code, 5);
        assert!(project.said().is_empty());
    }

    /// Copies that cannot be made, or in which the command cannot start,
    /// leave the project.
    #[test]
    fn a_pass_without_copies_runs_in_the_project() {
        // One fails, and the next to try is one copy.
        for fault in [
            "fs.create_dir_all#strong-copies.claims",
            "fs.create_dir_all#workspace.copy-into.create-dir-all",
        ] {
            let project = Project::new("faults");
            let copy = format!("{READY}; say \"$SUPERCOV_STRONG_COPY\"");
            let (ran, said) = crate::fault::during(fault, || project.run(9, &writing(&copy)));
            assert_eq!(ran.unwrap().exit_code, 0, "{said}");
            assert!(said.contains("2 copies at once could not run"), "{said}");
            assert_eq!(project.said(), ["0/1"]);
        }
        // `target` is not in a copy.
        let project = Project::new("program");
        let program = project.at("target/tests");
        std::fs::write(
            &program,
            format!("#!/bin/sh\nsay() {{ :; }}\n{}\n", writing(":")),
        )
        .unwrap();
        std::fs::set_permissions(
            &program,
            std::os::unix::fs::PermissionsExt::from_mode(0o755),
        )
        .unwrap();
        let (ran, said) = project.run_as(9, &["target/tests"]);
        assert_eq!(ran.unwrap().exit_code, 7, "{said}");
        // No mutants, no copies.
        let project = Project::new("none");
        let (ran, said) = project.run(0, &writing(READY));
        assert_eq!(ran.unwrap().exit_code, 0);
        assert!(said.contains("0 copies at once could not run"), "{said}");
    }

    #[test]
    fn the_project_s_paths_are_the_copy_s_there() {
        let there = |text: &str| in_copy(OsStr::new(text), "/p", "/p/.supercov/c");
        for (text, moved) in [
            ("-q", "-q"),
            ("/p", "/p/.supercov/c"),
            ("/p/a:/p/b", "/p/.supercov/c/a:/p/.supercov/c/b"),
            (
                "/p/.supercov/x:/project:/p-2:/p.d:/p_1",
                "/p/.supercov/x:/project:/p-2:/p.d:/p_1",
            ),
        ] {
            assert_eq!(there(text), moved);
        }
        let bytes = <OsStr as std::os::unix::ffi::OsStrExt>::from_bytes(b"/p\xff");
        assert_eq!(in_copy(bytes, "/p", "/c"), bytes);
    }

    #[test]
    fn a_pass_runs_as_many_forks_as_it_is_told_or_one_a_cpu() {
        let told = |value: &'static str| move |name: &str| (name == "B").then(|| value.to_owned());
        assert_eq!(workers(&["A", "B"], told("3")), 3);
        assert_eq!(workers(&["B"], told("0")), 1);
        assert!(workers(&["B"], told("many")) >= 1);
        assert_eq!(workers(&["A"], told("3")), workers(&[], told("3")));
    }
}
