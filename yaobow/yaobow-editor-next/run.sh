#!/usr/bin/env bash
set -euo pipefail

cd "$(dirname "$0")"
root=$PWD
upstream=https://github.com/zed-industries/gpui
revision=$(sed -nE 's/^gpui = \{.*rev = "([0-9a-f]{40})".*/\1/p' Cargo.toml)
if [[ -z $revision ]]; then
    echo "Could not read the pinned GPUI revision from Cargo.toml." >&2
    exit 1
fi

patch=$root/gpui-vulkan.patch
digest=$(git hash-object "$patch")
stage=$root/target/vulkan/$revision-$digest
gpui=$stage/gpui
app=$stage/app
mkdir -p "$app"

if [[ ! -d $gpui/.git ]] || ! git -C "$gpui" rev-parse --verify HEAD >/dev/null 2>&1; then
    git -C "$stage" init --quiet gpui
    git -C "$gpui" fetch --quiet --depth 1 "$upstream" "$revision"
    git -C "$gpui" -c core.autocrlf=false checkout --quiet --detach FETCH_HEAD
fi
if [[ $(git -C "$gpui" rev-parse HEAD) != "$revision" ]]; then
    echo "Unexpected revision in the staged GPUI checkout: $gpui" >&2
    exit 1
fi
if ! git -C "$gpui" apply --reverse --check "$patch" 2>/dev/null; then
    git -C "$gpui" apply "$patch"
fi

# The staged manifest is four directories deeper than the original.
sed 's|path = "../../|path = "../../../../../../|' "$root/Cargo.toml" > "$app/Cargo.toml"
if [[ ! -f $app/Cargo.lock ]] || ! cmp -s "$root/Cargo.lock" "$app/base.lock"; then
    cp "$root/Cargo.lock" "$app/Cargo.lock"
    cp "$root/Cargo.lock" "$app/base.lock"
fi
mkdir -p "$app/.cargo" "$app/src"
cp "$root"/src/*.rs "$app/src/"
cat > "$app/.cargo/config.toml" <<'TOML'
[patch."https://github.com/zed-industries/gpui"]
gpui = { path = "../gpui/crates/gpui" }
gpui_platform = { path = "../gpui/crates/gpui_platform" }
gpui_renderer_wgpu = { path = "../gpui/crates/gpui_renderer_wgpu" }
TOML

build=$root/target/vulkan/build
binary=$build/debug/yaobow-editor-next
platform=$(uname -s)
case $platform in
    MINGW*|MSYS*|CYGWIN*)
        export CARGO_TARGET_DIR=$(cygpath -am "$build")
        binary=$binary.exe
        ;;
    *) export CARGO_TARGET_DIR=$build ;;
esac
cd "$app"
cargo +1.100.0 build
cd "$root"

if [[ $platform == Darwin ]] && command -v brew >/dev/null; then
    library_path=${DYLD_LIBRARY_PATH:-}
    library_path="$library_path${library_path:+:}$(brew --prefix)/lib"
    exec /usr/bin/env DYLD_LIBRARY_PATH="$library_path" "$binary" "$@"
fi
exec "$binary" "$@"
