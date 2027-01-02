#!/usr/bin/env bash
set -euo pipefail

cd "$(dirname "$0")"
root=$PWD
revision=e7aeb804605e8b220d0213e47617e23a5c258b3b
kit_revision=418ca9386eed10fc33e1d2bf778fb987180366b5

patch=$root/gpui-vulkan.patch
digest=$(git hash-object "$patch")
stage=$root/target/vulkan/$revision-$digest
kit_patch=$root/gpui-kit-compat.patch
kit_digest=$(git hash-object "$kit_patch")
kit=gpui-kit-$kit_revision-$kit_digest
app=$stage/app
mkdir -p "$app"

prepare_checkout() {
    local source=$1 rev=$2 checkout=$3 patch=$4
    if [[ ! -d $checkout/.git ]] || ! git -C "$checkout" rev-parse --verify HEAD >/dev/null 2>&1; then
        git init --quiet "$checkout"
        git -C "$checkout" fetch --quiet --depth 1 "$source" "$rev"
        git -C "$checkout" -c core.autocrlf=false checkout --quiet --detach FETCH_HEAD
    fi
    if [[ $(git -C "$checkout" rev-parse HEAD) != "$rev" ]]; then
        echo "Unexpected revision in staged checkout: $checkout" >&2
        exit 1
    fi
    if ! git -C "$checkout" apply --reverse --check "$patch" 2>/dev/null; then
        git -C "$checkout" apply "$patch"
    fi
}

prepare_checkout https://github.com/zed-industries/gpui "$revision" "$stage/gpui" "$patch"
prepare_checkout https://github.com/longbridge/gpui-kit "$kit_revision" "$root/target/vulkan/$kit" "$kit_patch"

# The staged manifest is four directories deeper than the original.
sed 's|path = "../|path = "../../../../../|' "$root/Cargo.toml" > "$app/Cargo.toml"
if [[ ! -f $app/Cargo.lock ]] || ! cmp -s "$root/Cargo.lock" "$app/base.lock"; then
    cp "$root/Cargo.lock" "$app/Cargo.lock"
    cp "$root/Cargo.lock" "$app/base.lock"
fi
mkdir -p "$app/.cargo" "$app/src"
cp "$root"/src/*.rs "$app/src/"
cp "$root/build.rs" "$app/build.rs"
cat > "$app/.cargo/config.toml" <<TOML
# Redirect the editor and Kit to the same patched GPUI workspace.
[patch.crates-io]
gpui = { path = "../gpui/crates/gpui" }
gpui-kit = { path = "../../$kit/crates/kit" }
gpui_platform = { path = "../gpui/crates/gpui_platform" }
gpui_platform_web = { path = "../gpui/crates/gpui_platform_web" }
gpui_renderer_wgpu = { path = "../gpui/crates/gpui_renderer_wgpu" }
gpui_sum_tree = { path = "../gpui/crates/sum_tree" }
TOML

build=$root/target/vulkan/build
binary=$build/debug/yaobow-editor-next
platform=$(uname -s)
case $platform in
    MINGW*|MSYS*|CYGWIN*)
        export CARGO_TARGET_DIR=$(cygpath -am "$build")
        export YAOBOW_EDITOR_KIT_THEMES_DIR=$(cygpath -am "$root/target/vulkan/$kit/themes")
        binary=$binary.exe
        ;;
    *)
        export CARGO_TARGET_DIR=$build
        export YAOBOW_EDITOR_KIT_THEMES_DIR=$root/target/vulkan/$kit/themes
        ;;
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
