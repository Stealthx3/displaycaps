#!/usr/bin/env bash
# SPDX-License-Identifier: LGPL-2.1-or-later
# Adapted from AudioCaps v1.0.0 (commit 24ef6cd) scripts/package-release.sh: DisplayCaps names,
# packs and fixture; the shipped files are checked by the examples gate's workstation output.
# Packages a release tarball from the portable build (scripts/build-portable.sh), then checks it
# from a clean directory: the C example builds against the shipped header and library and prints
# the same output as the in-tree build on a fixture; the CLI reports the right version.
# Output: target/dist/displaycaps-<version>-linux-x86_64.tar.gz and its .sha256.
# Run in the build VM: scripts/lab.sh run 'bash scripts/build-portable.sh && bash scripts/package-release.sh'
set -euo pipefail
cd "$(dirname "$0")/.."
version="$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)"
name="displaycaps-$version-linux-x86_64"
P=target/portable
# Every file in the archive gets the time of the commit, so that equal files give an equal archive (this and
# the two other lines about it from AudioCaps, audiocaps#79).
epoch="${SOURCE_DATE_EPOCH:-$(git log -1 --format=%ct 2>/dev/null || true)}"
[ -n "$epoch" ] || { echo "no git history here: set SOURCE_DATE_EPOCH to the commit's time (git log -1 --format=%ct)" >&2; exit 1; }
D="target/dist/$name"
[ -x "$P/displaycaps" ] && [ -f "$P/libdisplaycaps.so.1" ] || { echo "run scripts/build-portable.sh first" >&2; exit 1; }
rm -rf target/dist; mkdir -p "$D"/{bin,lib,include,share/displaycaps,share/doc/displaycaps}

install -m755 "$P/displaycaps" "$D/bin/"
install -m755 "$P/libdisplaycaps.so.1" "$D/lib/"
ln -s libdisplaycaps.so.1 "$D/lib/libdisplaycaps.so"
install -m644 include/displaycaps.h "$D/include/"
cp -r schema "$D/share/displaycaps/"
# The bundled rule and quirk packs are compiled in; the files are shipped as references for
# writing override packs (/etc/displaycaps/rules, /etc/displaycaps/quirks, or the app's directories).
mkdir -p "$D/share/displaycaps/packs"
cp crates/displaycaps-rules/packs/rules-core.json crates/displaycaps-rules/packs/quirks-core.json "$D/share/displaycaps/packs/"
cp LICENSE NOTICE README.md docs/CHANGELOG.md docs/consumers.md docs/rules.md "$D/share/doc/displaycaps/"
cp -r examples packaging "$D/share/doc/displaycaps/"
cp docs/architecture.md "$D/share/doc/displaycaps/"
strip --strip-unneeded "$D/bin/displaycaps" "$D/lib/libdisplaycaps.so.1"

tar -C target/dist --format=gnu --mtime="@$epoch" --owner=0 --group=0 --numeric-owner --sort=name --mode="u+rwX,go+rX,go-w" \
  -cf - "$name" | gzip -n > "target/dist/$name.tar.gz"
(cd target/dist && sha256sum "$name.tar.gz" > "$name.tar.gz.sha256")

# Check the tarball from scratch.
T="$(mktemp -d)"; trap 'rm -rf "$T"' EXIT
tar -C "$T" -xzf "target/dist/$name.tar.gz"
R="$T/$name"
fail=0
v="$("$R/bin/displaycaps" --version)"
[[ "$v" == "displaycaps $version "* ]] && echo "cli version: $v" || { echo "cli version FAIL: $v"; fail=1; }
soname="$(readelf -d "$R/lib/libdisplaycaps.so.1" | sed -n 's/.*SONAME.*\[\(.*\)\]/\1/p')"
[ "$soname" = libdisplaycaps.so.1 ] && echo "soname: ok" || { echo "soname FAIL: $soname"; fail=1; }
cc -std=c11 -Wall -Werror -I"$R/include" examples/c/probe.c -L"$R/lib" -ldisplaycaps -o "$T/probe"
LD_LIBRARY_PATH="$R/lib" "$T/probe" tests/fixtures/workstation > "$T/shipped.txt"
if [ -f target/examples-gate/workstation.c.txt ]; then
  cmp -s "$T/shipped.txt" target/examples-gate/workstation.c.txt \
    && echo "C example vs in-tree build: identical" || { echo "C example FAIL: output differs"; fail=1; }
fi
lic="$(find "$R" -type f | wc -l)"
# When two archives differ, these show whether the builds do.
(cd "$R" && sha256sum bin/displaycaps lib/libdisplaycaps.so.1)
echo "files: $lic; size: $(du -h "target/dist/$name.tar.gz" | cut -f1); $(cat "target/dist/$name.tar.gz.sha256")"
[ "$fail" = 0 ] && echo "package: PASS" || { echo "package: FAIL"; exit 1; }
