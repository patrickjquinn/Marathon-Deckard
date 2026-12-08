#!/bin/bash
# Rebuilds the image's NFC APEX with ScreenStateHelper.smali.patch, for
# image/overlay/system/apex: Android's NFC then takes Marathon's screen and
# lock state from deckard.nfc.screen (deckard-watch), because Android's own
# display sleeps whenever no Android app is in front.
#
#   patch-nfcservices.sh <com.android.nfcservices.apex> <out.apex>
#   env: RELEASE_KEYS (nfc and com.android.nfcservices keys),
#        SMALI_DIR (baksmali.jar and smali.jar), APKSIGNER (apksigner.jar)
#
# Run again whenever the image's own NFC APEX changes.
set -euo pipefail
in=$(readlink -f "$1") out=$(readlink -f "$2")
here=$(dirname "$(readlink -f "$0")")
k=${RELEASE_KEYS:?} s=${SMALI_DIR:?} signer=${APKSIGNER:?}
w=$(mktemp -d)
trap 'rm -rf "$w"' EXIT
cd "$w"
sign() { java -jar "$signer" sign --key "$k/$1.pk8" --cert "$k/$1.x509.pem" \
	--v1-signing-enabled false --v2-signing-enabled false --v3-signing-enabled true \
	--min-sdk-version 30 --out "$3" "$2"; }

unzip -q "$in" apex_payload.img
avbtool info_image --image apex_payload.img > avb.txt
salt=$(awk '/Salt:/ { print $2 }' avb.txt)
avbtool erase_footer --image apex_payload.img
apk=$(debugfs -R 'ls -p /priv-app' apex_payload.img 2>/dev/null | awk -F/ '$6 ~ /^NfcNciApex/ { print $6 }')
dir=/priv-app/$apk
debugfs -R "dump $dir/NfcNciApex.apk in.apk" apex_payload.img 2>/dev/null

java -jar "$s/baksmali.jar" d -o smali in.apk
patch -p1 -d smali < "$here/ScreenStateHelper.smali.patch"
java -jar "$s/smali.jar" a -a 35 -o classes.dex smali
python3 -I "$here/repack.py" in.apk unsigned.apk classes.dex=classes.dex
sign nfc unsigned.apk NfcNciApex.apk

debugfs -w apex_payload.img -f - <<EOF
cd $dir
rm NfcNciApex.apk
write NfcNciApex.apk NfcNciApex.apk
set_inode_field NfcNciApex.apk uid 1000
set_inode_field NfcNciApex.apk gid 1000
set_inode_field NfcNciApex.apk mode 0100644
set_inode_field NfcNciApex.apk mtime 0
set_inode_field NfcNciApex.apk ctime 0
set_inode_field NfcNciApex.apk atime 0
ea_set NfcNciApex.apk security.selinux "u:object_r:system_file:s0\\000"
EOF
e2fsck -fn apex_payload.img
avbtool add_hashtree_footer --image apex_payload.img --partition_name "" \
	--algorithm SHA256_RSA4096 --key "$k/com.android.nfcservices.pem" \
	--prop apex.key:com.android.nfcservices --hash_algorithm sha256 \
	--salt "$salt" --do_not_generate_fec
python3 -I "$here/repack.py" "$in" unsigned.apex apex_payload.img=apex_payload.img
sign com.android.nfcservices unsigned.apex "$out"
