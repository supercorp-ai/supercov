#!/usr/bin/env node
// Measures public projects through the Gradle and Maven plugins and by the
// command itself, and requires both to say the same.
//
// Each project is cloned twice at one commit. One clone gets the plugin as one
// line in its build, and runs its tasks: the tests, the lines of the project's
// own last changes that no test runs, and the mutants of those changes. The
// other runs `supercov -- ./gradlew test` or `supercov -- mvn test`, and asks
// for the same reports. Then the outcome of the tests, every total, the
// coverage of every line of every file, the lines left out and the verdict on
// every mutant have to be equal, and the plugin has to have printed them.
//
// Usage: node scripts/jvm-plugins-proof.mjs [project...]
// It needs target/debug/supercov, its archive from `node
// scripts/jvm-release.mjs --binary target/debug/supercov`, and both plugins
// built: `./gradlew build` in packaging/jvm/gradle-plugin and `./mvnw install`
// in packaging/jvm/maven-plugin.
import assert from "node:assert/strict";
import { execFileSync, spawn } from "node:child_process";
import { appendFileSync, createReadStream, existsSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, writeFileSync } from "node:fs";
import { createServer } from "node:http";
import { tmpdir } from "node:os";
import { basename, delimiter, resolve } from "node:path";
import { setTimeout as sleep } from "node:timers/promises";
import { pathToFileURL } from "node:url";

const repository = resolve(import.meta.dirname, "..");
const { version } = JSON.parse(readFileSync(resolve(repository, "package.json"), "utf8"));
const windows = process.platform === "win32";
const supercov = resolve(repository, "target/debug", windows ? "supercov.exe" : "supercov");
const release = resolve(repository, "packaging/jvm/build/release");

const gradleLine = `id("com.supercov") version "${version}"`;
const mavenLine = `<plugin><groupId>com.supercov</groupId><artifactId>supercov-maven-plugin</artifactId><version>${version}</version></plugin>`;

// `base` is the commit its last changes left; `line` goes into `file`, after
// the text `after`, or is all of it where the project has no such file. `tests`
// are the tasks or goals that `tool` runs the tests with.
const PROJECTS = {
  jcommander: {
    about: "Gradle, Java, one module",
    repository: "https://github.com/cbeust/jcommander.git",
    commit: "b040c0fc699861d1f729ace7f245ad0b16cb89f3",
    base: "ee32ab9b8c2741236f12e497ad9bd54abb960e1f",
    java: 21,
    file: "settings.gradle.kts",
    line: `plugins { ${gradleLine} }\n`,
    tool: "./gradlew",
    tests: "test",
  },
  kotlinpoet: {
    about: "Gradle, Kotlin, five modules",
    repository: "https://github.com/square/kotlinpoet.git",
    commit: "cfacd265062785a143e8540eca275999ff78ad43",
    base: "95e0e5828e33b8dee3dae8337326d20a389fba7b",
    java: 17,
    file: "settings.gradle.kts",
    after: "\nplugins {\n",
    line: `  ${gradleLine}\n`,
    tool: "./gradlew",
    // Those of two modules: another does not compile in a run that lists its
    // mutants, by the plugin or by the command.
    tests: ":kotlinpoet:test :interop:javapoet:test",
  },
  "commons-csv": {
    about: "Maven, Java, one module",
    repository: "https://github.com/apache/commons-csv.git",
    commit: "67f0d6b30465d817a341b2e9cd31660a646e980c",
    base: "da934d0e8a724916deaf131d10798ffcee0b6e62",
    java: 21,
    file: "pom.xml",
    after: "    </pluginManagement>\n    <plugins>\n",
    line: `      ${mavenLine}\n`,
    tool: "mvn",
    tests: "test",
    // It fails a build with a file that has no licence header, as a run's own
    // have none.
    options: ["-Drat.skip"],
  },
  "java-diff-utils": {
    about: "Maven, Java, two modules",
    repository: "https://github.com/java-diff-utils/java-diff-utils.git",
    commit: "0fd3bd8e061eed09dbb937c8ab9ba0969ba12264",
    base: "0fd38db8ae3b62854e96d8623840792166b5181d",
    java: 17,
    file: "pom.xml",
    after: "    <build>\n        <plugins>\n",
    line: `            ${mavenLine}\n`,
    tool: "mvn",
    tests: "test",
  },
};

/** Runs a command, shows what it prints, and gives that and its seconds. */
function run(command, args, { cwd, env, exit = 0 }) {
  return new Promise((done, fail) => {
    console.log(`\n$ ${[command, ...args].join(" ")}`);
    const started = Date.now();
    // Windows starts a batch file only through its shell.
    const shell = windows && command !== supercov;
    const words = shell ? args.map((arg) => (arg.includes(" ") ? `"${arg}"` : arg)) : args;
    const child = spawn(command, words, { cwd, env, shell, stdio: ["ignore", "pipe", "pipe"] });
    let output = "";
    for (const stream of [child.stdout, child.stderr]) {
      stream.setEncoding("utf8");
      stream.on("data", (text) => {
        output += text;
        process.stdout.write(text);
      });
    }
    child.on("error", fail);
    child.on("close", (code) => {
      if (code !== exit) fail(new Error(`${basename(command)} ${args.join(" ")} exited with ${code}, not ${exit}`));
      else done({ output: output.replaceAll("\r\n", "\n"), seconds: Math.round((Date.now() - started) / 1000) });
    });
  });
}

const git = (cwd, ...args) => execFileSync("git", args, { cwd, encoding: "utf8", stdio: ["ignore", "pipe", "inherit"] }).trim();

/** What Supercov says of the newest run in `cwd`. */
const ask = (cwd, ...args) => execFileSync(supercov, args, { cwd, encoding: "utf8", maxBuffer: 1 << 28, stdio: ["ignore", "pipe", "inherit"] }).replaceAll("\r\n", "\n");

/** Without what is not ASCII, which a build on Windows may print in another encoding. */
const ascii = (text) => text.replace(/[^\x00-\x7f]+/gu, "?");

/** The lines of a report that name no run, no commit, no time and no command. */
const lines = (report) => ascii(report).split("\n").filter((line) => line.trim() !== "" && !/run_|supercov|merge base|^command: |^ {2}ran /u.test(line));

function environment(java) {
  const home = Object.entries(process.env).find(([name]) => new RegExp(`^JAVA_HOME_${java}_`, "iu").test(name))?.[1] ?? process.env.JAVA_HOME;
  assert(home, `JDK ${java}: set JAVA_HOME`);
  const env = { ...process.env, JAVA_HOME: home };
  const path = Object.keys(env).find((name) => name.toUpperCase() === "PATH");
  env[path] = `${resolve(home, "bin")}${delimiter}${env[path]}`;
  // The branch a pull request here merges into is not one of these projects'.
  delete env.GITHUB_BASE_REF;
  return env;
}

async function clone(project, work) {
  const name = basename(project.repository, ".git");
  const source = resolve(work, "source", name);
  for (const wait of [0, 10_000, 30_000]) {
    await sleep(wait);
    try {
      git(work, "clone", "-q", "--no-checkout", project.repository, source);
      break;
    } catch (error) {
      if (wait === 30_000) throw error;
    }
  }
  return ["plugin", "command"].map((way) => {
    // The same name in both: a build without a settings file has its folder's.
    const directory = resolve(work, way, name);
    mkdirSync(resolve(work, way), { recursive: true });
    git(work, "-c", "core.autocrlf=false", "clone", "-q", "--config", "core.autocrlf=false", source, directory);
    git(directory, "checkout", "-q", "--detach", project.commit);
    return directory;
  });
}

function addLine(project, directory) {
  const file = resolve(directory, project.file);
  assert.equal(existsSync(file), project.after !== undefined, project.file);
  const before = project.after ? readFileSync(file, "utf8") : "";
  const parts = project.after ? before.split(project.after) : ["", ""];
  assert.equal(parts.length, 2, `one place for the line in ${project.file}`);
  writeFileSync(file, `${parts[0]}${project.after ?? ""}${project.line}${parts[1]}`);
  git(directory, "add", project.file);
  git(directory, "-c", "user.name=proof", "-c", "user.email=proof@localhost", "commit", "-qm", "Add Supercov");
  assert.match(git(directory, "show", "--shortstat", "--format="), /^1 file changed, 1 insertion\(\+\)$/u);
}

function measured(directory, base) {
  const { data } = JSON.parse(ask(directory, "runs", "latest", "--json"));
  const { data: changes } = JSON.parse(ask(directory, "runs", "latest", "gaps", "--diff", base, "--limit", "0", "--json"));
  return {
    exit: data.testExitCode,
    tests: data.tests,
    outcomes: data.testOutcomes,
    attribution: data.testAttribution,
    coverage: data.coverage,
    files: data.sourceScope.included,
    lcov: ask(directory, "runs", "report", "--format", "lcov"),
    changes: changes.gaps.map(({ run: _, ...gap }) => gap),
  };
}

function verdicts(directory, base) {
  const { data } = JSON.parse(ask(directory, "runs", "latest", "mutants", "--diff", base, "--limit", "0", "--json"));
  return Object.fromEntries(data.mutants.map((mutant) => [mutant.id, mutant.strong?.status ?? mutant.status]));
}

const count = (values) => Object.entries(Object.groupBy(values, (value) => value)).map(([value, all]) => `${all.length} ${value}`).join(", ");
const share = ({ covered, total }) => `${covered}/${total}`;

async function prove(name, project, downloads) {
  console.log(`\n=== ${name}: ${project.about}, at ${project.commit}`);
  // Windows's runners name it by its short name, `RUNNER~1`.
  const work = mkdtempSync(resolve(realpathSync.native(tmpdir()), "supercov-jvm-plugins-"));
  const env = environment(project.java);
  const [plugin, command] = await clone(project, work);
  addLine(project, plugin);

  const { tool, tests } = project;
  const gradle = tool === "./gradlew";
  const options = gradle ? [] : ["-B", "-ntp", ...(project.options ?? [])];
  const settings = { base: project.base, downloadUrl: downloads };
  if (tests !== "test") settings[gradle ? "testTasks" : "testGoals"] = tests;
  let task;
  if (gradle) {
    // The plugin is on no server yet: its build left it in a folder.
    const built = pathToFileURL(resolve(repository, "packaging/jvm/gradle-plugin/build/repository"));
    const script = resolve(work, "built.gradle");
    writeFileSync(script, `beforeSettings { it.pluginManagement.repositories { maven { url = '${built}' }; gradlePluginPortal() } }\n`);
    task = [windows ? "gradlew.bat" : tool, "supercovTest", "supercovChanges", "supercovMutants", "--init-script", script];
  } else {
    task = [tool, "supercov:test", "supercov:changes", "supercov:mutants", ...options];
  }
  task.push(...Object.entries(settings).map(([name, value]) => `${gradle ? "-P" : "-D"}supercov.${name}=${value}`));
  const through = await run(task[0], task.slice(1), { cwd: plugin, env });
  const ran = measured(plugin, project.base);
  const ranVerdicts = verdicts(plugin, project.base);

  const typed = [tool, ...tests.split(" "), ...options];
  const by = await run(supercov, ["--", ...typed], { cwd: command, env });
  const expected = measured(command, project.base);
  const reports = [ask(command, "runs", "latest"), ask(command, "runs", "latest", "gaps", "--diff", project.base)];
  const mutants = await run(supercov, ["mutants", "--diff", project.base, "--", ...typed], { cwd: command, env });
  const expectedVerdicts = verdicts(command, project.base);
  reports.push(mutants.output.slice(mutants.output.indexOf("Strong mutation for")));

  assert.deepEqual(ran, expected);
  assert.deepEqual(ranVerdicts, expectedVerdicts);
  assert(expected.tests > 0 && Object.keys(expectedVerdicts).length > 0, "nothing was compared");
  const printed = ascii(through.output);
  for (const line of reports.flatMap(lines)) assert(printed.includes(`${line}\n`), `the plugin did not print: ${line}`);
  const { coverage } = expected;
  return [name, project.about, expected.tests, share(coverage.lines), share(coverage.branches), `${coverage.coveredConditions}/${coverage.conditions}`,
    expected.changes.reduce((sum, gap) => sum + gap.counts.uncoveredLines, 0), count(Object.values(expectedVerdicts)),
    `${through.seconds} s`, `${by.seconds + mutants.seconds} s`];
}

const names = process.argv.slice(2).length > 0 ? process.argv.slice(2) : Object.keys(PROJECTS);
for (const name of names) assert(PROJECTS[name], `no project ${name}: ${Object.keys(PROJECTS).join(", ")}`);
assert(existsSync(supercov), "run `cargo build -p supercov` first");
assert(existsSync(release), "run `node scripts/jvm-release.mjs --binary target/debug/supercov` first");

// What a release's page on GitHub is to a user's build.
const server = createServer((request, response) => {
  const file = resolve(release, basename(request.url));
  response.writeHead(existsSync(file) ? 200 : 404);
  if (existsSync(file)) createReadStream(file).pipe(response);
  else response.end();
});
await new Promise((listening) => server.listen(0, "127.0.0.1", listening));
const rows = [["Project", "Build", "Tests", "Lines", "Branches", "MC/DC", "Changed lines not run", "Mutants of the change", "Through the plugin", "By the command"]];
const failures = new Map();
for (const name of names) {
  try {
    rows.push(await prove(name, PROJECTS[name], `http://127.0.0.1:${server.address().port}`));
  } catch (error) {
    failures.set(name, error);
    console.error(`\n${name}: ${error.stack}`);
  }
}
server.close();
rows.splice(1, 0, rows[0].map(() => "---"));
const table = `${rows.map((row) => `| ${row.join(" | ")} |`).join("\n")}\n`;
console.log(`\nThe plugin and the command say the same of:\n\n${table}`);
if (process.env.GITHUB_STEP_SUMMARY) appendFileSync(process.env.GITHUB_STEP_SUMMARY, table);
assert.equal(failures.size, 0, `not of ${[...failures.keys()].join(", ")}: the reasons are above`);
