#!/bin/sh
# Diagnostic only (Speed): the new binary with one build variant.
SUPERCOV_DIAG_BUILD_VARIANT=noinstr exec "$(dirname "$0")/../../binaries/supercov-new/supercov" "$@"
