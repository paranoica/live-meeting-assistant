#!/usr/bin/env bash
set -euo pipefail

fedora="${1:-}"
case "$fedora" in
  44) set_dir=50 ;;
  45) set_dir=. ;;
  *) echo "usage: $0 44|45 [out-dir] [--check]" >&2; exit 2 ;;
esac

here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../.." && pwd)
out=$(mkdir -p "${2:-$root/target/copr/mutter-f$fedora}" && cd "${2:-$root/target/copr/mutter-f$fedora}" && pwd)
patches=$(mktemp -d)
trap 'rm -rf "$patches"' EXIT
chmod 755 "$patches"
cp "$here/$set_dir"/00*.patch "$patches/"
if [ -d "$here/$set_dir/fedora" ]; then
  for f in "$here/$set_dir"/fedora/00*.patch; do
    [ -f "$here/$set_dir/$(basename "$f")" ] || { echo "$f replaces no patch in $set_dir" >&2; exit 1; }
    cp "$f" "$patches/"
  done
fi
rm -f "$out"/mutter-*.src.rpm

docker run --rm -v "$patches:/set:ro" -v "$out:/out" \
  -e HOST_UID="$(id -u)" -e HOST_GID="$(id -g)" "fedora:$fedora" bash -euc '
    dnf -q install -y rpm-build dnf-plugins-core > /dev/null
    cd /tmp && dnf -q download --source mutter > /dev/null
    rpm -i --nodigest --nosignature mutter-*.src.rpm 2> /dev/null
    spec=~/rpmbuild/SPECS/mutter.spec
    for p in /set/00*.patch; do
      cp "$p" ~/rpmbuild/SOURCES/lma-"$(basename "$p")"
      echo "Patch:         lma-$(basename "$p")"
    done > /tmp/lma-patches
    last=$(grep -n "^\(Source\|Patch\)[0-9]*:" "$spec" | tail -1 | cut -d: -f1)
    sed -i "${last}r /tmp/lma-patches" "$spec"
    sed -i "s/^Release:\( *\)%autorelease\$/Release:\1%autorelease -e lma1/" "$spec"
    grep -q "^Release:.*-e lma1" "$spec"
    rpmbuild -bs "$spec"
    cp ~/rpmbuild/SRPMS/*.src.rpm /out/
    chown -R "$HOST_UID:$HOST_GID" /out'

if [ "${3:-}" = --check ]; then
  name="sidepanel-copr-mutter-$fedora-$$"
  trap 'docker rm -f "$name" > /dev/null 2>&1 || true; rm -rf "$patches"' EXIT
  docker run --name "$name" -v "$out:/src:ro" "fedora:$fedora" bash -euc '
    dnf -q install -y rpm-build dnf-plugins-core > /dev/null
    dnf -q builddep -y /src/mutter-*.lma1.*.src.rpm > /dev/null'
  docker commit "$name" "sidepanel-copr-mutter:$fedora" > /dev/null
  docker rm "$name" > /dev/null
  docker run --rm --network none --memory="${SIDEPANEL_BUILD_MEMORY:-6g}" -e JOBS -v "$out:/src:ro" \
    "sidepanel-copr-mutter:$fedora" bash -euc '
      rpmbuild --rebuild --nocheck -D "_smp_build_ncpus ${JOBS:-3}" /src/mutter-*.lma1.*.src.rpm
      ls -1 ~/rpmbuild/RPMS/*/'
fi
ls -1 "$out"
