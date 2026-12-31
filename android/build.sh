#!/usr/bin/env bash
# Builds libsimplecoding_mobile.so with the NDK linker and packages the APK with Gradle.
# Usage: android/build.sh [release|debug] [aarch64-linux-android|x86_64-linux-android]
# Requires ANDROID_HOME, ANDROID_NDK_ROOT and JAVA_HOME (JDK 17) on x86_64 Linux.
set -euo pipefail

profile="${1:-release}"
target="${2:-aarch64-linux-android}"
case "$profile" in
  release) task=assembleRelease; flags=(--release); apk=release/app-release-unsigned.apk ;;
  debug) task=assembleDebug; flags=(); apk=debug/app-debug.apk ;;
  *) echo "Unknown profile: $profile" >&2; exit 2 ;;
esac
case "$target" in
  aarch64-linux-android) abi=arm64-v8a ;;
  x86_64-linux-android) abi=x86_64 ;;
  *) echo "Unknown target: $target" >&2; exit 2 ;;
esac

android="$(cd "$(dirname "$0")" && pwd)"
bin="${ANDROID_NDK_ROOT:?}/toolchains/llvm/prebuilt/linux-x86_64/bin"
# 28 = minSdk.
clang="$bin/${target}28-clang"
upper="${target^^}"
export "CARGO_TARGET_${upper//-/_}_LINKER=$clang"
export "CC_${target//-/_}=$clang"
export "CXX_${target//-/_}=$clang++"
export "AR_${target//-/_}=$bin/llvm-ar"

cd "$android/.."
cargo build -p simplecoding-mobile --lib --target "$target" "${flags[@]}"
rm -rf "$android/build/jniLibs"
mkdir -p "$android/build/jniLibs/$abi"
# The target folder can be outside the repo, e.g. when worktrees share it.
target_dir="$(cargo metadata --format-version 1 --no-deps | sed -n 's/.*"target_directory":"\([^"]*\)".*/\1/p')"
cp "$target_dir/$target/$profile/libsimplecoding_mobile.so" "$android/build/jniLibs/$abi/"
"$android/gradlew" -p "$android" --no-daemon "$task" "-Pabi=$abi"
echo "APK: $android/app/build/outputs/apk/$apk"
