#!/usr/bin/env bash
# SPDX-License-Identifier: LGPL-2.1-or-later
# Adapted from AudioCaps v1.0.0 (commit 24ef6cd) scripts/lab-sync-back.sh; renamed for DisplayCaps,
# and the cbindgen header added.
# lab-sync-back.sh — copy files generated in the build guest (lockfile, schema, golden snapshots,
# fixtures, the cbindgen header, and `crates` after `cargo fmt` in the guest) back into the working
# tree. Only these
# paths are allowed. Push first (lab.sh run does), and don't edit on the host in between.
# Usage: scripts/lab-sync-back.sh Cargo.lock schema tests/fixtures
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
# Machine values first (VM-LAB-STANDARD v1.4 §5), then the project's, then lab.sh's SSH key default.
MACHF="${LAB_MACHINE_ENV:-${XDG_CONFIG_HOME:-$HOME/.config}/vm-lab/machine.env}"
[ -f "$MACHF" ] && source "$MACHF"
source "$ROOT/lab.env"
: "${LAB_SSH_KEY:=$HOME/.ssh/id_ed25519.pub}"
for p in "$@"; do
  case "$p" in
    Cargo.lock|schema|schema/*|tests/fixtures|tests/fixtures/*|crates|include/displaycaps.h) ;;
    *) echo "sync-back: refusing $p (not a generated path)" >&2; exit 2 ;;
  esac
  ip="$("$ROOT/scripts/lab.sh" ip main)"
  if [ "$p" = Cargo.lock ] || [[ "$p" == *.* && ! -d "$ROOT/$p" ]]; then
    rsync -a -e "ssh -i ${LAB_SSH_KEY%.pub} -o StrictHostKeyChecking=no -o UserKnownHostsFile=/dev/null -o LogLevel=ERROR" \
      "$LAB_USER@$ip:$LAB_DEST/$p" "$ROOT/$p"
  else
    mkdir -p "$ROOT/$p"
    rsync -a -e "ssh -i ${LAB_SSH_KEY%.pub} -o StrictHostKeyChecking=no -o UserKnownHostsFile=/dev/null -o LogLevel=ERROR" \
      "$LAB_USER@$ip:$LAB_DEST/$p/" "$ROOT/$p/"
  fi
  echo "sync-back: $p"
done
