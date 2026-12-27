//! The mutants of a Swift run, as the rewriter lists them while it puts the
//! probes in (`runtime/swift/rewriter/Mutants.swift`).
//!
//! Every run has the list: finding them costs a run nothing that can be
//! measured, and no other place knows which code of a file is compiled. So
//! `supercov mutants` plans from any run and measures none again.

use std::collections::BTreeMap;
use std::path::PathBuf;

use crate::evidence_archive::EvidenceArchiveEntry;
use crate::go_instrumenter::stable_obligation_id;
use crate::mutant_list::{CandidateMutant, MutantsFile, mutant_id};
use crate::swift_build::{Mutant, Package, Source};
use crate::swift_map::{Measured, Text};

/// Swift's name in a mutant list.
pub const SWIFT: &str = "swift";

/// The tool whose operators these are.
pub const MUTANT_SET: &str = "muter@17";

/// `mutant` as every language lists one, without its links to what a run
/// measured.
pub(crate) fn candidate(file: &str, text: &Text, mutant: &Mutant) -> CandidateMutant {
    let mut candidate = CandidateMutant {
        id: String::new(),
        mutator: mutant.name.clone(),
        replacement: mutant.text.clone(),
        start: text.place_in_units(mutant.start),
        end: text.place_in_units(mutant.end),
        original: text.between((mutant.start, mutant.end)).to_owned(),
        operator: None,
        value_used: false,
        effects: false,
        statement: None,
        function: None,
        statement_inside: false,
        decision: None,
        branch: None,
        chain: None,
        compare: None,
        probe: None,
        arrow: None,
        equivalent: None,
        untestable: None,
        reads: None,
        used_in: None,
        is_static: false,
        unplaceable: None,
        log_only: false,
    };
    candidate.id = mutant_id(file, &candidate);
    candidate
}

/// The innermost of `spans` around `mutant`.
fn around(spans: impl Iterator<Item = (usize, usize)>, mutant: &Mutant) -> Option<(usize, usize)> {
    spans
        .filter(|(start, end)| *start <= mutant.start && mutant.end <= *end)
        .min_by_key(|(start, end)| end - start)
}

fn of_file(file: &str, text: &Text, source: &Source) -> Vec<CandidateMutant> {
    let records = &source.records;
    let link = |kind: &str, (start, end): (usize, usize)| {
        stable_obligation_id(SWIFT, file, kind, start, end)
    };
    let listed = source.mutants.iter().map(|mutant| {
        let statements = records.statements.iter().map(|it| (it.start, it.end));
        let functions = records.functions.iter().map(|it| (it.start, it.end));
        let (statement, function) = (around(statements, mutant), around(functions, mutant));
        let inside =
            statement
                .zip(function)
                .is_some_and(|((start, end), (function, function_end))| {
                    function <= start && end <= function_end
                });
        CandidateMutant {
            statement: statement.map(|span| link("statement", span)),
            function: function.map(|span| link("function", span)),
            statement_inside: inside,
            ..candidate(file, text, mutant)
        }
    });
    listed.collect()
}

/// The entry of a run's archive that lists its mutants.
pub(crate) fn listed(
    packages: &[(PathBuf, Package)],
    measured: &Measured,
) -> Result<EvidenceArchiveEntry, String> {
    let files = packages.iter().flat_map(|(_, package)| &package.files);
    let files = files
        .filter_map(|(file, source)| Some((file, source, measured.sources.get(file)?)))
        .filter(|(_, source, _)| !source.mutants.is_empty())
        .collect::<Vec<_>>();
    let listed = crate::threads::parallel_map(&files, |(file, source, text)| {
        ((*file).clone(), of_file(file, text, source))
    });
    let list = MutantsFile::listed(
        SWIFT,
        MUTANT_SET,
        listed.into_iter().collect::<BTreeMap<_, _>>(),
    );
    Ok(EvidenceArchiveEntry {
        path: "mutants.json".into(),
        contents: serde_json::to_vec(&list).map_err(|error| error.to_string())?,
    })
}
