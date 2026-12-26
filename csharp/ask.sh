#!/bin/bash
# ask.sh <port file> <coverage|mutate> <captured compile> <Supercov.Runtime.dll> <output> : one compile by the helper that stays running
file=$1; shift
for _ in $(seq 500); do [ -s "$file" ] && break; sleep 0.02; done
exec 3<>"/dev/tcp/127.0.0.1/$(cat "$file")"
IFS=$'\t'; printf '%s\n' "$*" >&3
answer=$(cat <&3)
echo "supercov: $answer"
[[ $answer == ok* ]]
