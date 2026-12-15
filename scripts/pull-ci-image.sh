#!/usr/bin/env bash
# Print only the reference that worked. Keep Docker's diagnostics on stderr.
set -eu
image=$1
case "$image" in
  axllent/mailpit) mirrors=("ghcr.io/$image") ;;
  *) mirrors=("mirror.gcr.io/library/$image" "public.ecr.aws/docker/library/$image") ;;
esac
for reference in "$image" "${mirrors[@]}" "$image"; do
  if docker pull -q "$reference" >&2; then
    printf '%s\n' "$reference"
    exit 0
  fi
done
echo "Could not pull $image from Docker Hub or its alternatives" >&2
exit 1
