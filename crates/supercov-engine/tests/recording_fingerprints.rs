#[path = "../build/recording.rs"]
mod recording;

use supercov_engine::integrity::FrontendIntegrityInputs as Inputs;

#[test]
fn runtimes_are_private_and_shared_measurement_changes_reach_every_language() {
    for (frontend, path, inputs) in [
        (
            "RUST",
            "runtime-assets/rust-region-runtime.rs",
            Inputs::embedded_rust(),
        ),
        (
            "JS",
            "runtime-assets/javascript/v8CoverageHook.cjs",
            Inputs::embedded_javascript(),
        ),
        (
            "PYTHON",
            "runtime-assets/python/supercov_probes.py",
            Inputs::embedded_python(),
        ),
        (
            "RUBY",
            "runtime-assets/ruby/supercov_rspec.rb",
            Inputs::embedded_ruby(),
        ),
        (
            "GO",
            "runtime-assets/go/supercov/mutants.go",
            Inputs::embedded_go(),
        ),
        (
            "JVM",
            "runtime-assets/jvm/com/supercorp/supercov/Supercov.java",
            Inputs::embedded_jvm(),
        ),
    ] {
        assert!(recording::FRONTENDS.contains(&frontend));
        assert_eq!(recording::domain(path), frontend);
        assert_eq!(
            inputs.engine_execution_sha256,
            env!("SUPERCOV_SHARED_SOURCE_SHA256")
        );
        assert_ne!(
            inputs.engine_instrumenter_sha256,
            env!("SUPERCOV_ENGINE_SOURCE_SHA256")
        );
    }
    assert_eq!(
        Inputs::embedded_rust().engine_instrumenter_sha256,
        env!("SUPERCOV_RUST_FRONTEND_SOURCE_SHA256")
    );
    assert_eq!(recording::domain("src/rust_test_runner.rs"), "RUST");
    assert_eq!(recording::domain("src/coverage_html.rs"), "OUTPUT");
    assert_eq!(
        recording::domain("vendor/tree-sitter-kotlin/src/parser.c"),
        "JVM"
    );
    for path in [
        "src/js_mutant_links.rs",
        "src/javascript_run.rs",
        "src/new.rs",
    ] {
        assert_eq!(recording::domain(path), "SHARED");
    }
}
