//! Mutation testing of a Rust run: cargo-mutants' mutants listed from what
//! the run measured, their weak verdicts, and a strong pass that runs each
//! against its candidate tests from one switched build.
mod common;

use common::Project;
use serde_json::Value;

/// A crate whose tests kill some mutants and miss others, with a doctest, an
/// integration test, untested code and a mutant that does not compile.
fn rust_mutants_project(label: &str) -> Project {
    let project = Project::empty(label);
    project.write(
        "Cargo.toml",
        "[package]\nname = \"mini\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    project.write(
        "src/lib.rs",
        concat!(
            "/// ```\n",
            "/// assert_eq!(mini::double(2), 4);\n",
            "/// ```\n",
            "pub fn double(value: u32) -> u32 {\n",
            "    value * 2\n",
            "}\n",
            "\n",
            "pub fn is_big(value: u32) -> bool {\n",
            "    value > 10\n",
            "}\n",
            "\n",
            "pub fn untested(value: u32) -> u32 {\n",
            "    value + 1\n",
            "}\n",
            "\n",
            "pub fn greet(name: &str) -> String {\n",
            "    let mut out = String::from(\"hi \");\n",
            "    out += name;\n",
            "    out\n",
            "}\n",
            "\n",
            "#[cfg(test)]\n",
            "mod tests {\n",
            "    #[test]\n",
            "    fn big() {\n",
            "        assert!(super::is_big(11));\n",
            "        assert!(!super::is_big(3));\n",
            "    }\n",
            "}\n",
        ),
    );
    project.write(
        "tests/greet.rs",
        "#[test]\nfn greets() {\n    assert_eq!(mini::greet(\"a\"), \"hi a\");\n}\n",
    );
    project.write(".gitignore", "target\n.supercov\n");
    project.git(&["init", "-q"]);
    project
}

/// A project's `.cargo/mutants.toml` says which files cargo-mutants leaves
/// out, and Supercov leaves them out too: a test helper module excluded by
/// name lists no mutant, the rest of the crate lists its own. A config that
/// does not parse leaves out nothing.
#[test]
fn files_cargo_mutants_config_leaves_out_list_no_mutants() {
    let project = rust_mutants_project("rust-mutants-toml");
    project.write(
        "src/lib.rs",
        "mod testkit;\npub use testkit::expect_two;\n\npub fn two() -> u32 {\n    1 + 1\n}\n\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn two() {\n        super::expect_two(super::two());\n    }\n}\n",
    );
    project.write(
        "src/testkit.rs",
        "pub fn expect_two(value: u32) {\n    assert_eq!(value, 2);\n}\n",
    );
    std::fs::remove_file(project.root.join("tests/greet.rs")).unwrap();
    project.write(".cargo/mutants.toml", "exclude_globs = [\"testkit.rs\"]\n");
    project.supercov(&["--", "cargo", "test"]).succeeds();
    let files = |listed: &Value| {
        listed["data"]["mutants"]
            .as_array()
            .unwrap()
            .iter()
            .map(|mutant| mutant["file"].as_str().unwrap().to_owned())
            .collect::<std::collections::BTreeSet<_>>()
    };
    let listed = project
        .supercov(&["runs", "latest", "mutants", "--json", "--limit", "0"])
        .json();
    assert_eq!(
        files(&listed),
        std::collections::BTreeSet::from(["src/lib.rs".to_owned()]),
        "{listed}"
    );
    // `examine_globs` keeps only what it names; a broken config, nothing out.
    for (config, expected) in [
        (
            "examine_globs = [\"src/test*.rs\"]\n",
            vec!["src/testkit.rs"],
        ),
        ("exclude_globs = [", vec!["src/lib.rs", "src/testkit.rs"]),
    ] {
        project.write(".cargo/mutants.toml", config);
        project.supercov(&["--", "cargo", "test"]).succeeds();
        let listed = project
            .supercov(&["runs", "latest", "mutants", "--json", "--limit", "0"])
            .json();
        assert_eq!(
            files(&listed),
            expected.into_iter().map(str::to_owned).collect(),
            "{config}: {listed}"
        );
    }
}

fn strong_of(listed: &Value, id: &str) -> Value {
    listed["data"]["mutants"]
        .as_array()
        .unwrap()
        .iter()
        .find(|mutant| mutant["id"] == id)
        .unwrap_or_else(|| panic!("no {id} in {listed}"))["strong"]
        .clone()
}

/// The mutants are cargo-mutants', by its ids; `mutants test` kills what a
/// test tells apart, keeps what none does, reports what no test runs as no
/// coverage and what does not compile as unviable, and `mutants` then shows
/// each verdict.
#[test]
fn a_rust_run_lists_cargo_mutants_mutants_and_runs_them_from_one_build() {
    let project = rust_mutants_project("strong-rust");
    project.supercov(&["--", "cargo", "test"]).succeeds();

    let weak = project
        .supercov(&["runs", "latest", "mutants", "--json", "--limit", "0"])
        .json();
    assert_eq!(weak["data"]["mutantSet"], "cargo-mutants@27.1.0", "{weak}");
    assert_eq!(weak["data"]["summary"]["mutants"], 17, "{weak}");
    let weak_status = |id: &str| {
        weak["data"]["mutants"]
            .as_array()
            .unwrap()
            .iter()
            .find(|mutant| mutant["id"] == id)
            .unwrap_or_else(|| panic!("no {id} in {weak}"))["status"]
            .clone()
    };
    assert_eq!(
        weak_status("src/lib.rs:13:5-13:14:FnValue:0"),
        "not-reached"
    );
    assert_eq!(
        weak_status("src/lib.rs:18:9-18:11:BinaryOperator:-="),
        "unknown"
    );

    // Two tests at a time, as `SUPERCOV_STRONG_JOBS` asks, with no limit on
    // a mutant's evaluations.
    let ran = project.supercov_with(
        &[
            "runs", "latest", "mutants", "test", "--json", "--budget", "3600",
        ],
        &[
            ("SUPERCOV_STRONG_JOBS", "2"),
            ("SUPERCOV_MUTANT_HIT_LIMIT", "0"),
            ("SUPERCOV_PROGRESS_INTERVAL_MS", "100"),
        ],
    );
    let said = ran.stderr();
    let reply = ran.json();
    let summary = &reply["summary"];
    assert_eq!(summary["error"], 0, "{reply}\n{said}");
    assert!(said.contains("switched"), "{said}");
    // While it builds and runs its baselines it says so, and no time left:
    // the mutants found not to compile then are no pace for the rest.
    let progress = said
        .lines()
        .filter(|line| line.starts_with("[supercov] strong pass: ") && line.contains(" mutants ("))
        .collect::<Vec<_>>();
    assert!(
        progress.iter().any(|line| line.contains("; building ")),
        "{said}"
    );
    // Each says how much of `--budget` is spent: a share that stalls reads
    // apart from a slow one in a CI log.
    assert!(
        progress
            .iter()
            .all(|line| line.contains(" of the 60m00s budget used")),
        "{said}"
    );
    assert!(
        !progress.iter().any(|line| (line.contains("; building ")
            || line.contains(" without a mutant first"))
            && line.contains(" left")),
        "{said}"
    );
    let listed = project
        .supercov(&["runs", "latest", "mutants", "--json", "--limit", "0"])
        .json();
    let status = |id: &str| strong_of(&listed, id)["status"].clone();
    // The doctest gives `double` 2: `*` to `/` fails it, `*` to `+` not.
    let divided = strong_of(&listed, "src/lib.rs:5:11-5:12:BinaryOperator:/");
    assert_eq!(divided["status"], "killed", "{divided}");
    // rustdoc names a doctest by its file's path as the platform writes it;
    // the kill names it by its id, with `/` on every platform.
    assert_eq!(divided["killedBy"], "src/lib.rs - double (line 1)");
    assert_eq!(status("src/lib.rs:5:11-5:12:BinaryOperator:+"), "survived");
    // No test gives `is_big` 10.
    assert_eq!(status("src/lib.rs:9:11-9:12:BinaryOperator:>="), "survived");
    let never = strong_of(&listed, "src/lib.rs:9:5-9:15:FnValue:false");
    assert_eq!(never["status"], "killed", "{never}");
    assert_eq!(never["killedBy"], "src/lib.rs::tests::big");
    // An integration test kills a library mutant.
    let emptied = strong_of(&listed, "src/lib.rs:17:5-19:8:FnValue:String::new()");
    assert_eq!(emptied["killedBy"], "tests/greet.rs::greets", "{emptied}");
    assert_eq!(status("src/lib.rs:13:5-13:14:FnValue:0"), "no-coverage");
    // `String -= &str` does not compile.
    let unviable = strong_of(&listed, "src/lib.rs:18:9-18:11:BinaryOperator:-=");
    assert_eq!(unviable["status"], "unviable", "{unviable}");
    assert_eq!(summary["unviable"], 2, "{reply}");
    assert_eq!(summary["noCoverage"], 4, "{reply}");
    assert_eq!(summary["survived"], 2, "{reply}");
    assert_eq!(summary["killed"], 9, "{reply}");

    // A second pass has nothing left to run.
    let again = project
        .supercov(&["runs", "latest", "mutants", "test", "--json"])
        .json();
    assert_eq!(again["summary"]["ran"], 0, "{again}");

    // Measured with the value probes, the run says which mutants its values
    // infect: `is_big` saw 11 and 3, never 10, so `>` to `>=` gives the same
    // value at every evaluation, and `>` to `==` does not.
    project
        .supercov_with(&["--", "cargo", "test"], &[("SUPERCOV_MUTANTS", "1")])
        .succeeds();
    let probed = project
        .supercov(&["runs", "latest", "mutants", "--json", "--limit", "0"])
        .json();
    let status = |id: &str| {
        probed["data"]["mutants"]
            .as_array()
            .unwrap()
            .iter()
            .find(|mutant| mutant["id"] == id)
            .unwrap_or_else(|| panic!("no {id} in {probed}"))["status"]
            .clone()
    };
    assert_eq!(
        status("src/lib.rs:9:11-9:12:BinaryOperator:>="),
        "not-infected"
    );
    assert_eq!(status("src/lib.rs:9:11-9:12:BinaryOperator:=="), "infected");
    // `value * 2` with 2: `*` to `+` gives the same, `/` does not.
    assert_eq!(
        status("src/lib.rs:5:11-5:12:BinaryOperator:+"),
        "not-infected"
    );
    assert_eq!(status("src/lib.rs:5:11-5:12:BinaryOperator:/"), "infected");
    // `is_big` returned both: whichever value replaces its body differs.
    assert_eq!(status("src/lib.rs:9:5-9:15:FnValue:true"), "infected");
    assert_eq!(status("src/lib.rs:13:5-13:14:FnValue:0"), "not-reached");

    // A returned `a && b` holds its decision's wrappers, one of them ending
    // where the value does: the value's probe goes around them all, and the
    // build still compiles. Only `false` was returned, so `true` differs.
    // Code the target leaves out, and a constant the compiler evaluates,
    // carry no probe. A returned value whose operator's probe starts, or
    // ends, where it does goes around that probe, and one with a probe
    // touching neither edge (`b * c` in `a + b * c + d`) likewise.
    let both = Project::empty("strong-rust-returned-decision");
    both.write(
        "Cargo.toml",
        "[package]\nname = \"both\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    both.write(
        "src/lib.rs",
        concat!(
            "pub fn both(a: bool, b: bool) -> bool {\n    a && b\n}\n",
            "#[cfg(not(unix))]\npub fn never(a: u8) -> u8 {\n    a + 1\n}\n",
            "pub const K: u8 = 2 + 3;\n",
            "pub fn product_first(a: u8, b: u8, c: u8) -> u8 {\n    a * b + c\n}\n",
            "pub fn product_last(a: u8, b: u8, c: u8) -> u8 {\n    a + b * c\n}\n",
            "pub fn product_inside(a: u8, b: u8, c: u8, d: u8) -> u8 {\n    a + b * c + d\n}\n",
        ),
    );
    both.write(
        "tests/both.rs",
        "#[test]\nfn one_is_not_enough() {\n    assert!(!both::both(true, false));\n    assert!(!both::both(false, true));\n}\n",
    );
    both.write(".gitignore", "target\n.supercov\n");
    both.git(&["init", "-q"]);
    both.supercov_with(&["--", "cargo", "test"], &[("SUPERCOV_MUTANTS", "1")])
        .succeeds();
    let probed = both
        .supercov(&["runs", "latest", "mutants", "--json", "--limit", "0"])
        .json();
    let returned = probed["data"]["mutants"]
        .as_array()
        .unwrap()
        .iter()
        .find(|mutant| mutant["id"] == "src/lib.rs:2:5-2:11:FnValue:true")
        .unwrap_or_else(|| panic!("no FnValue:true in {probed}"))["status"]
        .clone();
    assert_eq!(returned, "infected", "{probed}");
}

/// The mutation turns a fast assertion into a slow failure. If its parallel
/// attempt is stopped, the isolated run still has time to reach the assertion.
#[test]
fn a_rust_mutant_that_delays_a_failure_is_killed_by_the_assertion() {
    let project = Project::empty("rust-delayed-failure");
    project.write(
        "Cargo.toml",
        "[package]\nname = \"mini\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    project.write("src/lib.rs", "pub fn inc(x: u32) -> u32 {\n    x + 1\n}\n");
    project.write(
        "tests/t.rs",
        r#"#[test]
fn check() {
    let got = mini::inc(3);
    if got == 2 {
        std::thread::sleep(std::time::Duration::from_millis(2500));
    }
    assert_eq!(got, 4);
}
"#,
    );
    project.write(".gitignore", "target\n.supercov\n");
    project.git(&["init", "-q"]);
    project.commit("count increments");
    let reply = project
        .supercov(&["mutants", "--json", "--", "cargo", "test"])
        .json();
    assert_eq!(reply["summary"]["timeout"], 0, "{reply}");
    assert_eq!(reply["summary"]["error"], 0, "{reply}");
    let listed = project
        .supercov(&["runs", "latest", "mutants", "--json", "--limit", "0"])
        .json();
    let subtract = strong_of(&listed, "src/lib.rs:2:7-2:8:BinaryOperator:-");
    assert_eq!(subtract["status"], "killed", "{listed}");
    assert_eq!(subtract["killedBy"], "tests/t.rs::check", "{listed}");
}

/// A prior timeout schedules a fresh attempt. A baseline, then an isolated
/// control, must both pass before that attempt can decide the mutant.
#[test]
fn an_earlier_timeout_runs_again_and_can_now_be_killed() {
    let project = Project::empty("rust-timeout-history");
    let log = Project::empty("rust-timeout-controls");
    project.write(
        "Cargo.toml",
        "[package]\nname = \"mini\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    project.write("src/lib.rs", "pub fn inc(x: u32) -> u32 {\n    x + 1\n}\n");
    project.write(".gitignore", "target\n.supercov\n");
    project.write(
        "tests/t.rs",
        &format!(
            r#"#[test]
fn check() {{
    if std::env::var_os("SUPERCOV_ACTIVE_MUTANT").is_none() {{
        use std::io::Write;
        let mut f = std::fs::OpenOptions::new().append(true).create(true).open({:?}).unwrap();
        f.write_all(b"c").unwrap();
    }}
    let pair = [mini::inc(1), mini::inc(2)];
    assert_eq!(pair, [2, 3]);
}}
"#,
            log.root.join("controls")
        ),
    );
    project.git(&["init", "-q"]);
    project.commit("count increments");
    let pass = |limit| {
        project
            .supercov_with(
                &["mutants", "--json", "--", "cargo", "test"],
                &[("SUPERCOV_MUTANT_HIT_LIMIT", limit)],
            )
            .json()
    };
    let before = pass("1");
    let timeouts = before["summary"]["timeout"].as_u64().unwrap();
    assert!(timeouts > 0, "{before}");
    project.edit("tests/t.rs", "mini::inc(2)", "mini::inc(3)");
    project.edit("tests/t.rs", "[2, 3]", "[2, 4]");
    project.commit("exercise a different input");
    log.write("controls", "");
    let after = pass("0");
    assert_eq!(after["summary"]["timeout"], 0, "{after}");
    assert_eq!(after["summary"]["error"], 0, "{after}");
    assert!(
        after["summary"]["killed"].as_u64().unwrap() >= timeouts,
        "{after}"
    );
    // One measurement, one shared baseline, a new control per timeout and
    // a run without the mutant confirming each kill.
    let killed = after["summary"]["killed"].as_u64().unwrap();
    assert_eq!(
        log.read("controls").len() as u64,
        2 + timeouts + killed,
        "{after}"
    );
}

/// Under `cargo nextest run` each test runs through nextest with the
/// project's configuration: a test that needs what a setup script exports
/// passes its baseline and kills the mutants it tells apart.
#[test]
fn a_nextest_rust_run_s_mutants_run_with_its_setup_scripts() {
    let project = Project::empty("strong-rust-nextest");
    project.write(
        "Cargo.toml",
        "[package]\nname = \"flagged\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    project.write(
        "src/lib.rs",
        "pub fn scaled(value: u32) -> u32 {\n    value * 3\n}\n",
    );
    project.write(
        "tests/flag.rs",
        "#[test]\nfn scales_with_the_flag() {\n    assert_eq!(std::env::var(\"FLAG\").as_deref(), Ok(\"1\"));\n    assert_eq!(flagged::scaled(2), 6);\n}\n",
    );
    project.write(
        ".config/nextest.toml",
        "experimental = [\"setup-scripts\"]\n\n[scripts.setup.flag]\ncommand = \"sh -c 'echo FLAG=1 >> $NEXTEST_ENV'\"\n\n[[profile.default.scripts]]\nfilter = 'all()'\nsetup = 'flag'\n",
    );
    project.write(".gitignore", "target\n.supercov\n");
    project.git(&["init", "-q"]);
    project
        .supercov(&["--", "cargo", "nextest", "run"])
        .succeeds();
    let ran = project.supercov(&["runs", "latest", "mutants", "test", "--json"]);
    let said = ran.stderr();
    let reply = ran.json();
    assert_eq!(reply["summary"]["error"], 0, "{reply}\n{said}");
    let listed = project
        .supercov(&["runs", "latest", "mutants", "--json", "--limit", "0"])
        .json();
    let added = strong_of(&listed, "src/lib.rs:2:11-2:12:BinaryOperator:+");
    assert_eq!(added["status"], "killed", "{added}\n{said}");
    assert_eq!(added["killedBy"], "tests/flag.rs::scales_with_the_flag");
    assert_eq!(reply["summary"]["killed"], 4, "{reply}");
}

/// Interrupted while a test runs a mutant, a pass ends at once with the
/// signal's exit code: the test is stopped with it and says nothing of its
/// mutant, which keeps the candidate it already passed. The next pass runs
/// it against the rest, and reaches the verdict a whole pass does.
#[cfg(unix)]
#[test]
fn an_interrupted_rust_pass_judges_nothing_it_cut_short_and_resumes() {
    let project = Project::empty("strong-rust-interrupted");
    project.write(
        "Cargo.toml",
        "[package]\nname = \"held\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    project.write(
        "src/lib.rs",
        "pub fn small(v: u32) -> bool {\n    v < 10\n}\n",
    );
    // `b`, with a mutant on, says it started and waits while `hold` is
    // there: only the interruption ends it. It runs in the pass's copy, so
    // both are named by their absolute paths in the project. Without a
    // mutant it is the slower, so `a` runs first.
    let place = |name: &str| format!("{:?}", project.root.join(name).display().to_string());
    project.write(
        "tests/t.rs",
        &format!(
            concat!(
                "#[test]\nfn a() {{\n    assert!(held::small(3));\n}}\n\n",
                "#[test]\nfn b() {{\n",
                "    std::thread::sleep(std::time::Duration::from_secs(2));\n",
                "    if std::env::var_os(\"SUPERCOV_ACTIVE_MUTANT\").is_some() {{\n",
                // Publish only a complete PID. An empty file is already visible during write.
                "        std::fs::write({pending}, std::process::id().to_string()).unwrap();\n",
                "        std::fs::rename({pending}, {started}).unwrap();\n",
                "        let begun = std::time::Instant::now();\n",
                "        while std::path::Path::new({hold}).exists() && begun.elapsed().as_secs() < 300 {{\n",
                "            std::thread::sleep(std::time::Duration::from_millis(20));\n",
                "        }}\n",
                "    }}\n",
                "    assert!(!held::small(10));\n",
                "}}\n",
            ),
            pending = place("started.tmp"),
            started = place("started"),
            hold = place("hold"),
        ),
    );
    project.write(".gitignore", "target\n.supercov\nhold\nstarted\n");
    project.git(&["init", "-q"]);
    project.supercov(&["--", "cargo", "test"]).succeeds();

    let ownership = project
        .supercov(&[
            "runs",
            "latest",
            "mutants",
            "test",
            "--plan",
            "--json",
            "--plan-shards",
            "2",
        ])
        .json();
    project.write("shards.json", &ownership.to_string());
    let remaining = || {
        project
            .supercov(&[
                "runs",
                "latest",
                "mutants",
                "test",
                "--plan",
                "--json",
                "--shard-plan",
                "shards.json",
            ])
            .json()
    };
    project.write("hold", "");
    let pass = project
        .supercov_command(&["runs", "latest", "mutants", "test", "--json"])
        .env("SUPERCOV_STRONG_JOBS", "1")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let started = project.root.join("started");
    let begun = std::time::Instant::now();
    while !started.exists() {
        assert!(
            begun.elapsed() < std::time::Duration::from_secs(300),
            "no test started with a mutant"
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let test_process: i32 = std::fs::read_to_string(&started).unwrap().parse().unwrap();
    // SAFETY: a signal to the pass alone, as `kill -INT` sends it.
    unsafe { libc::kill(pass.id() as i32, libc::SIGINT) };
    let interrupted = std::time::Instant::now();
    let output = pass.wait_with_output().unwrap();
    let said = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(130), "{said}");
    assert!(
        interrupted.elapsed() < std::time::Duration::from_secs(8),
        "{:?}: {said}",
        interrupted.elapsed()
    );
    // SAFETY: signal 0 only asks whether the process exists.
    assert_ne!(
        unsafe { libc::kill(test_process, 0) },
        0,
        "the test outlived the pass"
    );
    let listed = project
        .supercov(&["runs", "latest", "mutants", "--json", "--limit", "0"])
        .json();
    assert!(
        listed["data"]["mutants"]
            .as_array()
            .unwrap()
            .iter()
            .all(|mutant| mutant["strong"].is_null()),
        "{listed}"
    );

    // The interrupted candidate has no verdict. It and every other open
    // mutant have one owner from the original common plan.
    let pending = remaining();
    let mut ids = std::collections::BTreeSet::new();
    for row in pending["remainingShards"].as_array().unwrap() {
        for mutant in row["mutants"].as_array().unwrap() {
            let id = mutant.as_str().unwrap();
            assert!(ids.insert(id));
            assert_eq!(ownership["shardPlan"]["owners"][id], row["shard"]);
        }
    }
    assert_eq!(ids.len(), pending["mutants"].as_array().unwrap().len());
    assert!(!ids.is_empty());

    // The rest: `true` runs `b` alone, which kills it as it does `<=`.
    std::fs::remove_file(project.root.join("hold")).unwrap();
    let ran = project.supercov(&["runs", "latest", "mutants", "test", "--json"]);
    let said = ran.stderr();
    let reply = ran.json();
    assert!(
        said.contains(
            "1 mutant(s) resume where earlier passes left them, with 1 of 2 candidates left"
        ),
        "{said}"
    );
    assert_eq!(remaining()["remainingShards"], serde_json::json!([]));
    assert_eq!(reply["summary"]["killed"], 5, "{reply}\n{said}");
    let listed = project
        .supercov(&["runs", "latest", "mutants", "--json", "--limit", "0"])
        .json();
    for id in [
        "src/lib.rs:2:5-2:11:FnValue:true",
        "src/lib.rs:2:7-2:8:BinaryOperator:<=",
    ] {
        assert_eq!(
            strong_of(&listed, id)["killedBy"],
            "tests/t.rs::b",
            "{listed}"
        );
    }
}

/// A Rust pass carried across commits keeps the verdicts no change could
/// move and reaches, at each commit, the verdicts a pass from nothing does.
/// A test runs from its own function: a function no test's code names is
/// not in reach, one a mutant may lead a test into is (`audit`), and a trait
/// implementation's method is reached by its type's name, which `format!`
/// calls unnamed (`Display::fmt`).
#[test]
fn rust_verdicts_carried_across_commits_are_those_a_fresh_pass_reaches() {
    let project = Project::empty("strong-rust-carried");
    project.write(
        "Cargo.toml",
        "[package]\nname = \"shop\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    project.write(
        "src/lib.rs",
        concat!(
            "pub fn refund(sum: u32) -> u32 {\n    if sum > 1000 {\n        audit(sum)\n    } else {\n        sum\n    }\n}\n\n",
            "pub fn audit(sum: u32) -> u32 {\n    sum\n}\n\n",
            "/// ```\n/// assert_eq!(shop::double(3), 6);\n/// ```\npub fn double(v: u32) -> u32 {\n    v * 2\n}\n\n",
            "pub fn unused(v: u32) -> u32 {\n    v - 1\n}\n\n",
            "pub struct Money(pub u32);\n\n",
            "impl std::fmt::Display for Money {\n    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {\n        write!(f, \"${}\", self.0)\n    }\n}\n\n",
            "pub fn label(m: &Money) -> String {\n    format!(\"{m}\")\n}\n",
        ),
    );
    project.write(
        "tests/t.rs",
        concat!(
            "use shop::*;\n\n",
            "#[test]\nfn refunds() {\n    assert_eq!(refund(20), 20);\n}\n\n",
            "#[test]\nfn doubles() {\n    assert_eq!(double(2), 4);\n}\n\n",
            "#[test]\nfn labels() {\n    assert_eq!(label(&Money(3)), \"$3\");\n}\n",
        ),
    );
    project.write(".gitignore", "target\n.supercov\n.supercov-aside\n");
    project.git(&["init", "-q"]);
    project.commit("fixture");
    let pass = || {
        project
            .supercov(&["mutants", "--json", "--", "cargo", "test"])
            .json()
    };
    let statuses = |run: &str| {
        let saved = serde_json::from_str::<Value>(
            &project.read(&format!(".supercov/runs/{run}/strong-mutation.json")),
        )
        .unwrap();
        saved["mutants"]
            .as_object()
            .unwrap()
            .iter()
            .map(|(id, verdict)| (id.clone(), verdict["status"].as_str().unwrap().to_owned()))
            .collect::<std::collections::BTreeMap<_, _>>()
    };
    // A pass from nothing: the store set aside while it runs.
    let store = project.root.join(".supercov");
    let aside = project.root.join(".supercov-aside");
    let fresh = || {
        std::fs::rename(&store, &aside).unwrap();
        let reply = pass();
        let verdicts = statuses(reply["run"].as_str().unwrap());
        std::fs::remove_dir_all(&store).unwrap();
        std::fs::rename(&aside, &store).unwrap();
        (reply, verdicts)
    };
    let first = pass();
    assert_eq!(first["summary"]["error"], 0, "{first}");
    let step = |message: &str, kept: Option<u64>, why: &[&str]| {
        project.commit(message);
        let carried = pass();
        let (whole, verdicts) = fresh();
        assert_eq!(
            statuses(carried["run"].as_str().unwrap()),
            verdicts,
            "{message}: {carried}"
        );
        if let Some(kept) = kept {
            assert_eq!(carried["carried"]["mutants"], kept, "{message}: {carried}");
            assert!(
                carried["summary"]["ran"].as_u64() < whole["summary"]["ran"].as_u64(),
                "{message}: {carried}"
            );
        } else {
            assert!(carried["carried"].is_null(), "{message}: {carried}");
        }
        let reasons = carried["carried"]["notKept"]
            .as_object()
            .map(|reasons| reasons.keys().cloned().collect::<Vec<_>>())
            .unwrap_or_default();
        assert_eq!(reasons, why, "{message}: {carried}");
        carried
    };
    // A comment above every function moves its mutants: each verdict is
    // found by its code.
    project.write(
        "src/lib.rs",
        &format!("// The shop's rules.\n\n{}", project.read("src/lib.rs")),
    );
    // The doctest's name holds its line, which moved: its kill runs again.
    let moved = step("a comment", Some(9), &["killerUnknown"]);
    assert_eq!(moved["summary"]["ran"], 1, "{moved}");
    // One function: its own mutants run again, and nothing else, since no
    // other test's code names it.
    project.edit("src/lib.rs", "    v * 2\n", "    2 * v\n");
    step("double", Some(6), &["fileChanged"]);
    // A function no test runs, which `refund`'s mutants lead `refunds` into:
    // they run again, and the one that sends it there is killed now.
    project.edit(
        "src/lib.rs",
        "pub fn audit(sum: u32) -> u32 {\n    sum\n",
        "pub fn audit(sum: u32) -> u32 {\n    sum + 1\n",
    );
    // The doctest's kill runs again too: a doctest is a comment of the
    // source, and it keeps nothing where code changed.
    let trap = step("audit", Some(6), &["loadsChanged", "testReached"]);
    let now = statuses(trap["run"].as_str().unwrap());
    assert_eq!(
        now["src/lib.rs:4:12-4:13:BinaryOperator:<"], "killed",
        "{trap}"
    );
    // `Display::fmt`, which no code names: `labels` names `Money`.
    project.edit("src/lib.rs", "self.0)", "0 + self.0)");
    step("fmt", Some(6), &["fileChanged", "testReached"]);
    // A function nothing names: every verdict is kept but the doctest's.
    project.edit("src/lib.rs", "    v - 1\n", "    v.wrapping_sub(1)\n");
    let unnamed = step("unused", Some(9), &["testReached"]);
    assert_eq!(unnamed["summary"]["ran"], 1, "{unnamed}");
    // A comment after every function moves no line: every verdict is
    // kept, the doctest's with them, since no code changed.
    project.write(
        "src/lib.rs",
        &format!("{}// The end.\n", project.read("src/lib.rs")),
    );
    let ended = step("a comment at the end", Some(10), &[]);
    assert_eq!(ended["summary"]["ran"], 0, "{ended}");
    // The build's configuration: nothing is kept.
    project.write(
        "Cargo.toml",
        "[package]\nname = \"shop\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[profile.dev]\ndebug = 1\n",
    );
    step("configuration", None, &[]);
}

/// A suite measured in parts, each naming its own tests after `--exact`
/// (an `#[ignore]` test among them, which `cargo test` skips), merged, and
/// its mutants run in shards of the merged run: the shards run under the
/// parts' Cargo command, an ignored test is skipped rather than failed, and
/// the shards' verdicts are those of one pass over the whole suite.
#[test]
fn a_merged_rust_run_s_shards_run_under_its_parts_cargo_command() {
    let project = Project::empty("strong-rust-merged");
    project.write(
        "Cargo.toml",
        "[workspace]\nmembers = [\"a\", \"b\"]\nresolver = \"2\"\n",
    );
    for member in ["a", "b"] {
        project.write(
            &format!("{member}/Cargo.toml"),
            &format!("[package]\nname = \"{member}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n"),
        );
    }
    project.write(
        "a/src/lib.rs",
        "pub fn add(a: u32, b: u32) -> u32 {\n    a + b\n}\n\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn adds() {\n        assert_eq!(super::add(2, 3), 5);\n    }\n}\n",
    );
    project.write(
        "b/src/lib.rs",
        "pub fn big(v: u32) -> bool {\n    v > 10\n}\n\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn bigs() {\n        assert!(super::big(11));\n        assert!(!super::big(10));\n    }\n\n    #[test]\n    #[ignore]\n    fn needs_credentials() {\n        assert!(super::big(100));\n        panic!(\"no credentials here\");\n    }\n}\n",
    );
    project.write(".gitignore", "target\n.supercov\n");
    project.git(&["init", "-q"]);
    project.commit("fixture");
    let part = |names: &[&str]| {
        let mut args = vec![
            "--",
            "cargo",
            "test",
            "--workspace",
            "--no-fail-fast",
            "--",
            "--test-threads=4",
            "--exact",
        ];
        args.extend_from_slice(names);
        project.supercov(&args).succeeds();
        project.latest()
    };
    let first = part(&["tests::adds", "tests::needs_credentials"]);
    let second = part(&["tests::bigs"]);
    // The ignored test was skipped, not failed: its record says so.
    // The first query that needs it records what each test ran.
    project
        .supercov(&["runs", &first, "tests", "affected", "--json"])
        .succeeds();
    let executions = serde_json::from_str::<Value>(
        &project.read(&format!(".supercov/runs/{first}/test-executions.json")),
    )
    .unwrap();
    let recorded = executions["tests"]
        .as_array()
        .unwrap()
        .iter()
        .map(|test| {
            (
                test["test"]["name"].as_str().unwrap().to_owned(),
                test["passed"].clone(),
                test["skipped"].clone(),
            )
        })
        .collect::<Vec<_>>();
    assert_eq!(
        recorded,
        [
            (
                "a/src/lib.rs::tests::adds".to_owned(),
                Value::Bool(true),
                Value::Null
            ),
            (
                "b/src/lib.rs::tests::needs_credentials".to_owned(),
                Value::Bool(false),
                Value::Bool(true)
            ),
        ],
        "{executions}"
    );
    project.supercov(&["merge", &first, &second]).succeeds();
    let merged = project.latest();
    // Each shard runs on a machine of its own in CI; here, one after the
    // other, the second continues the first's verdicts.
    let mut last = Value::Null;
    for shard in ["1/2", "2/2"] {
        let ran = project.supercov(&[
            "runs", "latest", "mutants", "test", "--shard", shard, "--json",
        ]);
        let reply = ran.json();
        assert_eq!(ran.code(), 0, "{reply}\n{}", ran.stderr());
        assert!(
            !ran.stderr().contains("stable Cargo invocation"),
            "{}",
            ran.stderr()
        );
        assert!(!ran.stderr().contains("did not pass"), "{}", ran.stderr());
        assert_eq!(reply["summary"]["error"], 0, "{reply}");
        assert!(reply["summary"]["ran"].as_u64() > Some(0), "{reply}");
        last = reply;
    }
    let whole_pass = project
        .supercov(&["runs", "latest", "mutants", "test", "--json"])
        .json();
    assert_eq!(whole_pass["summary"]["error"], 0, "{whole_pass}");
    let saved = serde_json::from_str::<Value>(&project.read(&format!(
        ".supercov/runs/{}/strong-mutation.json",
        whole_pass["run"].as_str().unwrap()
    )))
    .unwrap();
    let verdicts = saved["mutants"]
        .as_object()
        .unwrap()
        .iter()
        .map(|(id, verdict)| (id.clone(), verdict["status"].as_str().unwrap().to_owned()))
        .collect::<std::collections::BTreeMap<_, _>>();
    assert_eq!(last["run"], whole_pass["run"]);
    assert_ne!(merged, first);
    // One pass over the whole suite, from nothing.
    let whole = Project::empty("strong-rust-merged-whole");
    for file in [
        "Cargo.toml",
        "a/Cargo.toml",
        "b/Cargo.toml",
        "a/src/lib.rs",
        "b/src/lib.rs",
        ".gitignore",
    ] {
        whole.write(file, &project.read(file));
    }
    whole.git(&["init", "-q"]);
    whole.commit("fixture");
    let reply = whole
        .supercov(&["mutants", "--json", "--", "cargo", "test", "--workspace"])
        .json();
    let saved = serde_json::from_str::<Value>(&whole.read(&format!(
        ".supercov/runs/{}/strong-mutation.json",
        reply["run"].as_str().unwrap()
    )))
    .unwrap();
    let fresh = saved["mutants"]
        .as_object()
        .unwrap()
        .iter()
        .map(|(id, verdict)| (id.clone(), verdict["status"].as_str().unwrap().to_owned()))
        .collect::<std::collections::BTreeMap<_, _>>();
    assert_eq!(verdicts, fresh);
    assert!(fresh.values().any(|status| status == "killed"), "{fresh:?}");
}

/// Only one of the two expressions survives cfg expansion. The return
/// probe must see its value whichever expression the compiler kept.
#[test]
fn rust_return_probes_follow_the_compiled_tail() {
    let project = Project::empty("rust-cfg-tail");
    project.write(
        "Cargo.toml",
        "[package]\nname = \"tails\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[features]\nalternate = []\n",
    );
    project.write(
        "src/lib.rs",
        r#"pub fn selected(n: Option<u32>) -> bool {
    #![allow(unused_variables)]
    #[cfg(not(feature = "alternate"))]
    match n {
        Some(_) => false,
        None => true,
    }
    #[cfg(feature = "alternate")]
    n.is_some()
}
#[test]
fn selected_value() {
    assert_eq!(selected(Some(3)), cfg!(feature = "alternate"));
}
"#,
    );
    for alternate in [false, true] {
        let mut args = vec!["--", "cargo", "test", "--lib"];
        if alternate {
            args.extend(["--features", "alternate"]);
        }
        project
            .supercov_with(&args, &[("SUPERCOV_MUTANTS", "1")])
            .succeeds();
        let reply = project
            .supercov(&["runs", "latest", "mutants", "--json", "--limit", "0"])
            .json();
        for value in [true, false] {
            let suffix = format!(":FnValue:{value}");
            let mutant = reply["data"]["mutants"]
                .as_array()
                .unwrap()
                .iter()
                .find(|m| m["id"].as_str().unwrap().ends_with(&suffix))
                .unwrap_or_else(|| panic!("no {suffix} in {reply}"));
            if alternate == value {
                // A matching return alone cannot rule out side effects.
                assert_eq!(mutant["weak"]["code"], "returned-same", "{mutant}");
                assert_eq!(mutant["status"], "unknown", "{mutant}");
            } else {
                assert_eq!(mutant["status"], "infected", "{mutant}");
                assert_eq!(mutant["weak"]["code"], "returned-other", "{mutant}");
            }
        }
    }
}

/// The shift count has no say in the width of the shifted value. A
/// separate evaluation of either operand as i32 panics for a shift of 40.
#[test]
fn rust_value_probes_keep_the_width_of_a_shift() {
    let project = Project::empty("rust-shift-width");
    project.write(
        "Cargo.toml",
        "[package]\nname = \"masks\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    project.write(
        "src/lib.rs",
        r#"pub fn mask(n: u8) -> u64 {
    (1 << n) - 1
}
pub fn low(n: u8) -> u64 {
    (1 >> n) + 1
}
pub fn wide(n: u64) -> u64 {
    (1u64 << n) + (2 + n)
}
#[test]
fn shifts() {
    assert_eq!(mask(40), (1u64 << 40) - 1);
    assert_eq!(low(40), 1);
    assert_eq!(wide(40), (1u64 << 40) + 42);
}
"#,
    );
    project
        .supercov_with(
            &["--", "cargo", "test", "--lib"],
            &[("SUPERCOV_MUTANTS", "1")],
        )
        .succeeds();
    let tested = project
        .supercov(&["runs", "latest", "mutants", "test", "--json"])
        .json();
    assert_eq!(tested["summary"]["error"], 0, "{tested}");
    let listed = project
        .supercov(&["runs", "latest", "mutants", "--json", "--limit", "0"])
        .json();
    for id in [
        "src/lib.rs:2:8-2:10:BinaryOperator:>>",
        "src/lib.rs:5:8-5:10:BinaryOperator:<<",
    ] {
        let shift = strong_of(&listed, id);
        assert_eq!(shift["status"], "killed", "{shift}");
    }
}

#[test]
fn comparison_reason_uses_a_stable_witness_when_several_relations_differ() {
    let project = Project::empty("rust-comparison-reason");
    project.write(
        "Cargo.toml",
        "[package]\nname = \"ordering\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    project.write(
        "src/lib.rs",
        r#"pub fn at_least(x: i32) -> bool { x >= 3 }
#[test]
fn above() { assert!(at_least(4)); }
#[test]
fn below() { assert!(!at_least(2)); }
#[test]
fn equal() { assert!(at_least(3)); }
"#,
    );
    project
        .supercov_with(
            &["--", "cargo", "test", "--lib"],
            &[("SUPERCOV_MUTANTS", "1")],
        )
        .succeeds();
    let reply = project
        .supercov(&["runs", "latest", "mutants", "--json", "--limit", "0"])
        .json();
    let mutant = reply["data"]["mutants"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["id"].as_str().unwrap().ends_with(":BinaryOperator:<"))
        .unwrap();
    assert_eq!(mutant["status"], "infected");
    assert_eq!(
        mutant["weak"]["reason"],
        "the operands were eq, where `<` gives the other value"
    );
}

/// Naming one example in full used to run every doctest in its package.
/// `double_other (line 11)` shares both "double" and "1)" with the first
/// example. It must never get a chance to kill a mutant of `double`.
#[test]
fn rustdoc_runs_only_the_examples_that_reached_each_mutant() {
    let project = Project::empty("rust-doc-selection");
    project.write(
        "Cargo.toml",
        "[package]\nname = \"example\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    project.write(
        "src/lib.rs",
        r#"/// ```
/// assert_eq!(example::double(2), 4);
/// ```
/// ```
/// assert!(example::double(3) > 0);
/// ```
pub fn double(n: u32) -> u32 {
    n * 2
}

/// ```
/// assert!(std::env::var_os("SUPERCOV_ACTIVE_MUTANT").is_none());
/// ```
pub fn double_other() {}
"#,
    );
    project.supercov(&["--", "cargo", "test"]).succeeds();
    let reply = project
        .supercov(&["runs", "latest", "mutants", "test", "--json"])
        .json();
    assert_eq!(reply["summary"]["error"], 0, "{reply}");
    let listed = project
        .supercov(&["runs", "latest", "mutants", "--json", "--limit", "0"])
        .json();
    let sum = strong_of(&listed, "src/lib.rs:8:7-8:8:BinaryOperator:+");
    assert_eq!(sum["status"], "survived", "{sum}");
    let divided = strong_of(&listed, "src/lib.rs:8:7-8:8:BinaryOperator:/");
    assert_eq!(
        divided["killedBy"], "src/lib.rs - double (line 1)",
        "{divided}"
    );
}

/// A multiline switch above an example adds lines. Replacing an opaque
/// return in its own build removes a line. Both must keep the original id.
#[test]
fn rustdoc_handles_a_multiline_switch_above_an_example() {
    let project = Project::empty("rust-doc-multiline");
    project.write(
        "Cargo.toml",
        "[package]\nname = \"example\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    project.write(
        "src/lib.rs",
        r#"pub fn before(n: u32) -> u32 {
    n
        + 2
}
#[test]
fn earlier() { assert_eq!(before(3), 5); }
pub fn sequence() -> impl Iterator<Item = u32> {
    let n = 7;
    std::iter::once(n)
}
/// ```
/// assert_eq!(example::sequence().next(), Some(7));
/// assert_eq!(example::double(2), 4);
/// ```
pub fn double(n: u32) -> u32 {
    n
        * 2
}
"#,
    );
    project.supercov(&["--", "cargo", "test"]).succeeds();
    let reply = project
        .supercov(&["runs", "latest", "mutants", "test", "--json"])
        .json();
    assert_eq!(reply["summary"]["error"], 0, "{reply}");
    let listed = project
        .supercov(&["runs", "latest", "mutants", "--json", "--limit", "0"])
        .json();
    let empty = strong_of(&listed, "src/lib.rs:8:5-9:23:FnValue:::std::iter::empty()");
    assert_eq!(
        empty["killedBy"], "src/lib.rs - double (line 11)",
        "{empty}"
    );
    let divided = strong_of(&listed, "src/lib.rs:17:9-17:10:BinaryOperator:/");
    assert_eq!(
        divided["killedBy"], "src/lib.rs - double (line 11)",
        "{divided}"
    );
}

/// A mutant that slows its tests runs out of its allowance: an error, which
/// the next pass retries. Where a candidate passed first, the pass ran its
/// tests, so a pass of that mutant alone still exits 0.
#[test]
fn rust_constant_mutants_stop_with_an_error_and_can_be_retried() {
    // The quick test runs first for as long as no start of a process takes
    // what the other one sleeps.
    let project = Project::empty("rust-constant-limit");
    project.write(
        "Cargo.toml",
        "[package]\nname = \"timing\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    project.write(
        "src/lib.rs",
        r#"pub const PERIOD: u64 = 6 * 3_600_000;
pub fn period() -> u64 { PERIOD }
#[test] fn a_quick_check() { assert!(period() < u64::MAX); }
#[test] fn checks_period() {
    std::thread::sleep(std::time::Duration::from_millis(400));
    if PERIOD == 0 { std::thread::sleep(std::time::Duration::from_secs(5)); }
    assert_eq!(period(), 21_600_000);
}
"#,
    );
    project.write(".gitignore", "target/\n.supercov/\n");
    project.git(&["init", "-q"]);
    project.commit("fixture");
    project
        .supercov_with(
            &["--", "cargo", "test", "--lib"],
            &[("SUPERCOV_MUTANTS", "1")],
        )
        .succeeds();
    let command = ["runs", "latest", "mutants", "test", "--json"];
    let invalid = project.supercov_with(&command, &[("SUPERCOV_MUTANT_TIMEOUT_MS", "0")]);
    let said = format!("{} {}", invalid.stdout(), invalid.stderr());
    assert!(
        said.contains("SUPERCOV_MUTANT_TIMEOUT_MS must be a positive integer"),
        "{said}"
    );
    let id = "src/lib.rs:1:27-1:28:BinaryOperator:/";
    let alone = [&command[..], &["--mutant", id]].concat();
    let result = project.supercov_with(&alone, &[("SUPERCOV_MUTANT_TIMEOUT_MS", "250")]);
    assert_eq!(
        result.json()["summary"]["mutants"],
        1,
        "{}",
        result.stdout()
    );
    result.succeeds();
    let list = || {
        project
            .supercov(&["runs", "latest", "mutants", "--json", "--limit", "0"])
            .json()
    };
    let failed = strong_of(&list(), id);
    assert_eq!(
        failed["status"],
        "error",
        "{failed} {} {}",
        result.stdout(),
        result.stderr()
    );
    assert!(
        failed["reason"]
            .as_str()
            .unwrap()
            .contains("SUPERCOV_MUTANT_TIMEOUT_MS=250"),
        "{failed}"
    );
    assert!(failed["killedBy"].is_null(), "{failed}");
    project.supercov(&command).succeeds();
    let retried = strong_of(&list(), id);
    assert_eq!(retried["status"], "killed", "{retried}");
}

/// The id of the one mutant of `listed` with this mutator and replacement.
fn mutant_id(listed: &Value, mutator: &str, replacement: &str) -> String {
    let found = listed["data"]["mutants"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|mutant| mutant["mutator"] == mutator && mutant["replacement"] == replacement)
        .collect::<Vec<_>>();
    assert_eq!(found.len(), 1, "{mutator} {replacement} in {listed}");
    found[0]["id"].as_str().unwrap().to_owned()
}

/// Each candidate adds twice its time without the mutant to the mutant's
/// allowance: a constant every slow test reads is judged however many tests
/// read it, where the allowance alone would have run out. Its verdict keeps
/// its anchor, which finds it again after a line added above moves its id,
/// for `--from` and for an accepted entry `mutants accept` writes.
#[test]
fn a_constant_read_by_slow_tests_is_judged_and_found_again_after_an_edit() {
    let project = Project::empty("rust-allowance");
    project.write(
        "Cargo.toml",
        "[package]\nname = \"allowance\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    let source = r#"pub const LIMIT: u64 = 2 * 1024;
pub fn limit() -> u64 { LIMIT }
#[test] fn first() { std::thread::sleep(std::time::Duration::from_millis(400)); assert!(limit() > 0); }
#[test] fn second() { std::thread::sleep(std::time::Duration::from_millis(400)); assert!(limit() > 0); }
"#;
    project.write("src/lib.rs", source);
    project.write(".gitignore", "target/\n.supercov/\n");
    project.git(&["init", "-q"]);
    project.commit("fixture");
    let measure = || {
        project
            .supercov_with(&["--", "cargo", "test"], &[("SUPERCOV_MUTANTS", "1")])
            .succeeds()
    };
    measure();
    let list = || {
        project
            .supercov(&["runs", "latest", "mutants", "--json", "--limit", "0"])
            .json()
    };
    let accept = ["runs", "latest", "mutants", "accept"];
    let test = ["runs", "latest", "mutants", "test"];
    let plus = mutant_id(&list(), "BinaryOperator", "+");
    let constant = project.supercov_with(
        &[&test[..], &["--json", "--mutant", &plus]].concat(),
        &[("SUPERCOV_MUTANT_TIMEOUT_MS", "250")],
    );
    let survived = strong_of(&list(), &plus);
    assert_eq!(
        survived["status"],
        "survived",
        "{survived} {}",
        constant.stderr()
    );
    constant.succeeds();
    let anchor = survived["anchor"].as_str().expect("its anchor").to_owned();

    // The export names it with its anchor; accepting it writes both.
    project
        .supercov(&[
            "runs", "latest", "mutants", "--format", "jsonl", "--output", "r.jsonl",
        ])
        .succeeds();
    let exported = project.read("r.jsonl");
    assert!(exported.contains(&anchor), "{exported}");
    let accepted = project
        .supercov(&[&accept[..], &[&plus, "--reason", "first said", "--json"]].concat())
        .json();
    assert_eq!(
        accepted["accepted"][0]["anchor"],
        anchor.as_str(),
        "{accepted}"
    );
    // Named again, by its anchor: the same entry takes the new reason.
    let said = project
        .supercov(&[&accept[..], &[&anchor, "--reason", "only its sign is read"]].concat())
        .succeeds();
    assert!(
        said.contains("accepted 1 mutant(s) in supercov.accepted.json"),
        "{said}"
    );
    let file: Value = serde_json::from_str(&project.read("supercov.accepted.json")).unwrap();
    assert_eq!(
        file,
        serde_json::json!([{"id": plus, "anchor": anchor, "reason": "only its sign is read"}])
    );

    // A line above moves every id; the anchor finds it.
    // (A comment would join the constant's own text, which its anchor holds.)
    project.write("src/lib.rs", &format!("pub const OTHER: u8 = 7;\n{source}"));
    measure();
    let unanchored = mutant_id(&list(), "FnValue", "1");
    let gone = "src/lib.rs:99:1-99:2:BinaryOperator:+";
    let mut entries = file.as_array().unwrap().clone();
    entries.push(serde_json::json!({"id": unanchored, "reason": "any positive limit holds"}));
    entries.push(serde_json::json!({"id": gone, "reason": "written against other source"}));
    project.write(
        "supercov.accepted.json",
        &serde_json::to_string(&entries).unwrap(),
    );
    let again = project.supercov(&[&test[..], &["--json", "--from", "r.jsonl"]].concat());
    let reply = again.json();
    assert_eq!(reply["summary"]["mutants"], 1, "{reply}");
    assert!(
        again.stderr().contains("are not mutants of run"),
        "{}",
        again.stderr()
    );
    let moved = &reply["gate"]["movedAccepted"][0];
    assert_eq!(moved["id"], plus.as_str(), "{reply}");
    assert_ne!(moved["now"], plus.as_str(), "{reply}");
    assert_eq!(
        reply["gate"]["unanchoredAccepted"],
        serde_json::json!([unanchored]),
        "{reply}"
    );
    assert_eq!(
        reply["gate"]["goneAccepted"],
        serde_json::json!([gone]),
        "{reply}"
    );
    let text = project
        .supercov(&[&test[..], &["--mutant", &unanchored]].concat())
        .stdout();
    assert!(text.contains("have no anchor"), "{text}");
    let anchored = project
        .supercov(&[&accept[..], &["--anchors"]].concat())
        .succeeds();
    assert!(
        anchored.contains("gave 1 entry(ies) of supercov.accepted.json their anchor")
            && anchored.contains("1 entry(ies) still have no anchor"),
        "{anchored}"
    );
    let file: Value = serde_json::from_str(&project.read("supercov.accepted.json")).unwrap();
    assert!(file[1]["anchor"].is_string(), "{file}");
    // The moved mutant, named by its new id, takes the entry its anchor
    // holds; another is added beside the rest.
    let now = moved["now"].as_str().unwrap().to_owned();
    project
        .supercov(&[&accept[..], &[&now, "--reason", "moved"]].concat())
        .succeeds();
    let zero = mutant_id(&list(), "FnValue", "0");
    project
        .supercov(&[&accept[..], &[&zero, "--reason", "added"]].concat())
        .succeeds();
    let file: Value = serde_json::from_str(&project.read("supercov.accepted.json")).unwrap();
    assert_eq!(file[0]["id"], now.as_str(), "{file}");
    assert_eq!(file[0]["reason"], "moved", "{file}");
    assert_eq!(file[3]["id"], zero.as_str(), "{file}");
    assert_eq!(file.as_array().unwrap().len(), 4, "{file}");

    // What each command refuses, and why.
    let refusal = |args: &[&str]| project.supercov(args).exits(2);
    for (args, said) in [
        (
            accept.to_vec(),
            "name a mutant to accept, or give --anchors",
        ),
        ([&accept[..], &[&plus]].concat(), "--reason is needed"),
        (
            [&accept[..], &[&plus, "--anchors"]].concat(),
            "give it alone",
        ),
        (
            [&accept[..], &["--reason", " "]].concat(),
            "--reason needs why",
        ),
        (
            [&accept[..], &["--everything"]].concat(),
            "Unknown option: --everything",
        ),
        (
            [&accept[..], &[gone, "--reason", "r"]].concat(),
            "not a mutant of run",
        ),
        (
            vec!["runs", "nope", "mutants", "accept", "--anchors"],
            "coverage run not found: nope",
        ),
        (
            [&test[..], &["--mutant", gone]].concat(),
            "none of the 1 mutant(s) asked for",
        ),
        (
            [&test[..], &["--mutant"]].concat(),
            "--mutant needs a mutant's id or anchor",
        ),
        ([&test[..], &["--from"]].concat(), "--from needs a file"),
        (
            [&test[..], &["--from", "absent.jsonl"]].concat(),
            "absent.jsonl",
        ),
    ] {
        let said_now = refusal(&args);
        assert!(said_now.contains(said), "{args:?}: {said_now}");
    }
    let from = [&test[..], &["--from", "lines.jsonl"]].concat();
    project.write("lines.jsonl", "{\"id\": 1}\n");
    assert!(refusal(&from).contains("names no mutant id"));
    project.write("lines.jsonl", "not json\n");
    assert!(refusal(&from).contains("not a JSON list or JSON lines"));
    // A JSON list of ids, an anchor and an entry whose anchor names no
    // mutant here: the plan holds the one with no verdict yet.
    let divided = mutant_id(&list(), "BinaryOperator", "/");
    project.write(
        "ids.json",
        &serde_json::to_string(&serde_json::json!([
            divided,
            anchor,
            {"id": gone, "anchor": "elsewhere"}
        ]))
        .unwrap(),
    );
    let planned =
        project.supercov(&[&test[..], &["--from", "ids.json", "--plan", "--json"]].concat());
    assert!(
        planned
            .stderr()
            .contains("1 of the mutants asked for are not mutants of run"),
        "{}",
        planned.stderr()
    );
    let listed = planned.json();
    assert_eq!(listed["summary"]["toRun"], 1, "{listed}");
    assert_eq!(listed["mutants"][0]["id"], divided.as_str(), "{listed}");
    project.write("supercov.accepted.json", "{");
    let anchors = [&accept[..], &["--anchors"]].concat();
    assert!(refusal(&anchors).contains("supercov.accepted.json"));
    // With no file, --anchors has nothing to give an anchor to; a file that
    // cannot be written is named.
    std::fs::remove_file(project.root.join("supercov.accepted.json")).unwrap();
    let none = project.supercov(&anchors).succeeds();
    assert!(
        none.contains("gave 0 entry(ies) of supercov.accepted.json"),
        "{none}"
    );
    for (fault, said) in [
        ("fs.write#mutants-accept.write", "supercov.accepted.json"),
        (
            "fs.read_dir#run-store.discover-runs",
            "run-store.discover-runs",
        ),
    ] {
        let unwritten = project
            .supercov_with(&anchors, &[("SUPERCOV_TEST_FAULT", fault)])
            .exits(2);
        assert!(unwritten.contains(said), "{fault}: {unwritten}");
    }
    let help = project
        .supercov(&[&accept[..], &["--help"]].concat())
        .succeeds();
    assert!(
        help.contains("Usage: supercov runs <run-id> mutants accept"),
        "{help}"
    );
}

/// A test that fails without any mutant runs once more before it is set
/// aside; one that fails with a mutant kills it only where it passes again
/// without it; and one that cannot run is named, with what it printed.
#[test]
fn rust_kills_are_confirmed_and_tests_that_fail_without_a_mutant_are_named() {
    let project = Project::empty("rust-flaky");
    project.write(
        "Cargo.toml",
        "[package]\nname = \"flaky\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    project.write(
        "src/lib.rs",
        r#"pub fn answer() -> u32 { 42 }
/// How many times this test ran before, where COUNT_FILE counts them.
#[cfg(test)]
fn runs() -> usize {
    match std::env::var("COUNT_FILE") {
        Ok(path) => {
            let before = std::fs::read_to_string(&path).map_or(0, |seen| seen.len());
            std::fs::write(&path, "x".repeat(before + 1)).unwrap();
            before
        }
        Err(_) => usize::MAX,
    }
}
#[test] fn counted() {
    let before = runs();
    match std::env::var("MODE").as_deref() {
        Ok("always") => panic!("this test fails in this mode"),
        Ok("first") => assert_eq!(before, 0, "passes only its first run"),
        Ok("later") => assert_ne!(before, 0, "fails only its first run"),
        _ => {}
    }
    assert!(answer() > 0);
}
"#,
    );
    project.write(".gitignore", "target/\n.supercov/\n");
    project.git(&["init", "-q"]);
    project.commit("fixture");
    project
        .supercov_with(&["--", "cargo", "test"], &[("SUPERCOV_MUTANTS", "1")])
        .succeeds();
    let list = || {
        project
            .supercov(&["runs", "latest", "mutants", "--json", "--limit", "0"])
            .json()
    };
    let zero = mutant_id(&list(), "FnValue", "0");
    let one = mutant_id(&list(), "FnValue", "1");
    // Under the ignored target directory: not source the run measured.
    let counts = project.root.join("target/counts");
    std::fs::create_dir_all(&counts).unwrap();
    let pass = |mutant: &str, mode: &str| {
        let count = counts.join(format!("{mode}-{}", mutant.len()));
        project.supercov_with(
            &[
                "runs", "latest", "mutants", "test", "--json", "--mutant", mutant,
            ],
            &[("MODE", mode), ("COUNT_FILE", count.to_str().unwrap())],
        )
    };

    // Failing twice without a mutant: named, with its output.
    let always = pass(&one, "always");
    let named = strong_of(&list(), &one);
    assert_eq!(named["status"], "error", "{named} {}", always.stderr());
    let reason = named["reason"].as_str().unwrap();
    assert!(
        reason.contains("counted failed twice without a mutant; it printed:")
            && reason.contains("this test fails in this mode"),
        "{reason}"
    );

    // Passing its first run only: the mutant's failure is not confirmed.
    pass(&zero, "first");
    let unconfirmed = strong_of(&list(), &zero);
    assert_eq!(unconfirmed["status"], "error", "{unconfirmed}");
    assert!(
        unconfirmed["reason"]
            .as_str()
            .unwrap()
            .contains("counted failed with the mutant, then failed without it too"),
        "{unconfirmed}"
    );

    // Failing its first run only: run again, it judges the mutant.
    pass(&one, "later").succeeds();
    let judged = strong_of(&list(), &one);
    assert_eq!(judged["status"], "survived", "{judged}");

    // A real kill is confirmed and names its test.
    project
        .supercov(&[
            "runs", "latest", "mutants", "test", "--json", "--mutant", &zero,
        ])
        .succeeds();
    let killed = strong_of(&list(), &zero);
    assert_eq!(killed["status"], "killed", "{killed}");
    assert!(
        killed["killedBy"].as_str().unwrap().ends_with("counted"),
        "{killed}"
    );
}

#[test]
fn a_rust_custom_harness_runs_as_one_test_with_its_own_arguments() {
    let project = Project::empty("rust-own-harness");
    project.write(
        "Cargo.toml",
        r#"
[package]
name = "sample"
version = "0.1.0"
edition = "2021"
[[test]]
name = "web"
path = "tests/checks.rs"
harness = false
"#,
    );
    project.write("src/lib.rs", "pub fn sum(a: i32) -> i32 { a + 1 }\n");
    project.write(
        "tests/checks.rs",
        r#"fn main() {
    let args: Vec<_> = std::env::args().skip(1).collect();
    assert!(args.is_empty() || args == ["query", "--cases", "--nocapture"]);
    println!("custom cases {args:?}");
    assert_eq!(sample::sum(4), 5);
}
"#,
    );
    project.write(
        "tests/regular.rs",
        "#[test] fn regular() { assert_eq!(sample::sum(1), 2); }\n",
    );
    let both = project.supercov(&["--", "cargo", "test", "--tests"]);
    both.succeeds();
    assert_eq!(both.stdout().matches("custom cases []").count(), 1);
    let summary = project.supercov(&["runs", "latest", "--json"]).json();
    assert_eq!(summary["data"]["testOutcomes"]["passed"], 2, "{summary}");
    let one = project.supercov(&[
        "--",
        "cargo",
        "test",
        "--test",
        "web",
        "query",
        "--",
        "--cases",
        "--nocapture",
    ]);
    one.succeeds();
    assert!(
        one.stdout()
            .contains(r#"custom cases ["query", "--cases", "--nocapture"]"#)
    );
    let coverage = project
        .supercov(&["runs", "latest", "test", "tests/checks.rs::web", "--json"])
        .json();
    assert!(coverage.to_string().contains("rust-custom"), "{coverage}");
    let result = project
        .supercov(&["runs", "latest", "mutants", "test", "--json"])
        .json();
    assert_eq!(result["summary"]["killed"], 5, "{result}");
    assert_eq!(result["summary"]["error"], 0, "{result}");
    let failed = project.supercov(&["--", "cargo", "test", "--test", "web", "--", "bad"]);
    assert_ne!(failed.code(), 0);
    let summary = project.supercov(&["runs", "latest", "--json"]).json();
    assert_eq!(summary["data"]["testOutcomes"]["failed"], 1, "{summary}");
}
