#!/usr/bin/env bash
# The installed generator must match UniFFI 0.33.0 in the Rust workspace.
set -euo pipefail
cd "$(dirname "$0")/.."
command -v uniffi-bindgen >/dev/null || {
    echo 'cargo install uniffi --version 0.33.0 --locked --features cli --bin uniffi-bindgen' >&2
    exit 1
}
build() {
    cargo rustc --locked --release -p ferrodeck-ffi --lib --crate-type "$2" --target "$1"
}
generate() {
    uniffi-bindgen generate "$1" --language "$2" --out-dir "$3" --no-format --metadata-no-deps
}
out=${CARGO_TARGET_DIR:-target}
case "${1:-}" in
    android)
        case "$(uname -s)" in
            Linux) host=linux-x86_64 ;;
            Darwin) host=darwin-x86_64 ;;
            *) echo "Build the Android app on Linux or macOS." >&2; exit 1 ;;
        esac
        ndk=${ANDROID_NDK_HOME:?Android NDK path is required}
        export CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER="$ndk/toolchains/llvm/prebuilt/$host/bin/aarch64-linux-android26-clang"
        # Support Android devices with 16 KiB memory pages.
        export CARGO_TARGET_AARCH64_LINUX_ANDROID_RUSTFLAGS="${CARGO_TARGET_AARCH64_LINUX_ANDROID_RUSTFLAGS:-} -C link-arg=-Wl,-z,max-page-size=16384"
        test -x "$CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER"
        export CC_aarch64_linux_android="$CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER"
        export AR_aarch64_linux_android="$ndk/toolchains/llvm/prebuilt/$host/bin/llvm-ar"
        build aarch64-linux-android cdylib
        src=apps/android/app/src/main
        lib="$out/aarch64-linux-android/release/libferrodeck_ffi.so"
        mkdir -p "$src/jniLibs/arm64-v8a"
        generate "$lib" kotlin "$src/java"
        cp "$lib" "$src/jniLibs/arm64-v8a/"
        ;;
    ios)
        IPHONEOS_DEPLOYMENT_TARGET=$(awk '/^IPHONEOS_DEPLOYMENT_TARGET =/ {print $3}' apps/ios/FerroDeck.xcconfig)
        test -n "$IPHONEOS_DEPLOYMENT_TARGET"
        export IPHONEOS_DEPLOYMENT_TARGET
        dst=apps/ios/Generated
        mkdir -p "$dst/iphoneos" "$dst/iphonesimulator"
        simulator=aarch64-apple-ios-sim
        if [[ $(uname -m) == x86_64 ]]; then simulator=x86_64-apple-ios; fi
        for triple in aarch64-apple-ios "$simulator"; do
            build "$triple" staticlib
            platform=iphoneos
            if [[ "$triple" == "$simulator" ]]; then platform=iphonesimulator; fi
            cp "$out/$triple/release/libferrodeck_ffi.a" "$dst/$platform/"
        done
        generate "$dst/iphoneos/libferrodeck_ffi.a" swift "$dst"
        mv "$dst/ferrodeck_ffiFFI.modulemap" "$dst/module.modulemap"
        ;;
    *) echo "Usage: $0 android|ios" >&2; exit 2 ;;
esac
