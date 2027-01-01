// Start the clock before the diagnostic command. Merge stderr and
// stdout in the child so the log preserves the order of its writes.
import { spawn } from 'node:child_process';
import { createInterface } from 'node:readline';

const start = process.hrtime.bigint();
const child = spawn('bash', ['-c', 'exec "$@" 2>&1', 'elapsed', ...process.argv.slice(2)], {
  stdio: ['inherit', 'pipe', 'inherit'],
});
child.on('close', (code) => { process.exitCode = code ?? 1; });
for await (const line of createInterface({ input: child.stdout })) {
  const seconds = Number(process.hrtime.bigint() - start) / 1e9;
  console.log(seconds.toFixed(6), line);
}
