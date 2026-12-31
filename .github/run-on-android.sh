#!/bin/sh
# Runs a program that cargo built on the Android device that is connected: run-on-android.sh <program> [arguments]
set -eu
program=$1
shift
name=/data/local/tmp/$(basename "$program")
adb push "$program" "$name" > /dev/null
adb shell "TMPDIR=/data/local/tmp RUST_BACKTRACE=1 $name $*"
