// Rust mutation comparisons use cargo-mutants' own source positions and
// replacement, including an empty replacement for a deletion.
export function cargoId(mutant) {
  const { start, end } = mutant.span;
  return `${mutant.file}:${start.line}:${start.column}-${end.line}:${end.column}:${mutant.genre}:${mutant.replacement || "removed"}`;
}

export function agreement(supercov, reference, weakRows) {
  const detected = (status) => status === "killed" || status === "timeout";
  const caught = (summary) => summary === "CaughtMutant" || summary === "Timeout";
  const counts = { matched: 0, agree: 0, onlyCargoMutants: [], onlySupercov: [] };
  const violations = [];
  const viability = [];
  for (const [id, summary] of reference) {
    const verdict = supercov[id];
    if (!verdict) {
      counts.onlyCargoMutants.push(id);
      continue;
    }
    counts.matched += 1;
    const unviable = [summary === "Unviable", verdict.status === "unviable"];
    if (unviable[0] || unviable[1]) {
      if (unviable[0] === unviable[1]) counts.agree += 1;
      else viability.push({ id, cargoMutants: summary, supercov: verdict.status, reason: verdict.reason });
      continue;
    }
    if (caught(summary) === detected(verdict.status)) {
      counts.agree += 1;
    } else {
      violations.push({ id, cargoMutants: summary, supercov: verdict.status, reason: verdict.reason ?? null });
    }
  }
  for (const id of Object.keys(supercov)) if (!reference.has(id)) counts.onlySupercov.push(id);

  const weak = { statuses: {}, violations: [] };
  for (const mutant of weakRows) {
    weak.statuses[mutant.status] = (weak.statuses[mutant.status] ?? 0) + 1;
    const summary = reference.get(mutant.id);
    if (caught(summary) && ["not-infected", "not-reached", "equivalent"].includes(mutant.status)) {
      weak.violations.push({ id: mutant.id, cargoMutants: summary, weak: mutant.status, reason: mutant.weak?.reason ?? null });
    }
  }

  return {
    weak,
    matched: counts.matched,
    agree: counts.agree,
    soundnessViolations: violations,
    viabilityDisagreements: viability,
    onlyCargoMutants: counts.onlyCargoMutants,
    onlySupercov: counts.onlySupercov,
  };
}
