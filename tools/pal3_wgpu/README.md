# PAL3 / PAL3A in a browser (WebGPU)

The application uses the original Yaobow/Radiance engine, with a WebGPU renderer
and browser worker platform. No original game files are included or uploaded.

## Build

Install Rust with `rustup target add wasm32-unknown-unknown`, a WASI SDK
(tested 35.0), `glslc`, Node/npm, Python 3.11+, and the wasm-bindgen CLI matching
the workspace Cargo.lock (the script checks its version).

```sh
WASI_SDK_PATH=/path/to/wasi-sdk WASM_BINDGEN=/path/to/wasm-bindgen \
  ./tools/pal3_wgpu/build.sh
python3 -m http.server 8000 --directory tools/pal3_wgpu/web
```

Open http://localhost:8000/ in a browser supporting WebGPU and worker
OffscreenCanvas. Select your existing PAL3 or PAL3A installation folder.
The launcher detects PAL3A from its central scene archives (sce/scn), otherwise
PAL3 from scene/Q01. The selected game's original engine menu opens on start.

OpenPAL3 and OpenPAL3A save/config files (not retail game save files) retain their native relative layout and bytes. IndexedDB
keeps them for this browser origin, including hostname and port. Export downloads a ZIP containing the
`yaobow/` directory; extract it and select that directory to import. Existing
matching files are overwritten only after confirmation. Stop the game before
closing the page to flush pending writes.

The isolated synthetic persistence and export test needs Python Playwright and
a Chromium browser:

```sh
CHROME_BINARY=/path/to/chromium python3 tools/pal3_wgpu/test-saves.py
CHROME_BINARY=/path/to/chromium python3 tools/pal3_wgpu/test-renderer.py
```
