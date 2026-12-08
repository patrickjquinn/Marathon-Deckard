#!/usr/bin/env python3
"""repack.py <in> <out> <entry>=<file>...: copies the zip <in> to <out> with
those entries replaced and its v1 signature files dropped, each entry keeping
its compression; stored entries are aligned to 4 bytes (shared objects and
images to 4096), as zipalign would."""
import sys, zipfile
src, dst, repl = sys.argv[1], sys.argv[2], dict(a.split("=", 1) for a in sys.argv[3:])
zin = zipfile.ZipFile(src)
with open(dst, "wb") as f:
    zout = zipfile.ZipFile(f, "w")
    for info in zin.infolist():
        if info.filename in ("META-INF/CERT.SF", "META-INF/CERT.RSA", "META-INF/MANIFEST.MF"):
            continue
        data = open(repl[info.filename], "rb").read() if info.filename in repl else zin.read(info)
        ni = zipfile.ZipInfo(info.filename, date_time=info.date_time)
        ni.compress_type = info.compress_type
        ni.external_attr = info.external_attr
        if ni.compress_type == zipfile.ZIP_STORED:
            off = f.tell() + 30 + len(ni.filename.encode())
            pad = (-off) % (4096 if info.filename.endswith((".so", ".img")) else 4)
            ni.extra = b"\0" * pad
        zout.writestr(ni, data)
    zout.close()
