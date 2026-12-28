import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import test from "node:test";
import { releaseProperties } from "../../scripts/jvm-release.mjs";
import { listed, notNow } from "../../scripts/publish-jvm-plugins.mjs";

const repository = resolve(import.meta.dirname, "../..");
const read = (path) => readFileSync(resolve(repository, path), "utf8");
const { version, license } = JSON.parse(read("package.json"));
const platforms = JSON.parse(read("npm/native-targets.json")).targets.map((target) => target.package.replace("@supercov/cli-", ""));

const release = (over = {}) => ({
  version,
  packages: platforms.map((platform, index) => ({ package: `@supercov/cli-${platform}`, tarball: { sha256: String(index).repeat(64) } })),
  ...over,
});

test("the plugins carry the release's version and the digest of every platform's archive", () => {
  assert.equal(releaseProperties(release()), [`version=${version}`, ...platforms.map((platform, index) => `${platform}=${String(index).repeat(64)}`), ""].join("\n"));
});

test("archives of another version, or fewer than the platforms, make no plugin", () => {
  assert.throws(() => releaseProperties(release({ version: "0.0.1" })), /another version/u);
  assert.throws(() => releaseProperties(release({ packages: release().packages.slice(1) })), /an archive per platform/u);
});

test("the Maven plugin has the version of the release", () => {
  assert.equal(/^ {2}<version>(.*)<\/version>$/mu.exec(read("packaging/jvm/maven-plugin/pom.xml"))[1], version);
});

test("both plugins name the repository's licence", () => {
  assert.match(read("packaging/jvm/maven-plugin/pom.xml"), new RegExp(`<license>\\s*<name>${license}</name>`, "u"));
  assert.match(read("packaging/jvm/gradle-plugin/build.gradle.kts"), new RegExp(`license \\{\\s*name = "${license}"`, "u"));
});

const metadata = (published, versions) =>
  `<metadata><versioning><versions>${versions.map((each) => `<version>${each}</version>`).join("")}</versions><lastUpdated>${published}</lastUpdated></versioning></metadata>`;

test("a version is published once, and weekly where the registry limits releases", () => {
  const monday = Date.UTC(2027, 0, 11, 9, 30);
  assert.equal(notNow(null, "5.3.0", true, monday), null, "the first");
  assert.match(notNow(metadata("20261220093000", ["5.2.0", "5.3.0"]), "5.3.0", false, monday), /there already/u);
  assert.equal(notNow(metadata("20270110093000", ["5.2.0"]), "5.3.0", false, monday), null, "the day after, with no limit");
  assert.match(notNow(metadata("20270104093001", ["5.2.0"]), "5.3.0", true, monday), /first release from 2027-01-11T09:30Z/u);
  assert.equal(notNow(metadata("20270104093000", ["5.2.0"]), "5.3.0", true, monday), null, "a week later");
});

test("a busy registry is asked again, and one that refuses is not", async () => {
  const registry = { name: "The registry", metadata: "https://registry.test/plugin.xml" };
  const asked = async (...statuses) => {
    let waits = 0;
    const ask = async () => { const status = statuses.shift(); return new Response(status === 200 ? "<metadata/>" : "", { status }); };
    const text = await listed(registry, { ask, wait: async () => { waits += 1; }, tries: 3 });
    return [text, waits];
  };
  assert.deepEqual(await asked(429, 503, 200), ["<metadata/>", 2]);
  assert.deepEqual(await asked(404), [null, 0], "the first version");
  await assert.rejects(asked(403, 200), /The registry answered 403/u);
  await assert.rejects(asked(429, 429, 429, 200), /The registry answered 429/u);
});
