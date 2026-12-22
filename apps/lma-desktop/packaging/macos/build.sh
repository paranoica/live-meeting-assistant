#!/usr/bin/env bash
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../../../.." && pwd)
mkdir -p "${1:-$root/target/packages}"
out=$(cd "${1:-$root/target/packages}" && pwd)
version=$(sed -n 's/^version = "\(.*\)"/\1/p' "$root/apps/lma-desktop/Cargo.toml" | head -1)
export MACOSX_DEPLOYMENT_TARGET=14.4

read -ra archs <<<"${SIDEPANEL_ARCHS:-$(uname -m)}"

for arch in "${archs[@]}"; do
  case "$arch" in
    arm64 | x86_64) ;;
    *) echo "unknown architecture: $arch (arm64 or x86_64)" >&2; exit 2 ;;
  esac
done
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

image() {
  local arch="$1" triple bin stage app size double queue file name
  triple="${arch/arm64/aarch64}-apple-darwin"
  bin="$root/target/$triple/release"
  (cd "$root" && cargo build --release --locked -p lma-desktop --target "$triple")
  stage="$work/$arch"
  app="$stage/dmg/sidepanel.app"
  mkdir -p "$app/Contents/MacOS" "$app/Contents/Frameworks" "$app/Contents/Resources" "$stage/sidepanel.iconset"
  sed "s/@VERSION@/$version/g" "$here/Info.plist" >"$app/Contents/Info.plist"
  plutil -lint -s "$app/Contents/Info.plist"
  cp "$bin/lma-desktop" "$app/Contents/MacOS/"
  cp "$root/LICENSE" "$root"/apps/lma-desktop/ui/fonts/OFL-*.txt "$app/Contents/Resources/"

  for size in 16 32 128 256 512; do
    sips -z $size $size "$root/assets/brand/lma-icon-mac.png" --out "$stage/sidepanel.iconset/icon_${size}x${size}.png" >/dev/null
    double=$((size * 2))
    sips -z $double $double "$root/assets/brand/lma-icon-mac.png" --out "$stage/sidepanel.iconset/icon_${size}x${size}@2x.png" >/dev/null
  done
  iconutil -c icns -o "$app/Contents/Resources/sidepanel.icns" "$stage/sidepanel.iconset"

  queue=("$app/Contents/MacOS/lma-desktop")
  while [ ${#queue[@]} -gt 0 ]; do
    file=${queue[0]}
    queue=("${queue[@]:1}")
    while read -r name; do
      [ -e "$app/Contents/Frameworks/$name" ] && continue
      cp -L "$bin/$name" "$app/Contents/Frameworks/$name"
      queue+=("$app/Contents/Frameworks/$name")
    done < <(otool -L "$file" | sed -n 's|^[[:space:]]*@rpath/\([^ ]*\) .*|\1|p')
  done

  find "$app/Contents/Frameworks" -type f -exec codesign --force --sign - {} +
  codesign --force --sign - "$app"
  codesign --verify --deep --strict "$app"
  if [ "$arch" = x86_64 ] && otool -L "$app/Contents/MacOS/lma-desktop" | grep -q /Metal.framework/; then
    echo "the Intel build must not use Metal" >&2; exit 1
  fi
  for file in "$app/Contents/MacOS/lma-desktop" "$app/Contents/Frameworks"/*; do
    [ "$(lipo -archs "$file")" = "$arch" ] || { echo "$file is not $arch" >&2; exit 1; }
  done
  ln -s /Applications "$stage/dmg/Applications"
  hdiutil create -quiet -ov -volname sidepanel -srcfolder "$stage/dmg" -format UDZO "$out/sidepanel-$version-$arch.dmg"
}

for arch in "${archs[@]}"; do image "$arch"; done
ls -1 "$out"/*.dmg
