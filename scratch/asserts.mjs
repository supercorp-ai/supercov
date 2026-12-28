import { writeFileSync } from 'node:fs';
const [, , root, name, out] = process.argv;
const { assessWithStandIn } = await import(`${root}/own/scripts/assess-with-stand-in.mjs`);
const start = Date.now();
const { status, output, asked } = await assessWithStandIn(`${root}/bin/supercov`, process.cwd());
const kinds = {};
let found = 0, helpers = 0, size = 0;
const lost = [];
for (const { state, questions } of asked) {
  const lines = state.test_code.split('\n');
  size += JSON.stringify(state).length;
  if (Object.keys(state.helpers ?? {}).length) helpers += 1;
  if (lines.length < 195) found += 1; else lost.push(`${state.test.file} ${state.test.name}`);
  for (const { instructions } of Object.values(questions)) {
    const told = instructions.task.replace(/`[^`]*`/gu, '`_`').replace(/^[^ ]+ /u, '').replace(/\d+/gu, 'N').slice(0, 90);
    kinds[told] = (kinds[told] ?? 0) + 1;
  }
}
const say = `== ${name} exit ${status} in ${Date.now() - start} ms\n${output.trim().split('\n').slice(-4).join('\n')}\nrequests ${asked.length}, short code ${found}, with helpers ${helpers}, mean ${Math.round(size / Math.max(1, asked.length))} bytes\n${Object.entries(kinds).sort((a, b) => b[1] - a[1]).map(([k, n]) => `${n}  ${k}`).join('\n')}\nlost: ${lost.slice(0, 12).join('\n  ')}\n`;
console.log(say);
writeFileSync(`${out}/${name}.summary.txt`, `${say}\n`);
const step = Math.max(1, Math.floor(asked.length / 25));
const some = asked.filter((_, at) => at % step === 0).slice(0, 25);
writeFileSync(`${out}/${name}.asked.txt`, some.map(({ state, questions }) => `######## ${state.test.file} :: ${state.test.name}\n${state.test_code.slice(0, 5000)}\n---- helpers ${Object.keys(state.helpers ?? {}).join(', ')}\n${Object.values(questions).map(({ instructions }) => `? ${instructions.task}`).join('\n')}\n`).join('\n'));
