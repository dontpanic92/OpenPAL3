# PAL3 / PAL3A Windows-Only Verification Backlog

This document records the remaining verification items that cannot be completed on a macOS host because they require executing the original Windows Direct3D 9 binaries (`PAL3.exe` / `PAL3unpacked.exe`, `PAL3A.exe` / `PAL3Aunpacked.exe`, `gbengine.dll`) under Windows + Direct3D 9, or performing side-by-side GPU/audio comparisons against the original Windows game.

All clean-room static analysis, Unicorn x86 emulation oracles, portable unit tests, and macOS Vulkan live-asset tests for these subsystems have already passed.

---

## 1. MV3 Clock & x87 FPU Precision Ownership

**Related tasks:** `pal3-combat-mv3-fpu-ownership`, `pal3-combat-mv3-clock`, `pal3-combat-natural-render-clock-owner`, `pal3-combat-message-overflow-completion`

### Already verified locally (static + Unicorn)
- Complete `_controlfp` call-graph and epilogue audit of `PAL3unpacked.exe` and `gbengine.dll` (11 total sites):
  - `PAL3unpacked.exe`: 1 site (`0x5563e8` in CRT startup `0x5563de`, selects 53-bit precision).
  - `gbengine.dll`: 10 sites — CRT DLL startup (`0x100e8749`), `ID3DXEffectCompiler` ctor/dtor (`0x1004f7bc`/`0x1004f890`, constructed at `0x100342cd` and synchronously released on every exit path of `0x1003439a` at `0x100344ee`), and `ID3DXEffect` expression-evaluator context (`0x1006b71f` + 4 restore sites, synchronously balanced within `ID3DXEffect` methods).
  - Neither binary sets or resets x87 precision persistently after `IDirect3D9::CreateDevice`.
- `gbengine.dll` `CreateDevice` prefix (`0x1001a790..0x1001a929`) omits `D3DCREATE_FPU_PRESERVE` (bit 2) across all 5 vertex modes (`0x20`, `0x80`, `0x40`, `0x50`, `0x00`).
- 162 x87 actor-clock / `GetDeltaTime` / `_ftol` controls across CW `0x037f` (64-bit), `0x027f` (53-bit), and `0x007f` (24-bit) show 24 cases diverging from naive `f64` (e.g., `1/60` at rate `1.0` yields `79` ticks under `0x037f` vs `80` under `0x027f`/`0x007f`, and `0x007f` shifts the just-below-`0.5` fallback boundary).
- Native 8-slot actor message ring (7 unread capacity, reject-newest) and fail-closed `ActorAnimationError::EventQueueOverflow` handling are verified in unit and shipped-asset tests.

### Needs Windows verification
1. **Live `fnstcw` probe in a real Windows combat frame:** Confirm that after `IDirect3D9::CreateDevice`, `d3d9.dll`, the GPU driver, `Mss32.dll`, and `binkw32.dll` leave the main thread's x87 control word at `0x007f` (24-bit single precision) across `BeginScene` / `EndScene` / `Present` and MV3 `Update`.
2. **Adopt confirmed native MV3 tick profile:** Once confirmed, choose the verified x87 rounding profile for the coordinated MV3-only runtime clock (`CoreEngine` previous-render interval retention, rate-before-callback, single-pop ordering, body/tag period alignment) and evaluate whether generic overflow admission can safely replace fail-closed rejection under real loader-backed MV3 eviction and OS frame pacing.

---

## 2. Combat Presentation, Audio & Story Acceptance

**Related tasks:** `pal3-combat-validation`

### Already verified locally
- 427/427 portable combat tests on both `--features pal3` and `--features pal3a`.
- 44/44 non-oracle shipped-asset `presentation_host` tests (42 PAL3 + 2 PAL3A).
- 6/6 shipped-asset PAL3 & PAL3A combat trial integration tests (`trial_tests.rs`).
- 4/4 shipped-asset combat UI tests (`ui_tests.rs`) and 2/2 shipped-asset PAL3A UI skin & 3D pointer tests (`ui_skin_tests.rs`).
- All 28 shipped particle JPGs match native `ijl15.dll` (`IJL_BOX_FILTER`) within `max <= 2/255`, `mean <= 0.67/255`.

### Needs Windows verification
1. **Side-by-side rendered & audio comparison:** Compare live PAL3 and PAL3A battles (spell VFX quads/particles/cylinders/shocks/meteors/explosives/grids/models, Bink cues, camera tracks, damage numbers, Five-Spirit Wheel / `ImbibeNimbus` orbs, victory/defeat/flee overlays, and BGM/SFX timing) against original Windows Direct3D 9 execution.
2. **Natural-level balance & extended story-battle playthrough:** Exercise multi-act story fights, ordinary world encounters, and save/reload cycles end-to-end on real GPU hardware.

---

## 3. CVD Visual & Material Validation

**Related tasks:** `pal3-cvd-visual-validation`

### Already verified locally
- All 503 shipped CVD assets pass the decoder; frame-owned GPU snapshot isolation and all 4 alpha/cache/GPU-upload audit fixes are committed (`96735b76`, `fa0994cc`).
- Live macOS Vulkan screenshots confirm turtle deformation, linked bridge completion/restoration, Q01/b idle banner motion, M01 waterfall UV scrolling, and rotating item previews with zero Vulkan validation errors.

### Needs Windows verification
1. **Original-Windows side-by-side rendered comparison (PAL3 & PAL3A):** Compare alpha blending, lighting, material specular/emissive response, and animation speed on representative animated CVD props (bridges, gates, banners, waterfalls, chests) against original Windows rendering.

---

## 4. Gameplay Persistence & Story Progression

**Related tasks:** `pal3-gameplay-validation`

### Already verified locally
- Pickups, chests (all EXP tiers, destruction, favor penalty), native POL bounds/pitch, bee mechanics, and MSH/MOV NPC252 loading/animation (`dfd3892a`) are verified with automated tests and live macOS runs.
- Note: `we022` WAV/MP3 is absent from the shipped original data bundle (nonfatal lookup warning; no synthetic fallback added).

### Needs Windows verification
1. **Broader story/branch playthrough & rendered/audio comparison:** Verify multi-scene progression, scripted triggers/puzzles, and ambient/voice/SFX audio balance against original Windows playback.

---

## 5. Menus, 3D Previews & Non-Vulkan Additive UI

**Related tasks:** `pal3-menu-3d-previews`, `pal3-menu-native-parity`

### Already verified locally
- Save location labels (`b6152006`, 610/610 EXE oracle matches), scrolling cover credits (`458c233a`), 52-entry dream movie gallery (`9e44d71a`), inventory recommendation scoring (`233b99b1`), cover minigames (`90da2bde`), item 3D previews, and 2D `AttFrameHead` character headers are implemented and verified.

### Needs Windows verification
1. **Native 3D item preview lighting comparison:** Compare 3D item preview shading and lighting in inventory/equipment/shop menus against original Windows rendering (the `+0x4b2c` scene flag skips world traversal rather than toggling lighting).
2. **Menu visual/audio comparison:** Compare cover credits, dream gallery, minigame transitions, and inventory/system menu audio & visual polish against original Windows.
3. **Non-Vulkan additive UI backends:** If a non-Vulkan renderer (e.g. Vita/GXM or future backend) is targeted, verify additive UI blending parity there.
