//! The strong pass for Swift: every mutant of a package in one build of its
//! own, each switched on when a test process starts.
//!
//! The user's command runs in a copy of the project, as when it is measured.
//! The `swift` that stands in for the toolchain's builds the copy with its
//! mutants in the place of probes, and once the command's own tests have run
//! without any, it has them judge each mutant (`crate::swift_judge`): there
//! the directory, the variables and the options are the command's.
//!
//! The copy is kept for the next pass, apart from the one that is measured in,
//! so that each builds again only what changed.

use std::io::Write;

use crate::fault_fs as fs;
use crate::lifecycle::ProjectLock;
use crate::orchestration::{ExecutionPhase, ExecutionPlan, PhaseKind, execute_plan};
use crate::process_supervision::{CommandSpec, SupervisionOptions};
use crate::strong_driver::{PHASE, StrongPass};
use crate::swift_judge::{Results, planned_files, verdict};
use crate::swift_project::discover_swift_files;
use crate::swift_run::{Purpose, copied, environment};
use crate::swift_tools::{PASS_VARIABLE, home};
use crate::workspace::{canonicalize_simplified, recover_cached_workspace};

/// Runs the plan's undecided mutants, and has a verdict written for each.
pub fn run_strong_swift(pass: &StrongPass, diagnostics: &mut dyn Write) -> Result<i32, String> {
    let results = &pass.strong.results;
    // fault-site: swift-strong.root
    let root = canonicalize_simplified(&pass.root)
        .map_err(|error| format!("{}: {error}", pass.root.display()))?;
    let started = format!("unix-ms-{}", now());
    let mut lock =
        ProjectLock::acquire(&root, &pass.run_id, &started).map_err(|error| error.to_string())?;
    let done = (|| {
        let files = discover_swift_files(&root)?;
        recover_cached_workspace(&root, &lock).map_err(|error| error.to_string())?;
        let planned = planned_files(&pass.strong.plan)?;
        let workspace = copied(&root, &lock, &files, Purpose::Mutants(&planned))?;
        crate::workspace::keep_supercov_out_of_scans(&workspace);
        let program = pass.watchdog_program.as_deref();
        let program = program.ok_or_else(|| "the pass has nothing to stand in for swift".into());
        let environment = program.and_then(|program| {
            let home = home(&root)?;
            environment(program, &pass.run_id, &home, &workspace)
        });
        let mut environment = environment?;
        environment.push((PASS_VARIABLE.into(), results.into()));
        let phase = results.with_file_name(PHASE);
        // Only for whoever watches.
        let _ = fs::write(&phase, "building the copy with its mutants");
        let log = results.with_file_name(format!("swift-{}.log", now()));
        let plan = ExecutionPlan {
            preparation: Vec::new(),
            test: ExecutionPhase {
                name: "test".into(),
                kind: PhaseKind::Test,
                command: CommandSpec {
                    program: pass.command[0].clone().into(),
                    arguments: pass.command[1..].iter().map(Into::into).collect(),
                    cwd: workspace,
                    environment: Some(environment),
                    captured_output: Some(log.clone()),
                    keep_failed_output: true,
                    console: None,
                },
            },
        };
        let options = SupervisionOptions::from_environment().map_err(|error| error.to_string())?;
        let ended = execute_plan(&plan, options, diagnostics, |_, _| Ok(()))
            .map_err(|error| error.to_string())?;
        let _ = fs::remove_file(&phase);
        if ended.interrupted_signal.is_none() {
            let why = format!(
                "the command (exit {}) did not get to its tests: {}",
                ended.exit_code,
                log.display()
            );
            Results::open(results)?.record_rest(&pass.strong.plan, &verdict("error", Some(why)))?;
        }
        Ok(ended.exit_code)
    })();
    let released = lock.release().map_err(|error| error.to_string());
    done.and_then(|code| released.map(|()| code))
}

fn now() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_millis())
}
