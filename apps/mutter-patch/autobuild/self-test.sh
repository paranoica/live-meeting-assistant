#!/usr/bin/env bash
set -u

pkg=${1:-}
[ -n "$pkg" ] && [ -f "$pkg" ] || { echo "self-test: package not found: $pkg" >&2; exit 2; }

installed=/usr/lib/libmutter-51.so.0.0.0
soname=libmutter-51.so.0

work=$(mktemp -d /tmp/lma-selftest.XXXXXX)
trap 'rm -rf "$work"' EXIT

fail() { echo "self-test FAIL: $*" >&2; exit 1; }

bsdtar -C "$work" -xf "$pkg" 2>/dev/null || fail "package does not unpack"
cand=$work/usr/lib/libmutter-51.so.0.0.0
[ -f "$cand" ] || fail "libmutter missing from package"

missdep=$(ldd "$cand" 2>/dev/null | grep 'not found' || true)
[ -z "$missdep" ] || fail "unresolved deps:\n$missdep"

got_soname=$(readelf -d "$cand" 2>/dev/null | awk -F'[][]' '/SONAME/{print $2}')
[ "$got_soname" = "$soname" ] || fail "soname changed: $got_soname != $soname"

if [ -f "$installed" ]; then
  nm -D --defined-only "$installed" 2>/dev/null | awk '{print $NF}' | sort -u >"$work/have.txt"
  nm -D --defined-only "$cand"      2>/dev/null | awk '{print $NF}' | sort -u >"$work/new.txt"
  lost=$(comm -23 "$work/have.txt" "$work/new.txt")
  [ -z "$lost" ] || fail "exported symbols dropped:\n$(printf '%s\n' "$lost" | head)"
fi

prov=$(bsdtar -xOf "$pkg" .PKGINFO 2>/dev/null | grep -c '^provides = \(mutter\|libmutter-51.so\)' || true)
[ "$prov" -ge 2 ] || fail "package no longer provides mutter / libmutter-51.so"

echo "self-test: light checks passed (ABI, deps, soname, provides)"
exit 0
