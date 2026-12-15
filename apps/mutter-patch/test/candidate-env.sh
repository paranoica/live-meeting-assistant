#!/usr/bin/env bash
set -euo pipefail

prefix=$1
shift
libs=("$prefix"/usr/lib/mutter-*/libmutter-*.so.0)
[[ -e ${libs[0]} ]] || { echo "no private mutter libraries under $prefix/usr/lib" >&2; exit 2; }
preload=$(IFS=:; echo "${libs[*]}")

exec env \
  LD_LIBRARY_PATH="$prefix/usr/lib${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}" \
  LD_PRELOAD="$preload${LD_PRELOAD:+:$LD_PRELOAD}" \
  "$@"
