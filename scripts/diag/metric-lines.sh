#!/bin/sh
# Diagnostic only (Speed): the new binary measuring lines, statements and
# functions. Queries (`runs ...`) and other commands pass through as written.
binary="$(dirname "$0")/../../binaries/supercov-new/supercov"
case "$1" in
  --|test|--exact-attribution|--tag|--title|--test-file) exec "$binary" --metric lines "$@" ;;
  *) exec "$binary" "$@" ;;
esac
