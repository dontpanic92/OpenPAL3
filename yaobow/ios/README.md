# Yaobow iOS Host

Minimal Xcode host project that links `libyaobow_lib.a` (built via Cargo) and static `MoltenVK.xcframework`.

## Prerequisites

1. Install iOS Rust targets:
   ```sh
   rustup target add aarch64-apple-ios-sim aarch64-apple-ios
   ```
2. Fetch `MoltenVK.xcframework` (includes device + simulator slices):
   ```sh
   ./yaobow/ios/scripts/fetch-moltenvk.sh
   ```

## Build & Run on iOS Simulator (CLI)

```sh
xcodebuild \
  -project yaobow/ios/Yaobow.xcodeproj \
  -scheme Yaobow \
  -configuration Debug \
  -sdk iphonesimulator \
  -arch arm64 \
  -derivedDataPath yaobow/ios/build/DerivedData \
  build
```

Then boot a simulator, install, and launch:

```sh
SIM_UDID="<simulator-udid>"
xcrun simctl boot "$SIM_UDID"
xcrun simctl install "$SIM_UDID" yaobow/ios/build/DerivedData/Build/Products/Debug-iphonesimulator/Yaobow.app
xcrun simctl launch --console "$SIM_UDID" org.openpal3.yaobow
```

## Game Assets & Saves

`UIFileSharingEnabled` and `LSSupportsOpeningDocumentsInPlace` are enabled in `Info.plist`, so the app's `Documents/` folder is accessible from the iOS **Files** app and Finder.

- Drop game folders directly into `Documents/` named by config key (e.g. `Documents/PAL3/`, `Documents/PAL3A/`, `Documents/PAL4/`, `Documents/PAL5/`) — Yaobow auto-discovers them on startup.
- Optionally place a `yaobow.toml` in `Documents/` to override paths or settings (fallback when `Library/Application Support/yaobow/yaobow.toml` does not exist).
- Saves are stored under `Documents/yaobow/<game>/Save/`.

## Touch & Virtual Controls (shared with Android)

- Uncaptured taps and drags drive ImGui menus and 3D camera rotation (`MouseButton::Left` + drag delta).
- Tap the **`Pad`** pill in the top-right corner to toggle the multi-touch virtual gamepad overlay (left thumbstick + `A` / `B` / `Menu` buttons).
