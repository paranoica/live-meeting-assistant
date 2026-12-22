#!/usr/bin/env bash
set -euo pipefail

dir="${1:?usage: $0 profile-dir}"
config="$(cd "$(dirname "$0")/../../.." && pwd)/.cargo/config.toml"
[ -d "$dir/build" ] && cmp -s "$config" "$dir/whisper-flags" && exit 0
rm -rf "$dir"/build/whisper-rs-sys-*
mkdir -p "$dir"
cp "$config" "$dir/whisper-flags"
