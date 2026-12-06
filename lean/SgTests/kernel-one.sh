#!/usr/bin/env bash
# One test of kernel.sh: run its file under the timeout; print its JSON line, or a timeout line.
f="$1"
r=$(timeout "${SG_LIMIT:-600}" lake env lean "$f" 2>/dev/null | grep "^{")
if [ -n "$r" ]; then echo "$r"
else python3 -c 'import json,sys; d=json.load(open(sys.argv[1])); d.update(kernel="timeout", ms=float(sys.argv[2])*1000); print(json.dumps(d))' "${f%.lean}.id" "${SG_LIMIT:-600}"
fi
