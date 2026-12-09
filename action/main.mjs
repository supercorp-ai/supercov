// Runs a test command under Supercov and says on the pull request what the change left untested.
// With `part`, the run is one part of the suite: it goes to the merge action instead.
import { input, metricOptions } from './lib.mjs';
import { report } from './report.mjs';
import { context, environment, measure, notice, run, runDirectory, supercov, testCommand, uploadRun } from './runner.mjs';

run(async () => {
  const { workspace, cwd, pull, base } = context();
  const { binary, version } = await supercov();
  const command = testCommand(binary, cwd, version);
  const title = input(environment, 'title', 'Coverage');
  const { exit, recorded } = measure(binary, cwd, metricOptions(input(environment, 'metric')), command);

  const part = input(environment, 'part');
  if (part) {
    if (!/^[\w.-]+$/.test(part)) throw new Error(`part: ${JSON.stringify(part)} is no artifact name; use letters, digits, '.', '-' and '_'`);
    if (exit === 0) {
      const directory = runDirectory(cwd, workspace, recorded);
      if (!directory) throw new Error(`the run ${recorded} was not found under ${cwd}`);
      await uploadRun(`supercov-part-${part}`, directory);
      notice(`Uploaded as the part ${part}: supercorp-ai/supercov/merge@v5 in a later job reports the parts together.`);
    }
    // A part's own report goes to the job summary only, and a part is checked against no floor: it
    // holds some of the suite.
    return report({ binary, version, cwd, workspace, pull, base: '', recorded, command, failed: exit === 0 ? undefined : exit, title: `${title} (${part})`, comment: false, floors: false });
  }
  return report({ binary, version, cwd, workspace, pull, base, recorded, command, failed: exit === 0 ? undefined : exit, title });
});
