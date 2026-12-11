use super::{Options, StoredRun, StrongPlan, StrongVerdicts};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, BinaryHeap};
use std::path::Path;

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Ownership {
    count: usize,
    mutant_set: String,
    owners: BTreeMap<String, usize>,
}

pub(super) fn assign(
    plan: &StrongPlan,
    count: usize,
    history: Option<&Path>,
    duplicates: &BTreeMap<String, String>,
) -> Result<Ownership, String> {
    let mut costs = plan.estimated_ms();
    if let Some(path) = history {
        let doc: StrongVerdicts = read_json(path)?;
        for (id, verdict) in doc.mutants {
            if let Some(cost) = costs.get_mut(&id) {
                *cost = verdict.duration_ms;
            }
        }
    }
    // Longest first. Break equal loads by the number assigned, including
    // mutants decided with no test time, then by the stable shard number.
    costs.retain(|id, _| !duplicates.contains_key(id));
    let mut costs = costs.into_iter().collect::<Vec<_>>();
    costs.sort_unstable_by(|(a, x), (b, y)| y.cmp(x).then(a.cmp(b)));
    let mut loads = (1..=count.min(costs.len()))
        .map(|i| Reverse((0u128, 0usize, i)))
        .collect::<BinaryHeap<_>>();
    let mut owners = BTreeMap::new();
    for (id, cost) in costs {
        let Reverse((load, assigned, shard)) =
            loads.pop().expect("one shard for every nonempty plan");
        owners.insert(id, shard);
        loads.push(Reverse((load + u128::from(cost), assigned + 1, shard)));
    }
    for (duplicate, representative) in duplicates {
        owners.insert(duplicate.clone(), owners[representative]);
    }
    Ok(Ownership {
        count,
        mutant_set: plan.mutant_set.clone(),
        owners,
    })
}

fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T, String> {
    let file = std::fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    serde_json::from_reader(std::io::BufReader::new(file))
        .map_err(|e| format!("{}: {e}", path.display()))
}

pub(super) fn read(
    path: &Path,
    plan: &StrongPlan,
    shard: Option<(usize, usize)>,
) -> Result<Ownership, String> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Saved {
        shard_plan: Ownership,
    }
    let Saved { shard_plan: saved } = read_json(path)?;
    if saved.count == 0
        || shard.is_some_and(|(_, n)| n != saved.count)
        || saved
            .owners
            .values()
            .any(|k| !(1..=saved.count).contains(k))
    {
        return Err("shared plan has an invalid or mismatched shard number".into());
    }
    if saved.mutant_set != plan.mutant_set
        || saved.owners.len() != plan.mutants.len()
        || plan
            .mutants
            .iter()
            .any(|m| !saved.owners.contains_key(&m.id))
    {
        return Err("shared plan covers a different mutant set or file selection".into());
    }
    Ok(saved)
}

impl Ownership {
    pub(super) fn members(&self, shard: usize) -> BTreeSet<String> {
        self.owners
            .iter()
            .filter(|(_, owner)| **owner == shard)
            .map(|(id, _)| id.clone())
            .collect()
    }

    pub(super) fn remaining(
        &self,
        plan: &StrongPlan,
        duplicates: &BTreeMap<String, String>,
        run: &StoredRun,
        path: &Path,
        options: &Options,
    ) -> Value {
        let mut groups = BTreeMap::<usize, Vec<&str>>::new();
        for m in &plan.mutants {
            groups.entry(self.owners[&m.id]).or_default().push(&m.id);
        }
        let pending: BTreeSet<_> = plan.mutants.iter().map(|m| m.id.as_str()).collect();
        for (id, representative) in duplicates {
            if pending.contains(representative.as_str()) {
                groups
                    .entry(self.owners[representative])
                    .or_default()
                    .push(id);
            }
        }
        let rows = groups
            .into_iter()
            .map(|(shard, mutants)| {
                let mut command = vec![
                    "supercov".to_owned(),
                    "runs".into(),
                    run.id.clone(),
                    "mutants".into(),
                    "test".into(),
                    "--shard-plan".into(),
                    path.display().to_string(),
                    "--shard".into(),
                    format!("{shard}/{}", self.count),
                ];
                for file in &options.files {
                    command.extend(["--file".into(), file.clone()]);
                }
                if let Some(diff) = &options.diff {
                    command.extend(["--diff".into(), diff.clone()]);
                }
                if let Some(factor) = options.timeout_factor {
                    command.extend(["--timeout-factor".into(), factor.to_string()]);
                }
                if let Some(args) = &options.command {
                    command.push("--".into());
                    command.extend(args.iter().cloned());
                }
                json!({"shard": shard, "mutants": mutants, "command": command})
            })
            .collect::<Vec<_>>();
        json!(rows)
    }
}
