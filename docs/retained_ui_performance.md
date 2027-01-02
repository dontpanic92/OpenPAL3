# Retained UI release performance

The Phase 5D baseline used an isolated, test-instrumented release export of
`917ab653b94009f9153c27c4bee39bb7c79df69f` with pinned submodules, on macOS
arm64 (`Mac17,3`, Rust `1.95.0`). These measurements predate the Phase 6 fixes.

Each case warmed up for 256 iterations, then ran seven batches of 1,024
iterations. Preparation was measured separately from replay of the same
already-prepared frame. Timing and thread-local allocation counts were
collected in separate passes. Each cell is **median microseconds / allocation
requests / requested bytes per frame**. Allocation requests include successful
allocations, zeroed allocations, and reallocations; bytes are not live heap.

| Screen | Prepare | Paint off | Paint inspected | Paint highlighted |
| --- | ---: | ---: | ---: | ---: |
| PAL3 System Save/Load | 3.87 / 102 / 5,885 | 1.85 / 31 / 4,398 | 2.87 / 58 / 9,270 | 2.80 / 58 / 9,270 |
| PAL4 Combat Magic | 14.66 / 265 / 106,268 | 3.02 / 42 / 293 | 6.78 / 127 / 26,362 | 6.84 / 127 / 26,362 |
| PAL5Q Music Gallery | 1.32 / 33 / 1,074 | 0.25 / 0 / 0 | 0.93 / 18 / 2,997 | 0.90 / 18 / 2,997 |

PAL3 used synthetic slots without the retail skin; PAL4 used the stock Magic
layout with synthetic spell rows; PAL5Q used synthetic track lists and a
recording sprite resolver. These are warm CPU-side recording-host measurements,
not live frame times. They exclude GPU work, the inspector window, HTTP
serialization, and cold asset decoding. PAL4 exercises its agent inspection
publication path; PAL3 and PAL5Q collect compositor snapshots directly.

Preparation cost more than replay in all three fixtures. Inspection added
allocations; resolving and drawing the highlight added none beyond inspection.
Timing differences between inspected and highlighted replay were too small to
quantify highlight cost reliably. PAL3 preparation had the widest batch range
(3.82 to 6.00 microseconds). Compare like fixtures and measurement boundaries;
the baseline is not a cross-game ranking or evidence of a speedup.

## Minimal text atlas

The game runtime defaults to the minimal atlas: no eager CJK or Lucide icon
baking, with text served by the bounded glyph cache. Set
`YAOBOW_MINIMAL_IMGUI_ATLAS=0` before launch to restore the full baked atlas.
The editor still defaults to the full atlas; `YAOBOW_MINIMAL_IMGUI_ATLAS=1`
opts it into the minimal path. `YAOBOW_CACHED_UI_TEXT=1` enables the cache
even with the full atlas. The Vulkan and VitaGL paths allocate up to four
512×512 Alpha8 pages (1 MiB of texel data, excluding driver overhead and staging).

With caching enabled, retained surfaces and the immediate UI facade use
font-outline metrics for text measurement and drawing. This includes wrapped
text, positioned outlines, buttons, checkboxes, sized selectables, combo previews, and
explicit progress labels. The controls still use native ImGui input and
paint their labels in the owning window. PAL4 dialog pagination uses the same
advances as its positioned text, regardless of what ImGui baked. Direct
ImGui widgets outside these paths still draw from the baked atlas.

The dynamic cache rejects clipped glyphs before admission and protects visible resident glyphs for the
current run. When no page can be recycled, it draws a question mark in the
affected ink bounds without changing the layout. This uses one lazily
allocated 8×9 Alpha8 texture in addition to the page budget; the
`ui.glyph_atlas_pressure_replacements` counter tracks drawn substitutions due
to full pages. Vulkan lets ImGui choose a compact width for the minimal baked
atlas. Cold runs across one ImGui frame share a lazy upload batch, separate
from scene uploads. It submits before UI recording (with an
early flush if the staging limit is reached). Warm frames do not open a
glyph upload batch. Backends without upload batching still upload directly.

For single-frame samples, launch with `RADIANCE_PERF=1 RADIANCE_PERF_INTERVAL=1`
and inspect the `perf frame=…` log lines. `ui.glyph_upload_submissions` counts
actual Vulkan glyph queue submissions, not glyphs or staging copies.
`ui.glyph_atlas_evicted_glyphs` counts discarded entries, while
`ui.glyph_unavailable_replacements` and `ui.glyph_atlas_pressure_replacements`
count visible substitutes. `ui.baked_font_atlas_texel_bytes` and
`ui.glyph_atlas_texel_bytes` report baked RGBA8 and dynamic Alpha8 texture bytes,
respectively; neither includes staging or allocator overhead.

In bounded macOS/MoltenVK retail probes, PAL3 and PAL4 each uploaded a
32,768 × 8,192 full startup atlas (1 GiB) versus a 1,024 × 1,024
minimal startup atlas (4 MiB). Separate minimal runs recorded a
1,024 × 2,048 atlas (8 MiB) after registering game fonts in both titles.
These are RGBA8 texel sizes, not resident VRAM or peak allocator usage.
The full runs did not reach a second upload within the probe window, and
the retail screenshot requests timed out. These probes do not establish
comparable startup latency or visual parity.

The headless Vulkan regression reads back visible pixels for wrapped CJK
and a replacement glyph with eager CJK disabled. It also checks one cold
glyph upload submission and no additional submission on warm replay.

For follow-up retail measurements, compare full and minimal runs using the
same display size, DPI and game font. Record startup and peak font
texture bytes, startup time, cold first-dialog time, cold/warm inventory
scrolling, and glyph upload submissions, evictions and pressure per frame.
Check visible glyphs, wrapping and pagination on retail PAL3, PAL4, PAL5 and
PAL5Q screens; headless draw-command checks do not replace retail captures.

On Vulkan, retained additive, cutout, and dissolve sprites inherit the
submitting surface's clip and draw in order with ordinary sprites and text
on that surface. The explicit legacy overlay calls still draw before or
after the retained and window draw lists, as requested by their callers.

## UI backend boundary

Game UI uses the scoped surface and window APIs on `UiManager`. New retained
custom painters use `UiTree::paint_frame_scoped` (or `present_tree_scoped`
when collecting inspection), drawing in node-local coordinates on the
supplied scope rather than capturing the manager. `ImmediateUi` is a
migration facade; extend it only when an existing screen cannot migrate
without a missing capability.

The scripting and editor adapters borrow an active ImGui frame through
`radiance::imgui::backend::with_current_ui`; the raw frame reference cannot
leave that callback. Raw frame-driving, context and immediate-mode test
helpers are available through the engine and scripting crates' `test-support`
features, enabled by dev-dependencies rather than by game builds.

Video decoders publish opaque frame handles, and glyph layout returns
renderer-local atlas bindings. The ImGui adapters translate these handles
to draw-list texture IDs; production game crates do not depend directly on
ImGui. Linux CI enforces that dependency boundary.

The browser WebGPU backend uses the same minimal game atlas and uploads
dynamic glyph coverage into single-channel `R8Unorm` pages. Its ImGui
adapter samples those pages as white with coverage in alpha. WebGPU does
not yet implement the ordered special-blend commands used by Vulkan.
