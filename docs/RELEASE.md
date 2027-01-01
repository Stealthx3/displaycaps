<!-- SPDX-License-Identifier: LGPL-2.1-or-later -->
<!-- Adapted from AudioCaps v1.0.0 (commit 24ef6cd) docs/RELEASE.md. -->
# Release 1.2.0 (Linux and Windows)

Status: **draft**, not merged, not tagged and not published. It waits for the maintainer's hardware test on Windows and
their yes to the release. Release notes: `docs/release-notes/v1.2.0.md`.

Previous releases:

- 1.1.2, three crash fixes for X11, published 2027-01-01 as
  [`v1.1.2`](https://github.com/Stealthx3/displaycaps/releases/tag/v1.1.2) (tag on `38de14c`; SHA-256 of the tarball
  `384b1f009bf5172cda9b2965c66da6dedbd43a199ef2e5a0b3fe04a138067f73`).
- 1.1.1, a privacy release for Linux captures, published 2027-01-01 as
  [`v1.1.1`](https://github.com/Stealthx3/displaycaps/releases/tag/v1.1.1) (tag on `b51667c`; SHA-256 of the tarball
  `3a1c489e8c7c559f9e3ba838b3f9b716383a2b4d56d7540dbb0bbc82c1e353ad`).
- 1.1.0, published 2026-12-30 as [`v1.1.0`](https://github.com/Stealthx3/displaycaps/releases/tag/v1.1.0) (tag on
  `b69e0c2`; SHA-256 of the tarball `0dc99f87fb4cefb2de2d55e37caa489558164d9dac10c93fc1e556a09ec0616d`).
- 1.0.0, published 2026-12-15 as [`v1.0.0`](https://github.com/Stealthx3/displaycaps/releases/tag/v1.0.0) (tag on
  `287b953`; SHA-256 of the tarball `0082993956e1ea70b7b09ebeb1786c8c50d79525a441777554aa120d34b56c67`).

## What ships

Two packages, each with a `.sha256` file: `displaycaps-1.2.0-linux-x86_64.tar.gz` (`scripts/build-portable.sh` and
`scripts/package-release.sh`) and `displaycaps-1.2.0-windows-x86_64.zip` (`scripts/package-windows.ps1`).

| Linux | Windows | Contents |
| --- | --- | --- |
| `lib/libdisplaycaps.so.1` | `bin/displaycaps.dll`, `lib/displaycaps.lib` | The library (C ABI 1, only `dc_*` exported) |
| `include/displaycaps.h` | the same | Generated C header |
| `bin/displaycaps` | `bin/displaycaps.exe` | The command-line tool |
| `share/displaycaps/schema/` | the same | Snapshot JSON schema v1 (1.2.0) |
| `share/displaycaps/packs/` | the same | The bundled rule and quirk packs (compiled in; shipped as references for override packs) |
| `share/doc/displaycaps/` | the same, with `WINDOWS.md` | License, notice, README, changelog, consumer guide, rules reference, examples; on Linux also architecture and the Flatpak and Snap templates |

The Linux files are built in an Ubuntu 24.04 container. They need glibc 2.39 or later and run on the freedesktop 24.08
Flatpak runtime and in core24 snaps. They link libxcb dynamically; libva and the Vulkan loader are opened at run time,
only for the decode opt-in. The Windows files are built with MSVC, with the Visual C++ runtime linked in, and aren't
code-signed.

## Release gate

| Check | Status |
| --- | --- |
| Phases 1–10 met their gates (`docs/PLAN.md`, 49/49), each approved by the maintainer | done |
| The locked crates match IceCaps' | done, 0 of 117 shared crates differ (IceCaps `b323f00`) |
| CI on the pull request: Linux and Windows lints and tests, licences and advisories, both packages, the hardware test kit run without questions, and both packages searched for personal data | passed: run 53195676117 on `2da22ad` |
| CI uses icesuite-devkit's first release with `pii archive` instead of a pinned commit | after 1.2.0: that release wasn't out before the build, so 1.2.0 keeps the pinned commit |
| **The maintainer's hardware test on Windows** (`scripts/hardware-test/`, with the package of that CI run), and what it finds is fixed | open |
| `scripts/gate.sh`: fmt, clippy `-D warnings`, tests, cargo-deny (also for fuzz), fuzz targets build, SPDX and provenance headers | passed, 2027-01-01; also 10 minutes of fuzzing the `.Xauthority` parser: 81.5 million inputs, no crash |
| `scripts/gate-examples.sh`: C, C++, Python and C# give identical output on five fixtures; header current; soname; exports; valgrind | passed, 2027-01-01; CI's package gives the same output |
| `scripts/gate-sandbox.sh check`: Flatpak on GNOME, Plasma and Sway; strict snap on Ubuntu 24.04. The results go here: `packaging/README.md` is in the Linux package, so it can't change after the build | passed, 2027-01-01, 18 Flatpak runs; the strict snap reads on Sway and on X11 |
| `scripts/gate-x11.sh`, 1.2.0 against 1.1.2: the same facts and, apart from the schema version, the same whole snapshot over X11, Xwayland and Wayland on the four desktops; the right, a wrong and no cookie; over SSH; a server reached locally and over TCP; Flatpak and strict snap | passed, 2027-01-01. Xwayland under Sway asks for no cookie, so the cookie cases prove nothing there |
| `scripts/x11-first-use.sh` and `scripts/x11-sigpipe.sh` with the packaged library | passed, 2027-01-01, 3 × 1,000 processes and 300 for SIGPIPE |
| `scripts/check-passive.sh`: a capture, a probe and a watch under strace in a GNOME, Plasma and Sway session change nothing on screen; the captures hold no serial | passed, 2027-01-01, on Plasma X11 too |
| The Windows 11 lab guest's desktop: `windows-facts`, `probe`, the watch and a capture searched for the guest's names | passed, 2027-01-01: one virtual display; 18 files of the test's result hold none of the guest's names or ids. The watch ran, but the guest has no change to show it |
| PII scan of the tree and the redaction check of the fixtures | passed, 2027-01-01; `scripts/scan-history.sh` names seven known cases: a driver version, a loopback address, a version string and four made-up EDIDs of the parity set |

The lab gates ran on 2027-01-01 on commit `2da22adde25711af9d883852ad8cac42e5f613ab`, with the two packages of CI run
53195676117. Those are the packages to release if the hardware test finds nothing.

A first candidate, commit `8166977`, passed these gates on 2026-12-31 (without `gate-x11.sh`, which is newer). It isn't the one
that ships: the X11 fixes of 1.1.2, zbus 6.12.0 and the limits for silent X11 displays came after it. They change nothing
that runs on Windows, so a hardware test of its bundle still says how the program behaves there, and the bundle that ships
then needs only the short run described in its "START HERE".

## Steps to cut the release

The files the maintainer tests are the files that ship, because two MSVC builds are never the same byte for byte.

1. 1.1.1 and 1.1.2 are out, and `main` has their fixes.
2. The pull request's branch holds the current `main`, and its CI run passes. That run's two packages are the candidate.
3. The lab gates in the table above run on that head, **before** the maintainer gets the bundle: a gate that fails later
   would cost them a second test. From here on nothing lands on `main` before this pull request.
4. `scripts/hardware-test/make-bundle.sh` puts the Windows program of that run into the maintainer's test bundle. Both
   packages, with their `.sha256` files, are kept next to the bundle.
5. A fix that comes out of the test, or any other change to a file in a package, means a new CI run, the gates again, a
   new bundle and a new test.
6. After the test: the release notes say what it covered and on which build (commit and CI run) instead of "never been
   tried", and name both packages' SHA-256. `docs/release-notes/v1.2.0.build` names the tested build in two lines,
   `commit <full sha>` and `run <CI run id>`. The gates' and the test's results go into the table above. These pages are
   in neither package. CI builds this last commit too, but those new packages are not the ones that ship.
7. The maintainer says yes to the release. The coordinating session merges the pull request, tags `v1.2.0` on that
   `main` commit and pushes the tag.
8. `.github/workflows/release.yml` runs `scripts/release-packages.sh`, which takes the two packages of the named run. It
   stops unless that run passed for the named commit, the tagged commit has the same files apart from the pages above,
   and the notes name both packages. Then the workflow publishes the release. The script can be tried before the merge,
   with `PR_HEAD` set.

**Never run:** the release workflow on GitHub. Its script was tried by hand on a CI run and made-up merge commits; the
workflow's own token and the publishing itself weren't. If it stops, read which check failed first. If the packages are
the tested ones and only the workflow is at fault, publish by hand from a clean clone at the tag:
`bash scripts/release-packages.sh v1.2.0 v1.2.0 target/release-files`, then `gh release create v1.2.0
target/release-files/* --verify-tag --title "DisplayCaps 1.2.0" --notes-file docs/release-notes/v1.2.0.md`.

**If the test takes longer than 90 days:** GitHub deletes the packages of a run after 90 days, and the workflow then stops.
Running CI again makes new files, which nobody has tested. The copies kept next to the bundle can still be published by
hand with `gh release create`, after `sha256sum -c` and a comparison with the SHA-256 in the notes. If those are gone too,
it takes a new run, a new bundle and a new test.

The changelog's date is the day the release was prepared; it is in the packages, so it stays.

## After 1.0

- ABI: additions only, under soname `.so.1`. `DC_ABI_VERSION` and the soname change only on a
  break.
- Schema: additive within v1 (`schema_version` minor bumps).
- Rule and quirk packs update with each release; system and app directories override them. They
  are never fetched from the network.
- A macOS backend on the same OS-neutral core may follow.
