// Reports the parts of a suite as one: the runs the coverage action uploaded with `part` in this
// workflow run's earlier jobs, merged, and said on the pull request as one run is.
import { spawnSync } from 'node:child_process';
import { mkdirSync, readFileSync } from 'node:fs';
import { join } from 'node:path';
import { input } from './lib.mjs';
import { report } from './report.mjs';
import { context, downloadRuns, environment, run, supercov } from './runner.mjs';

run(async () => {
  const { workspace, cwd, pull, base } = context();
  const { binary, version } = await supercov();
  const title = input(environment, 'title', 'Coverage');
  const runs = join(cwd, '.supercov', 'runs');
  mkdirSync(runs, { recursive: true });
  const parts = await downloadRuns('supercov-part-', runs);
  if (parts.length === 0) {
    throw new Error('no part to merge: give each job of the suite the coverage action with `part`, and list those jobs in this job\'s `needs`');
  }
  const names = parts.map((part) => part.name.slice('supercov-part-'.length));
  console.log(`Merging ${parts.length} part(s): ${names.join(', ')}`);
  const commands = [...new Set(parts.map(({ id }) => {
    const metadata = JSON.parse(readFileSync(join(runs, id, 'run.json'), 'utf8'));
    return metadata.command.join(' ');
  }).filter(Boolean))];

  let recorded = parts[0].id;
  if (parts.length > 1) {
    const merged = spawnSync(binary, ['merge', ...parts.map((part) => part.id)], { cwd, encoding: 'utf8' });
    process.stderr.write(merged.stderr);
    recorded = `${merged.stderr}\n${merged.stdout}`.match(/merged run (run_[0-9a-f]+)/)?.[1];
    if (merged.status !== 0 || !recorded) throw new Error(`the parts could not be merged:\n${merged.stderr.trim()}`);
  }
  const inline = (text) => `\`${String(text).replaceAll('`', '')}\``;
  const origin = `merging ${parts.length === 1 ? 'one part' : `${parts.length} parts`} (${names.join(', ')})${commands.length > 0 ? ` of ${commands.map(inline).join(', ')}` : ''}`;
  return report({ binary, version, cwd, workspace, pull, base, recorded, command: commands.join(' ; '), origin, title });
});
