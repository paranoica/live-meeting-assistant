#!/usr/bin/env bash
set -euo pipefail

crates="${1:?usage: $0 dir-with-unpacked-crates}"
rel=whisper.cpp/ggml/src/ggml-vulkan/vulkan-shaders/rte.glsl
found=0
for crate in "$crates"/whisper-rs-sys-*/; do
  [ -f "$crate$rel" ] || continue
  found=1
  file="$crate$rel"
  grep -q GGML_RTE_GLSL "$file" && continue
  { printf '#ifndef GGML_RTE_GLSL\n#define GGML_RTE_GLSL\n'; cat "$file"; printf '#endif\n'; } > "$file.new"
  mv "$file.new" "$file"
  sums="$crate.cargo-checksum.json"
  if [ -f "$sums" ]; then
    sum=$(sha256sum "$file" | cut -d' ' -f1)
    sed -i "s|\"$rel\":\"[0-9a-f]*\"|\"$rel\":\"$sum\"|" "$sums"
    grep -q "\"$rel\":\"$sum\"" "$sums"
  fi
done
[ "$found" = 1 ] || { echo "no whisper-rs-sys with $rel under $crates" >&2; exit 1; }
