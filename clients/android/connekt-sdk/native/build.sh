#!/bin/sh
set -eu
: "${ANDROID_NDK_HOME:?Set ANDROID_NDK_HOME to Android NDK 27.2.12479018}"
grep -Eq '^Pkg.Revision *= *27\.2\.12479018$' "$ANDROID_NDK_HOME/source.properties"
source_dir=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
set -- "$ANDROID_NDK_HOME"/toolchains/llvm/prebuilt/*/bin
bin_dir=$1
for abi in arm64-v8a armeabi-v7a x86 x86_64; do
    case "$abi" in
        arm64-v8a) target=aarch64-linux-android;;
        armeabi-v7a) target=armv7a-linux-androideabi;;
        x86) target=i686-linux-android;;
        x86_64) target=x86_64-linux-android;;
    esac
    dest="$source_dir/../src/main/jniLibs/$abi"
    mkdir -p "$dest"
    "$bin_dir/${target}21-clang" -std=c11 -D_GNU_SOURCE -Wall -Wextra -Werror -Oz -fPIC \
        -fvisibility=hidden -ffile-prefix-map="$source_dir"=. -shared -s -Wl,--build-id=none \
        -Wl,-z,max-page-size=16384,-soname,libconnekt_rename.so,-z,relro,-z,now \
        "$source_dir/exclusive_rename.c" -ldl -o "$dest/libconnekt_rename.so"
done
