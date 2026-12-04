#!/usr/bin/env bash
set -euo pipefail

root=$(cd "$(dirname "$0")/../.." && pwd)
profile="${1:-release}"
bin="$root/target/$profile/lma-desktop"

if [ ! -x "$bin" ]; then
  flag=""
  [ "$profile" = release ] && flag=" --release"
  echo "build first: cargo build -p lma-desktop$flag" >&2
  exit 1
fi

out="$root/target/dist/lma-desktop"
rm -rf "$out"
mkdir -p "$out"
cp "$bin" "$out/"

env -u LD_LIBRARY_PATH ldd "$bin" | awk '/=> \//{print $3}' | while read -r lib; do
  case "$lib" in
    "$root/target/"*) cp -u "$lib" "$out/" ;;
  esac
done

missing=$(env -u LD_LIBRARY_PATH ldd "$out/lma-desktop" | grep -i "not found" || true)
if [ -n "$missing" ]; then
  echo "unresolved libraries after packaging:" >&2
  echo "$missing" >&2
  exit 1
fi

echo "packaged -> $out"
ls -1 "$out"
