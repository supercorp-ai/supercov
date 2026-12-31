#!/usr/bin/env bash
# List each mutmut name, source edit and Supercov ID on a corpus checkout.
#   ids.sh <project> <dir>
set -euo pipefail
project=$1 dir=$(cd "$2" && pwd)
repository=$(cd "$(dirname "$0")/../.." && pwd)
case "$project" in
  python-slugify) files=slugify module=. ;;
  parse) files=parse module=. ;;
  cachetools|humanize|markupsafe|semver) files="src/$project" module=src ;;
  *) echo "unknown project $project" >&2; exit 2 ;;
esac
cd "$dir/src"
find "$files" -name '*.py' -print0 | sort -z | xargs -0 "$dir/.venv/bin/python" "$repository/scripts/mutmut-parity.py" --root . --module-root "$module"
