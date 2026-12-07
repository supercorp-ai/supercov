// Mutation-tests what a pull request changed and says on it which mutants the tests let survive.
import { spawnSync } from 'node:child_process';
import { footer, input, marker, mutantAnnotations, mutationScore } from './lib.mjs';
import { addresses } from './report.mjs';
import { context, environment, error, publish, reachBase, run, supercov, testCommand } from './runner.mjs';

const inline = (text) => `\`${String(text).replaceAll('`', '')}\``;

run(async () => {
  const { workspace, cwd, pull, base: changeBase } = context();
  const scope = input(environment, 'scope', 'changed');
  if (scope !== 'changed' && scope !== 'all') throw new Error(`scope: ${JSON.stringify(scope)} is neither changed nor all`);
  const base = scope === 'all' ? '' : changeBase;
  const { binary, version } = await supercov();
  const command = testCommand(binary, cwd, version);
  const title = input(environment, 'title', 'Mutants');
  if (base && !reachBase(cwd, base)) throw new Error(`the history between this commit and ${base.slice(0, 12)} could not be fetched`);

  const diff = base ? ['--diff', base] : [];
  const budget = input(environment, 'budget');
  const failOn = input(environment, 'fail-on');
  // Each read here before a shell sees it.
  if (budget && !/^\d+$/.test(budget)) throw new Error(`budget: ${JSON.stringify(budget)} is no number of seconds`);
  if (failOn && !/^[a-z-]+(,[a-z-]+)*$/.test(failOn)) throw new Error(`fail-on: ${JSON.stringify(failOn)} is no list of verdicts, such as survived,no-coverage`);
  if (base && !/^[\w./-]+$/.test(base)) throw new Error(`base: ${JSON.stringify(base)} is no commit or branch`);
  const options = [...diff, ...(budget ? ['--budget', budget] : []), ...(failOn ? ['--fail-on', failOn] : [])];
  console.log(`::group::supercov mutants ${options.join(' ')} -- ${command}`);
  // The command is one shell line, as the coverage action runs it.
  const pass = spawnSync(`"${binary}" mutants ${options.join(' ')} --json -- ${command}`, { cwd, shell: true, encoding: 'utf8', stdio: ['ignore', 'pipe', 'inherit'], maxBuffer: 256 * 1024 * 1024 });
  if (pass.error) throw pass.error;
  // The answer is the last JSON line: the measured command may have written to standard output
  // before it, which goes to the log.
  const printed = pass.stdout.split('\n');
  let answer;
  for (let at = printed.length - 1; at >= 0 && !answer; at -= 1) {
    try {
      if (printed[at].startsWith('{')) answer = JSON.parse(printed[at]);
      if (answer) process.stdout.write(printed.slice(0, at).join('\n'));
    } catch {
      // Not the answer.
    }
  }
  console.log('::endgroup::');
  if (!answer) throw new Error(`supercov mutants exited ${pass.status} with no answer:\n${pass.stdout.trim().slice(-2000)}`);
  if (answer.error) throw new Error(answer.error.message ?? JSON.stringify(answer.error));

  const table = spawnSync(binary, ['runs', answer.run, 'mutants', ...diff, '--format', 'markdown'], { cwd, encoding: 'utf8', maxBuffer: 64 * 1024 * 1024 });
  if (table.status !== 0) throw new Error(`supercov runs ${answer.run} mutants: ${table.stderr.trim()}`);
  // The table's own heading gives way to the comment's.
  const text = table.stdout.replace(/^###[^\n]*\n+/, '').trim();
  const summary = answer.summary;
  const lines = [marker(title), `### ${title}`, ''];
  if (pass.status === 2 && summary?.commandExitCode) {
    lines.push(`The test command ${inline(command)} failed (exit ${summary.commandExitCode}), and a failing test kills no mutant: there are no verdicts for this commit.`);
  } else {
    lines.push(text);
  }
  lines.push('', footer(version, `testing ${inline(command)} with mutants`));
  const body = `${lines.join('\n')}\n`;

  const outputs = {
    'run-id': answer.run,
    mutants: String(summary?.mutants ?? 0),
    killed: String((summary?.killed ?? 0) + (summary?.timeout ?? 0)),
    survived: String(summary?.survived ?? 0),
    score: mutationScore(summary?.mutationScore),
  };
  const { inRepository } = addresses(cwd, workspace, pull);
  if (input(environment, 'annotate', 'true') === 'true') {
    for (const line of mutantAnnotations(answer.survivors?.shown ?? [], inRepository)) console.log(line);
  }
  await publish({ pull, title, body, outputs, what: 'mutants' });

  if (pass.status === 2) process.exit(2);
  if (answer.gate?.failed || pass.status === 1) {
    error('Mutants the tests do not catch', `${(answer.gate?.failing ?? []).length || 'Some'} mutant(s) ended ${failOn}: the comment and the job summary list them`);
    process.exit(1);
  }
});
