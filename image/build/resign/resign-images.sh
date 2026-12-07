#!/bin/bash
# Re-signs Deckard's shipped system.img and vendor.img with Marathon's release
# keys, without rebuilding: every APK and APEX (embedded APKs included), the
# SELinux seinfo signers and the OTA certificate.
#
# Three steps, because unpacking keeps Android's owners and SELinux labels
# (root, on a kernel without SELinux enforcing: a Marathon phone) and signing
# needs the build host (Java, the tree's host tools, the keys):
#
#   unpack <system.img> <vendor.img> <work>   root, ~4 GB in <work>
#            writes <work>/packages.tar (every APK and APEX)
#   sign   <packages.tar> <signed.tar>        build host, no root ("-" streams)
#            env: LINEAGE_TREE (out/host/linux_musl-arm64 built), RELEASE_KEYS
#   pack   <work> <signed.tar>                root
#            writes <work>/system.img and <work>/vendor.img
set -euo pipefail
here=$(dirname "$(readlink -f "$0")")

unpack() {
	local sys vendor w
	sys=$(readlink -f "$1") vendor=$(readlink -f "$2") w=$(readlink -f "$3")
	mkdir -p "$w/m"
	mount -o loop,ro "$sys" "$w/m"
	cp -a --preserve=all "$w/m" "$w/system"
	umount "$w/m"
	cp "$vendor" "$w/vendor.img"
	truncate -s +64M "$w/vendor.img"
	e2fsck -fy "$w/vendor.img" >/dev/null || true
	resize2fs "$w/vendor.img" >/dev/null
	mount -o loop,ro "$w/vendor.img" "$w/m"
	cp -a --preserve=all "$w/m" "$w/vendor"
	umount "$w/m"
	(cd "$w" && find system vendor \( -name '*.apk' -o -name '*.apex' -o -name '*.capex' \) -type f |
		sort | tar -cf packages.tar -T -)
	echo "$w/packages.tar"
}

sign() {
	local in out t k w d
	in=$1 out=$2
	[ "$in" = - ] || in=$(readlink -f "$in")
	[ "$out" = - ] || out=$(readlink -f "$out")
	t=${LINEAGE_TREE:?} k=${RELEASE_KEYS:?}
	w=$(mktemp -d)
	trap 'rm -rf "$w"' RETURN
	mkdir -p "$w/in" "$w/out/packages" "$w/pylib" "$w/tmp"
	export TMPDIR=$w/tmp PROTOCOL_BUFFERS_PYTHON_IMPLEMENTATION=python APEX_PYLIB=$w/pylib
	cp "$t/system/apex/apexer/apex_manifest.py" "$w/pylib/"
	"$t/out/host/linux_musl-arm64/bin/aprotoc" -I"$t/system/apex/proto" \
		--python_out="$w/pylib" "$t/system/apex/proto/apex_manifest.proto"
	if [ "$in" = - ]; then tar -xf - -C "$w/in"; else tar -xf "$in" -C "$w/in"; fi
	d=$t/build/make/target/product/security
	for f in "$d"/*.x509.pem; do
		echo "$(openssl x509 -in "$f" -outform DER | sha256sum | cut -c1-64) $(basename "$f" .x509.pem)"
	done > "$w/testcerts.map"
	(cd "$w/in" && find . -type f | sed 's|^\./||' | sort | xargs python3 "$here/apkcert.py") > "$w/certs.txt"
	python3 "$here/sign.py" "$w/in" "$w/out/packages" "$w/certs.txt" "$w/testcerts.map" \
		> "$w/out/sign.log"
	rm -rf "$w/in"
	: > "$w/out/certhex.map"
	for n in platform media shared networkstack sdk_sandbox bluetooth nfc testkey; do
		local m=$n
		[ $n = testkey ] && m=releasekey
		echo "$(openssl x509 -in "$d/$n.x509.pem" -outform DER | xxd -p | tr -d '\n') $(openssl x509 -in "$k/$m.x509.pem" -outform DER | xxd -p | tr -d '\n')" >> "$w/out/certhex.map"
	done
	cp "$k/releasekey.x509.pem" "$w/out/"
	cp "$w/certs.txt" "$w/out/certs.before"
	(cd "$w/out/packages" && find . -type f | sed 's|^\./||' | sort | xargs python3 "$here/apkcert.py") > "$w/out/certs.after"
	if [ "$out" = - ]; then tar -cf - -C "$w/out" .; else tar -cf "$out" -C "$w/out" .; fi
}

pack() {
	local w signed f
	w=$(readlink -f "$1") signed=$(readlink -f "$2")
	rm -rf "$w/signed"
	mkdir -p "$w/signed"
	tar -xf "$signed" -C "$w/signed"
	# Contents only, so owner, mode and SELinux labels stay.
	(cd "$w/signed/packages" && find . -type f) | while read -r f; do
		cat "$w/signed/packages/$f" > "$w/$f"
	done
	python3 "$here/fixcerts.py" "$w/system" "$w/signed/certhex.map" "$w/signed/releasekey.x509.pem"
	python3 "$here/fixcerts.py" "$w/vendor" "$w/signed/certhex.map" "$w/signed/releasekey.x509.pem"
	mount -o loop "$w/vendor.img" "$w/m"
	(cd "$w/vendor" && find . -type f) | while read -r f; do
		cmp -s "$w/vendor/$f" "$w/m/$f" || cat "$w/vendor/$f" > "$w/m/$f"
	done
	sync
	umount "$w/m"
	e2fsck -fn "$w/vendor.img" >/dev/null
	mkfs.erofs -zlz4hc -C65536 -Uclear "$w/system.img" "$w/system" >/dev/null
	sha256sum "$w/system.img" "$w/vendor.img"
}

cmd=${1:-}
shift || true
case "$cmd" in
unpack | sign | pack) "$cmd" "$@" ;;
*) sed -n '2,15p' "$0" >&2; exit 2 ;;
esac
