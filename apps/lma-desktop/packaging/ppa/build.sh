#!/usr/bin/env bash
set -euo pipefail

series="${1:-}"
case "$series" in
  noble) image=ubuntu:24.04 ;;
  resolute) image=ubuntu:26.04 ;;
  *) echo "usage: $0 noble|resolute [out-dir]" >&2; exit 2 ;;
esac

here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../../../.." && pwd)
out=$(mkdir -p "${2:-$root/target/ppa/sidepanel-$series}" && cd "${2:-$root/target/ppa/sidepanel-$series}" && pwd)
key="${SIDEPANEL_PPA_KEY:?set SIDEPANEL_PPA_KEY to the fingerprint of the key registered on Launchpad}"
revision="${SIDEPANEL_PPA_REVISION:-1}"
sherpa=sherpa-onnx-v2.0.1-linux-x64-shared-lib
cache="${SIDEPANEL_BUILD_CACHE:-$HOME/.cache/sidepanel-build}/ppa"
rm -f "$out"/sidepanel_*
rm -rf "$out/debs"
mkdir -p "$cache"
work=$(mktemp -d "$cache/work.XXXXXX")
trap 'rm -rf "$work"' EXIT
version=$("$here/../source.sh" "$work")
src="$work/sidepanel-$version"
mv "$work/sidepanel-$version.tar.xz" "$work/sidepanel_$version.orig.tar.xz"
mv "$work/$sherpa.tar.bz2" "$work/sidepanel_$version.orig-sherpa.tar.bz2"
tar -xJf "$work/sidepanel_$version.orig.tar.xz" -C "$work"
mkdir "$src/sherpa" && tar -xjf "$work/sidepanel_$version.orig-sherpa.tar.bz2" -C "$src/sherpa" --strip-components=1
cp -r "$here/debian" "$src/debian"
cat > "$src/debian/changelog" <<EOF
sidepanel ($version-$revision~${series}1) $series; urgency=medium

  * Build $(git -C "$root" rev-parse --short=12 HEAD) for $series.

 -- sidepanel maintainers <noreply@sidepanel.invalid>  $(date -uR)
EOF

tag="sidepanel-ppa:$series"
docker build -t "$tag" - <<EOF
FROM $image
ENV DEBIAN_FRONTEND=noninteractive
RUN apt-get update && apt-get install -y --no-install-recommends devscripts debhelper gnupg equivs \
 && rm -rf /var/lib/apt/lists/*
EOF

gpgconf --launch gpg-agent
gpg --export --armor "$key" | docker run --rm -i -v "$work:/work" -v "$out:/out" \
  -v "$(gpgconf --list-dirs agent-extra-socket):/run/host-agent" \
  -e KEY="$key" -e HOST_UID="$(id -u)" -e HOST_GID="$(id -g)" "$tag" bash -euc '
    export GNUPGHOME=/tmp/gnupg
    mkdir -m 700 "$GNUPGHOME" && ln -s /run/host-agent "$GNUPGHOME/S.gpg-agent"
    gpg --batch --quiet --no-autostart --import
    cp -r /work /tmp/w && cd /tmp/w/sidepanel-*/
    dpkg-buildpackage -S -sa -d -us -uc
    cd .. && debsign -k"$KEY" --re-sign sidepanel_*_source.changes
    cp sidepanel_*.dsc sidepanel_*.debian.tar.* sidepanel_*_source.* sidepanel_*.orig*.tar.* /out/
    chown -R "$HOST_UID:$HOST_GID" /out'
ls -1 "$out"
