# fixcerts.py <image root> <certhex.map> <releasekey.x509.pem>: points SELinux
# seinfo signers and OTA certs at Marathon's keys. Rewrites file contents in
# place, so owner, mode and SELinux labels stay.
import glob, io, os, sys, zipfile
root, mapf, rel = sys.argv[1:4]
pairs = [l.split()[:2] for l in open(mapf)]
for f in glob.glob(root + "/**/*mac_permissions.xml", recursive=True):
    s = open(f).read(); t = s
    for old, new in pairs:
        t = t.replace(old, new).replace(old.upper(), new)
    n = sum(s.count(o) + s.count(o.upper()) for o, _ in pairs)
    if t != s:
        with open(f, "r+") as w: w.seek(0); w.write(t); w.truncate()
    left = sum(t.count(o) + t.count(o.upper()) for o, _ in pairs)
    print(f, "replaced", n, "left", left)
for f in glob.glob(root + "/**/otacerts.zip", recursive=True):
    buf = io.BytesIO()
    with zipfile.ZipFile(buf, "w") as z:
        z.writestr("releasekey.x509.pem", open(rel).read())
    with open(f, "r+b") as w: w.seek(0); w.write(buf.getvalue()); w.truncate()
    print(f, "now holds releasekey.x509.pem")
