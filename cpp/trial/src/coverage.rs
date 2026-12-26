//! Lines, branches, conditions and MC/DC from the probes, in all and per test.

use crate::drive::{baseline, build, compiled, owner, Options};
use crate::evidence::Kind;
use crate::rewrite::{Cover, Decision, Mode};
use serde::Serialize;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::time::Instant;

#[derive(Serialize)]
struct Place {
    line: usize,
    column: usize,
    covered: bool,
}

#[derive(Serialize)]
struct Branch {
    line: usize,
    column: usize,
    end_line: usize,
    end_column: usize,
    yes: bool,
    no: bool,
}

#[derive(Serialize)]
struct Mcdc {
    line: usize,
    column: usize,
    end_line: usize,
    end_column: usize,
    conditions: Vec<bool>,
}

#[derive(Serialize)]
struct Report {
    path: String,
    statements: Vec<Place>,
    functions: Vec<Place>,
    branches: Vec<Branch>,
    mcdc: Vec<Mcdc>,
}

fn any(cover: &Cover, hits: &HashSet<u32>) -> bool {
    cover.iter().any(|h| hits.contains(h))
}

/// Unique cause with masking: two ways through that differ in one condition's value and in the
/// outcome, every other condition the same or not evaluated in one of them
fn independent(decision: &Decision, hits: &HashSet<u32>) -> Vec<bool> {
    let taken: Vec<&(u32, Vec<Option<bool>>, bool)> = decision.paths.iter().filter(|p| hits.contains(&p.0)).collect();
    (0..decision.conditions.len())
        .map(|c| {
            taken.iter().any(|a| {
                taken.iter().any(|b| {
                    a.2 != b.2
                        && matches!((a.1[c], b.1[c]), (Some(x), Some(y)) if x != y)
                        && (0..decision.conditions.len()).all(|o| o == c || a.1[o].is_none() || b.1[o].is_none() || a.1[o] == b.1[o])
                })
            })
        })
        .collect()
}

pub fn run(options: &Options) -> Result<serde_json::Value, String> {
    let mut built = build(options, Mode { coverage: true, mutants: false })?;
    let processes = baseline(options, &mut built)?;
    let started = Instant::now();
    let mut hits: HashSet<u32> = HashSet::new();
    // By program, then by test, or by suite for what ran outside the tests
    let mut tests: BTreeMap<(String, bool, String), (u32, HashSet<u32>, u64)> = BTreeMap::new();
    for process in &processes {
        let program = owner(&built.tests, process).map_or(String::new(), |t| built.tests[t].name.clone());
        for record in &process.records {
            hits.extend(&record.hits);
            let entry = tests.entry((program.clone(), record.kind == Kind::Test, record.name.clone())).or_default();
            entry.0 = process.framework;
            entry.1.extend(&record.hits);
            entry.2 += record.wall;
        }
    }
    let compiled = compiled(&built);
    let mut files = Vec::new();
    let mut lines: BTreeMap<String, BTreeMap<usize, Vec<u32>>> = BTreeMap::new();
    let mut total: BTreeMap<&str, (usize, usize)> = BTreeMap::new();
    let mut add = |name: &'static str, covered: bool| {
        let entry = total.entry(name).or_default();
        entry.0 += covered as usize;
        entry.1 += 1;
    };
    let (mut lost, mut excluded) = (0, 0);
    let absent = |region: &Option<u32>| region.is_some_and(|r| !compiled.contains(&r));
    for file in &built.state.files {
        let known = |cover: &Cover| !cover.iter().all(|h| built.dropped.contains(h));
        let place = |s: &crate::rewrite::Statement| Place { line: s.line, column: s.column, covered: any(&s.cover, &hits) };
        let mut report = Report { path: file.path.clone(), statements: vec![], functions: vec![], branches: vec![], mcdc: vec![] };
        for statement in &file.plan.statements {
            if absent(&statement.region) {
                excluded += 1;
                continue;
            }
            if !known(&statement.cover) {
                lost += 1;
                continue;
            }
            report.statements.push(place(statement));
            lines.entry(file.path.clone()).or_default().entry(statement.line).or_default().extend(&statement.cover);
        }
        report.functions = file.plan.functions.iter().filter(|f| known(&f.cover) && !absent(&f.region)).map(place).collect();
        for decision in &file.plan.decisions {
            if absent(&decision.region) {
                continue;
            }
            if !decision.conditions.iter().all(|c| known(&c.yes) && known(&c.no)) {
                lost += 1;
                continue;
            }
            for c in &decision.conditions {
                let (yes, no) = (any(&c.yes, &hits), any(&c.no, &hits));
                add("branches", yes);
                add("branches", no);
                report.branches.push(Branch { line: c.line, column: c.column, end_line: c.end_line, end_column: c.end_column, yes, no });
            }
            if decision.conditions.len() > 1 && !decision.paths.is_empty() {
                let conditions = independent(decision, &hits);
                for met in &conditions {
                    add("mcdc", *met);
                }
                report.mcdc.push(Mcdc { line: decision.line, column: decision.column, end_line: decision.end_line, end_column: decision.end_column, conditions });
            }
        }
        for function in &report.functions {
            add("functions", function.covered);
        }
        files.push(report);
    }
    for of in lines.values() {
        for cover in of.values() {
            add("lines", any(cover, &hits));
        }
    }
    // Which lines each test ran
    let mut per_test = Vec::new();
    let mut at: HashMap<u32, Vec<(&String, usize)>> = HashMap::new();
    for (path, of) in &lines {
        for (line, cover) in of {
            for hit in cover {
                at.entry(*hit).or_default().push((path, *line));
            }
        }
    }
    for ((program, is_test, name), (framework, reached, wall)) in &tests {
        let mut by: BTreeMap<&String, Vec<usize>> = BTreeMap::new();
        for (path, line) in reached.iter().filter_map(|h| at.get(h)).flatten() {
            by.entry(path).or_default().push(*line);
        }
        for lines in by.values_mut() {
            lines.sort_unstable();
            lines.dedup();
        }
        per_test.push(serde_json::json!({"program": program, "test": is_test, "name": name, "framework": framework, "ms": *wall as f64 / 1e6, "lines": by}));
    }
    std::fs::write(options.out.join("coverage.json"), serde_json::to_vec(&files).unwrap()).unwrap();
    std::fs::write(options.out.join("tests.json"), serde_json::to_vec(&per_test).unwrap()).unwrap();
    let took = started.elapsed().as_secs_f64();
    built.times.push(("report".into(), took));
    let sum: f64 = built.times.iter().map(|t| t.1).sum();
    Ok(serde_json::json!({
        "times": built.times, "total": sum, "coverage": total, "tests": tests.keys().filter(|t| t.1).count(), "dropped": built.dropped.len(), "not_measured": lost, "left_out_by_the_preprocessor": excluded,
        "parse_errors": built.state.files.iter().map(|f| f.plan.parse_errors).sum::<usize>(), "probes": built.state.hits,
    }))
}
