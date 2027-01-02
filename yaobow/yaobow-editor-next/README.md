# Yaobow Editor Next

This standalone desktop prototype is separate from the main Cargo workspace so
GPUI and wgpu do not enter the game or existing editor's dependency graph.
Both editors use `editor-core` for installation mounting and asset indexing.
Editor Next retains its scoped archive discovery and its own Game Library settings.
The editors also share preview routing, CPU-side asset preparation, and export.
Playback controls, render targets, and GPU image lifetimes remain frontend-specific.
CEGUI layout XML opens a read-only window hierarchy and property inspector.
**Show artwork** displays the authored normal-state images at the layout's
native aspect ratio. It does not simulate text rendering, animations, or
interaction. Other XML files still open as text.

Opening a PAL4 field block's main BSP under `gamedata/PALWorld` loads the
read-only game scene with orbit controls, an entity hierarchy, and an inspector.
Standalone BSPs still open as individual meshes.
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

The editor opens to the Game Library. Choose **Add installation**, then
choose a title or use auto-detection for Chinese Paladin 3, 3 Side Story
(PAL3A), or 4. Select the game root, not a data subfolder (`basedata` for
PAL3/PAL3A or `gamedata` for PAL4 should be inside the selected folder).
For Chinese Paladin 5 and 5 Prequel, choose the exact title so the editor uses
the corresponding PKG reader configuration. For Xuan-Yuan Sword 5, Clouds of
the Han, and Clouds Faraway, choose the exact title to label the installation;
all three use the same FMB, IMD, and SFB readers. Editor Next remembers the
installation and its title. Reopen it from the
library to browse the mounted files in **Files**, or use the adjacent
**Search** tab to search by filename or path and filter by asset type. These
segmented tabs share the selection and inspector. Click an asset to open it in the
reusable preview tab, or double-click to pin it. Texture previews support PNG, TGA, BMP, JPEG,
and supported DDS encodings, with independent zoom per tab. PAL3 DDS previews
correct the atlas orientation, and SWD previews support IMD textures exposed as
`.png` entries. All supported titles share the same browser, generic previews,
and original export.

The Radiance viewport previews PAL3 and PAL3A MV3, POL, and CVD models.
Embedded MV3 and CVD animation loops automatically and can be paused or
resumed. Use the orbit and zoom buttons to inspect a model; pinned tabs
remember their camera. For PAL4 DFF models, the Animation menu lists `.anm`
clips in the model's folder. Select a compatible clip to loop
it, pause or resume with the playback button, or choose Bind pose to stop and
restore the original pose. BSP files show the static world geometry in the
same orbit viewport; placed objects, actors, and scripts aren't loaded.
Audio previews support WAV, MP3, Ogg, and SMP music. Bink movies play with their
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
textures and SWD `.png` entries can be converted to standard PNG with the
same orientation and transparency as the preview. Previewable text can be
exported as a UTF-8 `.txt` file. **Export as GLB** embeds base textures for
PAL3/PAL3A MV3, POL, and CVD models. MV3 and CVD vertex animation uses morph
weights; CVD also exports node translation, rotation, and scale channels.
POL exports static geometry. GLB does not carry CVD animated UVs, oriented
scale pivots, or external ANI tracks. PAL4 DFF export remains static and
does not export skeletal meshes or game-specific material effects.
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
