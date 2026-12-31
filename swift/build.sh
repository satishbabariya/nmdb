#!/bin/bash
# Builds the library in Rust for the package in Swift. On a Mac, that is `swift/CNmdb.xcframework` for the systems in the arguments: `macos`,
# `ios` or `ios-simulator`. Without arguments it is for all of them.
set -euo pipefail
cd "$(dirname "$0")/.."

if [ "$(uname)" != Darwin ]; then
    exec cargo build --release -p nmdb-c
fi

export MACOSX_DEPLOYMENT_TARGET=13.0 IPHONEOS_DEPLOYMENT_TARGET=16.0
out=${CARGO_TARGET_DIR:-target}
libraries=()

# The name of the system, and the targets of Rust that are together in one library.
add() {
    local name=$1 files=()
    shift
    for target in "$@"; do
        rustup target add "$target"
        cargo build --release -p nmdb-c --target "$target"
        files+=("$out/$target/release/libnmdb_c.a")
    done
    mkdir -p "$out/swift/$name"
    lipo -create "${files[@]}" -output "$out/swift/$name/libnmdb_c.a"
    libraries+=(-library "$out/swift/$name/libnmdb_c.a" -headers crates/nmdb-c/include)
}

[ $# -gt 0 ] || set -- macos ios ios-simulator
for system in "$@"; do
    case $system in
        macos) add macos aarch64-apple-darwin x86_64-apple-darwin ;;
        ios) add ios aarch64-apple-ios ;;
        ios-simulator) add ios-simulator aarch64-apple-ios-sim x86_64-apple-ios ;;
        *) echo "There is no system $system" >&2 && exit 1 ;;
    esac
done
rm -rf swift/CNmdb.xcframework
xcodebuild -create-xcframework "${libraries[@]}" -output swift/CNmdb.xcframework
