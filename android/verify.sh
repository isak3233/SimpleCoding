#!/usr/bin/env bash
# Kontrollerar en byggd APK: paket, version, behörigheter, arkitektur och Java-klasser.
set -euo pipefail
apk="$1"
tools="$(ls -d "${ANDROID_HOME:?}"/build-tools/* | sort -V | tail -n 1)"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
fail() { echo "Error: $1" >&2; exit 1; }

version="$(sed -n '/^\[workspace\.package\]/,/^\[workspace\.dependencies\]/s/^version = "\([0-9.]*\)".*/\1/p' "$(dirname "$0")/../Cargo.toml")"
IFS=. read -r major minor patch <<<"$version"
code=$(((2 << 24) | (major << 16) | (minor << 8) | patch))

"$tools/aapt2" dump badging "$apk" | tee "$work/badging"
"$tools/aapt2" dump xmltree --file AndroidManifest.xml "$apk" | tee "$work/manifest"
grep -q "^package: name='io.github.isak3233.simplecoding' versionCode='$code' versionName='$version'" "$work/badging" || fail "wrong package or version"
grep -qxE "(minSdkVersion|sdkVersion):'28'" "$work/badging" || fail "wrong minSdk"
grep -qx "targetSdkVersion:'34'" "$work/badging" || fail "wrong targetSdk"
grep -qx "native-code: 'arm64-v8a'" "$work/badging" || fail "not arm64 only"
for permission in INTERNET REQUEST_INSTALL_PACKAGES CAMERA VIBRATE POST_NOTIFICATIONS; do
  grep -qx "uses-permission: name='android.permission.$permission'" "$work/badging" || fail "missing $permission"
done
grep -q 'FirebaseInitProvider' "$work/manifest" && fail "FirebaseInitProvider must be disabled"

unzip -q "$apk" 'classes*.dex' lib/arm64-v8a/libsimplecoding_mobile.so -d "$work"
for dex in "$work"/classes*.dex; do "$tools/dexdump" "$dex"; done > "$work/dex"
for class in Push PushService App OpenActivity; do
  grep -q "Class descriptor *: 'Lio/github/isak3233/simplecoding/$class;'" "$work/dex" || fail "classes.dex lacks $class"
done
for method in configure token error disable allowed askPermission takeOpened clear; do
  grep -q "name *: '$method'" "$work/dex" || fail "Push lacks $method"
done

readelf="$(ls -d "$ANDROID_NDK_ROOT"/toolchains/llvm/prebuilt/*/bin | head -n 1)/llvm-readelf"
"$readelf" -d "$work/lib/arm64-v8a/libsimplecoding_mobile.so" | grep NEEDED
"$readelf" --dyn-syms "$work/lib/arm64-v8a/libsimplecoding_mobile.so" | grep -w -e ANativeActivity_onCreate -e android_main || fail "no NativeActivity entry point"
"$readelf" -d "$work/lib/arm64-v8a/libsimplecoding_mobile.so" | grep -q 'libc++_shared' && fail "libc++_shared is not packaged"
echo "APK OK: $version ($code)"
