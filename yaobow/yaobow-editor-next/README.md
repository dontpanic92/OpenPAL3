# Yaobow Editor Next

This standalone desktop prototype is separate from the main Cargo workspace so
GPUI and wgpu do not enter the game or existing editor's dependency graph.
The pinned GPUI revision requires Rust 1.100. Editor Next uses GPUI's Vulkan
renderer by default on macOS, Linux, and Windows.
No Cargo feature flags or backend environment variables are required.

```sh
rustup toolchain install 1.100.0 --profile minimal
bash yaobow/yaobow-editor-next/run.sh
```

Use Git Bash on Windows. Install Vulkan drivers and the Vulkan loader, plus
`glslc` for Radiance's shaders. On macOS, install MoltenVK as well (for
example, `brew install vulkan-loader molten-vk shaderc`). On Linux, also install
development headers for ALSA, udev, and the Wayland/X11 and font dependencies
required by GPUI.

Use the launcher rather than building the unpatched manifest directly: it
applies `gpui-vulkan.patch` to the pinned GPUI revision under `target/vulkan/`.
It also applies `gpui-kit-compat.patch` to adapt GPUI Kit 1.2.0 to the pinned
GPUI API. Both use the same patched GPUI
checkout; Kit's alternate GPUI Fast backend is not built.
It does not modify the source lockfile or the existing editor. The viewport
requires Vulkan and does not fall back to Metal, OpenGL, or D3D11.

The editor opens to the Game Library. Choose **Add PAL4 installation** and
select the game directory containing `gamedata`. Editor Next remembers the
validated installation in its own application settings. Reopen it from the
library to browse the mounted files in **Files**, or use the adjacent
**Search** tab to search by filename or path and filter by asset type. These
segmented tabs share the selection and inspector. Click an asset to open it in the
reusable preview tab, or double-click to pin it. Texture previews support PNG, TGA, BMP, JPEG,
and supported DDS encodings, with independent zoom per tab. Open a PAL4 DFF to
see its model and textures in the Radiance viewport. Use the orbit and zoom
buttons to inspect the model; pinned tabs remember their camera. The Animation
menu lists `.anm` clips in the model's folder. Select a compatible clip to loop
it, pause or resume with the playback button, or choose Bind pose to stop and
restore the original pose. BSP files show the static world geometry in the
same orbit viewport; placed objects, actors, and scripts aren't loaded.
Audio previews support WAV, MP3, and Ogg. Bink movies play with their
first audio track when present. Switching tabs pauses playback. Open ANM
files to inspect their actions or AMF files to inspect their event timing.
Common text files such as INI, TXT, Lua, and XML open in a read-only editor
with line numbers, search, and copy. The
preview supports UTF-8, BOM-marked Unicode, and GBK files up to 512 KiB.
Other assets show metadata.

If a model cannot be displayed, the preview distinguishes a GPU upload
failure from a mesh with no drawable geometry or valid bounds.

Use the theme menu at the top right of the library or workbench to switch
between GPUI Kit's Default Light, Default Dark, and its additional palettes,
such as Catppuccin, Solarized, and Tokyo Night. The editor starts in Default
Dark until you choose a theme, and remembers your choice across restarts.
Drag the dividers to resize the Files/Search, preview, and Inspector panes.
The preview tab menu shows
tabs that do not fit in the strip. Hover over a preview control for its
tooltip. **Files** uses GPUI Kit's virtualized tree with keyboard navigation,
expandable folders, and a visible scrollbar when the tree overflows.
**Search** remains a flat virtualized list. Model
previews render through Radiance's shared Vulkan viewport.

Use the inspector's **Export** menu to copy the selected asset as-is with
**Export Original…**, including files inside CPK archives. Supported non-PNG
textures can be converted to PNG, and previewable text can be exported as a
UTF-8 `.txt` file. Static PAL4 DFF models export to a self-contained `.glb`
with their frame transforms and embedded base textures. Skeletal meshes,
animation, and game-specific material effects are not exported.
Export does not overwrite existing files
or write into registered game installations. Browsing, previewing, and
exporting do not require a project.
Opening an installation and exporting a file show a modal progress dialog
without moving the workbench layout.

The `--smoke-window` Vulkan viewport shows a textured cube from an orbiting
Radiance camera.
Radiance borrows the host Vulkan device and records the scene into the exact
wgpu-owned RGBA image that GPUI samples in its retained surface batch. Its
initial uploads and draws use GPUI's queue; there is no second device, texture
copy, pixel readback, or per-frame CPU wait. A tracked wgpu pass initializes the
image and establishes its attachment layout before the raw pass; GPUI's
sampling transition makes the raw write visible.

The prototype uses one Radiance frame slot. If the preceding submission is
still in flight, GPUI samples the previous image rather than waiting. Once
retired, the slot can be reused or rebuilt at the new backing-pixel size.
On resize, model textures are re-uploaded from the preview's cached asset
bytes without rereading the archives. Teardown can wait for outstanding work.
The bridge currently supports basic offscreen rendering with uploads during
initialization, not arbitrary gameplay effects or streaming assets.

Set `YAOBOW_VIEWPORT_DIAGNOSTIC=1` when running the launcher to compare against
the original alternating red/blue `ash` clear, without using Radiance.

To check startup, resize, and close on a graphical desktop:

```sh
RUST_LOG=warn,gpui_renderer_wgpu::wgpu_renderer=trace \
  bash yaobow/yaobow-editor-next/run.sh --smoke-window
```

The smoke command resizes the window to 800 × 480 logical pixels and closes
it. On macOS the renderer also traces the Vulkan frame dimensions.

## Standalone Vulkan probe

`--probe-vulkan` is a separate, headless smoke check: it requests Vulkan only,
submits a clear into a sampleable wgpu texture, and waits for completion without
reading pixels back. On macOS it needs a discoverable Vulkan loader and MoltenVK
ICD, such as the Homebrew `vulkan-loader` and `molten-vk` packages:

```sh
bash yaobow/yaobow-editor-next/run.sh --probe-vulkan
```

The standalone probe does not exercise window presentation or texture handoff.
