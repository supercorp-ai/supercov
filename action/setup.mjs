// Puts the `supercov` binary on the job's PATH, for steps that run it themselves.
import { appendFileSync } from 'node:fs';
import { environment, run, supercov } from './runner.mjs';

run(async () => {
  const { binary, version } = await supercov();
  console.log(`Supercov ${version}: ${binary}`);
  if (environment.GITHUB_OUTPUT) appendFileSync(environment.GITHUB_OUTPUT, `path=${binary}\nversion=${version}\n`);
});
