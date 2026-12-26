#!/usr/bin/env node
// Publish the Gradle plugin on the Gradle Plugin Portal, or the Maven plugin
// on Maven Central, unless this version is there already. The release has to
// be out: the plugin's own tests run first, on what is about to be published,
// and it downloads Supercov from the release in them.
//
// Usage: node scripts/publish-jvm-plugins.mjs <gradle|maven> <--every|--weekly|--dry-run>
//   --every    this release, whichever it is
//   --weekly   only where the newest version there is a week old. Maven
//              Central takes seven releases a month from an organization for
//              free, and Supercov makes more.
//   --dry-run  makes what would be published, signed, and uploads nothing.
//              Its tests take the archive `jvm-release.mjs --binary` packed.
//
// scripts/jvm-release.mjs comes first in both. Who publishes comes from the
// environment: GRADLE_PUBLISH_KEY and GRADLE_PUBLISH_SECRET, or
// MAVEN_CENTRAL_USERNAME and MAVEN_CENTRAL_PASSWORD, and the key that signs,
// MAVEN_GPG_KEY and MAVEN_GPG_PASSPHRASE.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { readFileSync, readdirSync } from "node:fs";
import { resolve } from "node:path";

const repository = resolve(import.meta.dirname, "..");
const WEEK = 7 * 24 * 60 * 60 * 1000;

const REGISTRIES = {
  gradle: {
    name: "the Gradle Plugin Portal",
    metadata: "https://plugins.gradle.org/m2/com/supercov/com.supercov.gradle.plugin/maven-metadata.xml",
    secrets: ["GRADLE_PUBLISH_KEY", "GRADLE_PUBLISH_SECRET"],
    directory: "packaging/jvm/gradle-plugin",
    command: (dryRun) => ["./gradlew", ...(dryRun ? ["build"] : ["build", "publishPlugins", "-Preleased"])],
    // Its build publishes the same files to a folder, for its tests.
    made: (directory, version) => readdirSync(resolve(directory, "build/repository/com/supercov/supercov-gradle-plugin", version)),
    beside: [""],
  },
  maven: {
    name: "Maven Central",
    metadata: "https://repo1.maven.org/maven2/com/supercov/supercov-maven-plugin/maven-metadata.xml",
    secrets: ["MAVEN_CENTRAL_USERNAME", "MAVEN_CENTRAL_PASSWORD", "MAVEN_GPG_KEY", "MAVEN_GPG_PASSPHRASE"],
    directory: "packaging/jvm/maven-plugin",
    // As the installation's settings (-gs): the user's own may name a mirror.
    command: (dryRun) => ["./mvnw", "-B", "-ntp", "-Prelease", "-gs", "central-settings.xml", "deploy", dryRun ? "-DskipUpload=true" : "-Dreleased=true"],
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

async function main(which, how) {
  const registry = REGISTRIES[which];
  assert(registry && ["--every", "--weekly", "--dry-run"].includes(how), "usage: publish-jvm-plugins.mjs <gradle|maven> <--every|--weekly|--dry-run>");
  const dryRun = how === "--dry-run";
  const { version } = JSON.parse(readFileSync(resolve(repository, "package.json"), "utf8"));
  if (!dryRun) {
    const missing = registry.secrets.filter((name) => !process.env[name]);
    assert.deepEqual(missing, [], "secrets that are not set");
    const response = await fetch(registry.metadata, { headers: { "user-agent": "supercov-release (https://github.com/supercorp-ai/supercov)", "cache-control": "no-cache" } });
    assert(response.ok || response.status === 404, `${registry.name} answered ${response.status}`);
    const reason = notNow(response.ok ? await response.text() : null, version, how === "--weekly", Date.now());
    if (reason) {
      console.log(`[jvm-plugins] ${which} ${version} is not published on ${registry.name}: ${reason}.`);
      return;
    }
  }
  const [command, ...args] = registry.command(dryRun);
  const directory = resolve(repository, registry.directory);
  execFileSync(command, args, { cwd: directory, stdio: "inherit" });
  if (dryRun) {
    const made = registry.made(directory, version);
    const wanted = [".pom", ".jar", "-sources.jar", "-javadoc.jar"].flatMap((file) => registry.beside.map((beside) => `supercov-${which}-plugin-${version}${file}${beside}`));
    assert.deepEqual(wanted.filter((file) => !made.includes(file)), [], `missing from what ${registry.name} would get`);
  }
  console.log(`[jvm-plugins] ${which} ${version} ${dryRun ? "would be" : "is"} published on ${registry.name}.`);
}

if (process.argv[1] === import.meta.filename) await main(process.argv[2], process.argv[3]);
