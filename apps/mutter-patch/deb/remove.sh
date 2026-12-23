#!/usr/bin/env bash
set -euo pipefail

sudo=
[ "$(id -u)" = 0 ] || sudo=sudo
all=$(dpkg-query -W -f '${Package} ${Version}\n')
mapfile -t patched < <(awk '$1 ~ /mutter/ && $2 ~ /[+]lma[0-9]*$/ {print $1}' <<< "$all")
[ "${#patched[@]}" -gt 0 ] || { echo "The patched Mutter is not installed."; exit 0; }

$sudo apt-get update || echo "The package lists are not fresh, trying with what is here." >&2
stock=()
for p in "${patched[@]}"; do
  v=$(apt-cache madison "$p" | awk '$3 !~ /[+]lma[0-9]*$/ && !v {v = $3} END {print v}')
  [ -n "$v" ] || { echo "The system has no ordinary version of $p." >&2; exit 1; }
  stock+=("$p=$v")
done
$sudo apt-get install --allow-downgrades "$@" "${stock[@]}"
if apt-cache madison "${patched[0]}" | grep -q '+lma[0-9]'; then
  echo "A repository still offers the patched one: sudo add-apt-repository --remove ppa:paranoica/sidepanel"
fi
echo "The ordinary Mutter is back. Log out and in again."
