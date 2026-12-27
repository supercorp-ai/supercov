#!/usr/bin/env node
// Gate for the .NET tool (packaging/nuget): what NuGet hands out is packed and
// installed by `dotnet tool install`, for a repository and for a user, and it
// finds, keeps and runs the binary of its version.
//
//   node scripts/nuget-package.mjs
import assert from 'node:assert/strict';
import { cpSync, mkdirSync, readdirSync, writeFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { launcherGate, must, repository, run, windows } from './launcher-gate.mjs';

const dotnet = process.env.SUPERCOV_DOTNET ?? 'dotnet';
const quiet = { DOTNET_CLI_TELEMETRY_OPTOUT: '1', DOTNET_NOLOGO: '1', DOTNET_SKIP_FIRST_TIME_EXPERIENCE: '1' };

await launcherGate('nuget', async ({ temporary, origin, fetches, runs, fails }) => {
  // Built outside the repository, so nothing is written into it.
  const source = resolve(temporary, 'source');
  cpSync(resolve(repository, 'packaging/nuget'), source, { recursive: true, filter: (path) => !/[\\/](?:bin|obj)$/u.test(path) });
  const feed = resolve(temporary, 'feed');
  must(dotnet, ['pack', source, '-c', 'Release', '-p:Version=9.9.9', '-o', feed], temporary, quiet);
  assert.deepEqual(readdirSync(feed), ['supercov.9.9.9.nupkg']);
  // The tools it restored are noted in its home, which is not the user's here.
  const packages = { ...quiet, NUGET_PACKAGES: resolve(temporary, 'packages'), DOTNET_CLI_HOME: resolve(temporary, 'dotnet-home') };

  // The same launcher, with the server for GitHub.
  const proof = resolve(temporary, 'proof');
  mkdirSync(proof);
  cpSync(resolve(source, 'Launcher.cs'), resolve(proof, 'Launcher.cs'));
  writeFileSync(resolve(proof, 'Program.cs'), 'return await new Supercov.Launcher("9.9.9", args[0] + "/downloads", [0.01, 0.02]).Run(args[1..]);\n');
  writeFileSync(resolve(proof, 'proof.csproj'), `<Project Sdk="Microsoft.NET.Sdk"><PropertyGroup><OutputType>Exe</OutputType><TargetFramework>net8.0</TargetFramework><RollForward>Major</RollForward><Nullable>enable</Nullable><ImplicitUsings>enable</ImplicitUsings></PropertyGroup></Project>\n`);
  must(dotnet, ['build', proof, '-c', 'Release', '-o', resolve(proof, 'out')], temporary, quiet);
  const launched = (args, environment) => run(dotnet, [resolve(proof, 'out/proof.dll'), origin, ...args], temporary, { ...packages, ...environment });

  const { environment } = await fetches(launched);
  await fails(launched, [[() => 404, /^supercov: 9\.9\.9 has no archive for \S+$/u]]);

  const project = resolve(temporary, 'project');
  mkdirSync(project);
  must(dotnet, ['new', 'tool-manifest'], project, packages);
  must(dotnet, ['tool', 'install', 'supercov', '--version', '9.9.9', '--add-source', feed], project, packages);
  await runs((args, environment) => run(dotnet, ['supercov', ...args], project, { ...packages, ...environment }), environment, 'dotnet supercov');

  const tools = resolve(temporary, 'tools');
  must(dotnet, ['tool', 'install', 'supercov', '--version', '9.9.9', '--add-source', feed, '--tool-path', tools], temporary, packages);
  const own = resolve(tools, windows ? 'supercov.exe' : 'supercov');
  // Started by its own name, it finds .NET where the user has it.
  const root = process.env.DOTNET_ROOT ? {} : { DOTNET_ROOT: process.env.DOTNET_INSTALL_DIR ?? '' };
  await runs((args, environment) => run(own, args, project, { ...packages, ...root, ...environment }), environment, 'supercov');

  console.log('[nuget-package] dotnet tool install takes the package, and supercov runs the binary of its version');
});
