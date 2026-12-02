#!/bin/sh
# Puts Google's Widevine APEX into an overlay root's vendor partition:
# install.sh <apex> <overlay root>. Android's apexd activates it from
# /vendor/apex; it brings its own init service and VINTF fragment.
set -eu
apex=$1 root=$2
here=$(cd "$(dirname "$0")" && pwd)
want=$(awk '$2 == "com.google.android.widevine-13130248.apex" { print $1 }' "$here/SHA256SUMS")
[ "$(sha256sum "$apex" | cut -d ' ' -f 1)" = "$want" ] ||
	{ echo "install.sh: $apex is not the pinned Widevine APEX" >&2; exit 1; }
install -Dm644 "$apex" "$root/vendor/apex/com.google.android.widevine.apex"
