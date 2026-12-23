#!/usr/bin/env bash
set -euo pipefail

case "${1:-}" in
  ubuntu-24.04) set_dir=46 abi=14 version=46.2-1ubuntu0.24.04.18 ;;
  ubuntu-26.04) set_dir=50 abi=18 version=50.1-0ubuntu2.6 ;;
  debian-13) set_dir=48 abi=16 version=48.7-0+deb13u1 ;;
  *) echo "usage: $0 ubuntu-24.04|ubuntu-26.04|debian-13 [out-dir]" >&2; exit 2 ;;
esac

system=$1
image=${system/-/:}
here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../.." && pwd)
out=$(mkdir -p "${2:-$root/target/mutter-deb}" && cd "${2:-$root/target/mutter-deb}" && pwd)
bundle="mutter-lma-$system.tar"
packages="libmutter-$abi-0 gir1.2-mutter-$abi mutter-common mutter-common-bin"
rm -f "$out/$bundle"

docker run --rm --memory="${SIDEPANEL_BUILD_MEMORY:-6g}" -v "$here/$set_dir:/set:ro" -v "$here/deb:/scripts:ro" -v "$out:/out" \
  -e JOBS -e VERSION="$version" -e PACKAGES="$packages" -e BUNDLE="$bundle" \
  -e HOST_UID="$(id -u)" -e HOST_GID="$(id -g)" -e DEBIAN_FRONTEND=noninteractive "$image" bash -euc '
    sed -i "s/^Types: deb\$/Types: deb deb-src/" /etc/apt/sources.list.d/*.sources
    apt-get update -qq -o APT::Update::Error-Mode=any
    newest=$VERSION
    for v in $(apt-cache showsrc mutter | sed -n "s/^Version: //p"); do
      if dpkg --compare-versions "$v" gt "$newest"; then newest=$v; fi
    done
    [ "$newest" = "$VERSION" ] || { echo "the archive has mutter $newest; rebase the patch set from $VERSION" >&2; exit 1; }
    apt-get install -y -qq --no-install-recommends dpkg-dev > /dev/null
    apt-get build-dep -y -qq "mutter=$VERSION" > /dev/null
    mkdir /tmp/b && cd /tmp/b && apt-get source -qq "mutter=$VERSION"
    cd mutter-*/
    patch -p1 < /set/*-debian.diff
    mkdir -p debian/patches/lma && cp /set/00*.patch debian/patches/lma/
    DEB_BUILD_OPTIONS="parallel=${JOBS:-3} nocheck" dpkg-buildpackage -b -us -uc
    mkdir /tmp/debs && cp /scripts/*.sh /tmp/debs/
    for p in $PACKAGES; do cp /tmp/b/"$p"_*.deb /tmp/debs/; done
    tar -C /tmp/debs --owner=0 --group=0 -cf "/out/$BUNDLE" .
    chown "$HOST_UID:$HOST_GID" "/out/$BUNDLE"'

docker run --rm -v "$out:/packages:ro" \
  -e PACKAGES="$packages" -e BUNDLE="$bundle" -e DEBIAN_FRONTEND=noninteractive "$image" bash -euc '
    lib=/usr/lib/x86_64-linux-gnu/libmutter-
    desktop() { for p in gnome-shell mutter $PACKAGES; do dpkg-query -W -f "\${db:Status-Status}\n" "$p" | grep -qx installed || { echo "$p is gone" >&2; exit 1; }; done; }
    versions() { dpkg-query -W -f "\${Version}\n" $PACKAGES | sort -u; }
    marked() { grep -q io.github.sidepanel "$lib"*.so.0; }
    apt-get update -qq -o APT::Update::Error-Mode=any
    apt-get install -y -qq --no-install-recommends gnome-shell mutter $PACKAGES > /dev/null
    desktop
    ls "$lib"*.so.0
    if marked; then echo "the stock mutter has the marker" >&2; exit 1; fi
    before=$(versions)
    cd "$(mktemp -d)" && tar -xf "/packages/$BUNDLE"
    ./install.sh -y > /tmp/log 2>&1 || { tail -30 /tmp/log; exit 1; }
    desktop
    marked
    versions
    [ "$(versions | wc -l)" = 1 ]
    versions | grep -q "+lma"
    if ldd "$lib"*.so.0 /usr/bin/gnome-shell | grep "not found"; then exit 1; fi
    mutter-lma-remove -y > /tmp/log 2>&1 || { tail -30 /tmp/log; exit 1; }
    desktop
    if marked; then echo "the stock mutter did not come back" >&2; exit 1; fi
    versions
    [ "$(versions)" = "$before" ]
    mutter-lma-remove | grep -q "not installed"
    echo installed-and-removed-ok'
