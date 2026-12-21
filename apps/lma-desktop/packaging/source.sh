#!/usr/bin/env bash
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../../.." && pwd)
out=$(mkdir -p "${1:?usage: $0 out-dir}" && cd "$1" && pwd)
cache="${SIDEPANEL_BUILD_CACHE:-$HOME/.cache/sidepanel-build}/source"
sherpa=sherpa-onnx-v2.0.1-linux-x64-shared-lib
sherpa_sha256=532c45bbd41036d83cd70606797529aa8086c2053395a58967736c727625b120
paths=(Cargo.toml Cargo.lock LICENSE .cargo apps/lma apps/lma-desktop crates assets/brand)

grep -A1 '^name = "sherpa-onnx-sys"$' "$root/Cargo.lock" | grep -qx 'version = "2.0.1"' \
  || { echo "Cargo.lock wants another sherpa-onnx-sys; update sherpa and its checksum" >&2; exit 1; }
[ -z "$(git -C "$root" status --porcelain -- "${paths[@]}")" ] \
  || echo "warning: uncommitted changes are left out, the source is HEAD" >&2

base=$(sed -n 's/^version = "\(.*\)"$/\1/p' "$root/apps/lma-desktop/Cargo.toml" | head -1)
stamp=$(git -C "$root" log -1 --format=%ct HEAD)
version="$base+git$(date -ud "@$stamp" +%Y%m%d.%H%M%S).$(git -C "$root" rev-parse --short=7 HEAD)"
name="sidepanel-$version"
key="$name-$(sha256sum "$here/patch-crates.sh" | cut -c1-8)"

mkdir -p "$cache"
if ! echo "$sherpa_sha256  $cache/$sherpa.tar.bz2" | sha256sum -c --status 2>/dev/null; then
  part=$(mktemp "$cache/$sherpa.XXXXXX")
  curl -fL -o "$part" "https://github.com/k2-fsa/sherpa-onnx/releases/download/v2.0.1/$sherpa.tar.bz2"
  echo "$sherpa_sha256  $part" | sha256sum -c >&2
  mv "$part" "$cache/$sherpa.tar.bz2"
fi

if [ ! -f "$cache/$key.tar.xz" ]; then
  work=$(mktemp -d "$cache/work.XXXXXX")
  trap 'rm -rf "$work"' EXIT
  git -C "$root" archive --prefix="$name/" HEAD "${paths[@]}" | tar -x -C "$work"
  (cd "$work/$name" && cargo vendor -q --locked --versioned-dirs vendor > /dev/null)
  "$here/patch-crates.sh" "$work/$name/vendor"
  tar -C "$work" --sort=name --mtime="@$stamp" --owner=0 --group=0 --numeric-owner \
    -cJf "$work/$name.tar.xz" "$name"
  mv "$work/$name.tar.xz" "$cache/$key.tar.xz"
fi
cp "$cache/$key.tar.xz" "$out/$name.tar.xz"
cp "$cache/$sherpa.tar.bz2" "$out/$sherpa.tar.bz2"
echo "$version"
