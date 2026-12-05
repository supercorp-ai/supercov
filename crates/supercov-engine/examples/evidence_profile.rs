//! Development tool: replay a JavaScript run's post-run work on a downloaded
//! run's evidence, as `run_javascript` does it once the test command ends --
//! records parsed on every core and handed over, the analysis beside the
//! archive write, then publication with the analysis handed -- timing each.
//!
//! Usage: `evidence_profile ROOT RUN_DIRECTORY [COUNT]` -- ROOT gets
//! `.supercov/runs/<id>`; RUN_DIRECTORY holds `run.json` and `evidence.raw.gz`.

use std::{path::PathBuf, time::Instant};

use supercov_engine::{
    coverage_report::{
        ArchiveReportRequest, ExitCodeInput, ParsedResults, RawTestResult, analyze_coverage_entries,
    },
    evidence_archive::{read_archive, write_archive},
    lifecycle::{Archived, publish_archived_run},
    run_store::RunMetadata,
};

fn ms(started: Instant) -> f64 {
    started.elapsed().as_secs_f64() * 1000.0
}

fn main() {
    let mut args = std::env::args_os().skip(1).map(PathBuf::from);
    let root = args.next().expect("ROOT");
    let run = args.next().expect("RUN_DIRECTORY");
    let times = args
        .next()
        .map_or(1, |count| count.to_string_lossy().parse().expect("COUNT"));
    let metadata: RunMetadata =
        serde_json::from_str(&std::fs::read_to_string(run.join("run.json")).expect("run.json"))
            .expect("run metadata");
    let destination = root.join(".supercov/runs").join(&metadata.id);
    let archive = root
        .join(".supercov/work")
        .join(&metadata.id)
        .join("evidence.raw.gz");
    // As `supercov run` does: the process exits once the run is published.
    supercov_engine::threads::ends_after_this();
    for _ in 0..times {
        let _ = std::fs::remove_dir_all(&destination);
        let _ = std::fs::remove_dir_all(root.join(".supercov/work"));
        let entries = read_archive(&run.join("evidence.raw.gz")).expect("archive read");
        let started = Instant::now();
        let parsed = parse(&entries);
        let parse_ms = ms(started);
        let request = ArchiveReportRequest {
            archive_path: archive.clone(),
            run_id: metadata.id.clone(),
            generated_at: metadata.started_at.clone(),
            integrity: Some(serde_json::to_value(&metadata.integrity).expect("serializes")),
            test_exit_code: ExitCodeInput::Present(metadata.test_exit_code),
            test_filter: None,
        };
        let analysis_started = Instant::now();
        let (written, report, analysis_ms) = std::thread::scope(|scope| {
            let analysis = scope.spawn(|| {
                let started = Instant::now();
                let report = analyze_coverage_entries(&request, &entries, Some(parsed))
                    .expect("entries analysed");
                (report, ms(started))
            });
            let started = Instant::now();
            write_archive(entries.clone(), &archive).expect("archive written");
            let written = ms(started);
            let (report, analysis_ms) = analysis.join().unwrap();
            (written, report, analysis_ms)
        });
        let evidence_ms = ms(analysis_started) + parse_ms;
        std::thread::spawn(move || drop(entries));
        let started = Instant::now();
        let mut published = metadata.clone();
        published.raw_evidence.compressed_bytes =
            std::fs::metadata(&archive).expect("archive").len();
        publish_archived_run(
            &root,
            &published,
            &archive,
            Archived {
                report: Some(report),
                inputs: None,
                statement_exclusions: Ok(Vec::new()),
                parts: None,
            },
        )
        .expect("published");
        eprintln!(
            "parse {parse_ms:.0}ms analysis {analysis_ms:.0}ms archive {written:.0}ms evidence {evidence_ms:.0}ms publication {:.0}ms",
            ms(started)
        );
    }
}

/// Every result record parsed on every core, by entry, as
/// `javascript_archive_entries` hands them to the analysis.
fn parse(entries: &[supercov_engine::evidence_archive::EvidenceArchiveEntry]) -> ParsedResults {
    let records = entries
        .iter()
        .flat_map(|entry| {
            let path = entry.path.as_str();
            if path == "mcdc.json" || path.ends_with("/mcdc.json") {
                vec![(path, entry.contents.as_slice())]
            } else if path == "mcdc.jsonl" || path.ends_with(".mcdc.jsonl") {
                entry
                    .contents
                    .strip_suffix(b"\n")
                    .expect("newline")
                    .split(|byte| *byte == b'\n')
                    .map(|line| (path, line))
                    .collect()
            } else {
                Vec::new()
            }
        })
        .collect::<Vec<_>>();
    let workers = std::thread::available_parallelism().map_or(1, usize::from);
    let chunk = records.len().div_ceil(workers).max(1);
    let parts = std::thread::scope(|scope| {
        records
            .chunks(chunk)
            .map(|part| {
                scope.spawn(move || {
                    part.iter()
                        .map(|(path, bytes)| {
                            (
                                *path,
                                serde_json::from_slice::<RawTestResult>(bytes).expect("record"),
                            )
                        })
                        .collect::<Vec<_>>()
                })
            })
            .collect::<Vec<_>>()
            .into_iter()
            .map(|handle| handle.join().unwrap())
            .collect::<Vec<_>>()
    });
    let mut parsed = ParsedResults::default();
    for (path, result) in parts.into_iter().flatten() {
        parsed.entry(path.to_owned()).or_default().push(result);
    }
    parsed
}
