#!/usr/bin/env bash
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../../../.." && pwd)
mkdir -p "${1:-$root/target/packages}"
out=$(cd "${1:-$root/target/packages}" && pwd)
version=$(sed -n 's/^version = "\(.*\)"/\1/p' "$root/apps/lma-desktop/Cargo.toml" | head -1)
export MACOSX_DEPLOYMENT_TARGET=14.4

(cd "$root" && cargo build --release --locked -p lma-desktop)
bin="$root/target/release"

stage=$(mktemp -d)
trap 'rm -rf "$stage"' EXIT
app="$stage/dmg/sidepanel.app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Frameworks" "$app/Contents/Resources" "$stage/sidepanel.iconset"
sed "s/@VERSION@/$version/g" "$here/Info.plist" >"$app/Contents/Info.plist"
plutil -lint -s "$app/Contents/Info.plist"
cp "$bin/lma-desktop" "$app/Contents/MacOS/"
cp "$root/LICENSE" "$root"/apps/lma-desktop/ui/fonts/OFL-*.txt "$app/Contents/Resources/"

for size in 16 32 128 256; do
  sips -z $size $size "$root/assets/brand/lma-icon-512.png" --out "$stage/sidepanel.iconset/icon_${size}x${size}.png" >/dev/null
  double=$((size * 2))
  sips -z $double $double "$root/assets/brand/lma-icon-512.png" --out "$stage/sidepanel.iconset/icon_${size}x${size}@2x.png" >/dev/null
done
cp "$root/assets/brand/lma-icon-512.png" "$stage/sidepanel.iconset/icon_512x512.png"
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
ln -s /Applications "$stage/dmg/Applications"
hdiutil create -quiet -ov -volname sidepanel -srcfolder "$stage/dmg" -format UDZO "$out/sidepanel-$version-arm64.dmg"
ls -1 "$out"/*.dmg
