#!/usr/bin/env node
// End-to-end gate for C#: the fixture's solution under `dotnet test`, on the
// .NET SDK of this machine.
//
//   node scripts/csharp-coverage-integration.mjs
//
// The fixture has a library built for two frameworks, a program, and a
// project of tests for each way a test framework tells Supercov of its tests
// (xUnit 2 and 3, NUnit, and MSTest before and after what it changed). What
// each file's code is measured as is written down in EXPECTED, line by line.
// Then: a second run compiles nothing, tests that fail, what is taken for
// built, what the command writes, and which tests a change affects.
import assert from 'node:assert/strict';
import { cpSync, existsSync, globSync, mkdtempSync, readFileSync, realpathSync, rmSync, statSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { resolve } from 'node:path';
import { spawnSync } from 'node:child_process';

const repository = resolve(import.meta.dirname, '..');
const windows = process.platform === 'win32';
const binary = process.env.SUPERCOV_BINARY ?? resolve(repository, `target/debug/supercov${windows ? '.exe' : ''}`);
const fixture = resolve(repository, 'tests/fixtures/csharp-coverage');
const temporary = mkdtempSync(resolve(realpathSync.native(tmpdir()), 'supercov-csharp-coverage-'));

const asked = spawnSync('dotnet', ['--version'], { encoding: 'utf8' });
assert.equal(asked.status, 0, `csharp-coverage integration needs the .NET SDK on PATH: ${asked.error ?? asked.stderr}`);
const sdk = asked.stdout.trim();
const environment = { ...process.env, SAMPLE_FRAMEWORK: `net${sdk.split('.')[0]}.0`, DOTNET_NOLOGO: '1', DOTNET_CLI_TELEMETRY_OPTOUT: '1', NO_COLOR: '1' };

function run(program, args, cwd, env = environment) {
  const result = spawnSync(program, args, { cwd, encoding: 'utf8', env, maxBuffer: 1 << 28 });
  assert.equal(result.error, undefined, `${program} did not start: ${result.error}`);
  return result;
}

function passes(program, args, cwd) {
  const result = run(program, args, cwd);
  assert.equal(result.status, 0, `${program} ${args.join(' ')}\n${result.stdout}\n${result.stderr}`);
  return result.stdout;
}

/** A copy of the fixture in a repository of its own, with a solution of its projects. */
function installed(name) {
  const project = resolve(temporary, name);
  cpSync(fixture, project, { recursive: true });
  writeFileSync(resolve(project, '.gitignore'), 'bin/\nobj/\n.supercov/\n');
  passes('dotnet', ['new', 'sln', '-n', 'Sample'], project);
  passes('dotnet', ['sln', 'add', ...globSync('*/*/*.csproj', { cwd: project }).sort()], project);
  passes('git', ['init', '-q', '.'], project);
  passes('git', ['add', '-A'], project);
  passes('git', ['-c', 'user.name=t', '-c', 'user.email=t@example.com', 'commit', '-q', '-m', 'fixture'], project);
  return project;
}

/** How each project's tests ended, without how long they took. */
const ended = (printed) =>
  printed
    .split('\n')
    .map((line) => line.trim())
    .filter((line) => /^(?:Passed|Failed)! /u.test(line))
    .map((line) => line.replace(/, Duration: .* - /u, ' '))
    .sort();
