#!/usr/bin/env bash
# SPDX-License-Identifier: LGPL-2.1-or-later
# Adapted from AudioCaps v1.0.0 (commit 24ef6cd) scripts/fuzz.sh: DisplayCaps targets and seeds.
# fuzz.sh — seed, run and summarise the cargo-fuzz targets. Runs inside the build guest:
#   scripts/lab.sh run 'bash scripts/fuzz.sh build'
#   scripts/lab.sh run 'bash scripts/fuzz.sh seed'
#   scripts/lab.sh run 'bash scripts/fuzz.sh start 86400'   # detached; all targets in parallel
#   scripts/lab.sh run 'bash scripts/fuzz.sh summary'
#   FUZZ_TARGETS='ddc cec' before start or summary runs only those targets.
# Corpora, logs and crash artifacts stay under fuzz/ (git-ignored).
set -uo pipefail
[ -f "$HOME/.cargo/env" ] && . "$HOME/.cargo/env"
cd "$(dirname "$0")/.."
TARGETS=(edid cta_video displayid timing os_release rule_pack drm_info uevent hdr_metadata link compositor decode analyze ddc ddc_parse cec xauthority)
# FUZZ_TARGETS="ddc cec" limits start and summary to those targets.
[ -n "${FUZZ_TARGETS:-}" ] && read -ra TARGETS <<<"$FUZZ_TARGETS"
F=fuzz

seed_files() { # target dir pattern...
  local t="$1"; shift
  mkdir -p "$F/corpus/$t"
  find tests/fixtures -type f \( "$@" \) -size +0 -print0 |
    while IFS= read -r -d '' p; do cp "$p" "$F/corpus/$t/seed-$(sha256sum "$p" | cut -c1-16)"; done
}

case "${1:-}" in
  build)
    (cd "$F" && cargo fuzz build -O 2>&1 | tail -n 20) && echo "fuzz build: ok"
    ;;
  seed)
    # EDIDs: the committed corpus and parity vectors, plus the oracles' test data when present (lab).
    edids=$(ls tests/fixtures/edid-corpus/*.bin tests/fixtures/parity/edid/*.bin target/oracles/raw/*.bin 2>/dev/null)
    for t in edid timing; do
      mkdir -p "$F/corpus/$t"
      for p in $edids; do
        if [ "$t" = timing ]; then { printf '\x00\x0f\x70\x08\x00\x0f\x00\x00\x00'; head -c 128 "$p"; } > "$F/corpus/$t/seed-$(sha256sum "$p" | cut -c1-16)"
        else cp "$p" "$F/corpus/$t/seed-$(sha256sum "$p" | cut -c1-16)"; fi
      done
    done
    tmp="$(mktemp)"
    for t in cta_video displayid; do
      mkdir -p "$F/corpus/$t"
      tag=$([ "$t" = cta_video ] && echo 02 || echo 70)
      for p in $edids; do
        n=$(( $(stat -c %s "$p") / 128 ))
        for i in $(seq 1 $((n - 1))); do
          dd if="$p" of="$tmp" bs=128 skip="$i" count=1 status=none
          [ "$(head -c1 "$tmp" | od -An -tx1 | tr -d ' ')" = "$tag" ] && cp "$tmp" "$F/corpus/$t/seed-$(sha256sum "$tmp" | cut -c1-16)"
        done
      done
    done
    rm -f "$tmp"
    mkdir -p "$F/corpus/os_release"
    find tests/fixtures -name os-release -size +0 | while read -r p; do cp "$p" "$F/corpus/os_release/seed-$(sha256sum "$p" | cut -c1-16)"; done
    mkdir -p "$F/corpus/rule_pack"; for p in crates/displaycaps-rules/packs/*.json; do cp "$p" "$F/corpus/rule_pack/seed-$(basename "$p")"; done
    seed_files drm_info -name drm_info.json
    seed_files compositor -name displaycaps-compositor.json
    seed_files decode -name displaycaps-decode.json
    for p in tests/fixtures/decode/*.json; do mkdir -p "$F/corpus/decode"; cp "$p" "$F/corpus/decode/seed-$(basename "$p")"; done
    seed_files ddc -name displaycaps-ddc.json
    seed_files cec -name displaycaps-cec.json
    for t in ddc cec; do for p in tests/fixtures/$t/*.json; do mkdir -p "$F/corpus/$t"; cp "$p" "$F/corpus/$t/seed-$(basename "$p")"; done; done
    # DDC/CI: a brightness reply (40 of 100), the null message, a capabilities fragment.
    mkdir -p "$F/corpus/ddc_parse"
    printf '\x10\x6e\x88\x02\x00\x10\x00\x00\x64\x00\x28\xe8' >"$F/corpus/ddc_parse/seed-vcp"
    printf '\x6e\x80\xbe' >"$F/corpus/ddc_parse/seed-null"
    printf '(prot(monitor)type(LCD)model(TEST27)cmds(01 02 03 0C E3 F3)vcp(02 10 12 14(01 05 0B) 60(0F 11 12) DF)mccs_ver(2.2))' >"$F/corpus/ddc_parse/seed-caps"
    # Analysis: the golden snapshots, alone and with an HDR10 film as the content.
    mkdir -p "$F/corpus/analyze"
    for p in tests/fixtures/*.snapshot.json; do
      cp "$p" "$F/corpus/analyze/seed-$(basename "$p")"
      { cat "$p"; printf '\0{"codec":"hevc","bit_depth":10,"width":3840,"height":2160,"frame_rate_millihz":23976,"hdr":"hdr10"}'; } > "$F/corpus/analyze/seed-film-$(basename "$p")"
    done
    # X11 authorization: an entry for host "host", display 0, with an invented cookie; the same as a wildcard.
    mkdir -p "$F/corpus/xauthority"
    printf '\x01\x00\x00\x04host\x00\x010\x00\x12MIT-MAGIC-COOKIE-1\x00\x100123456789abcdef' >"$F/corpus/xauthority/seed-local"
    printf '\xff\xff\x00\x00\x00\x00\x00\x12MIT-MAGIC-COOKIE-1\x00\x100123456789abcdef' >"$F/corpus/xauthority/seed-wild"
    mkdir -p "$F/corpus/uevent" "$F/corpus/hdr_metadata" "$F/corpus/link"
    # A 4K120 CTA timing on HDMI with FRL 4×12 at both ends, RGB/4:2:0 at 8-12 bits.
    printf '\x00\x0f\x70\x08\x60\x20\x12\x00\x30\x11\xca\x08\x05\x00\x00\x43\xc0\x27\x09\x00\x1c\x09\x03\x0a' >"$F/corpus/link/seed-4k120"
    printf 'change@/devices/pci0000:00/0000:00:01.0/drm/card0\0ACTION=change\0SUBSYSTEM=drm\0HOTPLUG=1\0CONNECTOR=37\0' >"$F/corpus/uevent/seed-hotplug"
    printf 'add@/devices/pci0000:00/0000:00:01.0/drm/card1\0ACTION=add\0SUBSYSTEM=drm\0DEVNAME=dri/card1\0' >"$F/corpus/uevent/seed-add"
    # A PQ static-metadata blob (type 0, EOTF 2, 1000/0.005 nits, MaxCLL 800, MaxFALL 400).
    printf '\x00\x00\x00\x00\x02\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\xe8\x03\x32\x00\x20\x03\x90\x01\x00\x00' >"$F/corpus/hdr_metadata/seed-pq"
    for t in "${TARGETS[@]}"; do echo "$t: $(ls "$F/corpus/$t" 2>/dev/null | wc -l) seeds"; done
    ;;
  start)
    secs="${2:?seconds}"
    mkdir -p "$F/logs"
    date -u +%FT%TZ > "$F/logs/started"
    echo "$secs" > "$F/logs/duration"
    for t in "${TARGETS[@]}"; do
      mkdir -p "$F/corpus/$t" "$F/artifacts/$t"
      # Redirect the whole subshell (not just cargo) so nothing holds the caller's stdout open,
      # and setsid so the run survives the SSH session that started it.
      (cd "$F" && exec setsid nohup cargo fuzz run -O "$t" "corpus/$t" -- \
        -max_total_time="$secs" -timeout=10 -rss_limit_mb=2048 -print_final_stats=1 \
        -artifact_prefix="artifacts/$t/") < /dev/null > "$F/logs/$t.log" 2>&1 &
    done
    echo "started ${#TARGETS[@]} targets for ${secs}s"
    ;;
  summary)
    [ -f "$F/logs/started" ] && echo "started $(cat "$F/logs/started"), duration $(cat "$F/logs/duration")s"
    fail=0
    for t in "${TARGETS[@]}"; do
      log="$F/logs/$t.log"
      running=$(pgrep -f "release/$t " >/dev/null && echo running || echo stopped)
      last=$(grep -E '^#[0-9]+' "$log" 2>/dev/null | tail -n 1 | awk '{print $1, $3, $4, $(NF-3), $(NF-2), $(NF-1), $NF}')
      execs=$(grep -E 'stat::number_of_executed_units' "$log" 2>/dev/null | awk '{print $2}')
      crashes=$(find "$F/artifacts/$t" -type f 2>/dev/null | wc -l)
      [ "$crashes" -gt 0 ] && fail=1
      grep -qE 'ERROR: libFuzzer|panicked at' "$log" 2>/dev/null && fail=1
      echo "$t: $running, crashes=$crashes, ${execs:+execs=$execs, }last: ${last:-none}"
    done
    [ $fail -eq 0 ] && echo "fuzz: CLEAN" || echo "fuzz: FAILURES (see fuzz/artifacts, fuzz/logs)"
    exit $fail
    ;;
  stop)
    pkill -f 'cargo-fuzz fuzz run'; pkill -f "release/($(IFS='|'; echo "${TARGETS[*]}")) " && echo stopped || echo "nothing running"
    ;;
  *)
    sed -n '3,7p' "$0"; exit 2 ;;
esac
