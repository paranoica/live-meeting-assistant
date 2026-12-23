#!/usr/bin/env bash
set -euo pipefail

cd "$(dirname "$0")"
sudo=
[ "$(id -u)" = 0 ] || sudo=sudo
[ "$(dpkg --print-architecture)" = amd64 ] || { echo "These packages are for x86_64 only." >&2; exit 1; }

ours=$(dpkg-deb -f libmutter-*.deb Version)
lib=$(dpkg-deb -f libmutter-*.deb Package)
$sudo apt-get update
newest=$(apt-cache madison "$lib" | awk '$3 !~ /[+]lma[0-9]*$/ && !v {v = $3} END {print v}')
[ -n "$newest" ] || { echo "This system has no $lib: the packages are for another version." >&2; exit 1; }
if dpkg --compare-versions "$newest" gt "$ours"; then
  echo "The system has a newer Mutter, $newest. These packages are $ours: wait for the next release." >&2
  exit 1
fi

all=$(dpkg-query -W -f '${Package} ${db:Status-Status}\n')
extra=$(awk '$2 == "installed" && $1 ~ /^(libmutter-.*-dev|libmutter-test-.*|mutter-.*-tests)$/ {print $1}' <<< "$all")
if [ -n "$extra" ]; then
  echo "Remove these development packages first, they need the ordinary Mutter: ${extra//$'\n'/ }" >&2
  exit 1
fi

$sudo install -m 755 remove.sh /usr/local/bin/mutter-lma-remove
$sudo apt-get install "$@" ./*.deb
echo "Done. Log out and in again. To go back: mutter-lma-remove"
