#!/bin/sh
# Diagnostic only (Speed): the new binary measuring lines, statements and functions.
exec "$(dirname "$0")/../../binaries/supercov-new/supercov" --metric lines "$@"
