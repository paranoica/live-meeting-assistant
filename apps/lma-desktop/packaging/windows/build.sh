#!/usr/bin/env bash
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../../../.." && pwd)
out=$(mkdir -p "${1:-$root/target/packages}" && cd "${1:-$root/target/packages}" && pwd)
bin="$root/target/x86_64-pc-windows-msvc/release"
cache="${SIDEPANEL_BUILD_CACHE:-$HOME/.cache/sidepanel-build}/windows"
version=$(sed -n 's/^version = "\(.*\)"/\1/p' "$root/apps/lma-desktop/Cargo.toml" | head -1)
webview2="$cache/MicrosoftEdgeWebview2Setup.exe"

"$here/../fresh-flags.sh" "$bin"
(cd "$root" && cargo xwin build --release --locked --target x86_64-pc-windows-msvc -p lma-desktop)
if [ ! -s "$webview2" ]; then
  mkdir -p "$cache"
  curl -fsSL -o "$webview2.part" "https://go.microsoft.com/fwlink/p/?LinkId=2124703"
  mv "$webview2.part" "$webview2"
fi

docker build -q -t sidepanel-build-nsis "$here" >/dev/null
if ! signed=$(docker run --rm -v "$webview2:/setup.exe:ro" -v "$here/microsoft-roots.pem:/roots.pem:ro" \
  sidepanel-build-nsis osslsigncode verify -index 0 -CAfile /roots.pem -TSA-CAfile /roots.pem \
  -ignore-crl -in /setup.exe 2>&1) ||
  ! grep -m1 "^[[:space:]]*Subject:" <<<"$signed" |
  grep -q "/O=Microsoft Corporation/CN=Microsoft Corporation$"; then
  rm -f "$webview2"
  echo "the WebView2 bootstrapper is not signed by Microsoft; removed it, run again" >&2
  exit 1
fi

stage=$(mktemp -d)
trap 'rm -rf "$stage"' EXIT
cp "$here/sidepanel.nsi" "$here/sidepanel.ico" "$here"/../../ui/fonts/OFL-*.txt "$webview2" "$stage/"
docker run --rm --user "$(id -u):$(id -g)" \
  -v "$stage:/work:ro" -v "$bin:/bin-win:ro" -v "$out:/out" -w /work sidepanel-build-nsis \
  makensis -V2 -DVERSION="$version" -DBIN=/bin-win -DOUT=/out sidepanel.nsi
ls -1 "$out"
