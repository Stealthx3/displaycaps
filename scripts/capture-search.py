#!/usr/bin/env python3
# SPDX-License-Identifier: LGPL-2.1-or-later
"""Searches unpacked captures for what identifies this guest or its monitors. Runs in the lab guest.

  capture-search.py make-edid OUT       this guest's EDID with an invented serial (number and text)
  capture-search.py control FILE        the desktop tools' output in FILE: does it show the serial?
  capture-search.py search DIR...       fails if a capture holds a serial, the guest's name, an address,
                                        the machine id or the home folder

Lab monitors have no serial, so without the invented one the search proves nothing; `search` fails
then. Text is looked for as it is, in hex and in base64, also across line breaks, and the number as bytes.
"""
import base64, glob, os, re, socket, subprocess, sys

NUMBER, TEXT = 987654321, "QXTEST42Z"


def edids():
    for f in sorted(glob.glob("/sys/class/drm/card*-*/edid")):
        b = open(f, "rb").read()
        if len(b) >= 128:
            yield f.split("/")[-2], b


def make_edid(out):
    _, b = next(edids())
    b = bytearray(b)
    b[12:16] = NUMBER.to_bytes(4, "little")
    tags = {b[o + 3]: o for o in (54, 72, 90, 108) if b[o:o + 3] == b"\0\0\0"}
    at = next((tags[t] for t in (0xFF, 0x10, 0xF7, 0xFE, 0xFD) if t in tags), None)
    if at is None:
        sys.exit("make-edid: no descriptor to replace")
    b[at:at + 18] = b"\0\0\0\xff\0" + (TEXT + "\n").encode().ljust(13)
    b[127] = -sum(b[:127]) & 255
    open(out, "wb").write(b)


def serials():
    """(what it is, the text to look for) for every serial in this guest's EDIDs, and their raw bytes."""
    texts, raws = [], []
    for name, b in edids():
        n = int.from_bytes(b[12:16], "little")
        if n:
            texts += [(f"{name} number", str(n)), (f"{name} number, hex", b[12:16].hex()),
                      (f"{name} number, hex value", f"{n:08x}")]
            raws.append((f"{name} number, bytes", b[12:16]))
        for o in (54, 72, 90, 108):
            if b[o:o + 4] == b"\0\0\0\xff":
                t = b[o + 5:o + 18].split(b"\n")[0].decode("latin1").strip()
                texts += [(f"{name} text", t), (f"{name} text, hex", t.encode().hex())]
    return texts, raws


def guest():
    out = [("machine id", open("/etc/machine-id").read().strip()), ("host name", socket.gethostname()),
           ("home folder", os.path.expanduser("~"))]
    for f in glob.glob("/sys/class/net/*/address"):
        m = open(f).read().strip()
        if m.strip("0:"):
            out += [("MAC address", m), ("MAC address", m.replace(":", ""))]
    ips = subprocess.run(["ip", "-o", "addr"], capture_output=True, text=True, check=True).stdout
    out += [("IP address", a) for a in re.findall(r"inet6? ([0-9a-f.:]+)", ips) if a not in ("127.0.0.1", "::1")]
    return out


def joined(data):
    return re.sub(rb"[\s:,]+|0x", b"", data.lower())


def control(path):
    j = joined(open(path, "rb").read())
    seen = [k for k, v in serials()[0] if joined(v.encode()) in j]
    print("the desktop's tools show:", ", ".join(seen) or "no serial (only the EDID itself is covered here)")


def search(dirs):
    texts, raws = serials()
    if not texts or not raws:
        sys.exit("capture-search: FAIL, no monitor here has a serial: nothing to look for")
    texts += guest()
    bad = 0
    for d in dirs:
        n = 0
        for folder, _, names in os.walk(d):
            for name in names:
                path = os.path.join(folder, name)
                link = os.path.islink(path)
                data = os.readlink(path).encode() if link else open(path, "rb").read()
                n += 1
                whole = name.encode() + b"\n" + data
                low, j = whole.lower(), joined(whole)
                hits = [k for k, v in texts if v.lower().encode() in low or joined(v.encode()) in j
                        or base64.b64encode(v.encode()).rstrip(b"=")[:-1] in whole]
                hits += [k for k, v in raws if v in data]
                for k in hits:
                    bad += 1
                    print(f"FOUND {k} in {os.path.relpath(path, d)}")
        print(f"{os.path.basename(d.rstrip('/'))}: {n} files searched")
        if n < 5:
            bad += 1
            print("FOUND too few files: not a capture?")
    print("capture-search:", "FAIL" if bad else "PASS")
    sys.exit(1 if bad else 0)


match sys.argv[1:]:
    case ["make-edid", out]: make_edid(out)
    case ["control", path]: control(path)
    case ["search", *dirs] if dirs: search(dirs)
    case _: sys.exit(__doc__)
