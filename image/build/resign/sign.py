# sign.py <in dir> <out dir> <certs.txt> <testcerts.map>: signs every APK and
# APEX under <in dir> (relative paths as in certs.txt) with Marathon's keys.
# Env: LINEAGE_TREE (built out/host tools, releasetools), RELEASE_KEYS,
# APEX_PYLIB (apex_manifest.py and apex_manifest_pb2.py), TMPDIR.
import os, shutil, subprocess, sys, tempfile, glob
T = os.environ["LINEAGE_TREE"]; HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, T + "/build/make/tools/releasetools"); sys.path.insert(0, os.environ["APEX_PYLIB"])
import common, apex_utils
H = T + "/out/host/linux_musl-arm64"
common.OPTIONS.search_path = H
os.environ["PATH"] = H + "/bin:" + os.environ["PATH"]
K = os.environ["RELEASE_KEYS"]
ind, outd, certs, tmap = sys.argv[1:5]
test = dict(l.split() for l in open(tmap))
# Files already signed with Marathon's keys keep their key.
mine = {}
for pem in glob.glob(K + "/*.x509.pem"):
    der = subprocess.run(["openssl", "x509", "-in", pem, "-outform", "DER"], capture_output=True, check=True).stdout
    import hashlib
    mine[hashlib.sha256(der).hexdigest()] = pem[:-len(".x509.pem")]
key_for = {"testkey": "releasekey"}
cert_of = {}
for l in open(certs):
    c, p = l.split(); cert_of[p] = c
def keyname(cert):
    if cert in mine:
        return mine[cert]
    t = test.get(cert)
    return None if t is None else K + "/" + key_for.get(t, t)
def make_key(path, name):
    """A new RSA-4096 key and certificate for a module APK, kept with the others."""
    pem = path + ".key.pem"
    old = os.umask(0o077)
    try:
        subprocess.run(["openssl", "genrsa", "-f4", "-out", pem, "4096"], check=True, capture_output=True)
        subprocess.run(["openssl", "req", "-new", "-x509", "-sha256", "-key", pem, "-out", path + ".x509.pem",
                        "-days", "10000", "-subj", "/C=IE/O=Marathon OS/OU=Deckard/CN=Marathon OS Android " + name],
                       check=True, capture_output=True)
        subprocess.run(["openssl", "pkcs8", "-in", pem, "-topk8", "-outform", "DER", "-out", path + ".pk8", "-nocrypt"],
                       check=True, capture_output=True)
    finally:
        os.remove(pem) if os.path.exists(pem) else None
        os.umask(old)
    print("new key", name)
def apkcert(path):
    out = subprocess.run([sys.executable, HERE + "/apkcert.py", path], capture_output=True, text=True).stdout
    return out.split()[0]
for root, _, files in os.walk(ind):
    for f in sorted(files):
        if not f.endswith((".apk", ".apex", ".capex")) or os.path.islink(os.path.join(root, f)):
            continue
        src = os.path.join(root, f); rel = os.path.relpath(src, ind); dst = os.path.join(outd, rel)
        os.makedirs(os.path.dirname(dst), exist_ok=True)
        if f.endswith(".apk"):
            k = keyname(cert_of[rel])
            if not k:
                print("PRESIGNED", rel); shutil.copy(src, dst); continue
            common.SignFile(src, dst, k, None, codename_to_api_level_map={})
            print("apk", os.path.basename(k), rel)
        elif f.endswith((".apex", ".capex")):
            name = f.rsplit(".", 1)[0]
            apk_keys = {}
            with tempfile.TemporaryDirectory(dir=os.environ["TMPDIR"]) as x:
                subprocess.run(["deapexer", "--debugfs_path", H + "/bin/debugfs_static", "--fsckerofs_path", H + "/bin/fsck.erofs", "extract", src, x], check=True, capture_output=True)
                for a in glob.glob(x + "/**/*.apk", recursive=True):
                    k = keyname(apkcert(a))
                    if not k:
                        # A module's own AOSP test cert: give it a Marathon key of its own.
                        base = os.path.basename(a)[:-4]
                        k = K + "/apk-" + base
                        if not os.path.exists(k + ".pk8"):
                            make_key(k, "apk-" + base)
                    apk_keys[os.path.basename(a)] = k
            signed = apex_utils.SignApex(H + "/bin/avbtool", open(src, "rb").read(), K + "/" + name + ".pem", K + "/" + name, None, apk_keys, {}, False)
            shutil.move(signed, dst)
            print("apex", name, "embedded:", {a: os.path.basename(k) for a, k in apk_keys.items()})
        common.Cleanup()
