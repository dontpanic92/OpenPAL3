#!/usr/bin/env bash
# Build the original PAL3 engine with the new Radiance WebGPU backend.
set -euo pipefail
cd "$(dirname "$0")"
here="$PWD"
root="$(cd ../.. && pwd)"
: "${WASI_SDK_PATH:?set WASI_SDK_PATH to an installed WASI SDK (tested 35.0)}"
: "${WASM_BINDGEN:=wasm-bindgen}"
locked="$(python3 - "$root/Cargo.lock" <<'PY'
import sys,tomllib
with open(sys.argv[1],'rb') as f: lock=tomllib.load(f)
versions={p['version'] for p in lock['package'] if p['name']=='wasm-bindgen'}
assert len(versions)==1,versions
print(versions.pop())
PY
)"
actual="$("$WASM_BINDGEN" --version | awk '{print $2}')"
if [[ "$locked" != "$actual" ]]; then
  echo "Install wasm-bindgen-cli $locked (workspace lock); found $actual." >&2
  exit 1
fi
command -v glslc >/dev/null || { echo "Install glslc and add it to PATH." >&2; exit 1; }
export CC_wasm32_unknown_unknown="$WASI_SDK_PATH/bin/clang"
export CXX_wasm32_unknown_unknown="$WASI_SDK_PATH/bin/clang++"
export AR_wasm32_unknown_unknown="$WASI_SDK_PATH/bin/llvm-ar"
export CFLAGS_wasm32_unknown_unknown="--target=wasm32-wasip1 --sysroot=$WASI_SDK_PATH/share/wasi-sysroot"
export CXXFLAGS_wasm32_unknown_unknown="$CFLAGS_wasm32_unknown_unknown"
export CXXSTDLIB=c++
cd "$root"
cargo build --locked --release -p yaobow --lib --no-default-features --features pal3,pal3a,video-bink --target wasm32-unknown-unknown
target="${CARGO_TARGET_DIR:-target}"
"$WASM_BINDGEN" --target web --out-dir "$here/web" "$target/wasm32-unknown-unknown/release/yaobow_lib.wasm"
cd "$here"
# A module worker needs an explicit relative module URI for the WASI imports.
python3 - <<'PY'
from pathlib import Path
p=Path('web/yaobow_lib.js')
s=p.read_text()
s=s.replace('from "wasi_snapshot_preview1"', 'from "./wasi.js"').replace("from 'wasi_snapshot_preview1'", "from './wasi.js'")
p.write_text(s)
PY
npm ci --ignore-scripts
mkdir -p web/wasi-shim
cp -r node_modules/@bjorn3/browser_wasi_shim/dist/. web/wasi-shim/
cp node_modules/@bjorn3/browser_wasi_shim/LICENSE-* web/wasi-shim/
echo "Serve tools/pal3_wgpu/web over localhost HTTPS or HTTP."
