#!/bin/bash
# Re-signs Deckard's shipped system.img and vendor.img with Marathon's release
# keys, without rebuilding: every APK and APEX (embedded APKs included), the
# SELinux seinfo signers and the OTA certificate. Run as root (the unpacked
# trees keep owners and SELinux labels). Needs ~6 GB under <work>.
#   usage: resign-images.sh <system.img> <vendor.img> <work dir>
#   env:   LINEAGE_TREE (with out/host/linux_musl-arm64 built), RELEASE_KEYS
set -euo pipefail
here=$(dirname "$(readlink -f "$0")")
SYS=$(readlink -f "$1") VEN=$(readlink -f "$2") W=$(readlink -f "$3")
T=${LINEAGE_TREE:?} K=${RELEASE_KEYS:?}
H=$T/out/host/linux_musl-arm64
mkdir -p "$W"/m "$W"/pylib "$W"/tmp
export TMPDIR=$W/tmp PROTOCOL_BUFFERS_PYTHON_IMPLEMENTATION=python APEX_PYLIB=$W/pylib
cp "$T/system/apex/apexer/apex_manifest.py" "$W/pylib/"
"$H/bin/aprotoc" -I"$T/system/apex/proto" --python_out="$W/pylib" "$T/system/apex/proto/apex_manifest.proto"
# Unpack, keeping owners, modes and xattrs.
mount -o loop,ro "$SYS" "$W/m"; cp -a --preserve=all "$W/m" "$W/system"; umount "$W/m"
cp "$VEN" "$W/vendor.img"; truncate -s +64M "$W/vendor.img"
e2fsck -fy "$W/vendor.img" >/dev/null || true; resize2fs "$W/vendor.img" >/dev/null
mount -o loop "$W/vendor.img" "$W/m"
# The test certificates the image was signed with.
for f in "$T"/build/make/target/product/security/*.x509.pem; do
	echo "$(openssl x509 -in "$f" -outform DER | sha256sum | cut -c1-64) $(basename "$f" .x509.pem)"
done > "$W/testcerts.map"
for d in system m; do
	(cd "$W/$d" && find . \( -name '*.apk' -o -name '*.apex' -o -name '*.capex' \) | sed 's|^\./||' |
		xargs -r python3 "$here/apkcert.py") > "$W/certs.$d"
	rm -rf "$W/out.$d"
	python3 "$here/sign.py" "$W/$d" "$W/out.$d" "$W/certs.$d" "$W/testcerts.map" | tee "$W/sign.$d.log"
	# Contents only, so owner, mode and labels stay.
	(cd "$W/out.$d" && find . -type f) | while read -r f; do cat "$W/out.$d/$f" > "$W/$d/$f"; done
done
: > "$W/certhex.map"
for n in platform media shared networkstack sdk_sandbox bluetooth nfc testkey; do
	m=$n; [ $n = testkey ] && m=releasekey
	echo "$(openssl x509 -in "$T/build/make/target/product/security/$n.x509.pem" -outform DER | xxd -p | tr -d '\n') $(openssl x509 -in "$K/$m.x509.pem" -outform DER | xxd -p | tr -d '\n')" >> "$W/certhex.map"
done
python3 "$here/fixcerts.py" "$W/system" "$W/certhex.map" "$K/releasekey.x509.pem"
python3 "$here/fixcerts.py" "$W/m" "$W/certhex.map" "$K/releasekey.x509.pem"
sync; umount "$W/m"; e2fsck -fn "$W/vendor.img"
mkfs.erofs -zlz4hc -C65536 -Uclear "$W/system.img" "$W/system" >/dev/null
sha256sum "$W/system.img" "$W/vendor.img"
