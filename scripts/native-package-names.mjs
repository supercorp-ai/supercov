import assert from "node:assert/strict";

export function nativePackageStem(packageName) {
  assert.match(
    packageName,
    /^(?:@[a-z0-9][a-z0-9._-]*\/)?[a-z0-9][a-z0-9._-]*$/,
    `invalid npm package name: ${packageName}`,
  );
  return packageName.startsWith("@")
    ? packageName.slice(1).replace("/", "-")
    : packageName;
}

export function nativeTarballName(packageName, version) {
  return `${nativePackageStem(packageName)}-${version}.tgz`;
}

export function nativeChecksumName(packageName) {
  return `${nativePackageStem(packageName)}.checksums.json`;
}

// How large the program may be, compressed as every channel ships it. It holds
// each language's grammar, instrumenter and runtime, so every new language
// makes it larger. Look at what grew before raising this.
export const compressedBinaryLimit = 20 * 1024 * 1024;
