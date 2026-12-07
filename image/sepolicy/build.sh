#!/bin/bash
# Marathon's combined SELinux policy for the Deckard image: Android's policy,
# as Android's init would compile it, plus marathon_host.cil, which leaves
# the host (all of it in the kernel domain) unconfined.
#   usage: build.sh <image root> <output>
#   <image root> holds the image's system/, system_ext/ and vendor/ (a
#   mounted rootfs, or Android's own / from inside the container).
# secilc: libsepol's (Fedora and Alpine package secilc), or Android's
# /system/bin/secilc run inside the container, as for the committed policy.
set -euo pipefail
R=$(readlink -f "$1") OUT=$2
SECILC=${SECILC:-secilc}
here=$(dirname "$(readlink -f "$0")")
E=$R/system/etc/selinux X=$R/system_ext/etc/selinux V=$R/vendor/etc/selinux
ver=$(cat "$V/plat_sepolicy_vers.txt")
genfs=$(cat "$V/genfs_labels_version.txt" 2>/dev/null || true)
inputs=("$E/plat_sepolicy.cil" "$E/mapping/$ver.cil")
[ -n "$genfs" ] && [ -f "$E/plat_sepolicy_genfs_$genfs.cil" ] && inputs+=("$E/plat_sepolicy_genfs_$genfs.cil")
for f in "$X/system_ext_sepolicy.cil" "$X/mapping/$ver.cil" \
	"$V/plat_pub_versioned.cil" "$V/vendor_sepolicy.cil"; do
	[ -s "$f" ] && inputs+=("$f")
done
# Unknown kernel classes are allowed: Android's policy defines Android's
# kernel's classes, and the host's kernel may have more.
"$SECILC" -m -M true -G -N -U allow -c 33 "${inputs[@]}" "$here/marathon_host.cil" \
	-o "$OUT" -f /dev/null
