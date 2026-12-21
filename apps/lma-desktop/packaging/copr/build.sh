#!/usr/bin/env bash
set -euo pipefail

fedora="${1:-}"
case "$fedora" in
  44|45) ;;
  *) echo "usage: $0 44|45 [out-dir] [--check]" >&2; exit 2 ;;
esac

here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../../../.." && pwd)
out=$(mkdir -p "${2:-$root/target/copr/sidepanel-f$fedora}" && cd "${2:-$root/target/copr/sidepanel-f$fedora}" && pwd)
cache="${SIDEPANEL_BUILD_CACHE:-$HOME/.cache/sidepanel-build}/copr"
rm -f "$out"/sidepanel-*.src.rpm
rm -rf "$out/rpms"
mkdir -p "$cache"
work=$(mktemp -d "$cache/work.XXXXXX")
trap 'rm -rf "$work"' EXIT

version=$("$here/../source.sh" "$work")
sed "s/^Version:\( *\).*/Version:\1$version/" "$here/sidepanel.spec" > "$work/sidepanel.spec"
grep -q "^Version: *$version\$" "$work/sidepanel.spec"

docker run --rm -v "$work:/work:ro" -v "$out:/out" \
  -e HOST_UID="$(id -u)" -e HOST_GID="$(id -g)" "fedora:$fedora" bash -euc '
    dnf -q install -y rpm-build systemd-rpm-macros > /dev/null
    rpmbuild -bs --define "_sourcedir /work" --define "_srcrpmdir /out" /work/sidepanel.spec
    chown -R "$HOST_UID:$HOST_GID" /out'

if [ "${3:-}" = --check ]; then
  name="sidepanel-copr-deps-$fedora-$$"
  trap 'docker rm -f "$name" > /dev/null 2>&1 || true; rm -rf "$work"' EXIT
  docker run --name "$name" -v "$out:/src:ro" "fedora:$fedora" bash -euc '
    dnf -q install -y rpm-build dnf-plugins-core > /dev/null
    dnf -q builddep -y /src/sidepanel-*.src.rpm > /dev/null'
  docker commit "$name" "sidepanel-copr-deps:$fedora" > /dev/null
  docker rm "$name" > /dev/null
  mkdir -p "$out/rpms"
  docker run --rm --network none --memory="${SIDEPANEL_BUILD_MEMORY:-6g}" -v "$out:/src:ro" -v "$out/rpms:/rpms" \
    -e JOBS -e HOST_UID="$(id -u)" -e HOST_GID="$(id -g)" "sidepanel-copr-deps:$fedora" bash -euc '
      rpmbuild --rebuild -D "_smp_build_ncpus ${JOBS:-3}" /src/sidepanel-*.src.rpm
      cp ~/rpmbuild/RPMS/*/*.rpm /rpms/ && chown -R "$HOST_UID:$HOST_GID" /rpms'
  docker run --rm -v "$out/rpms:/rpms:ro" "fedora:$fedora" bash -euc '
    dnf -q install -y /rpms/sidepanel-*.rpm > /dev/null
    rpm -ql sidepanel
    if ldd /usr/bin/lma-desktop /usr/bin/lma | grep "not found"; then exit 1; fi
    lma --help > /tmp/help && head -3 /tmp/help
    echo installed-ok'
fi
ls -1 "$out"
