#!/usr/bin/env bash
# Build the Android app: app/target/packages/Deskemy_<version>_android-arm64.apk.
#
# Needs the Android SDK (build tools, a platform), the NDK, a JDK (17+), Rust's
# aarch64-linux-android target, and the native libraries
# (scripts/get-android-libs.sh). No Gradle: the SDK's own tools do it all.
#
#   app/scripts/build-apk.sh [--dev]
#
# --dev: Rust with light optimizations and debuggable (adb run-as works), as
# "Deskemy Dev" with an id of its own, beside a released copy.
#
# Signing: ANDROID_KEYSTORE (a path) with ANDROID_KEYSTORE_PASSWORD signs a
# release, only with the release key (its certificate is checked below).
# Without them the APK is signed with a throwaway debug key: fine to
# test, but it can't update a released copy.
set -euo pipefail

app="$(cd "$(dirname "$0")/.." && pwd)"
dev=0
[ "${1:-}" = "--dev" ] && dev=1

# --- tools -----------------------------------------------------------------
native() { if command -v cygpath > /dev/null; then cygpath -m "$1"; else echo "$1"; fi; }
posix() { if command -v cygpath > /dev/null; then cygpath -u "$1"; else echo "$1"; fi; }
newest() { ls -d "$1"/* | sort -V | tail -1; }
sdk="$(posix "${ANDROID_HOME:?set ANDROID_HOME to the Android SDK}")"
tools="$(newest "$sdk/build-tools")"
platform="$(ls -d "$sdk"/platforms/android-[0-9]* | sort -V | tail -1)"
jar="$(native "$platform/android.jar")"
ndk="$(posix "${ANDROID_NDK_ROOT:-$(newest "$sdk/ndk")}")"
bin="$(ls -d "$ndk"/toolchains/llvm/prebuilt/*/bin)"
exe="" cmd="" bat=""
case "$(uname -s)" in MINGW* | MSYS*) exe=.exe cmd=.cmd bat=.bat ;; esac
min_sdk=30
libs="$app/vendor/android/arm64-v8a"
[ -f "$libs/libmpv.so" ] || { echo "no libmpv: run app/scripts/get-android-libs.sh"; exit 1; }

version="$(sed -n 's/^version = "\(.*\)"/\1/p' "$app/Cargo.toml" | head -1)"
# 2.1.5 -> 20105090, a test build 2.1.5-3 -> 20105003: above every test build
# of the same version, and below the next version.
base="${version%%-*}"
IFS=. read -r major minor patch <<< "$base"
build=90
[ "$version" != "$base" ] && build="${version##*-}"
code=$((major * 10000000 + minor * 100000 + patch * 1000 + build))

# --- Rust ------------------------------------------------------------------
triple=aarch64-linux-android
clang="$(native "$bin/$triple$min_sdk-clang$cmd")"
export ANDROID_HOME="$(native "$sdk")" ANDROID_NDK="$(native "$ndk")" ANDROID_NDK_ROOT="$(native "$ndk")"
export CC_aarch64_linux_android="$clang"
export CXX_aarch64_linux_android="$(native "$bin/$triple$min_sdk-clang++$cmd")"
export AR_aarch64_linux_android="$(native "$bin/llvm-ar$exe")"
export CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER="$clang"
# 16 KB pages, as newer devices have.
export CARGO_TARGET_AARCH64_LINUX_ANDROID_RUSTFLAGS="-C link-arg=-Wl,-z,max-page-size=16384"
profile=release
[ $dev = 1 ] && profile=android-dev
(cd "$app" && cargo rustc --lib --crate-type cdylib --target $triple --profile $profile)
target="${CARGO_TARGET_DIR:-$app/target}"
target="$(posix "$target")"
so="$target/$triple/$profile/libdeskemy_app.so"

# --- resources, Java, the package --------------------------------------------
work="$target/apk"
rm -rf "$work"
mkdir -p "$work/classes" "$work/pkg/lib/arm64-v8a" "$work/pkg/assets" "$work/gen"
manifest="$work/AndroidManifest.xml"
cp "$app/android/AndroidManifest.xml" "$manifest"
id=com.spooksy.deskemy
label=Deskemy
if [ $dev = 1 ]; then
  id=com.spooksy.deskemy.dev
  label="Deskemy Dev"
  sed -i 's/android:allowBackup=/android:debuggable="true" android:allowBackup=/' "$manifest"
fi
sed -i "s/@LABEL@/$label/; s/@ID@/$id/g" "$manifest"

"$tools/aapt2$exe" compile --dir "$(native "$app/android/res")" -o "$(native "$work/res.zip")"
"$tools/aapt2$exe" link -I "$jar" --manifest "$(native "$manifest")" \
  --rename-manifest-package "$id" --java "$(native "$work/gen")" \
  --min-sdk-version $min_sdk --target-sdk-version 35 --version-code "$code" --version-name "$version" \
  -o "$(native "$work/base.apk")" "$(native "$work/res.zip")"

javac="javac"
[ -n "${JAVA_HOME:-}" ] && javac="$(posix "$JAVA_HOME")/bin/javac"
find "$app/android/java" "$work/gen" -name '*.java' | while read -r f; do echo "\"$(native "$f")\""; done > "$work/sources"
"$javac" --release 11 -encoding UTF-8 -Xlint:-options -cp "$jar" -d "$(native "$work/classes")" "@$(native "$work/sources")"
# One path a line, unquoted: d8 takes a quote as part of the name.
find "$work/classes" -name '*.class' | while read -r f; do native "$f"; done > "$work/classlist"
"$tools/d8$bat" --release --min-api $min_sdk --lib "$jar" --output "$(native "$work/pkg")" "@$(native "$work/classlist")"

"$bin/llvm-strip$exe" -o "$(native "$work/pkg/lib/arm64-v8a/libdeskemy_app.so")" "$(native "$so")"
cp "$libs"/*.so "$work/pkg/lib/arm64-v8a/"
mkdir -p "$work/pkg/assets/licenses"
cp "$app/../LICENSE" "$work/pkg/assets/licenses/LICENSE-deskemy.txt"
cp "$app/licenses/"* "$app/android/licenses/"* "$work/pkg/assets/licenses/" 2> /dev/null || true

# Libraries stored, not compressed, and page-aligned: Android maps them
# straight from the APK. (jar, from the JDK: zip isn't everywhere.)
jartool="$(dirname "$(command -v "$javac")")/jar"
cp "$work/base.apk" "$work/unaligned.apk"
(cd "$work/pkg" && "$jartool" -uf0M "$(native "$work/unaligned.apk")" classes.dex lib assets)
"$tools/zipalign$exe" -f -P 16 4 "$(native "$work/unaligned.apk")" "$(native "$work/aligned.apk")"

if [ -n "${ANDROID_KEYSTORE:-}" ]; then
  keystore="$(native "$ANDROID_KEYSTORE")"
  export KS_PASS="${ANDROID_KEYSTORE_PASSWORD:?}"
  alias=deskemy
else
  keystore="$(native "$app/target/android-debug.keystore")"
  export KS_PASS=android
  alias=debug
  [ -f "$keystore" ] || "$(dirname "$jartool")/keytool" -genkeypair -keystore "$keystore" -storepass android \
    -alias $alias -keyalg RSA -keysize 2048 -validity 10000 -dname "CN=Deskemy debug" > /dev/null 2>&1
fi
packages="$app/target/packages"
mkdir -p "$packages"
name="Deskemy_${version}_android-arm64"
[ $dev = 1 ] && name="$name-dev"
"$tools/apksigner$bat" sign --ks "$keystore" --ks-pass env:KS_PASS --ks-key-alias $alias \
  --out "$(native "$packages/$name.apk")" "$(native "$work/aligned.apk")"
rm -f "$packages/$name.apk.idsig"
# Android takes an update only from the key the installed copy came from: a
# release signed with any other would strand everyone who has it.
release_cert=4229bc122b460194fc3d6dabef7231aa04e06bc7adaa5f7b169af0c75d339578
if [ -n "${ANDROID_KEYSTORE:-}" ]; then
  certs="$("$tools/apksigner$bat" verify --print-certs "$(native "$packages/$name.apk")" 2> /dev/null || true)"
  if [[ "$certs" != *"$release_cert"* ]]; then
    rm -f "$packages/$name.apk"
    echo "not signed with the release key: no APK"
    exit 1
  fi
fi
echo "$name.apk: $(($(wc -c < "$packages/$name.apk") / 1048576)) MB, version code $code"
