#!/bin/sh
# Runs cargo for WebAssembly: `web/cargo.sh build --release -p nmdb-web`, or `web/cargo.sh test --release -p nmdb`.
#
# The engine reports errors by unwinding. The standard library that comes with the target cannot do that, so this compiles it again, which needs
# the unstable flag `build-std`. It needs `rustup target add wasm32-wasip1` and `rustup component add rust-src`.
set -e
command=$1
shift
export RUSTC_BOOTSTRAP=1
export CARGO_TARGET_WASM32_WASIP1_RUSTFLAGS="-Cpanic=unwind"
export CARGO_TARGET_WASM32_WASIP1_RUNNER="node --no-warnings $(cd "$(dirname "$0")" && pwd)/run-wasi.mjs"
exec cargo "$command" --target wasm32-wasip1 -Zbuild-std=std,panic_unwind "$@"
