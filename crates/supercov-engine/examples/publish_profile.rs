//! Development tool: publish a downloaded run's evidence again into a scratch
//! root and answer its first query, timing each, so the two can be profiled
//! away from CI.
//!
//! Usage: `publish_profile ROOT RUN_DIRECTORY [COUNT]` -- ROOT gets
//! `.supercov/runs/<id>`; RUN_DIRECTORY holds `run.json` and `evidence.raw.gz`.

use std::{path::PathBuf, time::Instant};

use supercov_engine::{
    lifecycle::publish_run,
    run_store::{RunMetadata, StoredRun, open_or_rebuild_query_index},
};

fn main() {
    let mut args = std::env::args_os().skip(1).map(PathBuf::from);
    let root = args.next().expect("ROOT");
    let run = args.next().expect("RUN_DIRECTORY");
    let times = args
        .next()
        .map_or(1, |count| count.to_string_lossy().parse().expect("COUNT"));
    let text = std::fs::read_to_string(run.join("run.json")).expect("run.json");
    let metadata: RunMetadata = serde_json::from_str(&text).expect("run metadata");
    let destination = root.join(".supercov/runs").join(&metadata.id);
    for _ in 0..times {
        let _ = std::fs::remove_dir_all(&destination);
        let _ = std::fs::remove_dir_all(root.join(".supercov/work"));
        let started = Instant::now();
        let published =
            publish_run(&root, &metadata, &run.join("evidence.raw.gz")).expect("published");
        let publication = started.elapsed().as_secs_f64() * 1000.0;
        let started = Instant::now();
        open_or_rebuild_query_index(&StoredRun {
            id: metadata.id.clone(),
            evidence_path: published.join("evidence.raw.gz"),
            metadata_path: published.join("run.json"),
            query_index_path: published.join(supercov_engine::run_store::RUST_QUERY_INDEX_FILE),
            directory: published,
            metadata: metadata.clone(),
        })
        .expect("indexed");
        eprintln!(
            "publication {publication:.1}ms first query {:.1}ms",
            started.elapsed().as_secs_f64() * 1000.0
        );
    }
}
