# Yaobow iOS Host

Minimal Xcode host project that links `libyaobow_lib.a` (built via Cargo) and static `MoltenVK.xcframework`.

## Prerequisites

1. Install iOS Rust targets:
   ```sh
   rustup target add aarch64-apple-ios-sim aarch64-apple-ios
   ```
2. Fetch `MoltenVK.xcframework` (includes device + simulator slices):
   ```sh
   ./ios/scripts/fetch-moltenvk.sh
   ```

## Build & Run on iOS Simulator (CLI)

```sh
xcodebuild \
  -project ios/Yaobow.xcodeproj \
  -scheme Yaobow \
  -configuration Debug \
  -sdk iphonesimulator \
  -arch arm64 \
  -derivedDataPath ios/build/DerivedData \
  build
```

Then boot a simulator, install, and launch:

```sh
SIM_UDID="<simulator-udid>"
xcrun simctl boot "$SIM_UDID"
xcrun simctl install "$SIM_UDID" ios/build/DerivedData/Build/Products/Debug-iphonesimulator/Yaobow.app
xcrun simctl launch --console "$SIM_UDID" org.openpal3.yaobow
```

## Game Assets & Saves

`UIFileSharingEnabled` and `LSSupportsOpeningDocumentsInPlace` are enabled in `Info.plist`.
Place game assets under the app's Documents directory:

- `Documents/yaobow/<game>/` (e.g. `Documents/yaobow/OpenPAL3/`, `Documents/yaobow/OpenPAL4/`)
- Saves are stored under `Documents/yaobow/<game>/Save/`
- Config is stored under `Library/Application Support/yaobow/yaobow.toml`
