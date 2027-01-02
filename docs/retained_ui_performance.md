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

## Experimental positioned text atlas

Set `YAOBOW_CACHED_UI_TEXT=1` before engine startup to exercise the bounded
atlas for positioned `IUiHost` text. On hosts without a configurable
process environment, a development harness can call
`ImguiContext::enable_cached_text` before the first frame and before registering
game fonts. The Vulkan and VitaGL paths allocate up to four 512×512 Alpha8
pages (1 MiB of texel data, excluding driver overhead and staging).

Positioned text uses font-outline metrics without baking glyphs for layout.
`IUiHost::text`, `text_with_font`, `button`, and `button_enabled` also use
the cache for non-ASCII text in the current ImGui window. ASCII text
and button labels still take the native ImGui path.
`IUiHost::text_at` and `text_at_small` likewise cache non-ASCII text using
their existing large and small game font selections.
This includes captions in PAL5/PAL5Q retained canvases, including the
foreground PAL5Q gameplay difficulty picker, and text in PAL5/PAL5Q's
system menu and choice prompts. Those menus still use native ImGui controls
for layout and input; their cached labels paint on the owning window's draw list.
PAL4 native dialog pages, choice labels, and hint notices also use the cache
on their foreground layer, retaining the baked font's advances when available
to preserve native pagination.
Direct ImGui widgets still need the legacy atlas. The dynamic cache rejects
clipped glyphs before admission and protects visible resident glyphs for the
current run. When no page can be recycled, it draws a question mark in the
affected ink bounds without changing the layout. This uses one lazily
allocated 8×9 Alpha8 texture in addition to the page budget; the
`ui.glyph_atlas_pressure_replacements` counter tracks drawn substitutions due
to full pages. Cold glyph uploads are synchronous; measure first-use frame
stalls separately from warm frames.

On Vulkan, retained additive, cutout, and dissolve sprites inherit the
submitting surface's clip and draw in order with ordinary sprites and text
on that surface. The explicit legacy overlay calls still draw before or
after the retained and window draw lists, as requested by their callers.
