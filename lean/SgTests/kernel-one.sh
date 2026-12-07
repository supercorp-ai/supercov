#!/usr/bin/env bash
# One test of kernel.sh: run its file under the timeout; print its JSON line, or why there is none
# ("timeout", or "killed" when the process died before the limit, e.g. at the memory cap).
# SG_MEMWRAP: a command prefix that caps the process's memory (CI: a systemd scope with MemoryMax).
f="$1"
t0=$(date +%s)
r=$(${SG_MEMWRAP:-} timeout "${SG_LIMIT:-600}" lake env lean "$f" 2>/dev/null | grep "^{")
if [ -n "$r" ]; then echo "$r"
else
  el=$(( $(date +%s) - t0 ))
  why=timeout; [ "$el" -lt "$(( ${SG_LIMIT:-600} - 2 ))" ] && why=killed
  python3 -c 'import json,sys; d=json.load(open(sys.argv[1])); d.update(kernel=sys.argv[3], ms=float(sys.argv[2])*1000); print(json.dumps(d))' "${f%.lean}.id" "$el" "$why"
fi
