#!/bin/sh
# Diagnostic only (Speed): the new binary measuring branches without MC/DC
# with today's full decision probes. Queries pass through as written.
binary="$(dirname "$0")/../../binaries/supercov-new/supercov"
case "$1" in
  --|test|--exact-attribution|--tag|--title|--test-file) exec "$binary" --metric branches "$@" ;;
  *) exec "$binary" "$@" ;;
esac
