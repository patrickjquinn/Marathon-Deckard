"""Fetches Google's Widevine APEX from the Android 16 arm64 emulator image:
fetch.py <cache dir> <out apex>.

Only the zip member arm64-v8a/vendor.img is read, by HTTP range requests, and
only its vendor partition is kept; debugfs then copies the APEX out of that
ext4. Every step is checked against image/widevine/SHA256SUMS, and the APEX is
kept in <cache dir> so a rebuild fetches nothing."""
import hashlib
import io
import os
import shutil
import subprocess
import sys
import tempfile
import urllib.request
import zipfile
from pathlib import Path

URL = "https://dl.google.com/android/repository/sys-img/google_apis/arm64-v8a-36_r07.zip"
MEMBER = "arm64-v8a/vendor.img"
# The vendor partition inside vendor.img (its GPT: one partition, "vendor").
PART_START, PART_SIZE = 2048 * 512, 198656 * 512
APEX_IN_IMAGE = "/apex/com.google.android.widevine-13130248.apex"
APEX = "com.google.android.widevine-13130248.apex"


def pinned(name):
    sums = Path(__file__).resolve().parent / "SHA256SUMS"
    for line in sums.read_text().splitlines():
        digest, _, file = line.partition("  ")
        if file == name:
            return digest
    sys.exit(f"fetch.py: no pinned digest for {name}")


def sha256(path):
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for block in iter(lambda: f.read(1 << 20), b""):
            h.update(block)
    return h.hexdigest()


class Remote(io.RawIOBase):
    """A seekable file over HTTP range requests."""

    def __init__(self, url):
        self.url, self.pos = url, 0
        with urllib.request.urlopen(urllib.request.Request(url, method="HEAD")) as r:
            self.size = int(r.headers["Content-Length"])

    def readable(self):
        return True

    def seekable(self):
        return True

    def tell(self):
        return self.pos

    def seek(self, off, whence=0):
        self.pos = (off, self.pos + off, self.size + off)[whence]
        return self.pos

    def readinto(self, b):
        if self.pos >= self.size or not len(b):
            return 0
        end = min(self.size, self.pos + len(b)) - 1
        req = urllib.request.Request(self.url, headers={"Range": f"bytes={self.pos}-{end}"})
        with urllib.request.urlopen(req) as r:
            data = r.read()
        b[:len(data)] = data
        self.pos += len(data)
        return len(data)


def fetch_partition(out):
    """Streams vendor.img, keeping only the vendor partition; zipfile checks
    the member's CRC and this the whole image's SHA-256."""
    h, at = hashlib.sha256(), 0
    archive = zipfile.ZipFile(io.BufferedReader(Remote(URL), buffer_size=8 << 20))
    with archive.open(MEMBER) as src, open(out, "wb") as dst:
        for block in iter(lambda: src.read(8 << 20), b""):
            h.update(block)
            lo, hi = max(at, PART_START), min(at + len(block), PART_START + PART_SIZE)
            if lo < hi:
                dst.write(block[lo - at:hi - at])
            at += len(block)
    if h.hexdigest() != pinned("vendor.img"):
        sys.exit("fetch.py: vendor.img does not match its pinned digest")


def main():
    cache, out = Path(sys.argv[1]), Path(sys.argv[2])
    cached = cache / APEX
    if not (cached.is_file() and sha256(cached) == pinned(APEX)):
        cache.mkdir(parents=True, exist_ok=True)
        with tempfile.TemporaryDirectory(dir=cache) as tmp:
            part, apex = Path(tmp) / "vendor.ext4", Path(tmp) / APEX
            fetch_partition(part)
            subprocess.run(["debugfs", "-R", f"dump {APEX_IN_IMAGE} {apex}", str(part)],
                           check=True, capture_output=True)
            if not apex.is_file() or sha256(apex) != pinned(APEX):
                sys.exit("fetch.py: the Widevine APEX does not match its pinned digest")
            os.replace(apex, cached)
    shutil.copyfile(cached, out)


if __name__ == "__main__":
    main()
