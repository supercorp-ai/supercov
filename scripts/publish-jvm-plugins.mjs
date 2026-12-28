#!/usr/bin/env node
// Publish the Gradle plugin on the Gradle Plugin Portal, or the Maven plugin
// on Maven Central, unless this version is there already. The release has to
// be out: the plugin's own tests run first, and it downloads Supercov from the
// release in them.
//
// Usage: node scripts/publish-jvm-plugins.mjs <gradle|maven> <--every|--weekly|--dry-run>
//   --every    this release, whichever it is
//   --weekly   only where the newest version there is a week old. Maven
//              Central takes seven releases a month from an organization for
//              free, and Supercov makes more.
//   --dry-run  only makes what would be published, signed, and looks whether
//              all of it is there. Needs the key and none of the other secrets.
//
// scripts/jvm-release.mjs comes first in both. Who publishes comes from the
// environment: GRADLE_PUBLISH_KEY and GRADLE_PUBLISH_SECRET, or
// MAVEN_CENTRAL_USERNAME and MAVEN_CENTRAL_PASSWORD, and the key that signs,
// MAVEN_GPG_KEY and MAVEN_GPG_PASSPHRASE.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { readFileSync, readdirSync } from "node:fs";
import { resolve } from "node:path";
import { setTimeout as sleep } from "node:timers/promises";

const repository = resolve(import.meta.dirname, "..");
const WEEK = 7 * 24 * 60 * 60 * 1000;

const REGISTRIES = {
  gradle: {
    name: "the Gradle Plugin Portal",
    metadata: "https://plugins.gradle.org/m2/com/supercov/com.supercov.gradle.plugin/maven-metadata.xml",
    secrets: ["GRADLE_PUBLISH_KEY", "GRADLE_PUBLISH_SECRET"],
    directory: "packaging/jvm/gradle-plugin",
    test: ["./gradlew", "build", "-Preleased"],
    publish: ["./gradlew", "publishPlugins"],
    // The same files, in a folder its own tests take them from.
    make: ["./gradlew", "publishAllPublicationsToTestRepository"],
    made: (directory, version) => readdirSync(resolve(directory, "build/repository/com/supercov/supercov-gradle-plugin", version)),
    beside: [""],
  },
  maven: {
    name: "Maven Central",
    metadata: "https://repo1.maven.org/maven2/com/supercov/supercov-maven-plugin/maven-metadata.xml",
    secrets: ["MAVEN_CENTRAL_USERNAME", "MAVEN_CENTRAL_PASSWORD", "MAVEN_GPG_KEY", "MAVEN_GPG_PASSPHRASE"],
    directory: "packaging/jvm/maven-plugin",
    test: ["./mvnw", "-B", "-ntp", "install", "-Dreleased=true"],
    // As the installation's settings (-gs): the user's own may name a mirror.
    publish: ["./mvnw", "-B", "-ntp", "deploy", "-DskipTests", "-DskipITs", "-Prelease", "-gs", "central-settings.xml"],
    make: ["./mvnw", "-B", "-ntp", "deploy", "-DskipTests", "-DskipITs", "-Prelease", "-DskipUpload=true"],
    made: (directory) => execFileSync("jar", ["tf", resolve(directory, "target/central-publishing/central-bundle.zip")], { encoding: "utf8" })
      .split(/\r?\n/u).map((path) => path.split("/").at(-1)),
    // Central refuses a file without its signature and its checksums.
    beside: ["", ".asc", ".md5", ".sha1"],
  },
};

/**
 * Why `version` is not to be published now, from what the registry lists of
 * the plugin (its Maven metadata, or null where it knows none), or null.
 */
export function notNow(metadata, version, weekly, now) {
  if (metadata === null) return null;
  if (metadata.includes(`<version>${version}</version>`)) return `${version} is there already`;
  const [, year, month, day, hour, minute, second] = /<lastUpdated>(\d{4})(\d\d)(\d\d)(\d\d)(\d\d)(\d\d)<\/lastUpdated>/u.exec(metadata) ?? [];
  assert(year, "the registry does not say when it was last published to");
  const next = Date.UTC(year, month - 1, day, hour, minute, second) + WEEK;
  return weekly && now < next ? `its newest version there is less than a week old; the first release from ${new Date(next).toISOString().slice(0, 16)}Z on is published` : null;
}

/**
 * What a registry lists of a plugin, or null where it knows none. A registry
 * that is busy (429, or an error of its own) is asked again after a while: the
 * Gradle Plugin Portal answers 429 to the addresses GitHub's machines share.
 */
export async function listed({ name, metadata }, { ask = fetch, wait = sleep, tries = 8 } = {}) {
  for (let attempt = 1; ; attempt += 1) {
    const response = await ask(metadata, { headers: { "user-agent": "supercov-release (https://github.com/supercorp-ai/supercov)", "cache-control": "no-cache" } });
    if (response.ok) return response.text();
    if (response.status === 404) return null;
    const busy = response.status === 429 || response.status >= 500;
    assert(busy && attempt < tries, `${name} answered ${response.status}`);
    await wait(30_000);
  }
}

async function main(which, how) {
  const registry = REGISTRIES[which];
  assert(registry && ["--every", "--weekly", "--dry-run"].includes(how), "usage: publish-jvm-plugins.mjs <gradle|maven> <--every|--weekly|--dry-run>");
  const dryRun = how === "--dry-run";
  const { version } = JSON.parse(readFileSync(resolve(repository, "package.json"), "utf8"));
  const directory = resolve(repository, registry.directory);
  const run = ([command, ...args], env) => execFileSync(command, args, { cwd: directory, env, stdio: "inherit" });
  if (!dryRun) {
    const missing = registry.secrets.filter((name) => !process.env[name]);
    assert.deepEqual(missing, [], "secrets that are not set");
    const reason = notNow(await listed(registry), version, how === "--weekly", Date.now());
    if (reason) {
      console.log(`[jvm-plugins] ${which} ${version} is not published on ${registry.name}: ${reason}.`);
      return;
    }
    // The builds in the tests run what others published: not with the secrets.
    run(registry.test, Object.fromEntries(Object.entries(process.env).filter(([name]) => !registry.secrets.includes(name))));
  }
  run(dryRun ? registry.make : registry.publish, process.env);
  if (dryRun) {
    const made = registry.made(directory, version);
    const wanted = [".pom", ".jar", "-sources.jar", "-javadoc.jar"].flatMap((file) => registry.beside.map((beside) => `supercov-${which}-plugin-${version}${file}${beside}`));
    assert.deepEqual(wanted.filter((file) => !made.includes(file)), [], `missing from what ${registry.name} would get`);
  }
  console.log(`[jvm-plugins] ${which} ${version} ${dryRun ? "would be" : "is"} published on ${registry.name}.`);
}

if (process.argv[1] === import.meta.filename) await main(process.argv[2], process.argv[3]);
