#!/bin/bash
# Sign a target-files build with Marathon's release keys and take its images.
#   usage: sign.sh <lineage tree> <keys dir> <output dir>
#   Build first: LUNCH=lineage_deckard_arm64_only-bp4a-user \
#                build.sh <tree> <log> target-files-package
# <keys dir> holds releasekey, platform, shared, media, networkstack,
# sdk_sandbox, bluetooth and nfc (.pk8 + .x509.pem), and for each APEX a
# container certificate (<apex>.pk8/.x509.pem) and payload key (<apex>.pem).
set -euo pipefail
T=$(readlink -f "$1") K=$(readlink -f "$2") O=$(readlink -f "$3")
P=$T/out/target/product/deckard_arm64_only
TF=$(ls -t "$P"/obj/PACKAGING/target_files_intermediates/*-target_files*.zip | head -1)
HOST=$(ls -d "$T"/out/host/linux*-arm64 2>/dev/null | head -1)
mkdir -p "$O"
apex=()
for pem in "$K"/com.*.pem; do
	name=$(basename "$pem" .pem)
	for ext in apex capex; do
		apex+=(--extra_apks "$name.$ext=$K/$name"
			--extra_apex_payload_key "$name.$ext=$pem")
	done
done
export PATH="$HOST/bin:$PATH"
cd "$T"
sign_target_files_apks -o -d "$K" \
	--key_mapping build/make/target/product/security/networkstack="$K/networkstack" \
	"${apex[@]}" "$TF" "$O/signed-target_files.zip"
add_img_to_target_files -a "$O/signed-target_files.zip"
unzip -o -j "$O/signed-target_files.zip" IMAGES/system.img IMAGES/vendor.img -d "$O"
sha256sum "$O"/system.img "$O"/vendor.img
