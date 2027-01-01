#!/usr/bin/env bash
# SPDX-License-Identifier: LGPL-2.1-or-later
# Adapted from AudioCaps v1.0.0 (commit 24ef6cd) scripts/gate-sandbox.sh: display permissions and
# sessions instead of the audio stack.
# Phase 9 sandbox release gate. Uses the portable build from scripts/build-portable.sh, copied to
# ~/portable in the guest.
#
#   setup          install flatpak and the freedesktop 24.08 runtime, or snapd and core24 (SNAP=1)
#   flatpak LABEL  inside a desktop session (desktop guest, after scripts/desktop-session.sh): build
#                  the test app (no flatpak-builder) and probe under several permission sets
#   snap LABEL     inside a session (Ubuntu guest): pack a strict snap and probe with the
#                  auto-connected plugs, then with every plug
#   summary        print the results
#   check          the pass/fail criteria over the recorded runs; exits 1 on any failure
#
# Checks the plan's open sandbox items (is /sys/class/drm visible in a Flatpak; can a sandboxed app
# open the KMS card node; do compositors expose their output protocols to sandboxed clients;
# Mutter's DisplayConfig with --talk-name; what hardware-observe adds in a snap) and throughout:
# the library never fails in a sandbox, a hidden layer is `unknown` with a reason, and a missing
# permission comes with its fix.
set -euo pipefail
cd "$(dirname "$0")/.."
SRC="$PWD"
P="$HOME/portable"
W="$HOME/sandbox-gate"
APP=io.github.stealthx3.DisplayCapsProbe
SNAPNAME=displaycaps-probe
mkdir -p "$W"

# Raw evidence: what the library reads, as seen from inside the sandbox.
RAW='for f in /sys/class/drm /sys/class/drm/card0-Virtual-1/edid /sys/class/drm/card0-Virtual-1/status /sys/module/virtio_gpu/parameters /dev/dri /dev/dri/card0 /dev/dri/renderD128 /dev/i2c-0 /dev/cec0 /.flatpak-info; do
  if [ -c "$f" ]; then [ -r "$f" ] && [ -w "$f" ] && echo "raw $f rw" || echo "raw $f DENIED"
  elif [ -d "$f" ]; then ls "$f" >/dev/null 2>&1 && echo "raw $f dir-readable" || echo "raw $f dir-DENIED"
  elif [ -e "$f" ]; then head -c 8 "$f" >/dev/null 2>&1 && echo "raw $f readable" || echo "raw $f DENIED"
  else echo "raw $f absent"; fi
done
echo "raw WAYLAND_DISPLAY=${WAYLAND_DISPLAY:-unset} DISPLAY=${DISPLAY:-unset}"'

summarize() { # $1 = label, $2 = snapshot json
  python3 - "$1" "$2" <<'PY'
import json, sys
label, path = sys.argv[1], sys.argv[2]
try:
    s = json.load(open(path))
except Exception as e:
    print(json.dumps({"label": label, "snapshot": f"none ({e})"})); sys.exit(0)
def av(a):
    return a["state"] if a["state"] != "unknown" else f"unknown:{a.get('reason')}"
layers = {l["layer"]: av(l["availability"]) for l in s.get("layers", [])}
eps = s.get("endpoints", [])
env = s.get("environment") or {}
sb = env.get("sandbox", {})
sbv = sb.get("value", {}) if sb.get("state") == "known" else {}
sess = env.get("session", {})
sessv = sess.get("value", {}) if sess.get("state") == "known" else {}
codes = sorted({f["code"] for f in s.get("findings", [])})
def has(e, layer):
    return any(l["layer"] == layer and l["availability"]["state"] != "unknown" for l in e.get("layers", []))
out = {
    "label": label, "sandbox": sbv.get("kind", "none"),
    "missing": [g.get("permission") for g in sbv.get("missing", [])],
    "session": sessv.get("kind"), "compositor": (sessv.get("compositor") or {}).get("kind"),
    "layers": layers, "endpoints": len(eps),
    "with_sink": sum(1 for e in eps if e.get("sink")),
    "with_kms": sum(1 for e in eps if has(e, "kms")),
    "with_compositor": sum(1 for e in eps if has(e, "compositor")),
    "paths": sorted({x["presentation_path"] for e in eps for x in e.get("effective", [])
                     if x.get("availability", {}).get("state") != "unknown"}),
    "findings": codes,
}
print(json.dumps(out))
PY
}

record() { # $1 label, then the command producing a snapshot on stdout
  local label="$1"; shift
  local t0; t0="$(date +%s%N)"
  if "$@" > "$W/$label.json" 2> "$W/$label.err"; then st=ok; else st="exit:$?"; fi
  local ms=$(( ($(date +%s%N) - t0) / 1000000 ))
  echo "{\"label\":\"$label\",\"status\":\"$st\",\"ms\":$ms}" > "$W/$label.status"
  summarize "$label" "$W/$label.json" > "$W/$label.summary"
  echo "$label: $st in ${ms} ms"
}

cmd_setup() {
  sudo apt-get update -qq
  if [ "${SNAP:-0}" = 1 ]; then
    sudo DEBIAN_FRONTEND=noninteractive apt-get install -y -qq snapd python3 xvfb xauth >/dev/null
    sudo systemctl enable --now snapd.socket snapd.apparmor >/dev/null 2>&1 || true
    sudo snap wait system seed.loaded
    snap list core24 >/dev/null 2>&1 || sudo snap install core24 >/dev/null
    echo "confinement: $(snap debug confinement)"
  else
    sudo DEBIAN_FRONTEND=noninteractive apt-get install -y -qq flatpak python3 >/dev/null
    flatpak --user remote-add --if-not-exists flathub https://dl.flathub.org/repo/flathub.flatpakrepo
    flatpak --user install -y --noninteractive flathub org.freedesktop.Platform//24.08 >/dev/null
  fi
  echo "setup: done"
}

cmd_flatpak() {
  local tag="${1:?label, e.g. sway}" B="$W/fp-build" R="$W/fp-repo"
  : "${WAYLAND_DISPLAY:?run inside a session (scripts/desktop-session.sh)}"
  rm -rf "$B" "$R"
  flatpak build-init "$B" "$APP" org.freedesktop.Platform org.freedesktop.Platform 24.08
  install -Dm755 "$P/displaycaps" "$B/files/bin/displaycaps"
  install -Dm755 "$P/libdisplaycaps.so.1" "$B/files/lib/libdisplaycaps.so.1"
  install -Dm644 "$SRC/examples/python/probe.py" "$B/files/share/displaycaps/probe.py"
  # Minimum permission set (packaging/flatpak/finish-args.yml): Wayland and the GPU.
  flatpak build-finish "$B" --command=displaycaps --socket=wayland --device=dri >/dev/null
  flatpak build-export "$R" "$B" >/dev/null
  flatpak --user remote-add --if-not-exists --no-gpg-verify displaycaps-local "$R"
  flatpak --user install -y --noninteractive --reinstall displaycaps-local "$APP" >/dev/null

  record "$tag-host" "$P/displaycaps" probe --unbounded
  local base=(flatpak run --command=displaycaps)
  record "$tag-fp-none" "${base[@]}" --nosocket=wayland --nodevice=dri "$APP" probe --unbounded
  flatpak run --command=sh --nosocket=wayland --nodevice=dri "$APP" -c "$RAW" > "$W/$tag-fp-none.raw" 2>&1
  record "$tag-fp-min" "${base[@]}" "$APP" probe --unbounded
  flatpak run --command=sh "$APP" -c "$RAW" > "$W/$tag-fp-min.raw" 2>&1
  local full=(--socket=fallback-x11 --talk-name=org.gnome.Mutter.DisplayConfig)
  record "$tag-fp-full" "${base[@]}" "${full[@]}" "$APP" probe --unbounded
  record "$tag-fp-full-optins" "${base[@]}" "${full[@]}" "$APP" probe --unbounded --decode --ddc --cec
  record "$tag-fp-all-optins" "${base[@]}" "${full[@]}" --device=all "$APP" probe --unbounded --decode --ddc --cec
  flatpak run --command=sh "${full[@]}" --device=all "$APP" -c "$RAW" > "$W/$tag-fp-all.raw" 2>&1
  # The shared library from Python inside the sandbox (live system).
  flatpak run --command=python3 --env=DISPLAYCAPS_LIB=/app/lib/libdisplaycaps.so.1 "$APP" \
    /app/share/displaycaps/probe.py > "$W/$tag-fp-python.txt" 2> "$W/$tag-fp-python.err" \
    && echo "$tag-fp-python: ok ($(wc -l < "$W/$tag-fp-python.txt") lines)" || echo "$tag-fp-python: FAILED"
}

denials() { # AppArmor denials for the test snap since $1
  sudo journalctl -k --since "$1" 2>/dev/null \
    | grep -o 'apparmor="DENIED".*profile="snap\.displaycaps[^"]*".*name="[^"]*"' \
    | sed 's/ pid=[0-9]*//; s/ comm="[^"]*"//; s/ requested_mask="[^"]*"//; s/ denied_mask="[^"]*"//; s/ fsuid=[0-9]*//; s/ ouid=[0-9]*//' \
    | sort | uniq -c | head -60 || true
}

cmd_snap() {
  local tag="${1:?label}" D="$W/snap-root"
  rm -rf "$D" "$W"/*.snap
  record "$tag-host" "$P/displaycaps" probe --unbounded
  mkdir -p "$D/meta" "$D/bin" "$D/lib"
  install -m755 "$P/displaycaps" "$D/bin/displaycaps"
  install -m755 "$P/libdisplaycaps.so.1" "$D/lib/"
  # Stage only what core24 lacks.
  local core=/snap/core24/current
  for l in "$P"/ubuntu-libs/*; do
    n="$(basename "$l")"
    if [ ! -e "$core/usr/lib/x86_64-linux-gnu/$n" ] && [ ! -e "$core/lib/x86_64-linux-gnu/$n" ]; then
      cp -L "$l" "$D/lib/"
    fi
  done
  python3 - "$SRC/packaging/snap/snapcraft.yaml" "$D/meta/snap.yaml" <<'PY'
import sys, re
src = open(sys.argv[1]).read()
# snap.yaml = snapcraft.yaml without parts (the gate stages the files itself).
body = src.split("\nparts:")[0]
body = re.sub(r"(?m)^\s*#.*\n", "", body)
open(sys.argv[2], "w").write(body + "architectures: [amd64]\n")
PY
  (cd "$W" && snap pack "$D" . >/dev/null)
  sudo snap remove --purge "$SNAPNAME" >/dev/null 2>&1 || true
  sudo snap install --dangerous "$W"/${SNAPNAME}_*.snap >/dev/null
  snap connections "$SNAPNAME" > "$W/$tag-snap-auto.connections"
  local t0; t0="$(date '+%Y-%m-%d %H:%M:%S')"
  record "$tag-snap-auto" "$SNAPNAME" probe --unbounded
  snap run --shell "$SNAPNAME" -c "$RAW" > "$W/$tag-snap-auto.raw" 2>&1 || true
  sleep 1; denials "$t0" > "$W/$tag-snap-auto-denials.txt"
  t0="$(date '+%Y-%m-%d %H:%M:%S')"
  for plug in hardware-observe kernel-module-observe; do
    sudo snap connect "$SNAPNAME:$plug" 2>>"$W/$tag-snap-connect.err" || echo "connect $plug failed" >> "$W/$tag-snap-connect.err"
  done
  snap connections "$SNAPNAME" > "$W/$tag-snap-full.connections"
  record "$tag-snap-full" "$SNAPNAME" probe --unbounded
  record "$tag-snap-full-optins" "$SNAPNAME" probe --unbounded --decode --ddc --cec
  snap run --shell "$SNAPNAME" -c "$RAW" > "$W/$tag-snap-full.raw" 2>&1 || true
  sleep 1; denials "$t0" > "$W/$tag-snap-full-denials.txt"
}

cmd_summary() {
  for f in "$W"/*.status; do
    l="$(basename "$f" .status)"
    python3 -c 'import json,sys; s=json.load(open(sys.argv[1])); t=open(sys.argv[2]).read(); m=json.loads(t) if t.startswith("{") else {}; print(json.dumps({**s, **m}))' \
      "$f" "$W/$l.summary"
  done
  for r in "$W"/*.raw; do echo "== $(basename "$r")"; cat "$r"; done
  for d in "$W"/*denials.txt; do echo "== $(basename "$d")"; cat "$d"; done
  for p in "$W"/*fp-python.txt; do echo "== $(basename "$p")"; head -6 "$p"; tail -2 "${p%.txt}.err" 2>/dev/null || true; done
  for e in "$W"/*.err; do [ -s "$e" ] && { echo "== $(basename "$e")"; tail -3 "$e"; }; done; true
}

cmd_check() {
  python3 - "$W" <<'PY'
import glob, json, os, sys
w = sys.argv[1]
fails = []
def load(l):
    st = json.load(open(f"{w}/{l}.status"))
    t = open(f"{w}/{l}.summary").read()
    return st, (json.loads(t) if t.startswith("{") else {})
labels = sorted(os.path.basename(f)[:-7] for f in glob.glob(f"{w}/*.status"))
if not labels:
    fails.append("no runs recorded")
for l in labels:
    st, m = load(l)
    desk = l.split("-")[0]
    lay = m.get("layers", {})
    miss = set(m.get("missing") or [])
    # Every probe succeeds, in or out of a sandbox.
    if st["status"] != "ok" or not m.get("layers"):
        fails.append(f"{l}: {st['status']}"); continue
    if l.endswith("-fp-none"):
        if lay.get("kms") != "unknown:not_granted" or "SANDBOX_PERMISSION_MISSING" not in m["findings"]:
            fails.append(f"{l}: KMS not hidden with a permission finding")
        if not {"--device=dri", "--socket=wayland"} <= miss:
            fails.append(f"{l}: missing {sorted(miss)}")
    if l.endswith("-fp-min") or l.endswith("-snap-auto"):
        host = load(f"{desk}-host")[1].get("layers", {})
        allowed = {"--talk-name=org.gnome.Mutter.DisplayConfig"} if desk == "gnome" and l.endswith("-fp-min") else set()
        if miss - allowed:
            fails.append(f"{l}: missing {sorted(miss)}")
        if not l.endswith("-snap-auto") or host.get("kms") == "read":
            for layer in ("sink_chain", "kms", "link"):
                if lay.get(layer) != host.get(layer) and lay.get(layer) != "read":
                    fails.append(f"{l}: {layer} {lay.get(layer)} vs host {host.get(layer)}")
        want_comp = {"partial"} if allowed else {host.get("compositor"), "read"}
        if lay.get("compositor") not in want_comp:
            fails.append(f"{l}: compositor {lay.get('compositor')}")
    if l.endswith("-fp-full") and lay.get("compositor") != "read":
        fails.append(f"{l}: compositor {lay.get('compositor')}")
for p in glob.glob(f"{w}/*fp-python.txt"):
    if not open(p).read().startswith("abi "):
        fails.append(f"{os.path.basename(p)}: no output")
for f in fails:
    print("FAIL", f)
print(f"sandbox gate: {'PASS' if not fails else 'FAIL'} ({len(labels)} runs)")
sys.exit(1 if fails else 0)
PY
}

cmd="${1:?setup|flatpak|snap|summary|check}"; shift || true
"cmd_$cmd" "$@"
