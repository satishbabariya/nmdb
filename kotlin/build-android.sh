#!/bin/bash
# Builds the library in Rust for Android: `kotlin/build/jniLibs/<processor>/libnmdb_jni.so`. An app has them in `src/main/jniLibs`.
# `ANDROID_NDK_HOME` must be the directory of the NDK.
set -euo pipefail
cd "$(dirname "$0")/.."

host=$(uname | tr '[:upper:]' '[:lower:]')-x86_64
tools=$ANDROID_NDK_HOME/toolchains/llvm/prebuilt/$host/bin
for target in aarch64-linux-android:arm64-v8a x86_64-linux-android:x86_64; do
    processor=${target#*:}
    target=${target%:*}
    rustup target add "$target"
    name=$(tr '[:lower:]-' '[:upper:]_' <<< "$target")
    # Newer phones have memory pages with 16 KB.
    env "CARGO_TARGET_${name}_LINKER=$tools/${target}26-clang" "CARGO_TARGET_${name}_RUSTFLAGS=-C link-arg=-Wl,-z,max-page-size=16384" \
        cargo build --release -p nmdb-jni --target "$target"
    mkdir -p "kotlin/build/jniLibs/$processor"
    cp "${CARGO_TARGET_DIR:-target}/$target/release/libnmdb_jni.so" "kotlin/build/jniLibs/$processor/"
done
