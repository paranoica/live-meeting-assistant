#!/usr/bin/env bash
set -euo pipefail

pkg=$1
here=$(cd "$(dirname "$0")" && pwd)
prefix=$(mktemp -d "${TMPDIR:-/tmp}/candidate-env-test.XXXXXX")
trap 'rm -rf "$prefix"' EXIT
bsdtar -C "$prefix" -xf "$pkg"

loaded=$(bash "$here/candidate-env.sh" "$prefix" \
  env LD_TRACE_LOADED_OBJECTS=1 "$prefix/usr/bin/mutter" | grep libmutter)
echo "$loaded"

count=$(grep -c libmutter <<<"$loaded")
outside=$(grep -vF -- "$prefix/" <<<"$loaded" || true)
if [[ $count -lt 4 || -n $outside ]]; then
  echo "FAIL: expected every libmutter library from $prefix, got $count, outside:" >&2
  echo "$outside" >&2
  exit 1
fi
echo "PASS: all $count libmutter libraries come from the package"
