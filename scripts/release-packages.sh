#!/usr/bin/env bash
# SPDX-License-Identifier: LGPL-2.1-or-later
# release-packages.sh — fetches the two packages a release publishes: the ones the hardware test ran on, not a
# newer build of the same files (MSVC builds are never the same byte for byte). Builds and publishes nothing.
# Usage: bash scripts/release-packages.sh <tag> <commit> <empty out dir>
#   <commit> is the tagged commit: the merge of the release pull request. Needs gh and a full clone.
#   PR_HEAD=<commit> stands in for the pull request's head, to try this before the merge.
# docs/release-notes/<tag>.build names the tested build in two lines, `commit <full sha>` and `run <CI run id>`;
# docs/release-notes/<tag>.md names both packages' SHA-256. Both files are read from <commit>.
# Stops unless:
#   - that run is a passed ci.yml run of that commit, for a pull request of this repository;
#   - that commit is in the release pull request, and already held the main it was merged into, so CI built
#     its own files (it builds a pull request merged into main);
#   - the tagged commit differs from it only in pages that are in neither package.
set -euo pipefail
tag="${1:?tag}"; sha="$(git rev-parse --verify "${2:?commit}^{commit}")"; out="${3:?out dir}"
repo="${GH_REPO:-Stealthx3/displaycaps}"
stop() { echo "release-packages: $*" >&2; exit 1; }
show() { git show "$sha:$1" 2>/dev/null || stop "$sha has no $1"; }

version="$(show Cargo.toml | sed -n 's/^version = "\(.*\)"/\1/p' | head -1)"
[ "$tag" = "v$version" ] || stop "tag $tag, version $version"
notes="$(show "docs/release-notes/$tag.md")"
build="$(show "docs/release-notes/$tag.build")"
tested="$(sed -n 's/^commit \([0-9a-f]\{40\}\)$/\1/p' <<<"$build")"
run="$(sed -n 's/^run \([0-9]\{1,\}\)$/\1/p' <<<"$build")"
[ -n "$tested" ] && [ -n "$run" ] || stop "docs/release-notes/$tag.build must name one commit and one run"

want="$tested pull_request completed success .github/workflows/ci.yml $repo"
got="$(gh api "repos/$repo/actions/runs/$run" \
  --jq '[.head_sha, .event, .status, .conclusion, .path, .head_repository.full_name] | join(" ")')"
[ "$got" = "$want" ] || stop "run $run is '$got', not '$want'"

head="${PR_HEAD:-$(gh api "repos/$repo/commits/$sha/pulls" --jq "[.[] | select(.merge_commit_sha == \"$sha\")][0].head.sha // empty")}"
[ -n "$head" ] || stop "$sha isn't the merge of a pull request"
git cat-file -e "$head^{commit}" 2>/dev/null || git fetch -q origin "$head"
git merge-base --is-ancestor "$tested" "$head" || stop "the tested commit $tested isn't in the pull request ($head)"
git merge-base --is-ancestor "$sha^1" "$tested" || stop "main moved on after $tested was built"
git diff --stat --exit-code "$tested" "$sha" -- ':/' ':(top,exclude)docs/release-notes' ':(top,exclude)docs/RELEASE.md' \
  ':(top,exclude)docs/DECISIONS.md' ':(top,exclude)docs/PLAN.md' ':(top,exclude)docs/WINDOWS-GATE.md' \
  ':(top,exclude)docs/progress' ':(top,exclude)docs/postmortem' \
  || stop "these files differ from what was built and tested"

mkdir -p "$out"; [ -z "$(ls -A "$out")" ] || stop "$out isn't empty"
gh run download "$run" --repo "$repo" --name displaycaps-windows-x86_64 --dir "$out"
gh run download "$run" --repo "$repo" --name displaycaps-linux-x86_64 --dir "$out"
cd "$out"
win="displaycaps-$version-windows-x86_64.zip"; lin="displaycaps-$version-linux-x86_64.tar.gz"
[ "$(ls | LC_ALL=C sort | tr '\n' ' ')" = "$lin $lin.sha256 $win $win.sha256 " ] || { ls; stop "unexpected files"; }
sha256sum -c "$win.sha256" "$lin.sha256"
for f in "$win" "$lin"; do
  grep -qF "$(sha256sum "$f" | cut -d' ' -f1)" <<<"$notes" || stop "the notes don't name $f's SHA-256"
done
unzip -tq "$win"
grep -qx "displaycaps-$version-windows-x86_64/bin/displaycaps.exe" <<<"$(unzip -Z1 "$win")" || stop "no displaycaps.exe in $win"
grep -qx "displaycaps-$version-linux-x86_64/bin/displaycaps" <<<"$(tar -tzf "$lin")" || stop "no displaycaps in $lin"
echo "release-packages: ok, $tag from CI run $run of $tested"
