#!/bin/sh
# Diagnostic only (Speed): the new binary measuring branches without MC/DC,
# each decision recording its outcome alone. Queries pass through as written.
binary="$(dirname "$0")/../../binaries/supercov-new/supercov"
case "$1" in
  --|test|--exact-attribution|--tag|--title|--test-file) SUPERCOV_DIAG_LEVEL=branch exec "$binary" --metric branches "$@" ;;
  *) exec "$binary" "$@" ;;
esac
