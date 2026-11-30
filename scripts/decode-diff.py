#!/usr/bin/env python3
# SPDX-License-Identifier: LGPL-2.1-or-later
"""decode-diff.py — phase 6 gate: compares `displaycaps decode-facts` with the tools' own output.

  scripts/decode-diff.py [--old-vulkaninfo] FACTS.json VAINFO.txt VULKANINFO.txt [renderD128]

VAINFO.txt is `vainfo -a --display drm --device /dev/dri/<node>` (stdout and stderr), and
VULKANINFO.txt is plain `vulkaninfo`. Compared:
- VA-API (node given): initialisation succeeded or failed on both sides; per decode (VLD) profile
  the render-target formats and, where vainfo prints them, the largest picture size.
- Vulkan, per physical device (by name): type, PCI ids, API version, driver name and info, render
  node, whether a queue family decodes video, the decode extensions offered, and the codecs the
  decode queue family lists (`VkQueueFamilyVideoPropertiesKHR`): ours as raw bits, which must
  equal the codecs ours found profiles for, and as vulkaninfo names them (--old-vulkaninfo: a
  build before SDK 1.4.317, which can't name VP9). vulkaninfo before SDK 1.4.3xx prints no per-profile capabilities, so each Vulkan
  profile is also cross-checked against VA-API on the same device (notes, not failures).
Prints `ok`/`MISMATCH` lines; exits 1 on any mismatch.
"""
import json
import re
import sys

ALIASES = {"YUV420_10BPP": "YUV420_10"}  # vainfo prints both names for one bit
CODEC_OPS = {
    "VIDEO_CODEC_OPERATION_DECODE_H264_BIT_KHR": "h264",
    "VIDEO_CODEC_OPERATION_DECODE_H265_BIT_KHR": "h265",
    "VIDEO_CODEC_OPERATION_DECODE_AV1_BIT_KHR": "av1",
    "VIDEO_CODEC_OPERATION_DECODE_VP9_BIT_KHR": "vp9",
}
DECODE_EXTS = [
    "VK_KHR_video_queue", "VK_KHR_video_decode_queue", "VK_KHR_video_decode_h264",
    "VK_KHR_video_decode_h265", "VK_KHR_video_decode_av1", "VK_KHR_video_decode_vp9",
]
fails = 0
# --old-vulkaninfo: the vulkaninfo build predates SDK 1.4.317 and can't name the VP9 bit.
OLD_VULKANINFO = "--old-vulkaninfo" in sys.argv
if OLD_VULKANINFO:
    sys.argv.remove("--old-vulkaninfo")


def check(what, ours, theirs):
    global fails
    if ours == theirs:
        print(f"ok        {what}: {ours}")
    else:
        fails += 1
        print(f"MISMATCH  {what}: ours {ours!r}, tool {theirs!r}")


def parse_vainfo(text):
    """{'init': bool, 'profiles': {name: {'rt': set, 'max': (w, h) or None}}}"""
    out = {"init": "vaInitialize failed" not in text and "VA-API version:" in text, "profiles": {}}
    cur = None
    in_rt = False
    for line in text.splitlines():
        m = re.match(r"^VAProfile(\w+)/VAEntrypoint(\w+)", line)
        if m:
            cur = None
            if m.group(2) == "VLD":
                cur = out["profiles"].setdefault(m.group(1), {"rt": set(), "w": None, "h": None})
            in_rt = False
            continue
        if cur is None:
            continue
        # vainfo -a sometimes prints an attribute with no value and the next one on the same line.
        for k, v in re.findall(r"VAConfigAttribMaxPicture(Width|Height)\s*:\s*(\d+)", line):
            cur["w" if k == "Width" else "h"] = int(v)
        m = re.match(r"^\s+VAConfigAttrib(\w+)\s*:\s*(.*)$", line)
        if m:
            attr, val = m.group(1), m.group(2).strip()
            in_rt = attr == "RTFormat"
            if in_rt:
                for f in re.findall(r"VA_RT_FORMAT_(\w+)", val):
                    cur["rt"].add(ALIASES.get(f, f))
            continue
        if in_rt:
            for f in re.findall(r"VA_RT_FORMAT_(\w+)", line):
                cur["rt"].add(ALIASES.get(f, f))
    return out


def parse_vulkaninfo(text):
    """Per GPU section: the fields compared."""
    gpus = []
    blocks = re.split(r"^GPU\d+:\s*$", text, flags=re.M)[1:]
    for b in blocks:
        def f(name):
            m = re.search(rf"^\s*{name}\s*=\s*(.+)$", b, re.M)
            return m.group(1).strip() if m else None
        g = {
            "name": f("deviceName"),
            "type": f("deviceType"),
            "vendor": f("vendorID"),
            "device": f("deviceID"),
            "api": (f("apiVersion") or "").split(" ")[0],
            "driver": f("driverName"),
            "info": f("driverInfo"),
            "render": None,
            "exts": set(re.findall(r"^\s*(VK_\w+)\s*: extension revision", b, re.M)),
            "decode_queue": "QUEUE_VIDEO_DECODE_BIT_KHR" in b,
            "decode_codecs": set(),
        }
        if f("hasRender") == "true":
            g["render"] = [int(f("renderMajor")), int(f("renderMinor"))]
        # The codec operations of each queue family that decodes.
        for q in re.split(r"queueProperties\[\d+\]:", b)[1:]:
            if "QUEUE_VIDEO_DECODE_BIT_KHR" not in q:
                continue
            for op, c in CODEC_OPS.items():
                if op in q:
                    g["decode_codecs"].add(c)
        gpus.append(g)
    return gpus


TYPES = {"cpu": "PHYSICAL_DEVICE_TYPE_CPU", "discrete": "PHYSICAL_DEVICE_TYPE_DISCRETE_GPU",
         "integrated": "PHYSICAL_DEVICE_TYPE_INTEGRATED_GPU",
         "virtual": "PHYSICAL_DEVICE_TYPE_VIRTUAL_GPU", "other": "PHYSICAL_DEVICE_TYPE_OTHER"}
VA_CODEC = {"h264": "H264", "h265": "HEVC", "av1": "AV1", "vp9": "VP9"}


def main():
    facts = json.load(open(sys.argv[1]))
    va = parse_vainfo(open(sys.argv[2], errors="replace").read())
    vk = parse_vulkaninfo(open(sys.argv[3], errors="replace").read())
    node = sys.argv[4] if len(sys.argv) > 4 else "renderD128"

    # VA-API
    ours_va = None
    vaapi = facts.get("vaapi", {})
    for d in vaapi.get("ok", []):
        if d["node"] == node:
            ours_va = d["result"].get("ok")
    check(f"va {node} initialised", ours_va is not None, va["init"])
    if ours_va is not None and va["init"]:
        mine = {p["profile"]: p for p in ours_va["profiles"]}
        # vainfo also lists still-image and non-video profiles (JPEG); ours leaves them out.
        theirs = {k: v for k, v in va["profiles"].items() if not k.startswith("JPEG")}
        check(f"va {node} decode profiles", sorted(mine), sorted(theirs))
        for name in sorted(set(mine) & set(theirs)):
            check(f"va {name} rt formats", sorted(mine[name].get("rt_formats", [])),
                  sorted(theirs[name]["rt"]))
            t = theirs[name]
            if t["w"] is not None and t["h"] is not None:
                check(f"va {name} max size",
                      (mine[name].get("max_width"), mine[name].get("max_height")), (t["w"], t["h"]))

    # Vulkan
    ours_vk = facts.get("vulkan", {}).get("ok")
    check("vulkan readable", ours_vk is not None, bool(vk))
    if ours_vk is None:
        return
    check("vulkan devices", sorted(d["name"] for d in ours_vk["devices"]),
          sorted(g["name"] for g in vk))
    for d in ours_vk["devices"]:
        g = next((g for g in vk if g["name"] == d["name"]), None)
        if g is None:
            continue
        n = d["name"]
        check(f"vk {n} type", TYPES.get(d["kind"]), g["type"])
        check(f"vk {n} ids", (f"0x{d['vendor_id']:x}", f"0x{d['device_id']:x}"),
              (g["vendor"].lower(), g["device"].lower()))
        check(f"vk {n} api", d["api_version"], g["api"])
        check(f"vk {n} driver", d.get("driver_name"), g["driver"])
        check(f"vk {n} driver info", d.get("driver_info"), g["info"] or None)
        check(f"vk {n} render node", d.get("render"), g["render"])
        check(f"vk {n} decode queue", d["decode_queue"], g["decode_queue"])
        check(f"vk {n} decode extensions", sorted(d.get("extensions", [])),
              sorted(e for e in DECODE_EXTS if e in g["exts"]))
        codecs = sorted({p["codec"] for p in d.get("profiles", [])})
        # vulkaninfo names only the codec bits its own SDK knows (VP9 arrived in SDK 1.4.317):
        # the codecs we found profiles for must equal the driver's raw bits, and the bits
        # vulkaninfo can name must equal what it printed.
        ops = d.get("decode_ops") or 0
        raw = sorted(c for c, bit in (("h264", 1), ("h265", 2), ("av1", 4), ("vp9", 8)) if ops & bit)
        check(f"vk {n} decode codecs vs driver bits", codecs, raw)
        named = [c for c in raw if not (c == "vp9" and OLD_VULKANINFO)]
        check(f"vk {n} decode bits vs vulkaninfo", named, sorted(g["decode_codecs"]))
        # Cross-check each Vulkan profile with VA-API on the same hardware (notes only).
        if ours_va is not None and d.get("render") == [226, int(node.removeprefix("renderD"))]:
            rts = {}
            for p in ours_va["profiles"]:
                for c, pre in VA_CODEC.items():
                    if p["profile"].startswith(pre):
                        rts.setdefault(c, set()).update(p.get("rt_formats", []))
            for p in d.get("profiles", []):
                want = f"YUV{p['chroma']}" + ("" if p["bit_depth"] == 8 else f"_{p['bit_depth']}")
                seen = want in rts.get(p["codec"], set())
                print(f"note      vk {p['codec']} {p['profile']} {p['chroma']} {p['bit_depth']}-bit "
                      f"{p['max_width']}x{p['max_height']}: VA-API {'also offers' if seen else 'lacks'} {want}")


main()
print("decode-diff:", "PASS" if fails == 0 else f"FAIL ({fails})")
sys.exit(1 if fails else 0)
