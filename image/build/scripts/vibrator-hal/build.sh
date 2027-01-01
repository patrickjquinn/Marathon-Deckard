#!/bin/sh
# Builds Android's vibrator HAL (docs/vibrator.md) into the overlay: a static
# binary, from any machine with Rust's aarch64-unknown-linux-musl target.
set -eu
cd "$(dirname "$0")/../../../.."
target=aarch64-unknown-linux-musl
export CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_LINKER=rust-lld
sysroot=$(rustc --print sysroot)
export RUSTFLAGS="--remap-path-prefix=${CARGO_HOME:-$HOME/.cargo}=/cargo --remap-path-prefix=$sysroot=/rust --remap-path-prefix=$PWD=/deckard"
cargo build --release --locked --target $target -p deckard-vibrator
install -Dm755 "${CARGO_TARGET_DIR:-target}/$target/release/deckard-vibrator" \
	image/overlay/vendor/bin/hw/android.hardware.vibrator-service.deckard
