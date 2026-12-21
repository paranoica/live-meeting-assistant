#!/usr/bin/env bash
set -euo pipefail

series="${1:-}"
case "$series" in
  noble) image=ubuntu:24.04 ;;
  resolute) image=ubuntu:26.04 ;;
  *) echo "usage: $0 noble|resolute [dir]" >&2; exit 2 ;;
esac

here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../../../.." && pwd)
dir=$(cd "${2:-$root/target/ppa/sidepanel-$series}" && pwd)
debs="$dir/debs"
rm -rf "$debs" && mkdir -p "$debs"
deps="sidepanel-ppa-deps:$series"
name="sidepanel-ppa-deps-$series-$$"
trap 'docker rm -f "$name" > /dev/null 2>&1 || true' EXIT

docker run --name "$name" -v "$dir:/src:ro" "$image" bash -euc '
  export DEBIAN_FRONTEND=noninteractive
  apt-get update -qq && apt-get install -y -qq --no-install-recommends dpkg-dev > /dev/null
  apt-get build-dep -y -qq /src/*.dsc > /dev/null'
docker commit "$name" "$deps" > /dev/null
docker rm "$name" > /dev/null

docker run --rm --network none --memory="${SIDEPANEL_BUILD_MEMORY:-6g}" -v "$dir:/src:ro" -v "$debs:/debs" \
  -e JOBS -e HOST_UID="$(id -u)" -e HOST_GID="$(id -g)" "$deps" bash -euc '
    cd /tmp && dpkg-source -x /src/*.dsc build
    cd build && DEB_BUILD_OPTIONS="parallel=${JOBS:-3} nocheck" dpkg-buildpackage -b -us -uc
    cp /tmp/*.deb /debs/ && chown -R "$HOST_UID:$HOST_GID" /debs'

docker run --rm -v "$debs:/debs:ro" "$image" bash -euc '
  export DEBIAN_FRONTEND=noninteractive
  apt-get update -qq && apt-get install -y -qq /debs/sidepanel_*.deb > /dev/null
  dpkg -L sidepanel
  if ldd /usr/bin/lma-desktop /usr/bin/lma | grep "not found"; then exit 1; fi
  lma --help > /tmp/help && head -3 /tmp/help
  test ! -e /etc/systemd/user/graphical-session.target.wants/sidepanel.service
  echo installed-ok'
