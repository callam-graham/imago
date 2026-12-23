#!/bin/sh
# Build the Rust core for Android, and its Kotlin bindings.
# Needs the Android NDK (ANDROID_NDK_HOME), cargo-ndk, and
#   rustup target add aarch64-linux-android
# TARGETS="arm64-v8a x86_64" also builds for the emulator.
set -eu
app=$(cd "$(dirname "$0")" && pwd)/app/src/main
cd "$(dirname "$0")/../crates/ffi"
for target in ${TARGETS:-arm64-v8a}; do
    cargo ndk -t "$target" -P 33 -o "$app/jniLibs" build --release --lib --locked
done
# The bindings are read from a library built for this machine.
cargo build --locked
cargo run --locked --bin uniffi-bindgen -- generate \
    --library target/debug/libimago_ffi.so --language kotlin --no-format --out-dir "$app/java"
