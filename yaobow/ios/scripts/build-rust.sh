#!/usr/bin/env bash
set -euo pipefail

# Xcode runs build phases with a minimal PATH; make sure cargo/rustup are visible.
export PATH="$HOME/.cargo/bin:/opt/homebrew/bin:/usr/local/bin:$PATH"

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/../../.." && pwd)"

PLATFORM="${PLATFORM_NAME:-iphonesimulator}"
CONFIG="${CONFIGURATION:-Debug}"
FEATURES="${YAOBOW_IOS_FEATURES:-launcher,pal3,pal3a,pal4,video-bink}"

case "$PLATFORM" in
    iphonesimulator)
        RUST_TARGET="aarch64-apple-ios-sim"
        ;;
    iphoneos)
        RUST_TARGET="aarch64-apple-ios"
        ;;
    *)
        echo "Unsupported PLATFORM_NAME: $PLATFORM" >&2
        exit 1
        ;;
esac

CARGO_PROFILE_ARGS=()
PROFILE_DIR="debug"
if [ "$CONFIG" = "Release" ]; then
    CARGO_PROFILE_ARGS=(--release)
    PROFILE_DIR="release"
fi

# Run Cargo in a clean environment so Xcode's iOS build-phase variables
# (SDKROOT, PLATFORM_NAME, CC, etc.) do not interfere with host build scripts.
cd "$REPO_ROOT"
echo "Building yaobow_lib ($RUST_TARGET, $PROFILE_DIR, features=$FEATURES)..."
env -i \
    HOME="$HOME" \
    USER="${USER:-}" \
    TERM="${TERM:-dumb}" \
    PATH="$HOME/.cargo/bin:/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin" \
    IPHONEOS_DEPLOYMENT_TARGET="${IPHONEOS_DEPLOYMENT_TARGET_OVERRIDE:-15.0}" \
    cargo rustc \
        -p yaobow \
        --lib \
        --crate-type staticlib \
        --target "$RUST_TARGET" \
        --no-default-features \
        --features "$FEATURES" \
        ${CARGO_PROFILE_ARGS[@]+"${CARGO_PROFILE_ARGS[@]}"}

OUT_DIR="${BUILT_PRODUCTS_DIR:-$REPO_ROOT/ios/build}"
mkdir -p "$OUT_DIR"
cp "$REPO_ROOT/target/$RUST_TARGET/$PROFILE_DIR/libyaobow_lib.a" "$OUT_DIR/libyaobow_lib.a"
echo "Copied libyaobow_lib.a -> $OUT_DIR/libyaobow_lib.a"
