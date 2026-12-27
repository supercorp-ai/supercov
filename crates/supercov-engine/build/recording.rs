// Inputs to the evidence a run records. Each frontend includes its own
// runtime and everything shared. New code defaults to shared: a module's
// name alone does not establish that only one language uses it (Rust
// Workers use javascript_run and several languages use js_mutant_links).
pub const FRONTENDS: [&str; 11] = [
    "RUST", "JS", "PYTHON", "RUBY", "GO", "JVM", "PHP", "CSHARP", "DART", "CPP", "SWIFT",
];

pub fn domain(path: &str) -> &'static str {
    match path {
        "src/coverage_html.rs"
        | "src/coverage_export.rs"
        | "src/agent_json.rs"
        | "src/run_merge.rs"
        | "src/indexed_query.rs" => "OUTPUT",
        "src/rust_owned_doctests.rs"
        | "src/rust_owned_nextest.rs"
        | "src/rust_test_runner.rs"
        | "src/rust_libtest_report.rs" => "RUST",
        _ if path.starts_with("runtime-assets/rust-") => "RUST",
        _ if path.starts_with("runtime-assets/javascript/") => "JS",
        _ if path.starts_with("runtime-assets/python/") => "PYTHON",
        _ if path.starts_with("runtime-assets/ruby/") => "RUBY",
        _ if path.starts_with("runtime-assets/php/") => "PHP",
        _ if path.starts_with("runtime-assets/csharp/") => "CSHARP",
        _ if path.starts_with("runtime-assets/dart/") => "DART",
        _ if path.starts_with("runtime-assets/cpp/") => "CPP",
        _ if path.starts_with("runtime-assets/swift/") => "SWIFT",
        _ if path.starts_with("runtime-assets/go/") => "GO",
        _ if path.starts_with("runtime-assets/jvm/")
            || path.starts_with("vendor/tree-sitter-kotlin/") =>
        {
            "JVM"
        }
        _ => "SHARED",
    }
}
