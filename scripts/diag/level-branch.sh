#!/bin/sh
# Diagnostic only (Speed): the new binary recording only some coverage kinds.
SUPERCOV_DIAG_LEVEL=branch exec "$(dirname "$0")/../../binaries/supercov-new/supercov" "$@"
