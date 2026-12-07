# Prints "<sha256 of first signer cert> <path>" for each APK/APEX given, from
# the APK Signing Block (v3, else v2) or the v1 PKCS#7 block.
import hashlib, struct, sys, zipfile

def u32(b, o): return struct.unpack_from("<I", b, o)[0]

def signing_block_cert(data):
    eocd = data.rfind(b"PK\x05\x06")
    if eocd < 0: return None
    cd = u32(data, eocd + 16)
    if data[cd - 16:cd] != b"APK Sig Block 42": return None
    size = struct.unpack_from("<Q", data, cd - 24)[0]
    start = cd - size - 8
    pairs = data[start + 8:cd - 24]
    found = {}
    o = 0
    while o + 12 <= len(pairs):
        n = struct.unpack_from("<Q", pairs, o)[0]
        pid = u32(pairs, o + 8)
        found[pid] = pairs[o + 12:o + 8 + n]
        o += 8 + n
    for pid in (0xF05368C0, 0x7109871A):
        if pid in found:
            v = found[pid]
            # signers(len) > signer(len) > signed data(len) > digests(len) > certificates(len) > cert(len)
            p = 4; p += 4  # signers seq len, first signer len
            sd_len = u32(v, p); p += 4
            sd = v[p:p + sd_len]
            q = 0
            dl = u32(sd, q); q += 4 + dl
            q += 4  # certificates seq len
            cl = u32(sd, q); q += 4
            return sd[q:q + cl]
    return None

def v1_cert(path):
    with zipfile.ZipFile(path) as z:
        for n in z.namelist():
            if n.startswith("META-INF/") and n.upper().endswith((".RSA", ".EC", ".DSA")):
                der = z.read(n)
                # crude: find the first X.509 certificate SEQUENCE inside PKCS#7
                i = der.find(b"\x30\x82", 40)
                while i >= 0:
                    l = struct.unpack(">H", der[i + 2:i + 4])[0] + 4
                    c = der[i:i + l]
                    if len(c) == l and b"\x06\x03\x55\x04\x03" in c:
                        return c
                    i = der.find(b"\x30\x82", i + 1)
    return None

for path in sys.argv[1:]:
    data = open(path, "rb").read()
    cert = signing_block_cert(data) or v1_cert(path)
    print((hashlib.sha256(cert).hexdigest() if cert else "none"), path)
