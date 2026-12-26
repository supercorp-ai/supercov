import { spawnSync } from 'node:child_process';
import { unpacked } from '../../../scripts/speed/snapshot-events.mjs';

const url = (path) => new URL(path, import.meta.url).href;
const runtimeUrl = url('../../../runtime/javascript/runtime.mjs');

// What a test's own snapshot says it reached (Mocha's, Vitest's and Jest's):
// its log, read apart from the runtime that writes it and the engine.
export const testSnapshot = (runtime) => unpacked(runtime.runtimeSnapshot());

// The same for a script of a process of its own.
export const TEST_SNAPSHOT = `
  const { testSnapshot } = await import(${JSON.stringify(import.meta.url)});
`;

// What a script prints that runs with the runtime a page has: its \`process\`
// is no Node's. \`phase\` is what the collector does where a phase begins.
export function inPage(script) {
  const ran = spawnSync(process.execPath, ['--input-type=module', '-e', `
    Object.defineProperty(globalThis, "process", { configurable: true, value: { env: { SUPERCOV_RUN_ID: "run" } } });
    const runtime = await import(${JSON.stringify(runtimeUrl)});
    const phase = (id) => {
      globalThis.__SUPERCOV_PHASE_ID__ = id;
      globalThis.__SUPERCOV_ACTIVATE_PROBE_CONTEXT__("t", id);
    };
    ${script}
  `], { encoding: 'utf8', timeout: 15000 });
  if (ran.status !== 0) throw new Error(ran.stdout + ran.stderr);
  return JSON.parse(ran.stdout.trim().split('\n').at(-1));
}
