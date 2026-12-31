#!/usr/bin/env bash
# SPDX-License-Identifier: LGPL-2.1-or-later
# make-bundle.sh — makes the zip a person gets to test DisplayCaps on real Windows hardware: this folder, the
# program out of CI's Windows package, and a note that says which build it is. Builds nothing.
# Usage: bash scripts/hardware-test/make-bundle.sh <displaycaps-…-windows-x86_64.zip> <commit> <CI run id> [out dir]
# The package's .sha256 file must lie next to it. Prints the bundle's path, size and SHA-256.
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
zip="$(realpath "${1:?the Windows package}")"; commit="${2:?commit}"; run="${3:?CI run id}"; out="$(realpath "${4:-.}")"
[[ "$commit" =~ ^[0-9a-f]{40}$ && "$run" =~ ^[0-9]+$ ]] || { echo "want a full commit and a run id" >&2; exit 2; }
(cd "$(dirname "$zip")" && sha256sum -c --quiet "$(basename "$zip").sha256")
pkg="$(basename "$zip" .zip)"
version="$(sed -E 's/^displaycaps-(.*)-windows-x86_64$/\1/' <<<"$pkg")"
name="DisplayCaps $version Windows test"
file="$out/DisplayCaps-$version-windows-test-${commit:0:7}.zip"
t="$(mktemp -d)"; trap 'rm -rf "$t"' EXIT
mkdir -p "$t/$name/files" "$t/$name/docs"
crlf() { sed 's/\r$//; s/$/\r/'; }
unzip -p "$zip" "$pkg/bin/displaycaps.exe" > "$t/$name/files/displaycaps.exe"
exe="$(sha256sum "$t/$name/files/displaycaps.exe" | cut -d' ' -f1)"
printf '%s  displaycaps.exe\r\n' "$exe" > "$t/$name/files/displaycaps.exe.sha256"
crlf < "$here/files/test.ps1" > "$t/$name/files/test.ps1"
crlf < "$here/run-test.cmd" > "$t/$name/Run test.cmd"
for f in LICENSE NOTICE; do unzip -p "$zip" "$pkg/share/doc/displaycaps/$f" | crlf > "$t/$name/docs/$f.txt"; done
{ cat "$here/start-here.txt"; cat <<NOTE

About this build
----------------
- Version $version, from commit ${commit:0:12}. Not released yet: if the test goes well, this is the
  program that will be.
- GitHub's own build service made it from that commit:
  https://github.com/Stealthx3/displaycaps/actions/runs/$run
  The Windows package of that run has the SHA-256
  $(sha256sum "$zip" | cut -d' ' -f1)
  and files\\displaycaps.exe has
  $exe
- Source: https://github.com/Stealthx3/displaycaps
- License: LGPL-2.1-or-later (docs\\LICENSE.txt and docs\\NOTICE.txt)
NOTE
} | crlf > "$t/$name/START HERE.txt"
rm -f "$file"
(cd "$t" && zip -q -X -r "$file" "$name")
(cd "$out" && sha256sum "$(basename "$file")" | tee "$(basename "$file").sha256")
echo "$(stat -c %s "$file") bytes, $(unzip -Z1 "$file" | grep -vc '/$') files: $file"
