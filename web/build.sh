#!/bin/sh
# Makes `web/nmdb.wasm`, and the files with the licenses for the package.
set -e
cd "$(dirname "$0")"
export CARGO_PROFILE_RELEASE_STRIP=true
./cargo.sh build --release -p nmdb-web
cp "${CARGO_TARGET_DIR:-../target}/wasm32-wasip1/release/nmdb_web.wasm" nmdb.wasm
cp ../LICENSE ../NOTICE .
node notices.mjs
