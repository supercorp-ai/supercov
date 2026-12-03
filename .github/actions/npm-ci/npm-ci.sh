#!/usr/bin/env bash
# `npm ci` with a fallback for a registry that stalls (.github/actions/npm-ci).
#
#   .github/actions/npm-ci/npm-ci.sh [npm ci arguments]
#
# On 2026-12-02 and 2026-12-03 `npm ci` waited seven minutes on
# registry.npmjs.org and failed with EIDLETIMEOUT, each time dropping a merge
# queue's whole run. npm retries a request itself (fetch-retries), but a
# connection that goes idle ends the install. So: npm's retries with
# timeouts short enough to retry within an attempt, two attempts at
# npmjs.org a wait apart, then two through a mirror. npm puts the configured
# registry in place of registry.npmjs.org in the lockfile's URLs
# (replace-registry-host), and checks each tarball against the lockfile's
# sha512, so a mirror can only serve the same packages or fail.
set -uo pipefail

MIRROR="${NPM_CI_MIRROR:-https://registry.npmmirror.com/}"
export npm_config_fetch_retries=5
export npm_config_fetch_retry_mintimeout=10000
export npm_config_fetch_retry_maxtimeout=60000
export npm_config_fetch_timeout=120000

# An attempt that hangs past a quarter of an hour ends, where the runner has
# `timeout` (Linux, Windows' Git Bash; macOS images may not).
limited() {
  if command -v timeout > /dev/null; then timeout 15m "$@"; else "$@"; fi
}

attempt=0
for registry in "" "" "$MIRROR" "$MIRROR"; do
  attempt=$((attempt + 1))
  if [ -n "$registry" ]; then
    echo "npm ci: attempt $attempt, through $registry"
    limited npm ci --registry="$registry" "$@" && exit 0
  else
    echo "npm ci: attempt $attempt"
    limited npm ci "$@" && exit 0
  fi
  [ "$attempt" -lt 4 ] && sleep $((attempt * 20))
done
if [ -n "${GITHUB_ENV:-}" ]; then
  echo "SUPERCOV_INFRA_FAILURE=npm ci did not finish in four attempts, two of them through $MIRROR" >> "$GITHUB_ENV"
fi
exit 1
