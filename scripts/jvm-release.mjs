#!/usr/bin/env node
// Writes what the Gradle and Maven plugins carry of the release they belong
// to, in packaging/jvm/build/release.properties: its version, and the SHA-256
// of each platform's archive, which they check what they download against.
//
// Usage: node scripts/jvm-release.mjs native-release
//          a release, from its verified set of archives
//        node scripts/jvm-release.mjs --binary target/debug/supercov
//          for the tests: this machine's platform alone. Its archive is packed
//          as a release's is, without symbols, and left in
//          packaging/jvm/build/release.
import assert from "node:assert/strict";
import { execFileSync, spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { resolve } from "node:path";
import { nativePackageFor } from "../bin/native.js";
import { nativeTarballName } from "./native-package-names.mjs";

const repository = resolve(import.meta.dirname, "..");
const read = (path) => JSON.parse(readFileSync(resolve(repository, path), "utf8"));
const { version } = read("package.json");
const { targets } = read("npm/native-targets.json");
const platform = (packageName) => packageName.replace("@supercov/cli-", "");

const properties = (digests) => [["version", version], ...digests].map(([name, value]) => `${name}=${value}\n`).join("");

/** What the plugins carry of a verified set of archives, from its release-set.json. */
export function releaseProperties(set) {
  assert.equal(set.version, version, "the archives are of another version");
  assert.equal(set.packages.length, targets.length, "an archive per platform");
  return properties(set.packages.map((entry) => [platform(entry.package), entry.tarball.sha256]));
}

function packed(binary, directory) {
  const { packageName } = nativePackageFor();
  const { rustTarget } = targets.find((target) => target.package === packageName);
  const scratch = mkdtempSync(resolve(tmpdir(), "supercov-jvm-release-"));
  try {
    const node = (...args) => execFileSync(process.execPath, args, { cwd: repository, encoding: "utf8" });
    const root = node("scripts/package-native.mjs", "--target", rustTarget, "--binary", binary, "--out", scratch).trim();
    // A debug build holds hundreds of megabytes of symbols, which would be
    // packed and unpacked for nothing. Windows keeps them in a file beside it.
    if (process.platform !== "win32") spawnSync("strip", [resolve(root, "bin/supercov")]);
    rmSync(directory, { recursive: true, force: true });
    mkdirSync(directory, { recursive: true });
    // npm is a batch file on Windows, which only a shell starts.
    execFileSync("npm", ["pack", "--silent", "--pack-destination", directory], {
      cwd: root,
      shell: process.platform === "win32",
    });
  } finally {
    rmSync(scratch, { recursive: true, force: true });
  }
  const archive = readFileSync(resolve(directory, nativeTarballName(packageName, version)));
  return properties([[platform(packageName), createHash("sha256").update(archive).digest("hex")]]);
}

if (process.argv[1] === import.meta.filename) {
  const out = resolve(repository, "packaging/jvm/build");
  const [from, binary] = process.argv.slice(2);
  assert(from, "usage: jvm-release.mjs <native-release directory> | --binary <supercov>");
  const release = from === "--binary"
    ? packed(resolve(process.platform === "win32" && !existsSync(binary) ? `${binary}.exe` : binary), resolve(out, "release"))
    : releaseProperties(JSON.parse(readFileSync(resolve(from, "release-set.json"), "utf8")));
  mkdirSync(out, { recursive: true });
  writeFileSync(resolve(out, "release.properties"), release);
  console.log(`[jvm-release] ${release.trim().replaceAll("\n", ", ")}`);
}
