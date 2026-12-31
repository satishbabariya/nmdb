#!/bin/sh
# Runs a program that cargo built on the connected Android device, as the app `dev.nmdb.test` and in its directory. Only an app may do all
# that a database needs, such as making a pipe.
#
# run-on-android.sh install            installs the app, which has no code
# run-on-android.sh kotlin <library>   runs the tests in kotlin/tests with this library. Gradle must have made their task `forAndroid`.
# run-on-android.sh <program> [arguments]
set -eu
app=dev.nmdb.test

if [ "$1" = install ]; then
    cd "$(mktemp -d)"
    tools=$(ls -d "$ANDROID_HOME"/build-tools/* | sort -V | tail -1)
    platform=$(ls -d "$ANDROID_HOME"/platforms/android-[0-9]* | sort -V | tail -1)
    cat > AndroidManifest.xml << EOF
<manifest xmlns:android="http://schemas.android.com/apk/res/android" package="$app">
    <uses-sdk android:minSdkVersion="26" android:targetSdkVersion="34" />
    <application android:debuggable="true" android:hasCode="false" />
</manifest>
EOF
    "$tools/aapt2" link -o app.apk --manifest AndroidManifest.xml -I "$platform/android.jar"
    keytool -genkeypair -keystore keys -storepass password -alias key -keyalg RSA -dname CN=test > /dev/null 2>&1
    "$tools/apksigner" sign --ks keys --ks-pass pass:password app.apk
    adb install app.apk
    exit
fi

if [ "$1" = kotlin ]; then
    tools=$(ls -d "$ANDROID_HOME"/build-tools/* | sort -V | tail -1)
    platform=$(ls -d "$ANDROID_HOME"/platforms/android-[0-9]* | sort -V | tail -1)
    code=$(mktemp -d)/tests.zip
    "$tools/d8" --min-api 26 --lib "$platform/android.jar" --output "$code" "$(dirname "$0")"/../kotlin/tests/build/forAndroid/*.jar
    adb push "$code" /data/local/tmp/tests.zip > /dev/null
    adb push "$2" /data/local/tmp/libnmdb_jni.so > /dev/null
    adb shell "run-as $app sh -c 'rm -f tests.zip && cp /data/local/tmp/tests.zip /data/local/tmp/libnmdb_jni.so . && chmod 400 tests.zip &&
        CLASSPATH=\$PWD/tests.zip app_process -Djava.io.tmpdir=\$PWD -Dnmdb.library=\$PWD/libnmdb_jni.so / org.junit.runner.JUnitCore \\
        dev.nmdb.tests.DatabaseTest dev.nmdb.tests.guide.GuideTest'"
    exit
fi

program=$1
shift
name=$(basename "$program")
adb push "$program" "/data/local/tmp/$name" > /dev/null
adb shell "run-as $app sh -c 'rm -f tests.zip && cp /data/local/tmp/$name . && chmod 700 $name && TMPDIR=\$PWD RUST_BACKTRACE=1 ./$name $*'"
