//! The pass with a stand-in for .NET: one script is the compiler that
//! Supercov asks, and the process that runs the tests.
use std::os::unix::fs::PermissionsExt;

use super::*;
use crate::strong_driver::StrongRun;

/// What a process of tests says where a test here does not say otherwise: it
/// has what the runs without a mutant recorded, and no test finds a mutant.
const USUAL: &str = r#"
*'"do":"record"'*'"opposite":true'*|*'"opposite":true'*'"do":"record"'*) to=${asked#*'"to":"'}; cp "$HERE/opposite.json" "${to%%'"'*}"; echo '{}' ;;
*'"do":"record"'*) to=${asked#*'"to":"'}; cp "$HERE/own.json" "${to%%'"'*}"; echo '{}' ;;
*'"do":"ready"'*) echo '{"twice":true}' ;;
*) echo '{"ran":1}' ;;"#;

/// The command of a pass that builds: it leaves what a build of each project
/// in `builds` does.
const BUILD: &str = r#"
here=$(pwd -P)
cp -R builds made
for at in made/*; do
  sed "s#HERE#$here#g" "$at/map.json" > "$at/new" && mv "$at/new" "$at/map.json"
  printf '%s\n%s\n' "$here/$at/map.json" "$here/$at/out" > "$SUPERCOV_CSHARP_RUN/projects/${at##*/}"
done
"#;

struct Stage {
    pass: StrongPass,
    work: PathBuf,
    directory: PathBuf,
}

impl Drop for Stage {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.directory);
    }
}

fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

/// A project with one source file, and a pass over `mutants`.
fn stage(command: &[&str], tests: &Value, mutants: &Value) -> Stage {
    let made = tempfile::tempdir().unwrap().keep();
    let directory = canonicalize_simplified(&made).unwrap();
    let root = directory.join("project");
    let work = root.join(".supercov/strong/pass");
    write(&root.join("Shop.cs"), "class Shop;\n");
    let plan = json!({ "tests": tests, "mutants": mutants });
    write(&work.join("plan.json"), &plan.to_string());
    let stage = Stage {
        pass: StrongPass {
            root,
            command: command.iter().map(|word| (*word).to_owned()).collect(),
            run_id: "2026-01-02T00-00-00-000Z".into(),
            watchdog_program: None,
            strong: StrongRun {
                plan: work.join("plan.json"),
                results: work.join("results.jsonl"),
            },
        },
        work,
        directory,
    };
    stage.answers(&[0; 8]);
    stage.process("");
    stage
}

/// A mutant of the source file, by its number: its line is that.
fn mutant(number: usize, tests: &[usize]) -> Value {
    let candidates = tests.iter().map(|test| json!({ "test": test }));
    json!({
        "id": format!("Shop.cs:{number}:1-{number}:2:Kind:other"),
        "file": "Shop.cs",
        "candidates": candidates.collect::<Vec<_>>(),
    })
}

/// What a run of `reach`'s tests recorded, `T.0` and so on, none of which
/// takes any time.
fn recorded(reach: &[&[usize]], more: &Value) -> Value {
    let cases = 0..reach.len();
    let cases = cases.map(
        |index| json!({ "Type": "T", "Method": index.to_string(), "Name": format!("T.{index}") }),
    );
    let mut recorded = json!({
        "cases": cases.collect::<Vec<_>>(),
        "seconds": vec![0.0; reach.len()],
        "turns": vec![0; reach.len()],
        "reach": reach,
        "groups": [],
        "outside": [],
        "failed": [],
    });
    for (name, value) in more.as_object().unwrap() {
        recorded[name] = value.clone();
    }
    recorded
}

impl Stage {
    fn sdk(&self) -> PathBuf {
        self.directory.join("sdk")
    }

    /// Has the compiler answer what it is asked with these codes, in turn.
    fn answers(&self, codes: &[u8]) {
        let number = |of: u8| format!(r"\{of:03o}\000\000\000");
        let answers = codes.iter().zip(1..);
        let answers = answers.map(|(code, of)| number(of) + &number(*code) + &number(2) + "no");
        let answers = number(0).repeat(3) + &answers.collect::<String>();
        let at = self.sdk();
        let roslyn = at.join("sdk/10.0.100/Roslyn/bincore");
        write(&roslyn.join("csc.dll"), "");
        let runs = r#"{"runtimeOptions": {"framework": {"version": "10.0.0"}}}"#;
        write(&roslyn.join("csc.runtimeconfig.json"), runs);
        let runtime = at.join("shared/Microsoft.NETCore.App/10.0.1");
        std::fs::create_dir_all(runtime).unwrap();
        let here = at.display();
        let script = format!(
            "#!/bin/sh\nHERE='{here}'\ncase \"$2\" in\n*csc.dll) exit 0 ;;\n--*) . \"$HERE/process.sh\" ;;\n*) printf '{answers}'; cat > /dev/null ;;\nesac\n"
        );
        write(&at.join("draft"), &script);
        // Written by another process: one that this process has open is held
        // by a child another test starts meanwhile, and cannot be run.
        let copied = std::process::Command::new("cp")
            .args([at.join("draft"), at.join("dotnet")])
            .status();
        assert!(copied.unwrap().success());
        let mode = std::fs::Permissions::from_mode(0o755);
        std::fs::set_permissions(at.join("dotnet"), mode).unwrap();
    }

    /// Has a process of tests answer as `arms` say, of a shell's `case` over
    /// what it is asked, and as usual where none does.
    fn process(&self, arms: &str) {
        let script =
            format!("while IFS= read -r asked; do case \"$asked\" in {arms}{USUAL}\nesac; done\n");
        write(&self.sdk().join("process.sh"), &script);
    }

    fn records(&self, own: &Value, opposite: &Value) {
        write(&self.sdk().join("own.json"), &own.to_string());
        write(&self.sdk().join("opposite.json"), &opposite.to_string());
    }

    /// Has the command leave a build. `with` is what is said of it, and
    /// `libraries` what it runs from, each file with its text.
    fn builds(&self, name: &str, with: &Value, libraries: &[(&str, &str)]) {
        let at = self.pass.root.join("builds").join(name);
        let mut map = json!({
            "project": "HERE/Shop.csproj",
            "framework": "net10.0",
            "assembly": "Shop",
            "tests": false,
            "unmeasured": [],
            "untold": [],
            "files": [{
                "path": "HERE/Shop.cs", "functions": [], "statements": [],
                "branches": [], "decisions": [], "limitations": [],
            }],
            "cases": [],
        });
        for (key, value) in with.as_object().unwrap() {
            map[key] = value.clone();
        }
        write(&at.join("map.json"), &map.to_string());
        let targets = self.sdk().join("sdk/10.0.100/Roslyn");
        let asked = json!({ "targets": targets, "host": "", "request": ["directory"] });
        write(&at.join("map.asked.json"), &asked.to_string());
        for (file, text) in libraries {
            write(&at.join(file), text);
        }
    }

    /// Has the compiler report this of the build with this number.
    fn reports(&self, build: usize, has: &[usize], dropped: &Value) {
        let report = json!({ "has": has, "dropped": dropped });
        let name = format!("csharp/switched-{build}.report.json");
        write(&self.work.join(name), &report.to_string());
    }

    fn run(&self) -> (Result<i32, String>, String) {
        let mut said = Vec::new();
        let ran = run_strong_csharp(&self.pass, &mut said);
        (ran, String::from_utf8(said).unwrap())
    }

    /// The status of each mutant that was judged, by its line, and why.
    fn verdicts(&self) -> BTreeMap<String, (String, String)> {
        let results = std::fs::read_to_string(&self.pass.strong.results).unwrap_or_default();
        let judged = results.lines().map(|line| {
            let judged = serde_json::from_str::<Value>(line).unwrap();
            let text = |name: &str| judged[name].as_str().unwrap_or_default().to_owned();
            let id = text("id");
            let line = id.split(':').nth(1).unwrap_or_default().to_owned();
            (line, (text("status"), text("reason")))
        });
        judged.collect()
    }

    fn judges(&self, expected: &[(&str, &str, &str)]) {
        let judged = self.verdicts();
        let told = judged.iter();
        let told = told.map(|(line, (status, why))| (&**line, &**status, &**why));
        assert_eq!(told.collect::<Vec<_>>(), expected);
    }

    fn stop(&self) {
        std::fs::write(self.work.join(STOPPED_AT), "").unwrap();
    }

    fn pass(&self) -> Pass<'_> {
        let plan = std::fs::read(&self.pass.strong.plan).unwrap();
        let results = std::fs::File::create(&self.pass.strong.results).unwrap();
        let work = self.work.join("csharp");
        std::fs::create_dir_all(&work).unwrap();
        Pass {
            request: &self.pass,
            plan: serde_json::from_slice(&plan).unwrap(),
            work,
            results: Mutex::new(results),
            processes: AtomicUsize::new(0),
        }
    }

    fn tests(&self) -> Tests {
        let directory = self.directory.join("tests");
        std::fs::create_dir_all(&directory).unwrap();
        Tests {
            dotnet: self.sdk().join("dotnet"),
            directory,
            assembly: "Checks".into(),
            own: Vec::new(),
            environment: vec![("PATH".into(), "/bin:/usr/bin".into())],
            logs: self.work.join("csharp"),
        }
    }
}

const GONE: &str = "the code its tests ran on does not have it: measure the run again";

// ---- the copy and its build

/// A command that builds nothing leaves no mutant to try, and each says so.
/// The copy it ran in is there for the next pass, where the command passed.
#[test]
fn a_pass_whose_command_builds_nothing_tries_nothing() {
    let nowhere = json!({ "id": "Shop.cs", "file": "Shop.cs" });
    let mutants = json!([mutant(1, &[]), nowhere]);
    for (command, is_kept) in [("--version", true), ("no-such-command", false)] {
        let stage = stage(&["git", command], &json!([]), &mutants);
        let built = "the copy of the project is not built as it is now: running `git";
        let (ran, said) = stage.run();
        assert_eq!(ran, Ok(0));
        assert!(said.contains(built), "{said}");
        stage.judges(&[("", "error", GONE), ("1", "error", GONE)]);
        let (ran, said) = stage.run();
        assert_eq!((ran, said.contains(built)), (Ok(0), !is_kept), "{said}");
        // The maps of the builds are read again then.
        if is_kept {
            let copy = stage
                .pass
                .root
                .join(".supercov/workspaces/workspace/project");
            let noted = copy.join(".supercov/csharp/maps");
            let map = stage.directory.join("map.json");
            write(&map, "no map");
            write(&noted, &format!("{0}\n{0}\n", map.display()));
            assert!(stage.run().0.unwrap_err().contains("map.json: "));
        }
    }
}

#[test]
fn a_pass_with_nothing_to_judge_is_over_at_once() {
    let decided =
        json!([{ "id": "Shop.cs", "file": "Shop.cs", "decided": { "status": "killed" } }]);
    let nothing = stage(&["false"], &json!([]), &decided);
    assert_eq!(nothing.run(), (Ok(0), String::new()));
    std::fs::write(&nothing.pass.strong.plan, "no plan").unwrap();
    assert!(nothing.run().0.unwrap_err().starts_with("the plan: "));
}

/// Each step on the way to the build failing alone ends the pass.
#[test]
fn a_pass_whose_own_step_fails_says_so() {
    let mutants = json!([mutant(1, &[])]);
    for fault in [
        "fs.canonicalize@1",
        "fs.create_dir_all@1",
        "fs.read_dir#workspace.recover-cached-workspace",
        "fs.read_dir#csharp-project.walk.read-dir",
        "fs.open#integrity.digest-paths",
        "fs.create_dir_all#csharp-run.built-copy.create-dir-all",
        "local-listener",
        "fs.create_dir_all#workspace.walk.create-dir-all",
        "fs.write#csharp-run.number.write",
        "fs.read_dir#csharp-map.read-builds.read-dir",
    ] {
        let stage = stage(&["git", "--version"], &json!([]), &mutants);
        let (ran, said) = crate::fault::during(fault, || stage.run());
        assert!(ran.is_err(), "{fault}: {said}");
        stage.judges(&[]);
    }
    let missing = stage(&["no-such-command"], &json!([]), &mutants);
    assert!(missing.run().0.unwrap_err().contains("no-such-command"));
    // Its results are where they were, and the directory cannot be named.
    let stage = stage(&["git", "--version"], &json!([]), &mutants);
    let named = (2..12).any(|call| {
        let fault = format!("fs.canonicalize@{call}");
        let ran = crate::fault::during(&fault, || stage.run().0);
        ran.is_err_and(|why| why.contains("results.jsonl: "))
    });
    assert!(named);
}

// ---- a build and its tests

const RUNS: (&str, &str) = ("out/Checks.runtimeconfig.json", "{}");

/// A project's library built for two frameworks, its tests for both, a
/// project whose tests never start, and one built for the .NET Framework.
#[test]
fn every_mutant_of_a_build_is_judged_by_the_tests_that_have_it() {
    let tests = json!([
        { "id": "Checks::T.0", "runnable": true },
        { "id": "Checks::T.1", "runnable": true },
        { "id": "Old::T.0", "runnable": true },
        { "id": "Checks::T.2" },
    ]);
    let mutants = json!([
        mutant(1, &[0]),
        mutant(2, &[0]),
        mutant(3, &[0]),
        mutant(4, &[2]),
        mutant(5, &[]),
        mutant(6, &[1]),
        mutant(7, &[0]),
        mutant(8, &[0]),
    ]);
    let stage = stage(&["sh", "-c", BUILD], &tests, &mutants);
    let library = |framework: &str| json!({ "framework": framework });
    let own = |framework: &str| {
        json!({
            "framework": framework, "assembly": "Checks", "tests": true,
            "project": "HERE/Checks.csproj", "files": [],
        })
    };
    stage.builds("0", &library("net8.0"), &[("Shop.dll", "8")]);
    stage.builds("1", &library("net10.0"), &[("Shop.dll", "10")]);
    let built = [RUNS, ("out/Checks.dll", ""), ("out/Shop.dll", "10")];
    stage.builds("2", &own("net8.0"), &built);
    stage.builds("3", &own("net10.0"), &built);
    let old = json!({
        "framework": "net48", "assembly": "Old", "tests": true,
        "project": "HERE/Old.csproj", "files": [],
    });
    stage.builds("4", &old, &[("out/Old.dll", "")]);
    let refused = json!([[3, "CS1: no"]]);
    stage.reports(1, &[1, 2, 3, 4, 5, 6, 8], &refused);
    // The builds that share a name are told apart where they are read again.
    for build in [2, 3, 4] {
        stage.reports(build, &[], &json!([]));
    }
    let failed = json!({ "failed": ["T.1"] });
    let own = recorded(&[&[1, 2, 8], &[]], &failed);
    stage.records(&own, &own);
    stage.process(
        r#"*'"mutant":2,'*) echo '{"ran":1,"killer":"T.0","why":"not equal","sure":"yes"}' ;;
*'"mutant":8,'*) echo '{"ran":1,"killer":"T.0","sure":"no"}' ;;"#,
    );
    let (ran, said) = stage.run();
    assert_eq!(ran, Ok(0), "{said}");
    for expected in [
        "Old: its tests do not run with mutants: they are built for net48, and mutants run on .NET 5 and later",
        "Checks: 1 test(s) that passed in the run fail in this pass without a mutant, and find none, such as T.1",
        "strong pass: 8 mutant(s) in one build",
    ] {
        assert!(said.contains(expected), "{said}");
    }
    let old = "the tests of Old do not run with mutants: they are built for net48, and mutants run on .NET 5 and later";
    stage.judges(&[
        ("1", "survived", ""),
        ("2", "killed", "not equal"),
        ("3", "unviable", "CS1: no"),
        ("4", "error", old),
        ("5", "survived", "no test evaluates it"),
        ("6", "error", "its tests fail in this pass without it too"),
        ("7", "error", GONE),
        (
            "8",
            "error",
            "its tests fail with it and without it, T.0 the last of them",
        ),
    ]);
}

/// A project that does not compile with its mutants has its tests tried
/// without them, and the mutants are errors either way.
#[test]
fn a_project_that_does_not_compile_with_its_mutants_says_so() {
    let mutants = json!([mutant(1, &[0])]);
    let tests = json!([{ "id": "Checks::T.0", "runnable": true }]);
    let why = "its project does not compile with its mutants: no";
    for (codes, is_lost) in [([1, 0], false), ([1, 1], true)] {
        let stage = stage(&["sh", "-c", BUILD], &tests, &mutants);
        let own = json!({ "assembly": "Checks", "tests": true });
        stage.builds("0", &own, &[RUNS, ("out/Checks.dll", "")]);
        stage.answers(&codes);
        stage.reports(0, &[], &json!([]));
        let none = recorded(&[&[]], &json!({}));
        stage.records(&none, &none);
        let (ran, said) = stage.run();
        assert_eq!(ran, Ok(0));
        let lost = "its tests do not run with mutants: ";
        assert_eq!(said.contains(lost), is_lost, "{said}");
        stage.judges(&[("1", "error", why)]);
    }
}

/// The tests of a project that have none of the measured code beside them,
/// and those whose library cannot be put there.
#[test]
fn tests_that_cannot_be_readied_are_lost() {
    let mutants = json!([mutant(1, &[0])]);
    let tests = json!([{ "id": "Checks::T.0", "runnable": true }]);
    let own = json!({ "assembly": "Checks", "tests": true });
    let alone = stage(&["sh", "-c", BUILD], &tests, &mutants);
    alone.builds("0", &own, &[RUNS]);
    let asked = alone.pass.root.join("builds/0/map.asked.json");
    std::fs::remove_file(&asked).unwrap();
    let (ran, said) = alone.run();
    assert_eq!(ran, Ok(0));
    let lost = "what its build asked of the compiler is not kept";
    assert!(said.contains(lost), "{said}");
    // An SDK that is gone, with none in its place that is asked for.
    let asks = |targets: &str| {
        let service = Service::start(&alone.directory, &alone.directory, &alone.work).unwrap();
        let map = alone.directory.join("map.json");
        let asked = json!({ "targets": targets, "host": "", "request": [] });
        write(&map.with_extension("asked.json"), &asked.to_string());
        service.without_an_sdk();
        service.dotnet(&map)
    };
    assert!(asks("gone").unwrap_err().contains("no C# compiler in gone"));

    let full = stage(&["sh", "-c", BUILD], &tests, &mutants);
    full.builds("0", &own, &[RUNS, ("out/Checks.dll", "")]);
    full.reports(0, &[1], &json!([]));
    let fault = "fs.create_dir_all#csharp-strong.copy-directory.create@2";
    let (ran, said) = crate::fault::during(fault, || full.run());
    assert_eq!(ran, Ok(0));
    assert!(said.contains("out.supercov: injected fault"), "{said}");
}

/// A library that a build changed after it was compiled is the one for the
/// tests' own framework, or the last where none is.
#[test]
fn a_changed_library_is_told_by_its_framework() {
    let stage = stage(&["false"], &json!([]), &json!([]));
    let build = |name: &str, framework: &str, more: &Value| {
        let mut with = json!({ "framework": framework });
        for (key, value) in more.as_object().unwrap() {
            with[key] = value.clone();
        }
        let files = [("Shop.dll", name), ("out/Shop.dll", "changed")];
        stage.builds(name, &with, &files);
        let at = stage.pass.root.join("builds").join(name);
        (at.join("map.json"), at.join("out"))
    };
    let tests = json!({ "assembly": "Checks", "tests": true, "project": "Checks.csproj" });
    for (framework, expected) in [("net8.0", 0), ("net9.0", 1)] {
        let maps = [
            build("0", "net8.0", &json!({})),
            build("1", "net10.0", &json!({})),
            build("2", framework, &tests),
        ];
        let builds = crate::csharp_map::read_maps(&maps).unwrap();
        let suites = suites(&builds);
        assert_eq!(suites.len(), 1);
        assert_eq!(suites[0].uses, [expected], "{framework}");
    }
}

/// A pass that is told to stop says nothing of the mutants it has left,
/// whenever that is.
#[test]
fn a_pass_that_is_stopped_leaves_the_rest() {
    let mutants = json!([mutant(1, &[0])]);
    let tests = json!([{ "id": "Checks::T.0", "runnable": true }]);
    for at in ["before", "record", "run"] {
        let stage = stage(&["sh", "-c", BUILD], &tests, &mutants);
        let own = json!({ "assembly": "Checks", "tests": true });
        stage.builds("0", &own, &[RUNS, ("out/Checks.dll", "")]);
        stage.reports(0, &[1], &json!([]));
        let own = recorded(&[&[1]], &json!({}));
        stage.records(&own, &own);
        if at == "before" {
            stage.stop();
        }
        let marker = stage.work.join(STOPPED_AT);
        let marker = marker.display();
        stage.process(&format!(
            "*'\"do\":\"{at}\"'*) : > '{marker}'; exec sleep 60 ;;"
        ));
        assert_eq!(stage.run().0, Ok(0));
        stage.judges(&[]);
    }
    // One that ends as it is stopped is not judged either.
    let stage = stage(&["false"], &tests, &mutants);
    let pass = stage.pass();
    let own = stage.tests();
    let project = project(&own, 1, Choice::default());
    stage.stop();
    pass.record(&pass.plan.mutants[0], &verdict("survived", None));
    let queue = Queue(Mutex::new(vec![VecDeque::new()]));
    let job = || Job {
        number: 1,
        project: 0,
        left: Vec::new(),
        tests: 0,
        spent: Duration::ZERO,
    };
    queue.add(job());
    queue.run(&pass, &[project]);
    assert_eq!(queue.waiting(), 1);
    stage.judges(&[]);
}

#[test]
fn a_plan_without_mutants_has_none_waiting() {
    let stage = stage(&["false"], &json!([]), &json!([]));
    let queue = Queue::of(&stage.pass(), &Switched::default(), &[], &[]);
    assert_eq!(queue.waiting(), 0);
}

// ---- the list of a run's mutants

/// What the compiler lists of a build's mutants is all there is of them, and
/// a build that nothing was kept of has no list.
#[test]
fn a_build_s_mutants_are_those_its_compiler_lists() {
    let stage = stage(&["false"], &json!([]), &json!([]));
    stage.builds("0", &json!({}), &[]);
    let at = stage.pass.root.join("builds/0");
    let map = at.join("map.json");
    let text = std::fs::read_to_string(&map).unwrap();
    let here = stage.pass.root.display().to_string();
    write(&map, &text.replace("HERE", &here));
    let builds = crate::csharp_map::read_maps(&[(map, at.join("out"))]).unwrap();
    let run = stage.directory.join("run");
    std::fs::create_dir(&run).unwrap();
    let service = Service::start(&stage.pass.root, &stage.pass.root, &run).unwrap();
    let measured = BTreeMap::from([("Shop.cs".to_owned(), BTreeSet::new())]);
    let list = |builds: &[Build]| {
        crate::csharp_mutants::list(&service, &stage.pass.root, builds, &measured)
            .map(|mutants| mutants.values().map(Vec::len).collect::<Vec<_>>())
    };
    assert_eq!(list(&[]), Ok(vec![]));
    let path = format!("{here}/Shop.cs");
    for (listed, expected) in [(json!({}), vec![]), (json!({ path: [] }), vec![0])] {
        write(&at.join("map.mutants.json"), &listed.to_string());
        assert_eq!(list(&builds), Ok(expected));
    }
    std::fs::remove_file(at.join("map.asked.json")).unwrap();
    let why = list(&builds).unwrap_err();
    assert!(
        why.ends_with("its mutants: what its build asked of the compiler is not kept"),
        "{why}"
    );
}

#[test]
fn a_fallback_must_be_measured_in_every_build_that_lists_the_mutant() {
    let stage = stage(&["false"], &json!([]), &json!([]));
    let root = &stage.pass.root;
    write(&root.join("Shop.cs"), "x ?? 0;");
    let path = root.join("Shop.cs").display().to_string();
    let arms = json!([{
        "kind": "logical-value", "start": 0, "end": 6, "fallback": 5,
        "arms": [[0, "null", "null"], [1, "value", "not null"]]
    }, { "kind": "optional-chain", "start": 0, "end": 2, "arms": [] }]);
    let mut maps = vec![];
    for (name, branches) in [("0", arms), ("1", json!([]))] {
        let file = json!({
            "path": path, "functions": [], "statements": [],
            "branches": branches, "decisions": [], "limitations": []
        });
        stage.builds(name, &json!({"files": [file]}), &[]);
        let at = root.join("builds").join(name);
        maps.push((at.join("map.json"), at.join("out")));
    }
    let builds = crate::csharp_map::read_maps(&maps).unwrap();
    let run = stage.directory.join("run");
    std::fs::create_dir(&run).unwrap();
    let service = Service::start(root, root, &run).unwrap();
    let branch = |count: usize, recorded| {
        let found = json!({ (path.clone()): [[5, 6, 1, 6, 1, 7, "NumberLiteral", "1", false, false, 5, 5]] });
        for (map, _) in &maps[..count] {
            write(&map.with_extension("mutants.json"), &found.to_string());
        }
        let measured = BTreeMap::from([("Shop.cs".to_owned(), recorded)]);
        let listed =
            crate::csharp_mutants::list(&service, root, &builds[..count], &measured).unwrap();
        listed["Shop.cs"][0].branch.clone()
    };
    let id =
        crate::go_instrumenter::stable_obligation_id("csharp", "Shop.cs", "logical-value", 0, 6);
    let measured = BTreeSet::from([format!("{id}:null")]);
    assert_eq!(branch(1, BTreeSet::new()), None);
    assert_eq!(branch(1, measured.clone()).unwrap().id, id);
    assert_eq!(branch(2, measured), None);
}

/// A copy that has none of the files as the project has them now is not
/// asked for anything.
#[test]
fn a_project_that_changed_as_a_whole_has_no_list() {
    let stage = stage(&["git", "--version"], &json!([]), &json!([mutant(1, &[])]));
    assert_eq!(stage.run().0, Ok(0));
    write(&stage.pass.root.join("Shop.cs"), "class Shop2;\n");
    let measured = BTreeMap::from([("Shop.cs".to_owned(), BTreeSet::new())]);
    let listed = crate::csharp_mutants::list_mutants(&stage.pass.root, &measured);
    assert_eq!(listed.changed, ["Shop.cs"]);
    let nowhere = stage.directory.join("nowhere");
    let made = crate::fault::during("fs.write#csharp-tools.home", || {
        crate::csharp_tools::own_directory(&nowhere)
    });
    assert!(made.is_err());
}

// ---- the tests without a mutant

#[test]
fn tests_that_cannot_be_recorded_say_why() {
    let stage = stage(&["false"], &json!([]), &json!([]));
    let pass = stage.pass();
    let tests = stage.tests();
    let one = recorded(&[&[]], &json!({}));
    let recorded_as = |arms: &str, opposite: &Value| {
        stage.process(arms);
        stage.records(&one, opposite);
        Project::recorded(&pass, &tests).map(drop).unwrap_err()
    };
    let record = |does: &str| format!("*'\"do\":\"record\"'*) {does} ;;");
    let hangs = record(r#"echo '{"hangs":""}'"#);
    assert_eq!(recorded_as(&hangs, &one), "they do not end");
    let ends = record("echo 'no .NET' >&2; exit 1");
    let why = "their process ended: no .NET";
    assert_eq!(recorded_as(&ends, &one), why);
    let second = "*'\"opposite\":true'*) echo 'no .NET' >&2; exit 1 ;;";
    assert_eq!(recorded_as(second, &one), why);
    let why = "there are other tests each time they are listed";
    assert_eq!(recorded_as("", &recorded(&[], &json!({}))), why);
    assert!(recorded_as("", &json!({})).contains("Checks.opposite.json: "));
    stage.stop();
    let waits = record("exec sleep 60");
    assert_eq!(recorded_as(&waits, &one), "the pass was stopped");
}

// ---- one mutant

/// Two tests, `T.0` and `T.1`, that a mutant is tried with as `choice` says.
fn project(tests: &Tests, mutants: usize, choice: Choice) -> Project<'_> {
    let own = recorded(&[&[], &[]], &json!({}));
    let own = serde_json::from_value::<Recorded>(own).unwrap();
    let named = own.cases.iter().zip(0..);
    Project {
        tests,
        named: named.map(|(case, at)| (case.name.clone(), at)).collect(),
        cases: own.cases,
        file: PathBuf::from("own.json"),
        usual: Mutex::new(own.seconds.clone()),
        seconds: own.seconds,
        turns: own.turns,
        groups: Vec::new(),
        choices: vec![choice; mutants + 1],
        known: Vec::new(),
        alone: AtomicBool::new(false),
        killers: Mutex::default(),
    }
}

/// What came of one mutant.
#[derive(Debug)]
struct Tried {
    found: Option<(Found, u64)>,
    /// Its process is there for the next one.
    is_kept: bool,
    /// The tests turned out to be set up once in a process.
    alone: bool,
}

/// Tries a mutant with a process that answers as `arms` say. `all` where it
/// is in code that runs once, `alone` where such code cannot be had twice.
fn tried(arms: &str, all: bool, alone: bool, stopped: bool) -> Tried {
    let stage = stage(&["false"], &json!([]), &json!([mutant(1, &[0])]));
    stage.process(arms);
    let pass = stage.pass();
    let tests = stage.tests();
    let likely = vec![0];
    let project = project(&tests, 1, Choice { all, likely });
    project.alone.store(alone, Ordering::Relaxed);
    if stopped {
        stage.stop();
    }
    let mut place = None;
    let found = project.try_one(&pass, 1, &mut place, &Mutex::new(Load::default()));
    Tried {
        found,
        is_kept: place.is_some(),
        alone: project.alone.load(Ordering::Relaxed),
    }
}

fn error(why: &str) -> Option<(Found, u64)> {
    Some((Found::Error(why.into()), 0))
}

const SURVIVED: Option<(Found, u64)> = Some((Found::Survived, 1));
/// The process says this once, whichever process it is.
const ONCE: &str = "if [ -e seen ]; then echo '{\"ran\":1}'; else : > seen; ";

#[test]
fn a_process_that_does_not_get_ready_decides_nothing() {
    let ready = |does: &str, stopped: bool| {
        let arms = format!("*'\"do\":\"ready\"'*) {does} ;;");
        tried(&arms, false, false, stopped).found
    };
    let hangs = ready(r#"echo '{"hangs":""}'"#, false);
    assert_eq!(hangs, error("their process does not start in time"));
    let ends = ready("echo 'no .NET' >&2; exit 1", false);
    assert_eq!(ends, error("their process ended: no .NET"));
    assert_eq!(ready("exec sleep 60", true), None);
    // There is none to start.
    let stage = stage(&["false"], &json!([]), &json!([mutant(1, &[0])]));
    let pass = stage.pass();
    let tests = Tests {
        dotnet: stage.directory.join("gone"),
        ..stage.tests()
    };
    let found = project(&tests, 1, Choice::default()).ready(&pass, false);
    assert!(found.map(drop).unwrap_err().contains("gone: "));
}

#[test]
fn a_process_is_kept_for_the_next_mutant_where_it_can_be() {
    let large = r#"*'"do":"run"'*) echo '{"ran":1,"memory":2000000000}' ;;"#;
    for (arms, all, alone, is_kept) in [
        ("", false, false, true),
        (large, false, false, false),
        // Its code ran in this process, and is not to be had anew in it.
        ("", true, true, false),
        ("", false, true, true),
    ] {
        let tried = tried(arms, all, alone, false);
        assert_eq!(tried.found, SURVIVED);
        assert_eq!(tried.is_kept, is_kept, "{all} {alone}");
    }
    // The first process says that the tests are set up once in each.
    let once = r#"*'"do":"ready"'*) echo '{"twice":false}' ;;"#;
    let learned = tried(once, true, false, false);
    assert_eq!((learned.found, learned.alone), (SURVIVED, true));
    assert!(!learned.is_kept);
}

#[test]
fn a_service_resolution_failure_is_confirmed_without_other_copies_loaded() {
    let failure = r#"echo '{"ran":1,"killer":"T.0","why":"at Microsoft.Extensions.DependencyInjection.ActivatorUtilities.CreateInstance"}'"#;
    let only_shared = format!(
        r#"*'"do":"ready"'*'"single":true'*) private=yes; echo '{{"twice":true}}' ;;
*'"do":"run"'*)
    if [ "$private" = yes ]; then echo '{{"ran":1}}'; else {failure}; fi ;;"#
    );
    for all in [true, false] {
        let answer = tried(&only_shared, all, false, false);
        assert_eq!(answer.found, SURVIVED);
        assert!(!answer.is_kept);
        assert!(!answer.alone);
    }
    // A real failure still counts, including for a suite with a single setup.
    let always = format!(r#"*'"do":"run"'*) {failure} ;;"#);
    for alone in [false, true] {
        let answer = tried(&always, true, alone, false);
        assert!(matches!(answer.found, Some((Found::Killed(..), 1))));
    }
}

#[test]
fn a_mutant_is_tried_again_where_a_try_says_nothing() {
    let run = |does: &str| format!("*'\"do\":\"run\"'*) {does} ;;");
    let undecided = run(&format!("{ONCE}echo '{{\"undecided\":true}}'; fi"));
    assert_eq!(tried(&undecided, false, false, false).found, SURVIVED);
    let stopped = tried(&run("exec sleep 60"), false, false, true);
    assert_eq!(stopped.found, None);
    // Its tests fail without it too, each time it is tried.
    let unsure = run(r#"echo '{"sure":"no","killer":"T.1","failing":["T.0"]}'"#);
    let why = "its tests fail with it and without it, T.1 the last of them";
    for all in [true, false] {
        assert_eq!(tried(&unsure, all, false, false).found, error(why));
    }
}

/// A test that failed in one order can be the only one to catch a different
/// edit. An earlier mutant can also leave the process unable to run it.
#[test]
fn a_control_failure_is_checked_in_a_new_process_and_stays_with_its_mutant() {
    let both = json!([mutant(1, &[0]), mutant(2, &[1])]);
    let stage = stage(&["false"], &json!([]), &both);
    stage.process(
        r#"*'"known":["T.1"]'*) echo '{"ran":1}' ;;
*'"mutant":1,'*) used=yes; echo '{"sure":"no","killer":"T.1","failing":["T.1"]}' ;;
*'"mutant":2,'*)
    if [ "$used" = yes ]; then
        echo '{"sure":"no","killer":"T.1","failing":["T.1"]}'
    else
        echo '{"sure":"yes","killer":"T.1","ran":1}'
    fi ;;"#,
    );
    let pass = stage.pass();
    let tests = stage.tests();
    let load = Mutex::new(Load::default());
    let project = project(
        &tests,
        2,
        Choice {
            all: true,
            likely: vec![0],
        },
    );
    let mut place = None;
    assert_eq!(project.try_one(&pass, 1, &mut place, &load), SURVIVED);
    assert!(place.is_some());
    let killed = Some((Found::Killed(Some("T.1".into()), None), 1));
    assert_eq!(project.try_one(&pass, 2, &mut place, &load), killed);
}

/// A test that runs out of time may do so without the mutant too, on a
/// machine that has other work.
#[test]
fn a_test_that_is_slower_now_has_more_time() {
    let hangs = |name: &str| format!("echo '{{\"hangs\":\"{name}\"}}'; exit");
    let slower = format!(
        "*'\"mutant\":0,'*) sleep 0.6; echo '{{}}' ;;\n*'\"do\":\"run\"'*) {ONCE}{}; fi ;;",
        hangs("T.0")
    );
    assert_eq!(tried(&slower, false, false, false).found, SURVIVED);
    for (name, why) in [
        ("T.0", "T.0 did not end in time"),
        ("T.9", "T.9 did not end in time"),
        ("", "what runs outside the tests did not end in time"),
    ] {
        let arms = format!(
            "*'\"mutant\":0,'*) echo '{{}}' ;;\n*'\"do\":\"run\"'*) {} ;;",
            hangs(name)
        );
        let found = tried(&arms, false, false, false).found;
        assert_eq!(found, Some((Found::Timeout(why.into()), 1)));
    }
    // Another mutant found that out meanwhile.
    let stage = stage(&["false"], &json!([]), &json!([]));
    let pass = stage.pass();
    let tests = stage.tests();
    let project = project(&tests, 0, Choice::default());
    held(&project.usual)[0] = 2.0;
    assert!(project.is_slower(&pass, Some("T.0"), &[0.0, 0.0]));
    assert_eq!(pass.processes.load(Ordering::Relaxed), 0);
}

#[test]
fn a_mutant_is_named_by_the_test_that_found_it() {
    let run = |answer: &str| {
        let arms = format!("*'\"do\":\"run\"'*) echo '{answer}' ;;");
        tried(&arms, false, false, false).found.unwrap().0
    };
    let unknown = run(r#"{"ran":1,"killer":"T.9","sure":"yes"}"#);
    assert_eq!(unknown, Found::Killed(Some("T.9".into()), None));
    let outside = run(r#"{"ran":1,"error":"the assembly has no tests"}"#);
    let why = "the assembly has no tests".to_owned();
    assert_eq!(outside, Found::Killed(None, Some(why)));

    let ids = [
        "Checks::T.0",
        "Checks::T.10",
        "Checks::T.1(a: 1)",
        "Checks::T.2 [1]",
    ];
    let tests = ids.map(|id| json!({ "id": id }));
    let stage = stage(&["false"], &json!(tests), &json!([]));
    let pass = stage.pass();
    let tests = stage.tests();
    let project = project(&tests, 0, Choice::default());
    for (name, expected) in [
        ("T.0", "Checks::T.0"),
        // Named otherwise here than in the run: its method is the same.
        ("T.0(b)", "Checks::T.0"),
        ("T.1(a: 2)", "Checks::T.1(a: 1)"),
        ("T.2", "Checks::T.2 [1]"),
        ("T.3", "Checks::T.3"),
    ] {
        assert_eq!(project.planned(&pass, name), expected);
    }
}
