# 构建指南

本文档介绍如何在 Windows、Linux、macOS 以及 PlayStation Vita 平台上构建本项目。

## 选择游戏与可选组件

默认构建的 `yaobow` 包含所有现有游戏、游戏选择界面（`launcher`）和
HTTP 自动化接口（`agent`）。如需构建仅支持《仙剑奇侠传三》的可执行文件：

```sh
cargo build -p yaobow --bin yaobow --release --no-default-features --features pal3
```

未启用 `launcher` 时，仅包含一款游戏的构建会直接启动该游戏；
包含多款游戏的构建则需要通过 `--pal3` 等参数明确选择。
尝试启动未启用的游戏时，程序会明确报错。

游戏功能开关（Cargo feature）包括 `pal3`、`pal3a`、`pal4`、`pal5`、`pal5q`、
`swd5`、`swdhc`、`swdcf`、`gujian` 和 `gujian2`；`all-games` 会启用全部游戏。
《古剑奇谭》相关支持仍处于实验性、未完成状态。相关作品可以共享运行时实现，
但是否允许启动各款游戏由各自的开关独立控制。可选组件也需显式启用，例如：

```sh
cargo build -p yaobow --bin yaobow --release --no-default-features \
  --features pal3,pal4,launcher,agent
cargo test -p yaobow --no-default-features --features pal3 --tests
```

按需构建会排除未启用游戏的 Rust 模块和不再需要的游戏专用依赖。
`launcher` 的游戏选择与设置界面使用原生 Rust，不再嵌入 p7 源码或字节码。
这不代表已经完成 PS2 移植；平台后端适配及其内存需求仍需单独处理。

**面向资源受限的平台时，只构建应用程序包。** 不要使用 `--workspace`：
Cargo 会合并依赖的功能开关，因此在同一次构建中包含桌面编辑器和工具，
可能会重新启用其他游戏及文件格式支持。
发布游戏时也应单独运行 `cargo build -p yaobow --bin yaobow --release`，
以免与编辑器合并功能开关而引入 p7。

可复用的 `shared`、`fileformats` 和 `packfs` crate 默认仅启用最小功能。
使用这些库时，需要显式选择所需的游戏或功能；编辑器和工具已经声明了各自所需的功能。
运行完整的共享逻辑测试集：

```sh
cargo test -p shared --features all-games,tools,agent,protosept
```

启动器通过 Rust 游戏服务创建各游戏的入口。添加游戏时，需要同步更新 Cargo 功能开关的
传递关系和构建脚本的输入。编辑器仍可使用 p7。不要手动修改 `OUT_DIR` 中生成的绑定。

评估体积缩减效果时，应比较 Release 构建的各段大小；
可执行文件大小不能直接代表运行时内存占用。不要使用 Debug 构建作为体积比较基准。

## 通用前置条件

1.  **Rust Toolchain**: 
    - Windows/Linux/macOS 安装 Stable 版本即可。
    - PlayStation Vita 开发需要 **Nightly** 版本。
    - 请访问 [rustup.rs](https://rustup.rs/) 获取安装方法。

2.  **Git**: 
    - 克隆项目后请初始化子模块：
      ```bash
      git clone --recursive https://github.com/OpenPAL3/OpenPAL3.git
      ```
    - 如果已经克隆了项目，可以使用以下命令更新子模块：
      ```bash
      git submodule update --init --recursive
      ```

3.  **vcpkg**（仅使用 `video-ffmpeg` 时需要）:
    - 本项目使用 `vcpkg` 管理可选的 FFmpeg 依赖。
    - 请参考 [vcpkg 官方文档](https://github.com/microsoft/vcpkg) 安装 vcpkg，并确保将其添加到系统环境变量中，或者在构建时指定路径。

4.  **CrossCom IDL**:
    - `comdef` Rust 模块由 `crosscom\ccidl\idl` 下的 IDL 文件在 Cargo 构建时自动生成。
    - 生成结果写入 Cargo `OUT_DIR`，不需要手动提交 `src\comdef.rs`。
    - 如需调试生成结果，可运行 `cargo run -p crosscom-ccidl -- crosscom\ccidl\idl\radiance.idl`。

### 视频解码后端

默认构建通过 `video-bink` feature 使用纯 Rust Bink 1 后端（`infinitier_bik_decoder`），
解码 BIK、DCT/RDFT 音频并接入现有 `VideoStream` 接口，不需要 vcpkg、libclang 或 FFmpeg。

如需切换回 FFmpeg 后端，可在安装各平台 FFmpeg 依赖后通过 `video-ffmpeg` feature 启用：

```bash
cargo check -p yaobow --no-default-features \
  --features all-games,launcher,agent,video-ffmpeg --all-targets
```

两个 features 同时启用时优先选择纯 Rust 的 `video-bink` 后端。

---

## Windows 构建

### 1. 安装依赖

*   **Vulkan SDK**:
    *   下载并安装最新的 [LunarG Vulkan SDK](https://vulkan.lunarg.com/)

*   **安装 ffmpeg**:
    使用 PowerShell 在仓库根目录运行以下命令安装依赖：
    ```powershell
    vcpkg install --triplet=x64-windows-static-md
    ```

    编译好的 ffmpeg 二进制文件将自动保存在 `vcpkg_installed` 目录下。

    仅在使用 `video-ffmpeg` 时，将 `VCPKG_INSTALLED_ROOT` 指向安装目录：
    ```powershell
    $env:VCPKG_INSTALLED_ROOT = Join-Path $PWD "vcpkg_installed"
    ```

    Windows 默认链接 `vcpkg_installed\x64-windows-static-md\lib`，不需要启用
    Rust `ffmpeg` 依赖的 `build` feature，也不会在 Cargo 构建期间重新编译 FFmpeg。

*   **LLVM / libclang**:
    FFmpeg 的 Rust FFI 绑定仍需要在构建时根据已安装的头文件生成，因此使用预编译
    FFmpeg 也需要 `libclang.dll`。当前绑定生成器使用 bindgen 0.64，推荐安装
    LLVM 18，并将 `LIBCLANG_PATH` 指向包含该 DLL 的目录：
    ```powershell
    $env:LIBCLANG_PATH = "C:\Program Files\LLVM\bin"
    Test-Path "$env:LIBCLANG_PATH\libclang.dll"
    ```

    也可以通过 Python 安装同版本的 libclang：
    ```powershell
    python -m pip install --user libclang==18.1.1
    $env:LIBCLANG_PATH = python -c "from pathlib import Path; import clang; print(Path(clang.__file__).parent / 'native')"
    ```

    验证路径后，可以将其保存为当前用户的环境变量，供新终端使用：
    ```powershell
    [Environment]::SetEnvironmentVariable("LIBCLANG_PATH", $env:LIBCLANG_PATH, "User")
    ```

    不要使用不存在的旧路径。Visual Studio 附带的 LLVM 22 与当前绑定生成器不兼容，
    可能生成只有 `_address` 字段的 `AVFormatContext`，导致 `no field pb` 等错误。
    更换 libclang 后，如果 Cargo 仍复用旧绑定，请先清理该依赖再构建：
    ```powershell
    cargo clean --release -p ffmpeg-sys
    ```

### 2. 构建项目

```powershell
# 如果 Vulkan SDK 未自动添加到环境变量，可能需要手动添加，例如：
# $env:Path += ";C:\VulkanSDK\1.4.304.0\Bin"

cargo build --workspace --release
```

构建完成后，可执行文件 `yaobow.exe` 和 `yaobow_editor.exe` 将位于 `target/release/` 目录下。

### 3. 运行

运行前，请将项目根目录下的 `openpal3.toml` 配置文件复制到可执行文件同级目录。

---

## Linux 构建

以下命令适用于 Debian 13。其他发行版请安装对应的软件包。

### 1. 安装依赖

```bash
sudo apt update
sudo apt install build-essential pkg-config nasm glslc libshaderc-dev libudev-dev libasound2-dev
```

构建脚本通过 `PATH` 调用 `glslc` 编译 Vulkan 着色器；已安装 LunarG Vulkan SDK
时，也可使用其中的 `glslc`。PAL4 构建时使用 `libshaderc-dev` 提供的预编译 Shaderc。

如果报错找不到 `alsa.pc` 或 `libudev.pc`，请确认已安装对应的 `-dev` 软件包，
而不只是运行时库。可用 `pkg-config --modversion alsa libudev` 检查。

### 2. 构建

```bash
cargo build --workspace --release
```

默认构建不需要 vcpkg 或 FFmpeg。如需启用 `video-ffmpeg`，请先安装
`libclang-dev`，并在仓库根目录运行 `vcpkg install --triplet=x64-linux`，
然后按[视频解码后端](#视频解码后端)中的说明选择功能开关。

### 3. 运行

运行桌面游戏需要 Vulkan 加载器和显卡驱动，以及 OpenAL。在 Debian 上可安装
`libvulkan1`、适用于当前显卡的 Vulkan 驱动（例如 `mesa-vulkan-drivers`）和 `libopenal1`。

### 4. 打包 (AppImage) - 可选

如果需要生成 AppImage，可以使用 `linuxdeploy`：

```bash
mkdir -p target/AppDir
cd target
wget https://github.com/linuxdeploy/linuxdeploy/releases/download/continuous/linuxdeploy-x86_64.AppImage
chmod +x linuxdeploy-x86_64.AppImage

# 准备 AppDir
./linuxdeploy-x86_64.AppImage --appdir AppDir
cp ../packaging/AppImage/* ./AppDir/

# 部署程序及其共享库并生成 AppImage
./linuxdeploy-x86_64.AppImage --appdir AppDir --executable ./release/yaobow --output appimage
```

---

## macOS 构建

### 1. 安装依赖

推荐使用 Homebrew 安装系统依赖：

```bash
brew install nasm molten-vk vulkan-headers vulkan-loader shaderc
```

PAL4 的 CG 特效使用静态链接的 Shaderc 在运行时编译原版 FX。若构建未找到
Homebrew 安装的库，可设置 `SHADERC_LIB_DIR="$(brew --prefix shaderc)/lib"`。
未安装静态 Shaderc 库时，从源码构建 Shaderc 需要 CMake、Ninja 和 Python 3。

### 2. 安装 ffmpeg

```bash
# Apple Silicon
vcpkg install --triplet=arm64-osx

# Intel Mac
# vcpkg install --triplet=x64-osx
```

### 3. 构建

```bash
cargo build --workspace --release
```

---

## PlayStation Vita 构建

Vita VPK 使用 `armv7-sony-vita-newlibeabihf` 目标，每个安装包仅包含一个游戏和内置 Bink 解码器，不需要 FFmpeg。不要用桌面端的默认功能集：其中 PAL5 的 Lua 构建不支持此目标。以下步骤以 Ubuntu 24.04 为例。

### 1. 准备环境

*   安装 Rust Nightly 和 `rust-src` 组件：
    ```bash
    rustup toolchain install nightly --profile minimal --component rust-src
    ```

*   安装 `cargo-make`：
    ```bash
    cargo +nightly install --locked --version 0.38.3 cargo-make
    ```

### 2. 安装 VitaSDK

```bash
mkdir -p "$HOME/repos/yaobow-toolchains"
cd "$HOME/repos/yaobow-toolchains"
export VITASDK="$PWD/vitasdk"
git clone https://github.com/vitasdk/vdpm
VITASDK_CHANNEL=2026.08 ./vdpm/bootstrap-vitasdk.sh
export PATH="$VITASDK/bin:$PATH"
VDPM_NONINTERACTIVE=1 vdpm vitaGL
```

### 3. 构建 VPK

保留上述 `VITASDK` 和 `PATH` 环境变量，从仓库根目录执行：
```bash
export CARGO_TARGET_DIR="$PWD/target"
cd yaobow/yaobow
cargo +nightly make vpk
```

构建成功后，`psvita-openpal4-yaobow.vpk` 将位于 `$CARGO_TARGET_DIR/armv7-sony-vita-newlibeabihf/vita-release/` 目录下。

默认构建 PAL4。也可以在 `yaobow/yaobow` 目录下单独构建 PAL3 或 PAL3A：

```bash
VITA_GAME=pal3 cargo +nightly make vpk
VITA_GAME=pal3a cargo +nightly make vpk
```

输出分别为 `psvita-openpal3-yaobow.vpk` 和 `psvita-openpal3a-yaobow.vpk`，可以并存安装。游戏资源分别放在 `ux0:games/PAL3` 和 `ux0:games/PAL3A`。

如果 VitaSDK 在链接调试信息时报错，请在构建命令前加上 `CARGO_PROFILE_VITA_RELEASE_DEBUG=0`。

---

## HarmonyOS (OHOS) 构建

HarmonyOS 目标为 `aarch64-unknown-linux-ohos`（`target_env = "ohos"`），使用系统
Vulkan（`libvulkan.so`）与 `VK_OHOS_surface` 扩展，不依赖 winit、cpal、gilrs 等
桌面后端。引擎以 `cdylib`/`staticlib` 形式产出，由宿主（ArkTS + NAPI）加载并调用
`yaobow_ohos_start`。

### 1. 准备环境

*   安装 DevEco Studio 及 OHOS Native SDK（提供 clang/llvm-ar、sysroot、`libvulkan.so`）。
*   安装 Rust 目标：
    ```bash
    rustup target add aarch64-unknown-linux-ohos
    ```

### 2. 配置交叉编译

在 `.cargo/config.toml` 中指向本机 SDK（路径按实际安装位置修改），例如：

```toml
[env]
CC_aarch64_unknown_linux_ohos = "<sdk>/native/llvm/bin/clang"
CXX_aarch64_unknown_linux_ohos = "<sdk>/native/llvm/bin/clang++"
AR_aarch64_unknown_linux_ohos = "<sdk>/native/llvm/bin/llvm-ar"
CFLAGS_aarch64_unknown_linux_ohos = "--target=aarch64-linux-ohos --sysroot=<sdk>/native/sysroot"
CXXFLAGS_aarch64_unknown_linux_ohos = "--target=aarch64-linux-ohos --sysroot=<sdk>/native/sysroot -stdlib=libc++"

[target.aarch64-unknown-linux-ohos]
linker = "<sdk>/native/llvm/bin/clang"
ar = "<sdk>/native/llvm/bin/llvm-ar"
rustflags = [
    "-C", "link-arg=--target=aarch64-linux-ohos",
    "-C", "link-arg=--sysroot=<sdk>/native/sysroot",
    "-C", "link-arg=-Wl,--as-needed",
    "-C", "link-arg=-lvulkan",
]
```

### 3. 构建引擎库

```bash
cargo build --release --target aarch64-unknown-linux-ohos \
  -p yaobow --lib --no-default-features --features pal3,video-bink
```

（外传使用 `--features pal3a,video-bink`。）产物为
`target/aarch64-unknown-linux-ohos/release/libyaobow_lib.so`，打包进宿主 HAP 的
`libs/arm64-v8a/`，由 NAPI 层 `dlopen` 后调用 `yaobow_ohos_start(asset_dir)`。

### 4. 运行期目录约定

*   `PAL3_ASSET_PATH`：解包后的游戏资源目录（宿主在调用 `yaobow_ohos_start` 前设置；
    存档与配置位于其父目录下的 `yaobow/`）。
*   `RADIANCE_DATA_DIR`：radiance 引擎的可写数据目录（管线缓存、崩溃转储）；未设置时
    宿主桥会使用 `PAL3_ASSET_PATH` 的父目录。
*   存档位于 `<data>/yaobow/OpenPAL3/Save`（外传为 `OpenPAL3A`），
    `VkPipelineCache` 位于 `<data>/openpal3/pipeline_cache.bin`。
