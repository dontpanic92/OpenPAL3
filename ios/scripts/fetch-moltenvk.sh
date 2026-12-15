#!/usr/bin/env bash
set -euo pipefail

VERSION="${MOLTENVK_VERSION:-v1.4.2}"
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
IOS_DIR="$(cd "$SCRIPT_DIR/.." && pwd)"
DEST="$IOS_DIR/Frameworks/MoltenVK.xcframework"

if [ -d "$DEST/ios-arm64" ] && [ -d "$DEST/ios-arm64_x86_64-simulator" ]; then
    echo "MoltenVK.xcframework already present at $DEST"
    exit 0
fi

TMP_DIR="$(mktemp -d)"
trap 'rm -rf "$TMP_DIR"' EXIT

URL="https://github.com/KhronosGroup/MoltenVK/releases/download/${VERSION}/MoltenVK-all.tar"
echo "Downloading MoltenVK ${VERSION} from ${URL}..."
curl -fL "$URL" -o "$TMP_DIR/MoltenVK-all.tar"
tar -xf "$TMP_DIR/MoltenVK-all.tar" -C "$TMP_DIR"

mkdir -p "$IOS_DIR/Frameworks"
rm -rf "$DEST"
cp -R "$TMP_DIR/MoltenVK/MoltenVK/static/MoltenVK.xcframework" "$DEST"
echo "Installed MoltenVK.xcframework to $DEST"
