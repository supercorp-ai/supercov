#!/bin/sh
case "$1" in
*/compile)
  [ "$2" = "-V=full" ] && exec "$@"
  exec python3 -I "$AHEAD_DIR/ahead.py" "$@" ;;
esac
exec "$@"
