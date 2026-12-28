//! Supercov's single coverage engine. Target-language runtime adapters remain
//! thin generated shims; instrumentation, orchestration, analysis and queries
//! are owned here.

// Stored indexes and evidence address lengths and offsets in 64 bits, read
// back as `usize` without a check that could only fail on a narrower target.
// Every target Supercov ships is 64-bit.
#[cfg(not(target_pointer_width = "64"))]
compile_error!("Supercov builds for 64-bit targets only");

// Standard error that cannot be written is not Supercov's failure:
// `supercov -- npm test 2>&1 | head` closes it early, and std's `eprintln!`
// panics then. This writes where it does and passes over a write that fails.
macro_rules! eprintln {
    ($($argument:tt)*) => {{
        use std::io::Write as _;
        let _ = writeln!(std::io::stderr(), $($argument)*);
    }};
}

pub mod agent_json;
pub mod ant_build;
pub mod assertion_coverage;
pub mod change_diff;
pub mod child_signal_guard;
pub mod contained;
pub mod coverage_analysis;
pub mod coverage_export;
pub mod coverage_html;
pub mod coverage_index;
pub mod coverage_query;
pub mod coverage_report;
mod cpp_build;
pub mod cpp_compiler;
pub mod cpp_evidence;
mod cpp_instrumenter;
mod cpp_judge;
mod cpp_lex;
mod cpp_limits;
mod cpp_macros;
mod cpp_manifest;
mod cpp_msvc;
pub mod cpp_mutants;
pub mod cpp_natives;
mod cpp_outline;
pub mod cpp_project;
pub mod cpp_run;
mod cpp_streams;
mod cpp_strong;
mod cpp_tree;
mod cpp_writer;
mod cpp_yard;
mod csharp_command;
pub mod csharp_evidence;
pub mod csharp_map;
pub mod csharp_mutants;
mod csharp_outline;
pub mod csharp_project;
pub mod csharp_run;
mod csharp_strong;
pub mod csharp_tools;
mod csharp_worker;
mod dart_command;
mod dart_compiler;
pub mod dart_evidence;
pub mod dart_instrumenter;
mod dart_judge;
pub mod dart_mutants;
mod dart_outline;
pub mod dart_project;
pub mod dart_run;
mod dart_runners;
pub mod dart_strong;
pub mod dart_workspace;
pub mod decision_shape;
// Windows links each dependency to where it is installed.
#[cfg_attr(windows, allow(dead_code))]
mod dependents;
#[cfg(unix)]
pub mod docker_proxy;
#[cfg(unix)]
mod early_start;
#[cfg(not(unix))]
#[path = "early_start_windows.rs"]
mod early_start;
#[cfg(target_vendor = "apple")]
pub use early_start::leaks;
pub mod evidence_archive;
pub mod fault;
pub mod fault_fs;
pub mod fault_process;
pub mod frontend_detection;
pub mod frontend_protocol;
pub mod go_instrumenter;
mod go_kept;
pub mod go_mutants;
pub mod go_project;
pub mod go_run;
pub mod go_strong;
pub mod go_test_harness;
pub mod go_tools;
pub mod hits;
pub mod indexed_query;
pub mod integrity;
pub mod interned;
pub mod javascript_frontend;
pub mod javascript_run;
#[cfg(test)]
mod js_babel_print;
pub mod js_compiled_equivalence;
mod js_constant_uses;
mod js_copy;
mod js_edits;
pub mod js_instrumenter;
mod js_kept;
mod js_mutant_links;
mod js_mutants;
mod js_regex_mutants;
mod js_schemata;
mod js_static_mutants;
mod js_value_reads;
mod js_weak_mutation;
pub mod jvm_instrumenter;
pub mod jvm_mutants;
pub mod jvm_project;
pub mod jvm_run;
pub mod jvm_schemata;
pub mod jvm_strong;
mod kotlin_conditions;
mod kotlin_grammar;
pub mod lifecycle;
mod links;
pub mod metric_selection;
pub mod mutant_list;
pub mod mutants_query;
pub mod mutation_report;
pub mod native_typescript;
pub mod orchestration;
pub mod outside_evidence;
pub mod owned_evidence;
pub mod owned_server;
mod php_command;
pub mod php_evidence;
pub mod php_instrumenter;
pub mod php_mutants;
mod php_outline;
pub mod php_project;
mod php_reading;
pub mod php_run;
pub mod php_strong;
pub mod php_workspace;
pub mod probe_v2;
pub mod process_supervision;
pub mod progress;
pub mod project_discovery;
pub mod python_evidence;
#[cfg(any(test, feature = "oracle-harnesses"))]
pub mod python_frontend;
pub mod python_instrumenter;
pub mod python_mutants;
pub mod python_project;
pub mod python_run;
pub mod python_strong;
pub mod query_index;
mod recorded_json;
mod registration;
mod result_ids;
pub mod ruby_evidence;
pub mod ruby_instrumenter;
pub mod ruby_mutants;
pub mod ruby_probes;
pub mod ruby_project;
pub mod ruby_run;
pub mod run_currency;
pub mod run_merge;
pub mod run_query;
pub mod run_store;
pub mod run_view;
pub mod rust_build_cache;
mod rust_cargo_config_model;
pub mod rust_cargo_configuration;
pub mod rust_instrumenter;
mod rust_libtest_report;
mod rust_mutants;
pub mod rust_owned_doctests;
pub mod rust_owned_nextest;
pub mod rust_project;
pub mod rust_reads;
pub mod rust_run;
pub mod rust_runner_attempt;
pub mod rust_runtime;
mod rust_schemata;
pub mod rust_strong;
pub mod rust_test_context;
pub mod rust_test_runner;
mod rust_value_probes;
pub mod rust_wasm;
pub mod rust_wasm_browser;
pub mod rust_wasm_evidence;
pub mod rust_wasm_pack;
pub mod rust_worker;
pub mod security_candidates;
pub mod served_tests;
pub mod source_capture;
pub mod source_discovery;
pub mod source_manifest;
pub mod source_tools;
pub mod source_units;
mod source_view;
mod stable_ids;
#[cfg(test)]
mod store_shapes;
pub mod strong_anchors;
mod strong_copies;
pub mod strong_driver;
mod strong_order;
pub mod strong_plan;
pub mod strong_reach;
pub mod strong_tiers;
pub mod strong_verdicts;
pub mod support_reach;
pub mod swift_build;
mod swift_command;
pub mod swift_evidence;
mod swift_facts;
mod swift_judge;
pub mod swift_map;
pub mod swift_mutants;
mod swift_outline;
pub mod swift_project;
pub mod swift_run;
pub mod swift_strong;
pub mod swift_tools;
pub mod test_command_discovery;
#[cfg(test)]
mod test_directory;
pub mod test_kind;
pub mod test_loads;
pub mod threads;
mod typescript_imports;
pub mod workspace;
#[cfg(target_os = "macos")]
mod xcode_build;
#[cfg(target_os = "macos")]
mod xcode_command;
#[cfg(target_os = "macos")]
mod xcode_judge;
#[cfg(target_os = "macos")]
mod xcode_plan;
#[cfg(target_os = "macos")]
mod xcode_results;

pub use supercov_contracts::CONTRACT_VERSION;

pub fn version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

pub fn lap(name: &str) {
    static LAST: std::sync::Mutex<Option<std::time::Instant>> = std::sync::Mutex::new(None);
    let mut last = LAST.lock().unwrap();
    let now = std::time::Instant::now();
    if let Some(before) = *last { eprintln!("LAP {name} {:.2}", (now - before).as_secs_f64() * 1000.0); }
    *last = Some(now);
}
