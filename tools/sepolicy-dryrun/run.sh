#!/bin/bash
# Loads image/sepolicy/sepolicy in a throwaway arm64 VM (KVM) and checks
# that a host-like process, in the kernel domain, keeps working with no
# denials, permissive and enforcing. No phone is touched.
#   usage: run.sh <arm64 kernel Image with SELinux in its LSM list> [policy]
set -euo pipefail
here=$(dirname "$(readlink -f "$0")")
kernel=$(readlink -f "$1")
policy=$(readlink -f "${2:-$here/../../image/sepolicy/sepolicy}")
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
CARGO_TARGET_DIR="$work/target" cargo build -q --release \
	--manifest-path "$here/Cargo.toml" --target aarch64-unknown-linux-musl
mkdir "$work/root"
cp "$work/target/aarch64-unknown-linux-musl/release/sepolicy-dryrun" "$work/root/init"
cp "$policy" "$work/root/sepolicy"
(cd "$work/root" && find . | cpio -o -H newc --quiet) > "$work/initrd"
timeout 120 qemu-system-aarch64 -machine virt,accel=kvm -cpu host -smp 1 -m 512 \
	-nographic -no-reboot -kernel "$kernel" -initrd "$work/initrd" \
	-append "console=ttyAMA0 rdinit=/init panic=-1 loglevel=4" |
	grep -E '^\[|^(lsm|load|classes|context|enforce|setenforce|avc|DONE)|^  '
