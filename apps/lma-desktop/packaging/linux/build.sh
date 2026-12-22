#!/usr/bin/env bash
set -euo pipefail

kind="${1:-}"
case "$kind" in
  deb) pack="cargo-deb -p lma-desktop --no-build -o /out/" ;;
  rpm) pack="cargo-generate-rpm -p apps/lma-desktop --target-dir /target -o /out/" ;;
  *) echo "usage: $0 deb|rpm [out-dir]" >&2; exit 2 ;;
esac

here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../../../.." && pwd)
out=$(mkdir -p "${2:-$root/target/packages}" && cd "${2:-$root/target/packages}" && pwd)
cache="${SIDEPANEL_BUILD_CACHE:-$HOME/.cache/sidepanel-build}/$kind"
image="sidepanel-build-$kind"

mkdir -p "$cache/target" "$HOME/.cargo/registry" "$HOME/.cargo/git"
"$here/../fresh-flags.sh" "$cache/target/release"
docker build -t "$image" -f "$here/$kind.Dockerfile" "$here"
docker run --rm --memory="${SIDEPANEL_BUILD_MEMORY:-6g}" --user "$(id -u):$(id -g)" \
  -e HOME=/tmp -e CARGO_HOME=/cargo -e CARGO_TARGET_DIR=/target \
  -e CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-3}" \
  -v "$HOME/.cargo/registry:/cargo/registry" -v "$HOME/.cargo/git:/cargo/git" \
  -v "$root:/src:ro" -v "$cache/target:/target" -v "$out:/out" -w /src "$image" \
  sh -c "cargo build --release --locked -p lma-desktop -p lma && $pack"
ls -1 "$out"
