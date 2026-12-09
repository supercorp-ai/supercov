// The coverage report of one recorded run: the comment, the annotations, the outputs and the floors.
// The coverage action reports the run it measured; the merge action, the run it merged.
import { readFileSync } from 'node:fs';
import { join, relative } from 'node:path';
import { changedNeeds, comment, input, needAnnotations, percentage } from './lib.mjs';
import { environment, error, publish, query, reachBase } from './runner.mjs';

export async function report({ binary, version, cwd, workspace, pull, base, recorded, command, origin, failed, title, comment: post, floors: checked = true }) {
  const outputs = {};
  const floors = [];
  let body;
  if (failed !== undefined) {
    body = comment({ title, command, origin, version, failed });
  } else {
    const summary = query(binary, cwd, ['runs', recorded]).data;
    outputs['run-id'] = summary.run;
    outputs.lines = percentage(summary.coverage.lines.covered, summary.coverage.lines.total).replace('%', '');
    // Empty where the run did not measure branches (`metric`).
    outputs.branches = (summary.notMeasured ?? []).includes('branches') ? '' : percentage(summary.coverage.branches.covered, summary.coverage.branches.total).replace('%', '');

    const minimums = ['lines', 'branches', 'mcdc'].flatMap((metric) => {
      const floor = checked ? input(environment, `min-${metric}`) : '';
      return floor ? [`--min-${metric}`, floor] : [];
    });
    if (minimums.length > 0) {
      const check = query(binary, cwd, ['runs', recorded, 'check', ...minimums]);
      const outcome = check.data?.outcome ?? {};
      for (const violation of outcome.violations ?? []) {
        floors.push(`${violation.metric === 'mcdc' ? 'MC/DC' : violation.metric} ${percentage(violation.covered, violation.eligible)}, below ${violation.floorPpm / 10000}%`);
      }
      if (check.status !== 0 && floors.length === 0) {
        floors.push((outcome.reasons ?? [check.reply?.error?.message ?? 'the run could not be checked']).join('; '));
      }
    }

    let changed;
    let changedError;
    if (base) {
      if (reachBase(cwd, base)) {
        const floor = input(environment, 'min-changed-lines');
        ({ changed, changedError } = changedLines(binary, cwd, recorded, base, floor));
        if (changed) {
          if (changed.eligible > 0) outputs['changed-lines'] = percentage(changed.covered, changed.eligible).replace('%', '');
          if (floor && changed.outcome.result === 'fail') floors.push(`changed lines ${percentage(changed.covered, changed.eligible)}, below ${floor}%`);
          else if (floor && changed.outcome.result !== 'pass') floors.push(`changed lines: ${changed.outcome.reasons.join('; ')}`);
        }
      } else {
        changedError = `the history between this commit and ${base.slice(0, 12)} could not be fetched.`;
      }
    }

    const { inRepository, links } = addresses(cwd, workspace, pull);
    // The runs of servers the tests drove, each its own section.
    const servers = [];
    for (const companion of (summary.companions ?? []).filter((each) => each.role === 'server')) {
      const server = { language: companion.language, summary: query(binary, cwd, ['runs', companion.id]).data };
      if (base && changed) Object.assign(server, changedLines(binary, cwd, companion.id, base));
      servers.push(server);
    }
    body = comment({ title, command, origin, version, summary, changed, changedError, servers, floors, links, base });

    if (changed && input(environment, 'annotate', 'true') === 'true') {
      const left = [changed, ...servers.map((server) => server.changed)].filter(Boolean).flatMap((each) => each.needs);
      for (const line of needAnnotations(left, inRepository)) console.log(line);
    }
  }

  await publish({ pull, title, body, outputs, comment: post });

  if (failed !== undefined) process.exit(failed);
  if (floors.length > 0) {
    for (const floor of floors) error('Coverage below the floor', floor);
    process.exit(1);
  }
}

/// One run on the lines changed since `base`: what `check --diff` counts and judges against the
/// changed-lines floor, and what `gaps --diff` says each changed line still needs. A run that
/// cannot be read against the change gives the reason instead.
export function changedLines(binary, cwd, run, base, floor = '') {
  try {
    const check = query(binary, cwd, ['runs', run, 'check', '--diff', base, ...(floor ? ['--min-lines', floor] : [])]);
    const lines = check.data?.view?.totals?.find((total) => total.metric === 'lines');
    if (!lines) return { changedError: check.reply?.error?.message ?? 'the run could not be mapped onto the change' };
    // `--limit 0` lists every changed file with a gap, on one page.
    const gaps = query(binary, cwd, ['runs', run, 'gaps', '--diff', base, '--limit', '0']).data.gaps;
    const read = (file) => {
      try {
        return readFileSync(join(cwd, file), 'utf8');
      } catch {
        return undefined;
      }
    };
    return {
      changed: {
        covered: lines.covered,
        eligible: lines.eligible,
        outcome: check.data.outcome,
        unmeasuredFiles: check.data.diff.unmeasuredFiles,
        needs: changedNeeds(gaps, read),
      },
    };
  } catch (thrown) {
    return { changedError: thrown.message.split('\n')[0] };
  }
}

/// A run names files from where it ran; a pull request names them from the repository's root, and
/// links them at the commit it tested.
export function addresses(cwd, workspace, pull) {
  const prefix = relative(workspace, cwd).replaceAll('\\', '/');
  const inRepository = (file) => (prefix ? `${prefix}/${file}` : file);
  const sha = pull?.head?.sha ?? environment.GITHUB_SHA;
  const server = environment.GITHUB_SERVER_URL || 'https://github.com';
  const repository = environment.GITHUB_REPOSITORY;
  const links = repository && sha
    ? (file, start, end) => `${server}/${repository}/blob/${sha}/${inRepository(file).split('/').map(encodeURIComponent).join('/')}#L${start}${end === start ? '' : `-L${end}`}`
    : undefined;
  return { inRepository, links };
}
