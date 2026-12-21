#!/usr/bin/env bash
set -euo pipefail

series="${1:-}"
case "$series" in
  noble) set_dir=46 image=ubuntu:24.04 version=46.2-1ubuntu0.24.04.18 ;;
  resolute) set_dir=50 image=ubuntu:26.04 version=50.1-0ubuntu2.6 ;;
  *) echo "usage: $0 noble|resolute [out-dir]" >&2; exit 2 ;;
esac

here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../.." && pwd)
out=$(mkdir -p "${2:-$root/target/ppa/mutter-$series}" && cd "${2:-$root/target/ppa/mutter-$series}" && pwd)
key="${SIDEPANEL_PPA_KEY:?set SIDEPANEL_PPA_KEY to the fingerprint of the key registered on Launchpad}"
tag="sidepanel-mutter-ppa:$series"
rm -f "$out"/mutter_*

docker build -t "$tag" - <<EOF
FROM $image
ENV DEBIAN_FRONTEND=noninteractive
RUN sed -i 's/^Types: deb\$/Types: deb deb-src/' /etc/apt/sources.list.d/ubuntu.sources \
 && apt-get update && apt-get build-dep -y mutter=$version \
 && apt-get install -y --no-install-recommends devscripts gnupg \
 && rm -rf /var/lib/apt/lists/*
EOF

gpgconf --launch gpg-agent
gpg --export --armor "$key" | docker run --rm -i \
  -v "$(gpgconf --list-dirs agent-extra-socket):/run/host-agent" \
  -v "$here/$set_dir:/set:ro" -v "$out:/out" -e KEY="$key" -e VERSION="$version" \
  -e HOST_UID="$(id -u)" -e HOST_GID="$(id -g)" "$tag" bash -euc '
    export GNUPGHOME=/tmp/gnupg
    mkdir -m 700 "$GNUPGHOME" && ln -s /run/host-agent "$GNUPGHOME/S.gpg-agent"
    gpg --batch --quiet --no-autostart --import
    sed -i "s/^Types: deb\$/Types: deb deb-src/" /etc/apt/sources.list.d/ubuntu.sources
    apt-get update -qq
    newest=$VERSION
    for v in $(apt-cache showsrc mutter | sed -n "s/^Version: //p"); do
      if dpkg --compare-versions "$v" gt "$newest"; then newest=$v; fi
    done
    [ "$newest" = "$VERSION" ] || { echo "the archive has mutter $newest; rebase the patch set from $VERSION" >&2; exit 1; }
    cd /tmp && apt-get source -qq "mutter=$VERSION"
    cd mutter-*/
    patch -p1 < /set/*-debian.diff
    mkdir -p debian/patches/lma && cp /set/00*.patch debian/patches/lma/
    dpkg-buildpackage -S -sa -d -us -uc
    cd /tmp && debsign -k"$KEY" --re-sign mutter_*+lma*_source.changes
    cp mutter_*+lma*.dsc mutter_*+lma*.debian.tar.* mutter_*+lma*_source.* mutter_*.orig.tar.* /out/
    chown -R "$HOST_UID:$HOST_GID" /out'
ls -1 "$out"
