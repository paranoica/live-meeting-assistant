#!/usr/bin/env bash
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../../../.." && pwd)
out=$(mkdir -p "${1:-$root/target/aur}" && cd "${1:-$root/target/aur}" && pwd)
check="${2:-}"

stage() {
  local dir=$1 name=$2
  shift 2
  rm -rf "${out:?}/$name" && mkdir -p "$out/$name"
  cp "$dir/PKGBUILD" "$@" "$out/$name/"
}

rm -rf "${out:?}/packages"
stage "$here" sidepanel-git
stage "$root/apps/hyprland-plugin/aur" sidepanel-hyprland-stealth-git \
  "$root/apps/hyprland-plugin/aur/sidepanel-hyprland-stealth.install"
stage "$root/apps/mutter-patch" mutter-lma "$root"/apps/mutter-patch/00*.patch

docker run --rm -v "$out:/aur" -v "$root:/repo:ro" -e CHECK="$check" \
  -e HOST_UID="$(id -u)" -e HOST_GID="$(id -g)" archlinux:latest bash -euc '
    trap "chown -R $HOST_UID:$HOST_GID /aur" EXIT
    pacman -Syu --noconfirm --needed base-devel git > /dev/null
    useradd -m builder && echo "builder ALL=(ALL) NOPASSWD: ALL" > /etc/sudoers.d/builder
    chown -R builder /aur
    for p in /aur/*/; do
      (cd "$p" && sudo -u builder makepkg --printsrcinfo > .SRCINFO)
    done
    (cd /aur/mutter-lma && install -d -o builder /tmp/srcdest && sudo -u builder env SRCDEST=/tmp/srcdest makepkg --verifysource --skippgpcheck > /dev/null)
    if [ "$CHECK" = --check ]; then
      git config --system --add safe.directory "*"
      for p in sidepanel-git sidepanel-hyprland-stealth-git; do
        mkdir -p /tmp/b/$p && cp /aur/$p/* /tmp/b/$p/ && chown -R builder /tmp/b
        sed -i "s|git+\$url.git|git+file:///repo|" /tmp/b/$p/PKGBUILD
        (cd /tmp/b/$p && sudo -u builder makepkg -s --noconfirm > /tmp/b/$p.log 2>&1) \
          || { tail -30 /tmp/b/$p.log; exit 1; }
        pacman -U --noconfirm /tmp/b/$p/*.pkg.tar.zst > /dev/null
        pacman -Qi "$p" | grep -E "^(Name|Version)"
        install -Dm644 /tmp/b/$p/$p-[!d]*.pkg.tar.zst -t /aur/packages/
      done
      if ldd /usr/bin/lma-desktop /usr/bin/lma | grep "not found"; then exit 1; fi
      lma --help > /tmp/help && head -3 /tmp/help
      lma-desktop gpus
      test -f /usr/lib/sidepanel/sidepanel-stealth.so
      echo installed-ok
    fi'
find "$out" -maxdepth 2 -type f | sort
