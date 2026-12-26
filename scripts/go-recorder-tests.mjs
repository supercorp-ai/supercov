// The Go recorder's own tests, plainly and under Go's race detector.
//
//   node scripts/go-recorder-tests.mjs
//
// Under `-race` the recorder keeps its counts where the detector does not
// look, so its tests have to pass there too. Go has no detector for some
// systems (Windows on ARM) and says so; that is the only thing that is passed
// over. Without a C compiler, which `-race` needs, this fails.
import { spawnSync } from 'node:child_process';
import { resolve } from 'node:path';

const cwd = resolve(import.meta.dirname, '../runtime/go/supercov');
for (const flags of [[], ['-race']]) {
  const run = spawnSync('go', ['test', '-count=1', ...flags, './...'], { cwd, encoding: 'utf8' });
  if (run.error) throw run.error;
  process.stdout.write(run.stdout);
  process.stderr.write(run.stderr);
  if (run.status !== 0 && !run.stderr.includes('-race is not supported on')) process.exit(1);
}
