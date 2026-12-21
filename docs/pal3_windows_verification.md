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
- CVD texture/transform corrections use the owned `gbengine.dll`, not another
  reimplementation: `gbImage2D` keeps TGA rows bottom-up
  (`0x1001eedc..0x1001ef50`) and expands partial-alpha RGB with
  `min(255, RGB * 255 / alpha)` (`0x1001e822..0x1001e865`).
  DDS textures bypass those conversions. The slot-5 M01 turtle (`object/wz06.cvd`)
  now uses this CVD-only decode policy without changing POL/UI texture loading
  or sharing incompatible texture-cache entries.
- The serialized CVD tree is not a transform hierarchy:
  `LoadCVDFromStream` collects descendants into one array (`0x10010c7b`),
  and `LoadCVDFile` attaches every entry to the root (`0x10010b92..0x10010ba0`).
  Rendering now preserves that flat topology. Oriented-scale quaternions also
  use the rotation track's handedness correction, matching `Update`'s W
  negation before matrix construction (`0x10011069`, `0x1001109e`).
- Local original-code execution checks every texel of the turtle's 512x512 TGA
  and 340 part/time transform samples across 23 PAL3/PAL3A assets, including
  nested parts, nonuniform oriented scale, negative scale, animated gates and
  the M01 mechanisms. Optional tests take `PAL3_CVD_TEXTURE_ORACLE` (native BGRA)
  and `PAL3_CVD_TRANSFORM_ORACLE` (native transformed origin/basis points),
  alongside `PAL3_ASSET_PATH` / `PAL3A_ASSET_PATH`. These are CPU-native
  comparisons, not matched retail Direct3D frame captures.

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
- Native Rust PAL3 title-load/System browser mouse interactions now follow original-binary evidence: a first press selects the row/preview (not hover), a second-cycle press activates, and valid loads and all saves require confirmation. Arrows scroll one row; invalid loads cannot execute. Portable tests cover confirmation/cancellation capture, long holds, the strict released-idle boundary, clock wrap, slot 36, and deferred load failures.
- Clean-room sources: `PAL3unpacked.exe` mouse clock `0x402a90`, transition table `0x402a65`, title row handler `0x455c40`, System row handler `0x4b20c0`, and title scroll helpers `0x455a20`/`0x455b30`. Unicorn execution confirms first-/second-press admission in both handlers and the clock's strict `>100ms` released-idle expiry: a 1000ms hold does not expire the cycle, 100ms released idle retains it, and 101ms expires it. The cycle is shared across pointer locations, not restricted to clicking the same row twice.
- PAL3 Up/Down navigation selects even empty/corrupt rows and scrolls the five-row viewport; Enter opens confirmation or an invalid-slot notice. Enter accepts/dismisses a modal, Escape cancels Yes/No but is swallowed by a one-button notice, and closing input cannot reach the background. The title and in-game System menu receive the same input service. Sources: browser keyboard `0x4562c0`, dialog keyboard `0x4a1b50`, initialization `0x4566c0`.
- PAL3's draggable thumb follows the original direction-dependent thresholds (`0x4568f6`): a large pointer jump advances at most one row per changed-position callback, rather than seeking absolutely. Loaded-slot selection is persisted per game after successful director construction and restored/clamped when the browser opens.
- PAL3A now has a separate 99-slot title browser: 89-pixel rows at an 88-pixel stride, first-cycle selection without row activation, ten numbered groups with Left/Right navigation, an absolute 0..94 scrollbar, and explicit load/delete buttons with confirmation. Slot 99 is selectable but reserved: ordinary title actions remain disabled even for readable metadata. Deletion targets only the application's numbered JSON save, is deferred to director update, and refreshes the snapshot without constructing an adventure director.
- PAL3A sources: row layout `0x45b5a1`/`0x45b656`, row handler `0x45bda8`, keyboard `0x45cb28`, action enablement `0x45cd1e`, scrollbar/tab/action handlers `0x45d2b7..0x45d548`, and tab/scrollbar constructor `0x45afea..0x45b166`. Portable tests cover isolated PAL3/PAL3A configurations, keyboard/pointer modal capture, selected-slot persistence, deletion bounds, reserved-slot protection, and deferred load/delete operations.
- Native selection dialogs now use the shipped `ui/flex/note` nine-slice and `ui/scene/SelPic.tga` highlight, raw option labels, GBK-byte-based panel widths, and each game's row inset. Hover selects; a first-cycle press or the game-specific confirmation key (PAL3 Enter, PAL3A Space) confirms, without synthetic number-key shortcuts. No row starts selected: PAL3 arrows need an existing selection, while PAL3A Up/Down initially choose the last/first option. Opening-frame presses/holds are captured. Keyboard selection is retained until pointer movement, and mouse activation requires a valid row rather than reproducing out-of-bounds hit quirks.
- Selection sources: PAL3 `0x436940`, `0x451980..0x451bf0`, `0x43ebe0`/`0x43f080`; PAL3A `0x43f0d7`, `0x457c68..0x457f50`, `0x446974`/`0x446d93`. PAL3's confirmation message 1007 and PAL3A's message 1008 both mean first-cycle activation in hover-selection mode; they are not evidence of different click counts.
- `DlgTime` is now an ordinary text acknowledgment prompt, not a fabricated two-option choice. Click/Space returns 1, elapsed time strictly greater than four seconds returns 0, and a simultaneous deadline overrides acknowledgment. `GetTimeSel` has independent result storage from `GetDlgSel`; fast-forward resolves timeout without fabricating a response. PAL3 uses its countdown artwork; PAL3A uses its single dialog background and gates the timer/input until its sliding opening completes. Completion remains deferred to prevent closing-input reuse.
- Timed sources: PAL3 setup/getter `0x4374a0`/`0x4374e0`, timer `0x45167b..0x4516ca`; PAL3A setup/getter `0x43f702`/`0x43f73b`, opening/timer `0x4576cc..0x457820`. Bounded Unicorn execution of both original timer branches verifies exactly-four-second and timeout-over-acknowledgment behavior. Portable renderer tests cover choice geometry, pointer/keyboard capture, missing art, deadline priority, countdown UV cropping, and PAL3A opening readiness.
- Ordinary dialog opening now follows each game's native animation: PAL3 expands from a centered 32x32 rectangle over 0.25 seconds with cosine easing, while PAL3A slides its 128-pixel background upward at 426.26 pixels/second. Nine-slice borders shrink to fit the opening rectangle. Portraits, text, indicators, and countdown artwork are withheld until the panel is ready. PAL3 timed prompts still accept input/count time during opening; PAL3A timed prompts wait for readiness.
- Both original text widgets paint an entire page in one draw call; there is no per-glyph reveal clock. Native Rust preserves that behavior rather than adding typewriter animation. Mouse **press** (including a second-cycle press), Space, or the existing controller bindings advance pages. Opening input cannot skip the first page, page changes do not reopen the panel, and completion remains deferred so input cannot retrigger scene interaction.
- Native `\p` page breaks are now interpreted instead of displayed literally. They coexist with automatic wrapping and color markup; an authored trailing `\p` produces the original empty final page. Original text setters append their own terminal `\p`. Hiding the parent dialog removes it immediately in both games; no unsupported closing animation is added.
- Animation/text sources: PAL3 dialog duration `0x450fdb`, skin update/draw `0x445170..0x4456d8`, body gate `0x4512f0`, page draw/parser `0x453200`/`0x4533f0`, text vtable `0x56b200`, hide `0x451740`; PAL3A opening/body gate `0x4576cc`/`0x45742a`, page draw/parser `0x45991f`/`0x4599e7`, text vtable `0x5591a0`, hide `0x45787c`. Bounded execution with single-precision x87 arithmetic verifies opening rectangle samples and both parsers painting complete ASCII/CJK pages in one call, stopping at explicit `\p`. Portable tests cover those rectangles on letterboxed/scaled canvases, opening-input capture, missing art, invalid deltas, explicit/automatic pages, and timed readiness differences.
- The native key tables (`0x406a49` in PAL3, `0x4084b2` in PAL3A) distinguish Space (slot 6, `0x20`) from Enter (slot 7, `0x0d`). Both ordinary dialogs use Space, but their choice lists differ: PAL3 checks slot 7 at `0x43f1d9`; PAL3A checks slot 6 at `0x446ea8`. The SCE host now forwards the correct per-game choice key.
- The cross-menu keyboard audit confirms that PAL3A's title browser checks arrows and Escape only (`0x45cb28..0x45ccd6`): neither Enter nor Space loads the selected row. Its shared Yes/No and one-button dialogs accept **Enter or Space** (`0x49bf03..0x49bf68`), unlike PAL3's Enter-only equivalents (`0x4a1bcd..0x4a1c32`). Confirmation wins simultaneous Escape; Escape alone cancels Yes/No but cannot dismiss a one-button notice. Native Rust now preserves this separate browser/modal policy instead of inferring it from choice-dialog keys.
- PAL3A's load/delete buttons are now inert, not merely gray, for empty/unreadable saves and reserved slot 99. Native enablement `0x45cd1e..0x45cd7f` disables both controls in title-load mode; the setter `0x44d15d` writes their enabled flag. A disabled click does not open a synthetic error notice, and changing to an invalid slot during a press cannot activate the old button on release. Service-side bounds and reserved-slot protections remain in place.
- Bounded original-binary execution verifies the shared modal acceptance/priority matrix, PAL3A browser Enter/Space/Escape behavior, and both action-enable flags for readable/unreadable/reserved slots. Portable tests exercise those policies, pointer capture, disabled presses, and actual title-director input forwarding with deferred Space-confirmed load/delete operations.

### Panel keyboard and reentry audit
- Inventory Left/Right selects one of six categories without wrapping. Up/Down browses the filtered list and keeps selection in its twelve-row viewport; either initial arrow selects row zero. Enter activates an explicitly selected row, not the automatic detail preview. Selection precedes activation when an arrow and Enter arrive together. In native item-target mode, PageUp/PageDown cycles active party members, Space applies the item through the existing guarded/repeat-use path, and Escape cancels before closing the menu. Enter is not a target confirmation key.
- Equipment Left/Right follows all six native slots: weapon, clothing, hat, shoes, first accessory, second accessory. PageUp/PageDown wraps across active roles, skipping absent members and exposing the fifth portrait. Up/Down selects bag entries; Enter performs the same eligibility-checked swap as the pointer action. Role/slot changes discard stale bag focus, scroll, and description position.
- Magic Left/Right follows the native visible order: Skill, Feng, Lei, Shui, Huo, Tu, Suang, Combo. Logical data-service category IDs remain unchanged. PageUp/PageDown cycles active roles; Up/Down browses the catalog with viewport tracking. Casting remains unavailable: browsing or pressing Enter/Space cannot mutate magic, resources, or inventory.
- Reentering Inventory/Equipment/Magic, including switching toolbar tabs, selects the first active role and first category/weapon slot, clears list focus, resets scroll/descriptions, and cancels pending item use. A detail preview alone does not grant keyboard action focus. Category changes also clear focus, including repeated directional input at a clamped boundary.
- Sources: main Inventory keyboard `0x49ff90..0x4a00ab`, Equipment `0x4970b0..0x4971d9`, Magic `0x48ee60..0x48ef79`; shared normal-list selection/action `0x43f228..0x43f355`; Equipment filter dispatcher `0x494d70` and underlying raw-category filters `0x40d010`; reentry initialization `0x49ac3e..0x49ac60`, `0x494787..0x4947dd`, `0x48a13c..0x48a163`. DirectInput scan-code lookup base `+0x1030` (`0x40243b`/`0x402649`) and assignments `0x4029ed`/`0x402a1f` identify PageUp/PageDown; logical input slots 10/9 carry those keys. Bounded execution verifies category bounds, active-role wrap/priority, initial list selection, and same-frame selection-before-activation.
- Correction to the previous audit: `0x46adf0`, `0x46f3d0`, and `0x474990` belong to assistant/shop screens, not these adventure panels. Their Enter/Space policies must not be copied into Inventory/Equipment.
- The cover's concrete sprite-button vtable `0x56b018` uses input handler `0x43b1e0..0x43b3dc`: it tests pointer hit/alpha and mouse state, not arrow/Enter/Space shortcuts. The movie/minigame parent updates (`0x457020`, `0x454560`) manage playback and child traversal rather than adding list confirmation keys. No synthetic cover/gallery arrow or Enter/Space activation was added; the existing Escape back/stop convenience is retained.
- Gallery show callbacks (`0x45708e`, `0x4545ae`) refresh unlocks and clear transient playback/action state. Native Rust now refreshes browser/gallery snapshots and clears queued intents/captured controls on director reactivation, stops intro/gallery video on deactivation, and captures held cover input until release. Skipping the intro, leaving a browser, or reactivating a pressed cover button cannot click through into New Game. Tests cover a fresh click immediately after browser cancellation as well as a continuously held click.
- Portable regressions cover both isolated game configurations, panel list/category/role boundaries, same-frame actions, stale/empty selections, target cancellation, equipment eligibility, read-only data, cover/gallery inert keys, video lifecycle, deferred intents, and reentry capture. Platform/input-service tests cover PageUp/PageDown press, hold, and release forwarding.

### Remaining native UI parity implementation
- **Field Magic:** Ordinary HP healing, 洒金笺, the 五毒归元 poison cure, and standalone revive spells are implemented in both titles. Compare targeting visuals, confirmation cadence, and sound against the originals on Windows.
- **Other gameplay-backed controls:** Formation is implemented in both titles: keyboard and pointer select the leader and assign adventure slots 1–6, occupied slots swap, and live adventure follows the selected leader. PAL3 Sword cultivation now has native `EquipFlag`/`PurgeFlag` artwork and the positive/lunar mode toggle (`0x4a968d`, `0x4a96e5`, `0x4ac395`, `0x4ac3f6`); default mode is positive and the default element is wind. The native five-element perfect/positive/lunar flags are persisted separately (`0xde5f98`/`0xde5fa0`/`0xde5fa5`). The side action requires weapon `6603`, item `6408`, matching mode, and an uncompleted side (`0x4ae010..0x4ae1a6`). Stock categories `7/11/12/13/9` now support add/remove, native GDB `0x270` cost and 300 cap; cancellation restores stock. The native `0x4ad540` outcome consumes one `6408` only on result zero, records the matching side, and leaves stock unchanged on failure/result one; pending `-1` is not an outcome. The Yes/No confirmation now produces the live `0`/`1` handoff; native confirmation and failure flag transitions are `0x4aaa55` and `0x4ad9fd`. Shipped J131 source `512×256` and destination `128×256` now drive native five-step pixel updates on the Sword POL, with flare/star particles; rendered Windows comparison remains separate. Both titles' Handbook Left/Right now page unlocked GDB records, not the six category tabs (PAL3A `0x47f930..0x47f96a`, notifications `0xa00604`/`0xa00605`). Names, descriptions, native stats and spell names are wired; role-model previews use native `z1` and title-specific scale, with rendered comparison still separate.
- **PAL3A gameplay integration is selectively enabled.** `GlobalState::menu_state` supplies the selected title's database; PAL3A enables Status, Inventory, Equipment, Magic (ordinary HP healing), Formation (leader/slot editing), RWTS (read-only), and System. The native PAL3A toolbar has RWTS instead of PAL3's Sword/Handbook entries; JusticeBook artwork is under `ui/subgame/justicebook`. PAL3A's SCE AddItem (`0x43e655`) grants linked accessories `8152..=8157` for `6119..=6124`, plus `6427` for `6123`; `6646` grants `8158`. SCE RemoveItem (`0x43e8c7`) removes one copy and clears that ID from equipped slots; unlike PAL3, it does not remove linked accessories. Bag insertion/removal (`0x40c7dd`/`0x40c7ec`, unpack DLL `0x10007340`/`0x10007380`) caps only existing stacks at 99 and removes stacks at zero. Native PAL3A starting stats and growth are `0x40ab1d..0x40b38a` / `0x409e94..0x40a059`; spell books use the same IDs as PAL3 (`0x496e7b..0x497132` / `0x4977f1..0x497b8d`). Encounter helpers share the 60-second timer (`0x40f1b9`, `0x40bf9a..0x40bfd9`). Earth Pearl uses procedure `1601` and excludes M08/M10/M11/M18; M02 is blocked only when `g_story == 0x29b94`. The shipped `init.scs` names `g_story` at index 0 (SCE operand `-32768`), and native `0x496763`/`0x4969f3`/`0x4972b9` look it up by name. Bee uses the same `_ylf_%s_%s` procedure format (`0x40f439`) and SCE opcode 154 (`0x440f2a`); `DXA` is shipped in both titles. PAL3A's treasure mouse is unavailable: native kind-5 eligibility returns false (`0x496e76`) and its use branch is a no-op (`0x4977e8`).
- **PAL3A stat SCE and chests:** `FullRoleAtt` (`0x43e5e4` → `0x40c6e2`) and `FullTeamAtt` (`0x440f0b`) restore HP/Qi/MP. `AverageLv` (`0x440c3a`) consumes only the role and uses offset zero. The shipped SCN archive has 34 kind-26 chests and no kind-28 hazards; the shared hazard path is enabled without an authored PAL3A fixture. Chest opening (`0x432139`) uses two native role/color thresholds, with immediate destruction possible; reward selection (`0x432733`) uses role/category chances and 0/3/5/10% of the next-level EXP gap. `0x4326ef` computes gained levels after the EXP grant.
- **Remaining presentation audit:** this input pass is not an exhaustive visual parity sign-off. Dialog opening and whole-page text behavior are implemented; typewriter reveal and animated closing were ruled out by original-game evidence. Final font metrics, portrait/text placement, animation cadence, countdown skin rendering, and original 1024-pixel PAL3A artwork selection still need rendered comparison.
- PAL3A browser decorative/header placement from `UIPos.pos`, exact localized notice wording, and fine-grained scrollbar/text/sprite presentation still need comparison; the interaction implementation is not a claim of pixel-perfect visual parity.

### Needs Windows verification
1. **Native 3D item preview lighting comparison:** Compare 3D item preview shading and lighting in inventory/equipment/shop menus against original Windows rendering (the `+0x4b2c` scene flag skips world traversal rather than toggling lighting).
2. **Menu visual/audio comparison:** Compare cover credits, dream gallery, minigame transitions, and inventory/system menu audio & visual polish against original Windows.
3. **Non-Vulkan additive UI backends:** If a non-Vulkan renderer (e.g. Vita/GXM or future backend) is targeted, verify additive UI blending parity there.
4. **PAL3A task journal (RWTS):** Compare artwork, text layout, sounds, transitions, and scrollbar interactions on Windows. RWTS is separate from the JusticeBook. The inspected installation did not contain the optional `ui/task/taskNNN.JPG` images referenced by the native executable; check other retail layouts before assuming they are unavailable in every release.
5. **PAL3 smelting:** The staged Yes/No flow, timed grant, return to the parent screen, and Chat-only continuation follow the PAL3 executable trace. Compare exact row order, parent artwork placement, typography, prompt animation and pacing, sound, and 3D preview framing against the original Windows screen. PAL3A's smelting opcode remains a stub.
6. **PAL3 Encampment:** The pointer motion, stopped-angle payout, affirmative acknowledgement, HP/MP meter fill, and table exit guard follow the retail routines. Compare rotation and meter cadence, exact keyboard and mouse button edges, status text and layering, button placement, and UI sounds on Windows. The executable references `DlgBackground.tga`, which is absent from the inspected PAL3 CPK; OpenPAL3 uses the shipped Yes button and localized notice without a substitute dialog background.
7. **PAL3 HockShop investment:** Entry and No/Yes transitions follow `0x523820` and `0x5249d8`. The shipped frame, track, thumb, and buttons use the native rectangles. Compare font metrics, overlay layering, pointer behavior beyond the track and at the endpoints, and draft-update/confirmation sounds on Windows. The host tracks horizontal motion while captured and clamps to the track; it does not reproduce the original cursor restrictions or add unverified audio. PAL3A's opcode 103 remains a native stub.
8. **PAL3 HockShop Sale:** The HSL-backed operating screen (`0x51f1b0`, state 2) selects Sale (state 3, `0x51f383`) or Buy (state 4, `0x51f790`). Sale stages counts, then Yes (`0x475fc0` → `0x474c80`) settles all six category subtotals and returns to state 2. No (`0x477ea6`) clears without leaving; Exit (`0x477dfd`) discards and returns. Neither return invokes opcode 103's operand, unlike DealIn (`0x51fb73`). Rest (`0x51fc83`) exits without calling it. MelonCutting and Exhibit still need operating-screen parity work. Yes/No/Exit use the shipped sprites and native hit rectangles. The host exposes all six lists (the sixth native selector's event ID is zero), scrolls with the wheel or thumb, and uses fixed one-step quantity controls instead of the native row-relative widgets and held repeat. Compare font metrics, layering, category switching (especially Equipment), mouse edges/repeat, and transition sounds on Windows; no new audio behavior is assumed.
