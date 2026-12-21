#!/usr/bin/env bash
set -euo pipefail

series="${1:?usage: $0 noble|resolute [dir]}"
here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../.." && pwd)
dir=$(cd "${2:-$root/target/ppa/mutter-$series}" && pwd)

docker run --rm --network none --memory="${SIDEPANEL_BUILD_MEMORY:-6g}" -v "$dir:/src:ro" \
  -e JOBS -e HOST_UID="$(id -u)" -e HOST_GID="$(id -g)" -e NOCHECK="${SIDEPANEL_NOCHECK:+nocheck}" \
  "sidepanel-mutter-ppa:$series" bash -euc '
    cd /tmp && dpkg-source -x /src/*.dsc build
    cd build && DEB_BUILD_OPTIONS="parallel=${JOBS:-3} $NOCHECK" dpkg-buildpackage -b -us -uc
    ls -1 /tmp/*.deb'
