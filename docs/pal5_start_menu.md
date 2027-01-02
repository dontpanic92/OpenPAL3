# PAL5 and PAL5Q start menus

Launch with `yaobow --pal5` or `yaobow --pal5q` and point each game at its own retail installation. Both use the same menu director and shared panels. PAL5 keeps its original intro and animated model backdrop. PAL5Q uses its own title artwork and font, a five-tab soundtrack gallery, and its own save directory. Returning from the soundtrack gallery resumes the Prequel's title track (299).

For local UI debugging, launch with `YAOBOW_UI_INSPECTOR=1 yaobow --pal5q` and open **Music**. Select a node in the hierarchy to outline it, or choose **Pick widget** and click a visible part of the gallery outside the inspector. The pick consumes the click without activating a control. The inspector includes the gallery panel artwork and controls, but not the title scene behind it, and does not require the agent server.

PAL5Q's `SETable.tb` effect 943 supplies the opening flash layers and their start times, then hands off after 16 seconds to effect 944, which supplies the harbor logo, glow, and reveal layers. Effect 944's type-9 command with argument 0 opens the root dialog at 3.55 seconds (`0x7b4b9a`–`0x7b4e4b` → `0x90ffb0`). The earlier type-9 command at 0.5 seconds has argument 1 and takes a different path. The root becomes interactive as its fade starts; all seven buttons fade together at final size. Retail starts at packed alpha 0, adds `trunc(max(1, delta_seconds × 254))` on each subsequent update, and stops at 254 (`0x8564af`–`0x8564c1`, `0x915d30`–`0x915de2`). Live retail samples confirmed the zero-alpha opening and per-update steps of 1, 2, and 3. Yaobow reads the open cue and uses that same update rule rather than a fixed fade duration. The retail button row puts Music before History, matching the widescreen XML; the standard XML's reversed slots are normalized to that order. PAL5 still uses its own title timeline.

The retail fade trace matches the packed-alpha rule on 212 consecutive updates, including deltas of about 5.24, 10.49, and 15.73 ms. A separate synchronized trace records effect 944's open callback, the root fade updater, dispatched Win32 mouse messages, and the New Game callback (`0x913520`). At a measured 10.49 ms update, a press dispatched immediately before the cue shared the cue's game-clock timestamp but never reached the button's down handler; its release after the cue did not activate New Game. At both the natural cadence and a paced cadence (62.91–68.16 ms around the cue), a fresh press dispatched after the cue and before the first fade increment reached the down handler at packed alpha zero and activated on release. The paced run likewise rejected a press that straddled the cue. Yaobow gates Prequel pointer input on whether the root was already open when that update began, not on draw alpha: the cue update keeps button alpha at zero without capturing pre-cue input, and the following input pass can capture a fresh press. The installed port regression steps at exactly 10 and 50 ms; it does not assume the retail timer produces either exact delta.

On the settled retail title row, the arrow keys did not move focus, and Enter and Space did not open New Game. Pressing New Game without releasing did not start the transition; neither did releasing outside it or pressing outside and releasing over it. A press and release on New Game opened the difficulty picker. Yaobow matches the root-row keyboard and mouse behavior for PAL5Q; PAL5's keyboard navigation and Yaobow's existing controller bindings are unchanged.

Both titles read the startup flash cue and lifetime from composite 976 in `SETable.tb`. Each schedules flash 37 at time zero. PAL5 plays four cards and hands off after the authored 21 seconds, including the final black hold: retail creates 976 at `0x81fe99`–`0x81fea5`, and its completion handler starts 943 at `0x7b3233`–`0x7b3353`. PAL5Q plays five cards at approximately 30 fps, with the last still visible around 23 seconds and the black hold ending at 26 seconds. In Yaobow, Escape during the cards starts the opening logo sequence in either title. PAL5 retains its Space, left-click, and controller Back shortcuts.

In Yaobow, Escape during the opening logo sequence starts effect 944 at time zero. Its flash 32 starts with the screen fully white in both titles, then the rest of the reveal plays, including the normal root-open cue and button fade. Escape does not skip the reveal itself. Adding Escape to PAL5Q is a Yaobow convenience: in the tested Prequel retail build, Escape, Space, Enter, and left-click did not skip the startup cards or the partially revealed logo. The retail effect completion handler enqueues effect 944 when 943 ends (`0x7b9e07`–`0x7b9f56`).

A separate direct-to-title route loads map 9999 and creates a fresh effect 944 in both games. PAL5 `global.Restart` (`0x87c110` → `0x87c0f0` → `0x82b770`, effect creation at `0x82b9b3`) is called by `m038_8.lua:84`. The Prequel export (`0x8bc140` → `0x8bc120` → `0x861ec0`, effect creation at `0x86215b`) is called by the final story script `m045_1.lua` after updating the cycle. Yaobow handles the restart after the current Lua tick, retires the story scenes and audio, and rebuilds the current title with effect 944 starting from its first phase. The Prequel retains its persisted cycle and continuous harbor water clock. Neither startup cards nor opening effect 943 play on this route; the authored effect-944 root-open cue still controls when the buttons become available.

PAL5Q composites flash effects in playback order, sorting authored layers only within each effect. The black matte (279) uses normal alpha and draws before the lettering (280). Mode 3 fades in the crystal, ornaments, and portrait by remapping source alpha against a falling threshold; mode 4 also multiplies by a separately sampled mask. The seven root buttons draw after the logo effects, so the glow does not tint their black plates.

The moving shine (sprite 10783) shares effect 279 with the matte. Its exported rectangle encloses an already-rotated sprite: the authored source size and scale give the quad before rotation. In a retail 1280×720 shine draw, the top edge was about 934 pixels long, matching the unrotated width times the title scale. Rotating the enclosing box again made the glow leak below the matte in Yaobow. The Prequel title now rotates the original quad about the exported center, without changing either layer's blend mode.

The retail dissolve starts at threshold 1.0. On each later flash update, it advances the integer clip age in milliseconds, subtracts that age times `0.0001` times the authored track rate, and clamps at zero (`0x638735`–`0x638812`). The draw copies this threshold at `0x638a6b`. Two isolated retail captures injected exactly 10 ms or 50 ms into the first crystal's flash updater, leaving the global title clock and input unchanged. At 400 ms of **clip age**, the draw thresholds were `0.8713726` and `0.9717647` respectively. The 10 ms run first hit zero at 1.130 s; the 50 ms run was effectively zero at 2.500 s and hit exact zero on the next step. The previous 144 Hz approximation gave roughly `0.815` at 400 ms regardless of step size. Yaobow now advances each Prequel dissolve on actual title updates and tests those retail samples. The capture measures the flash-local draw threshold, not wall-clock pacing of the whole intro; the root button gate and PAL5 flash timing are unchanged.

The installed PAL5Q Vulkan regression reads back the presented frames to check that the opening lettering survives the matte, the transition flashes white, and the flash clears to reveal the harbor. Set `PAL5_TITLE_CAPTURE_DIR` to an existing directory to save those frames for comparison.

The harbor setup loads map 9999 (`jiemian`) with fog disabled. Effect 944 references model and animation 13528 (`CAMW_BTHM_matou`) at `(7316, -27, 4275)`. The retail camera-effect update (`0x67fb23`–`0x67fbe6`) copies the first atomic's animated frame matrix onto the main render camera and applies the effect placement. It does not use the DFF camera record or lens. The title entry (`0x861f20`) starts at a vertical view-window tangent of `0.375`, but live retail camera samples show it widens to `0.80625` before the harbor is visible. That gives a horizontal tangent of `1.43333` at 16:9; the clip range stays `10..5000`. The map's `envinfo.env` selects skybox 28001 (`_skybox_mingzhouhh`). The older `Model/load/jiemian*` files are also shipped with PAL5Q, but are not its title backdrop.

The Prequel lens change is authored in `SETable.tb`. Type-14 commands with argument 1 set the view-window multiplier as a percentage of the default, not an angle in degrees (`0x7b4a12`–`0x7b4ad0`). The next camera update applies the multiplier to `0.375` and derives the horizontal tangent from the render aspect (`0x5752a1` → `0x57fda0`). Composite 943 requests 170% at local time zero (vertical tangent `0.6375`); 944 requests 215% at zero (`0.80625`) and resets to default just before the end of its authored lifetime. Both set commands have zero ramp time. The existing live capture confirms the 944 value, not the hidden 943 value. Yaobow reads both phases' cues and applies them on their effect clocks, including direct entry to the harbor.

PAL5Q loads the harbor gull carrier as an ordinary NOD prop, not as a title effect. `jiemian_1_0.nod` places role 13122 (`EXY_HJ_hoqx01`); the native prop constructor reads the role from the placement (`0x8427a7`–`0x8427db`) and starts clip 0 when the clump has animations (`0x759309`–`0x759333`). Its `role_02.bin` record mounts three gull variants on nine sockets. The native child setup reads the signed clip ID at attachment offset `+8` and starts it only if it is nonnegative and the child's role permits autoplay (`0x53a2a3`–`0x53a2b9`, `0x53a3b5`–`0x53a417`). Yaobow's shared `Pal5Scene` NOD prop loader now initializes socketed map props directly for both gameplay and title scenes, reading the mounts and wing clips from that role data and hiding the socket helpers. PAL5's effect-driven cranes remain on the title effect path.

PAL5 assembles its backdrop from the type-3 rows in `Config/SETable.tb`, not from the `jiemian` NOD. The native startup creates composite 943 (`0x7b3353`), which hands off to 944 (`0x7b34a7`); both reference 746 and use the native origin `(100, 200, 300)`. Effect 746 supplies the landscape, clouds, secondary model, and four crane carriers, including their initial transforms. Its meshes and clips resolve through `role_01.bin`; the cloud clip remains explicit because its role has no animation group. Carrier 7003 lists seven attachments, including two entries on socket 7. Both titles share the bird-attachment playback and hide carrier geometry.

Only PAL5's main composite 944 also references effect 970. It layers two animated copies of role 10356 (`EXJ_jieman_bolang1`, in `role_02.bin`): one starts immediately at alpha 155, and the other starts after 2 seconds, sits 5 units lower, and fades from 0 to 155 at 4.666 seconds and back to 0 over each 9.332-second cycle. A live main-phase sample confirmed both instances, their relative height, and their different opacities. Yaobow reads phase membership, placement, clip, scheduling, and color keys from the assets; the prelit wave mesh receives the sampled tint with scene fog intact. Exact retail pixels and sub-frame spawn timing have not been compared. Neither Prequel title composite has model-effect rows, so Prequel continues to build its backdrop from the harbor map.

The PAL5 crane scheduler uses the local age of effect 746, not time since the first visible frame. It spawns after `start_delay + spawn_count * repeat_interval + 0.0001 s`, with a strict comparison (`0x669267`–`0x6692cd`). In record order the delays are `13`, `0.5`, `11`, `4.5` seconds, the repeat intervals are `62`, `68`, `60`, `80`, and the active lifetimes are `38`, `38`, `38`, `33`. The spawn path advances the new instance's effect keys immediately (`0x6693ea`–`0x669420`), passing the updated parent age minus the scheduled start, plus the current step. Child `+0x44` suppresses keyed rotation updates on all four carriers; `+0x40` suppresses keyed scale updates on the first two (`0x66bfd1`, `0x66c09e`). These flags do not disable the carrier or wing animation clips.

At the handoff the outgoing composite stops its nested effects (`0x67f7d0`), and the new 746 instance starts with zero age (`0x6684f7`–`0x6684fd`). Both composites receive an immediate 0.1-second manager tick, including when 944 is entered directly. The four delays therefore apply independently in each phase. In a read-only PAL5 capture of 944, the 0.5-second carrier was already spawned when sampling began at effect age 3.66 seconds; the other counters first advanced at ages 4.509, 11.0001, and 13.035 seconds. No cranes were active between ages 58.39 and 65.33. The second sample window started at 72.699 with the 0.5- and 11-second carriers already on their second flights; the other two respawned at 75.005 and 84.513 seconds, just after their authored thresholds of 75 and 84.5. These are carrier creation times, not first-visible frames.

Both titles read their camera role and animation clip from composite 944, and their flash cues and opening duration from composites 943 and 944. PAL5 opens the main phase after 14.3 seconds and unlocks the root at the type-9 argument-0 cue, 3.55 seconds into 944. The root-open callback initializes the live XML controls at packed alpha zero (`0x7aefa9` → `0x8c49c0` → `0x8c9a20`); the root updater applies the same per-update alpha rule as PAL5Q (`0x8c9890`–`0x8c9942`). The buttons fade together at their layout size, including the optional DLC button. Flash 25 appears in composites 747 and 937, not in the active 943/944 sequence, and is no longer used to animate the live buttons. Camera placement and projection remain separate from the animated asset and its DFF lens.

PAL5's role 7006 camera DFF has a view window of approximately `(0.642857, 0.482143)` and clips of `639.58..95937`, but the native camera-effect update only applies the animated frame and an extra transform to the main camera (`0x67ea55`–`0x67eb2b`). The PAL5 camera initializer sets a vertical view-window tangent of `0.375`, horizontal tangent `0.375 * width / height`, and clips `10..5000` (`0x57eb56`–`0x57ebcd`). Neither PAL5 composite has a lens command. The live main view during 944 confirmed the default: `(0.600, 0.375)` at 8:5 with clips `10..5000`. The horizontal value is a consequence of aspect, not a title lens constant. The current retail quality setting renders the temple too dark; this capture is a camera and timing reference only, not a lighting reference.

Yaobow keeps the PAL5 default projection because its composites have no lens cue. It reads each timed PAL5 carrier's delay, lifetime, and repeat interval from effect 746 and retires or restarts its animation on that clock, including when the phase changes. Frustum visibility remains a renderer decision; no first-visible-frame timers or retail temple lighting adjustments are applied.

Both retail camera effects select the first atomic in the live role clump (PAL5 `0x67ea86`, PAL5Q `0x67fb56`). DFF streaming and role cloning each prepend atomics (`0x42ee20`), so the cloned clump's head is the first atomic in the file. Its frame is `Box011` in both rigs: PAL5 frame 1 is the HAnim root, and PAL5Q frame 2 is an animated child of `Box02`. Neither uses the `Camera01` leaf named by the DFF camera record. A read-only PAL5 trace confirmed frame 1 in phases 943 and 944; its near-zero local translation explains why the eye looks like the outer clump root plus the title offset.

Yaobow evaluates that atomic's full frame ancestry in both titles. It binds ANM tracks by their HAnim hierarchy slots, retains static DFF transforms on unanimated ancestors, and loops on the ANM action header's duration. The scene-entry offsets and lens rules above are separate from the rig and remain unchanged.

Both title skies read `SkyRot` from `MapInfo.ini` in tenths of a degree per second. PAL5's v20 `envinfo.env` names sky role 2023 and ends in a signed Y offset of −1600; the Prequel v21 environment names role 28001 and supplies −500. The shared map loader places the Prequel sky without a second title override. The clock start and draw policy remain unchanged in both titles.

Both retail games aggregate material `prt` flags on skinned atomics before setting draw state. At full opacity the Prequel harbor gulls' `[G($]xianhe` disables culling (`$`) and enables normal alpha blending with an inclusive 200 cutoff and depth writes (`(`). The `LHuiling` gulls in both games instead carry `[C$*]haiou`: they blend two-sided without the cutoff or depth writes. The shared model loader applies these draw-state rules independently of skin lighting.

Both games require a skin binding on the first atomic, and a material `C/c` on any bound atomic vetoes the specialized path for the clump (PAL5 `0x509aee`–`0x509b44`, Prequel `0x50a1de`–`0x50a234`). The hierarchy binder visits all atomics, including rigid ones (PAL5 `0x54d475` and `0x54d545`, Prequel `0x54dbc5` and `0x54dc95`); the subsequent draw setup buckets rigid and skinned geometry separately. Yaobow evaluates the clump rule after constructing the HAnim armature, before filtering hidden atomics. A Prequel main-view trace confirmed that all nine harbor gulls joined the skin bucket once bound and used the plain `sm.psh` draw (`0x6c0416`), despite authored `PRELIT` and no `LIGHT`. First-material MatFX `1` selects the authored bump path; a texture sidecar alone does not. This rule does not depend on the title, attachment status, or model name. The trace did not establish the gull reflection path or exact lighting coefficients.

The retail sky tick (`0x8569cc` → `0x765470`) rotates the harbor clump and centers it at the eye plus a signed Y offset (`0x76557f`–`0x7655c4`). Live cold-start samples show the sky starts rotating after the startup cards, while the logo still hides the harbor: `SkyRot=2` produces 0.2 degrees per second, reaching about 3.2 degrees at the first harbor reveal. The measured sky center during the harbor hold was `(7754.71, -241.42, 2848.58)` against eye `(7754.71, 258.58, 2848.58)`: 500 units below it. Yaobow keeps that offset and advances the Prequel sky during the logo rather than waiting for the camera reveal. The mirror draws the same clump transform, and PAL5 keeps its existing sky timing and placement.

Harbor water plane 132 sits at Y `10.2257`. Its version-21 record holds mesh ID `29003` at offset `108` (`0x73ee11`–`0x73eebd`), which resolves to `BuildingP5W\water04.dff`. The DFF contains an untextured `21000 × 16800` quad and a smaller `20250 × 16200` textured surface grid with 2,601 vertices and 5,000 triangles. The grid's local coordinates feed the wave octaves, its UVs feed the mask, and its prelight alpha is `127/255` across the surface. Yaobow uses this surface for the harbor's color and alpha-mask passes; the fallback quad uses the environment bounds.

The retail mesh load at `0x73eebd` is shared map setup, not a harbor override. Yaobow now tries the authored prelit, textured surface for version-21 water in gameplay as well, even when it cannot use the full reflection/refraction path. An exhaustive scan of all 74 `WaterMgr` (`0x6a85b0`) callsites in `Pal5Q.exe` confirms there are only six `[water_mgr + 0x140]` (`Reflection`) / `+0x144` (`Refraction`) gates in the binary and no outer `Reflection == 0` early-out on `0x857062` → `0x73dd80` → `0x85cde0` or `0x73dfa8` → `0x73ca80`. Title state 4 overrides all six gates (`0x73cab0`–`0x73caed`, `0x73fe83`–`0x73fec3`, `0x74011c`–`0x74015c`, `0x85d05d`–`0x85d0f2`, `0x85d1d0`–`0x85d1ef`, `0x85d2fd`–`0x85d31c`), forcing full `Shader/waterX2.psh` (`[water_mgr + 0xc]`, constants `c0..c7`, `SRCALPHA`/`INVSRCALPHA`, `ALPHATEST=0`), refraction mask, `1.0×` far clip, and full reflected world across `Reflection` 0–3 even when `Refraction=0`. Neither `Reflection` nor title state gates `pal5_static_gloss_lift`: `ReflectionPass` draws props at `0x85d415` before the shadow atlas (`0x8637a0`), so reflected static gloss runs on the unshadowed vertex-gloss path with `pal5_static_gloss_lift`, and `waterX2.psh` crest/specular glints run unconditionally whenever `waterX2.psh` is bound. `ReflectionPass` invokes `0x85d0f9` → `0x766020` → `0x764a60` (D3D9 linear fog whenever `fog_param_b > 0.01`, scaled by `[0xa32018] = 5000.0`), while unshadowed reflected terrain/static gloss and `waterX2.vsh`/`.psh` (no `oFog`, and `jiemian` `UseFog=0`) stay unfogged in the title harbor across `Reflection` 0–3. In gameplay, `[video] Reflection >= 3` runs the same `waterX2.psh`, reflected terrain, reflected props/effects/NPCs/players/sun, and `[video] Refraction`-gated mask, scaling only the reflection far plane to `0.75×` at quality 3 (`0x85d096`–`0x85d0ba`, `[0x9c8de8] = 0.75`). Yaobow now runs the full retail PAL5Q water quality ladder in both title state and gameplay via `WaterReflectionScope` (`SkyOnly` / `TerrainOnly` / `Full`) and `pal5_water.frag`: title state 4 forces `Full` (`1.0×` far, `waterX2.psh`, refraction mask) across `Reflection` 0–4; gameplay `Reflection >= 4` uses `Full` (`1.0×` far, `waterX2.psh`, `[video] Refraction`-gated mask); gameplay `Reflection == 3` uses `Full` (`0.75×` far); gameplay `Reflection == 2` uses `TerrainOnly` (`0.50×` far, sky + `TerrainSplat` only — excluding props/cutout/NPCs/sun — `waterX2.psh`, `[video] Refraction`-gated mask); and gameplay `Reflection <= 1` uses `SkyOnly` (sky-only reflection, refraction snapshot without mask clear, and `Shader/waterX2Low.psh` at `emissive[3] = 5.0` with 1 bump tap, `c0 = WaterColor`, `oC0.w = 1.0`, no crest/sun glint, and no `mask.dds` alpha). Reflection UBOs also upload `pal5_static_gloss_lift`, `pal5_skin_ambient_mix`, and `pal5_shadowed_world_fog`.

Prequel's `waterX2` differs from PAL5's: the four wave octaves scroll along one axis, only the two slope channels are remapped before normalization, and the pixel shader adds separate narrow crest and sun highlights. Version-21 environment records are 140 bytes rather than 116. The retail loader (`0x73ef7a`–`0x73f053`) reads wave and coverage-mask indices and a separate RGB sun highlight; the draw path (`0x73ffb9`–`0x740034`, `0x740452`–`0x740468`) binds them. The title harbor uses `wavesbump0.tga`, the red channel of `mask9.dds` for opacity, and highlight RGB `(3.8, 1.6, 1.6)`. Five live samples with `waterX2.psh` bound reported linear minification and magnification with mip filtering disabled on all four samplers. Yaobow therefore samples the authored harbor coverage mask at level zero instead of using its generated mip chain. This preserves mask detail but does not explain the broad water color residual.

Retail's live water material and constant uploads (`0x73ff57`–`0x73ffb1`, `0x74015c`–`0x7401ad`) put `0.006`/`0.0006` in the vertex scroll and UV-scale slots, and `0.038`/`0.012`/`0.5` in the pixel distortion and mix slots, respectively. The vertex shader scales seconds by `0.01`, then multiplies by `200/400/200/100` for the four octaves; Yaobow folds these factors into `2/4/2/1`. Retail binds a half-size raster at `s1` and a separate full-size water-camera raster at `s2` (`0x73e729`–`0x73e8cd`).

Retail uploads a water-manager clock to the wave vertex shader (`0x73ff89`–`0x73ff93`). The game tick adds its delta at `0x856ac2` → `0x73de20`; live samples showed the clock advancing through the startup cards, logo, and harbor reveal without resetting at the handoff. The accumulator is on the process-wide water manager (`0x6a85b0` returns `0xad8600`) and is initialized by its constructor (`0x73d665` → `0x73d742`), not by the title effect. Yaobow advances the Prequel harbor clock while the harbor is hidden, carries it through both New Game and Load (including the transition frame), and resumes it on `Restart` instead of switching clock sources. The story contributes its effective tick delta; PAL5 and gameplay water rendering still use the renderer clock. The installed regressions cover both story entries and restart. Retail restart phase has not been measured live.

The specular half-vector uses the camera transformed by the inverse atomic frame (`0x73fd6d`–`0x73fd88`, `0x740204`–`0x740270`), minus the local grid position. The water renderer rotates `+Z` around `+Y` by its own runtime angle and negates it (`0x740278`–`0x740451`); the stock loader initializes that angle to zero (`0x73f0c5`). The title plane therefore uses local `-Z`, not the scene's sun vector or its enable flag. Retail sets linear min/mag on all four water samplers, with repeat only on the wave map and edge clamp on the coverage mask and both render targets (`0x74003c`–`0x740119`).

Both retail water draws disable depth writes and use `LESSEQUAL` (`0x73fd97`–`0x73fdb8`, `0x73fee1`–`0x73fef6`), so the refraction mask and visible surface accept the same equal-depth fragments. The authored harbor path uses that comparison in both passes.

The visible harbor water returns straight RGB and the mask's red channel as alpha. Retail sets `SRCALPHA / INVSRCALPHA` immediately before drawing (`0x740490`–`0x7404a0`). The full Vulkan path uses the same factors: on a normalized target, an overbright glint is bounded before being weighted by shoreline coverage. PAL5 and the simpler Prequel path retain premultiplied blending.

- **Half-size refraction (`s1`):** In water phase 1, the selected water's flagged render entries run before the active camera ends (`0x73df42`–`0x73dfa8`, `0x73cab0`–`0x73caf1`, `0x42e3df`–`0x42e404`). The water callback enables depth testing, binds `refractiveMask.vsh`/`.psh`, and sets `D3DRS_COLORWRITEENABLE` to `0x8` (alpha only; `0x73fda3`–`0x73fe56`). The shader outputs alpha 1, but the pass enables separate alpha blending with both factors set to `D3DBLEND_ZERO`, clearing destination alpha where the mask passes depth without replacing scene RGB. It restores RGBA writes and disables separate alpha blending afterward (`0x74057b`–`0x7405e3`). The active camera raster is then copied into the half-size texture (`0x73cb34`–`0x73cb59`). The final water shader weights the distorted sample by `1 - alpha`, so the zeroed area permits distortion.
- **Full-size reflection (`s2`):** Retail temporarily switches the main camera's color raster to the reflection target and mirrors the camera across the integer water height (`0x73dfad`–`0x73dfec`, `0x85ce74`–`0x85cfcb`). This flips the forward vector's Y component and rebuilds the up vector. The pass clears color and depth with RGBA `(0, 128, 200, 255)` (`0x85ce49`–`0x85ce68`), which Yaobow uses for the Prequel harbor reflection only. The opening environment draw uses a temporary far plane of 50,000. The pass then restores the original far plane at quality 4 or in title state 4 (`0x85d062`–`0x85d087`); only non-title quality 3/2 uses 75%/50% of the original far plane. Title state 4 also passes both reflected-world quality gates (`0x85d1d5`–`0x85d1e9`, `0x85d302`–`0x85d316`). Yaobow truncates the authored Prequel reflection height without moving the drawn mesh.
- **Yaobow full Prequel path:** Vulkan draws the pre-water scene once into the active scene target. It optionally clears alpha with the depth-tested water mesh, downsamples the camera viewport into the half-size refraction target, then resumes with the preserved color and depth. Native, logical-resolution, and bloom targets support the same split; the simpler half-resolution replay remains the fallback when the viewport or target cannot be blitted. Reflection draws the authored sky first with a 50,000-unit far plane, then restores the normal scene projection for the opaque/cutout world. Retail's first clipped draw dispatches `CTerrain_V` (`0x85d2d6`–`0x85d2f4`) after constructing the plane through the integer water height with normal `+Y` (`0x85d20a`–`0x85d27d`). Vulkan clips reflected terrain, static vertex-gloss meshes, and PAL5 skin and normal-mapped meshes at that height, without clipping the main view, sky, or sun. After the sun, it also draws the visible, alpha-blended plain skin batches with the reflected world camera; this does not add wakes or generic translucent scenery to the pass. The shader uses independent distortion scales, reflected UV bias, a 50/50 mix and interpolated DFF prelight alpha for distortion and glints. It flips the distorted reflection coordinate vertically, not the refraction coordinate, because the mirrored Vulkan camera keeps +Y up. The outbound hull now reflects immediately below the ship rather than sampling sky there.

At reflection quality 3 or higher, or in title state 4, retail reuploads the transformed clip plane after terrain, then invokes several separate render producers before flushing the model queue (`0x85d2fd`–`0x85d461`, `0x53b030` → `0x5392e0`). One producer excludes model IDs 29001–29100 from this dispatch (`0x75b175`–`0x75b1ad`); another invokes `CPlayerManager` (`0x829fa9`, `0x85d43b`–`0x85d444`). The sun clump also has an explicit, quality-gated draw (`0x85d449`–`0x85d450` → `0x60cdd0`). `jiemian` has no fixed sun position override, so the callback adds the same sun offset to the active eye (`0x60c642`–`0x60c71b`). The full-quality Vulkan harbor pass draws the background sun separately from the other translucent objects, shifting its clump by the mirrored eye displacement without changing the lens or main-camera draw. It also recovers opaque and cutout world geometry rejected by the main view but visible to the mirrored frustum, excluding camera-facing billboards from this extra list. A separate optional view-window branch (`0x73f7db`–`0x73f881`, `0x73f8eb`–`0x73f991`) writes a vertical tangent of `0.375` both entering and leaving the pass. It is not evidence that the wide title camera uses a narrower lake reflection. The exact reflected world-object list remains unverified.

The reflected queue flush calls the regular and skin model dispatchers (`0x539340` → `0x5393a0`, `0x539351` → `0x5393f0` → `0x6ad8a0`). The outer water wrapper calls the reflection pass at `0x73ddcd` and clears `D3DRS_CLIPPLANEENABLE` only after it returns (`0x73ddf9`–`0x73de00`). The cull-state write after the queue flush (`0x85d47c`–`0x85d480`) is not a clip-plane disable.

Yaobow tests reflected world bounds against the mirrored camera even when the main camera admits the object. It rejects bounds entirely below the water plane only for draws whose shaders already apply that clip. Sky and sun keep their separate cameras. Dense terrain palettes are split into at most four spatial batches so the main, reflected, and light views can reject them independently. The batches share the original weight atlas and preserve its filtering: padded samplers reuse the first layer's texture sample, but their sampled weights still participate in the blend.

Rigid PAL5/PAL5Q map props cache their transformed submesh bounds in a spatial tree. The main camera, mirrored camera, and each shadow volume query it independently before the existing per-draw tests. Prop changes refresh the bounds; animated, billboard, wind-deformed, and unbounded draws stay on the ordinary path. The tree does not merge draw calls or change distance cutoffs, materials, or shadow quality.

Retail PAL5 and PAL5Q both recurse over four children in exterior spatial traversal (`0x6fa729` → `0x6fa2e0`, `0x6fc1cb` → `0x6fbda0`). Their node tests call the camera sphere test (`0x6faae1` and `0x6fc581` → `0x457950`). This is separate from NPC draw admission: both NPC producers can test an actor sphere before calling the draw routine (`0x7e8637` → `0x7adc00`, `0x813628` → `0x7b34b0`). In PAL5Q the main pass and water reflection call the same NPC producer (`0x857381` and `0x85d436` → `0x813570`) with the active camera; the water reflection passes zero for the producer's branch argument. Main-view rejection alone does not establish that a role is rejected in reflection or shadows.

The exterior node's bound at `+0x20` is two XYZ corners. Both titles
construct a sphere from their midpoint and half-diagonal length and add
500 to its radius when the mode byte at `+0x1e` of the returned settings
object is set (PAL5 `0x6fa9d0`–`0x6faaf3`, PAL5Q
`0x6fc470`–`0x6fc593`). The setting's meaning is not established.
Each visited node appends its `+0x58` list to the candidate output
**before** that sphere gate (PAL5 `0x6fa309`–`0x6fa367`, PAL5Q
`0x6fbdc6`–`0x6fbe24`). After a hit, the `+0x4c` list has its own
per-record sphere test (`0x6fa3ef` / `0x6fbe90`), followed by more
admission checks. The `+0x38` branch handles a separate `+0x44` entry
and returns; otherwise the traversal visits its four `0x64`-stride
children in index order. Both titles route admission flag `0x80` to
the pre-gate insertion instead of ordinary insertion (PAL5
`0x7722f9`–`0x772329`, PAL5Q `0x7742b9`–`0x7742e9`). The special
insertion takes XZ from the record's `+0x44` XYZ, substitutes the
node's vertical midpoint for Y, and checks containment against the
node box at `+0x08` before appending (PAL5 `0x778ab0`–`0x778b44`,
PAL5Q `0x77aa70`–`0x77ab04`, common containment `0x4759b0`). This is
a bypass for records at the visited node, not for the whole subtree:
a rejected parent still prevents descent to its children.

The bypass tests the **primary live DFF atomic extension word**, not
a NOD flag (getters PAL5 `0x698d60`, PAL5Q `0x699fb0`). Authored
`g/G` in the bracketed tag parser sets this primary `0x80`; `y/Y`
sets `0x80` in the second word and is not this bypass (PAL5
`0x55e3ec`–`0x55e412`, `0x55e5e8`–`0x55e610`; PAL5Q
`0x55eb3c`–`0x55eb62`, `0x55ed38`–`0x55ed60`). The setup
aggregates frame and material User Data tags into the atomic extension
(PAL5 `0x55e830`–`0x55e920`; PAL5Q `0x55ef80`–`0x55f070`).
These are authored inputs to the live word, not a guarantee that every
loaded atomic retains its authored flags unchanged.

Registration walks the clump's intrusive atomic list in link order
(PAL5 `0x6bcca0`, PAL5Q `0x6be730`). The registration loop skips
atomics whose primary word has `0x80000000`. While the shared
insertion-success flag is clear, the current atomic selects either
the pre-gate insertion (`0x80` set) or ordinary insertion. After
either attempt succeeds, later atomics cannot reinsert the same
record in this scan (PAL5 `0x7722c8`–`0x77233b`; PAL5Q
`0x774288`–`0x7742fb`). In particular, OR-ing `g/G` across the whole
model would let a later atomic override an earlier successful ordinary
insertion, which retail does not do.

The same registration function also looks up an XZ grid cell while
the shared flag is clear. It writes the tree ID and cell ID to the
record and records the model ID, but the grid lookup sets only the
function's local return value, not the shared atomic-insertion flag
(PAL5 `0x7721fd`–`0x772279`; PAL5Q `0x7741bd`–`0x774239`).
The grid lookup uses half-open outer bounds and advances an axis
index only when the coordinate is strictly greater than that cell's
upper edge (PAL5 `0x771e10`–`0x771f9e`; PAL5Q `0x773dd0`–`0x773f5e`).
It is not a substitute for the atomic-dependent insertion.

Ordinary insertion first tests the record's XZ placement against
the partition box with Y set to the box midpoint. On a hit it expands
the node's content box with both record corners plus placement. It
appends to the current node's `+0x4c` list if the node is terminal or
the record's authored width or depth strictly exceeds the corresponding
**full partition span** (max minus min). Equal extents still descend
when the node is nonterminal. Otherwise it tries
children 0 through 3, stopping on the first successful insertion
(PAL5 `0x7784b0`–`0x778681`; PAL5Q `0x77a470`–`0x77a641`).
This is **tree construction**, not the later per-camera walk.

On the synchronous cold-import path for NOD v9+, the reader visits
serialized `0xd4` rows in file order. A row with a successfully created
model appends the world record and calls spatial registration inline
before the reader advances (PAL5 `0x77b1a4`–`0x77b1bb`,
`0x758b72`–`0x758b89`; PAL5Q `0x77d164`–`0x77d17b`,
`0x75abd2`–`0x75abe9`). This establishes order within one file on this
path, not ordering across separately registered trees or other load paths.

The spatial record copies the NOD row's `+0xa0` minimum and `+0xac`
maximum into its `+0x20` and `+0x14` corners, respectively, and copies
the row's `+0x64` translation into `+0x44` (PAL5
`0x758a42`–`0x758a9d`, `0x757044`–`0x75708b`; PAL5Q
`0x75aaa2`–`0x75aafd`, `0x759134`–`0x75917b`). Ordinary insertion
adds translation to the authored corners; it does not rotate them or
rescale them again. A read-only check of the shipped Shushan NODs
found ordered finite corners in all 111 PAL5 and 68 PAL5Q rows,
including degenerate boxes in PAL5. The per-record camera test reads
a **different** field, the sphere at record `+0x04`: initialization
tries the model sphere first and, if its radius is smaller than one,
uses the translated NOD midpoint and half-diagonal instead
(PAL5 `0x7570d0`–`0x757213`, `0x6fa3e4`–`0x6fa3ef`; PAL5Q
`0x7591be`–`0x759303`, `0x6fbe85`–`0x6fbe90`).

Spatial registration iterates the registered tree list with one shared
insertion-success flag. If no tree inserts the record on the first
pass, it retries in tree-list order using the clump frame's world
translation for the grid and containment lookups while keeping the
NOD geometry inputs for content bounds. This fallback skips primary
`0x80000000` atomics but uses ordinary insertion, not the `g/G`
bypass; it stops at the first successful tree (PAL5
`0x700f70`–`0x701092`, `0x772360`–`0x772484`, `0x7786e0`;
PAL5Q `0x702990`–`0x702ab2`, `0x774320`–`0x774447`,
`0x77a6a0`; shared frame matrix getter `0x45d7c0`).

**Partition construction and tree order.** The cold loader creates
the sector's tree from its `.mp` before importing the NOD. The `.mp`
header supplies the signed dimension factors at `+0x1c` and `+0x20`
and the world unit at `+0x2c`. The horizontal sector span is their
product. X/Z root minima are the sector coordinates passed by the
loader times that span; the maxima add one span. The sector loader
passes Y origin zero, and the root's height is five world units in
the header's scale (PAL5 `0x78433d` → `0x77b4e0`, `0x77b640`–`0x77b695`
→ `0x700660` → `0x76f5a0`; PAL5Q `0x78633d` → `0x77d4a0`,
`0x77d600`–`0x77d655` → `0x702080` → `0x771560`). The nominal grid
width is the product of the dimension factors divided by the second
factor. The builder chooses the smallest depth whose power of two
reaches that width, then splits X/Z at each midpoint, keeping the
entire Y interval. The child order is low X/low Z, high X/low Z,
low X/high Z, high X/high Z. Each child's initial content box is a
copy of its partition box, not an empty union of resident props.
The node constructor marks it terminal; the split clears that flag
only below the target depth (PAL5 `0x6ff0f4`, `0x6fb190` → `0x7000a0`;
PAL5Q `0x700bc4`, `0x6fcc30` → `0x701b10`).
A header-only check in both Shushan installations and all four
Prequel Mingzhou sectors gives span 5120, Y range 0–100, and depth 4.
These are derived fixture values, not renderer constants.

The tree registry does **not** order by sector coordinate, tree ID,
or an insertion ordinal. It inserts the newly allocated tree pointer
itself as the key in an ordered container (PAL5 `0x7006ea`–`0x700758`;
PAL5Q `0x70210a`–`0x702178`). The key comparator is unsigned address
less-than (PAL5 `0x704510`–`0x704549`; PAL5Q
`0x705f30`–`0x705f69`). Registration and the main camera walk use the
same iterator order, from the first key through in-order successors
(PAL5 `0x700fac`–`0x701000`, `0x78a083`–`0x78a0cf`; PAL5Q
`0x7029cc`–`0x702a20`, `0x78c0d3`–`0x78c11f`, successor
`0x705d00`).

**Sector creation order is not tree traversal order.** The synchronous
scene-load callers (`0x80cacb` / `0x83f1bb`) enter `0x7846f0` /
`0x7866f0`. This loader uses increasing file X in the outer loop and
increasing file Z in the inner loop, bounded by the map dimensions at
`+0x180` and `+0x184`. For each tile it tries the loose `.mp`, falling
back to the packed member when the loose file cannot be opened; both
success paths pass the same file coordinates to the sector constructor
(`0x784842`–`0x7849f4` / `0x786842`–`0x7869f4`). The temporary
coordinate subtraction by the selected sector at loader-object `+4/+8`
is not what these constructor calls pass. This establishes the sequence
of synchronous creation requests, not their returned addresses.

The registered root is a fresh `0x128`-byte allocation (`0x7006ef` /
`0x70210f`). The paired C++ allocation wrappers (`0x8f1390` /
`0x93da90`) reach Win32 `HeapAlloc` (`0x92f7be` / `0x97c45e`) using
the CRT heap handle initialized by `GetProcessHeap` (`0x945be3` /
`0x992883`). There is no sector-order index or dedicated root pool on
this path. Both binaries retain staged loading code, but the paired
periodic scheduler unconditionally returns: `xor eax,eax` and the
immediately following `je` at `0x785a6c` / `0x787a6c` jump past the
entire body to the epilogue. Its unreachable interior contains the
only located call to the staged root allocator (`0x785dc5` /
`0x787dc5`). That allocator would allocate and initialize a
`0x128`-byte tree before publishing the job to a worker
(`0x7864d9`–`0x7865d0` / `0x7884d9`–`0x7885d0`). The worker callback
receives that same root and prepares it in place (`0x786815` /
`0x788815`); that call is not a registry insertion. The separate
radius-one synchronous loader bodies (`0x785040` / `0x787040`) have
no located direct or literal-pointer references. Do not model worker
completion as a source of active tree order for the traced retail
scene-load path.

Retirement also separates marking from freeing. The scene cleanup
calls at `0x80ed55` / `0x841445` enter `0x7004f0` / `0x701f10`,
zero the pointer-keyed entry's value and ultimately mark the tree at
`+0x11c`; that function does not free the root. The separate removal
path (`0x7007d0` / `0x7021f0`) erases the registry entry and then
calls the deleting destructor (`0x704550` / `0x705f70`). Staged-job
cleanup can also delete a pending root directly (`0x7857b6` /
`0x7877b6`). The root destructor returns the allocation to the process
heap via `HeapFree` (`0x92f768` / `0x97c408`). These are concrete
sources of heap history; the binaries do not establish which addresses
were reused in any particular recorded run.

Authored `.mp`/`.nod` data therefore cannot specify exact retail
cross-tree order even when synchronous creation order is known. Do
not copy captured addresses or use Yaobow pointers as a cross-engine
surrogate. A single registered tree avoids this dependency; a multi-tree
scope requires proof that varying root order preserves first-success
registration and the relevant queue result, including off-view key
writes. The early direct list has no sort to erase input-order changes
and needs its own proof.

Main collection and dispatch are separate calls. The outer world
walk clears the prop manager's vector at `+0x10` once
(`0x7596e0` / `0x75b5e0`). Each tree clears its own `+0x110`
scratch list, traverses, then appends that list in index order to
the shared vector (`0x759710` → `0x73fd20` /
`0x75b610` → `0x741e30`). The append writes at the current
count and increments it; it does not sort or deduplicate.
After the last tree, the next main render-loop call
(`0x82240d` → `0x759140` / `0x857314` → `0x75afb0`)
reads the shared vector in index order and calls record virtual
`+0x20` for each eligible entry. In this main consumer PAL5
skips model ID 29001; PAL5Q skips 29001–29100 inclusive.
None of the four authored Mingzhou NOD files has an ID in the
excluded range. Capture the shared vector after collection and
the current record at manager `+0x24` during dispatch to separate
tree-order changes from changes in the record or model callbacks.

**Single-tree prop admission.** One tree fixes the inter-tree order,
but a depth-first walk with a sphere test alone does not reproduce
its candidate stream. The retail walker has two distinct output
lists. The tree wrapper clears `tree +0x110`, passes it as the third
argument, and concatenates only that list into the world model
roster. The pre-gate and ordinary model lists append there. The
terminal node's separate `node +0x44` entry is camera-tested and
appended to the second argument (`tree +0x0c`); it is not an extra
world model to emit between the node's ordinary records and the next
sibling (PAL5 `0x76fe62`–`0x76feee`, `0x6fa5e8`–`0x6fa6f5`;
PAL5Q `0x771e22`–`0x771eae`, `0x6fc08a`–`0x6fc197`).

After an ordinary record passes the six-plane sphere test, a nonzero
live record field at `+0x394` enables a second test on just camera
frustum plane index 1. In that case the signed plane distance must
be at most `-0.1f * radius`. This is an actual candidate-list reject,
not the sort depth or a tighter sphere used throughout the walk
(PAL5 `0x6fa3ef`–`0x6fa4b8`; PAL5Q `0x6fbe90`–`0x6fbf5a`;
shared six-plane routine `0x457950`).

Cold model initialization zeros `+0x394`, then sets it if any of the
first 16 live atomics in clump link order has **secondary** bit
`0x1000`. The bracketed User Data tag `?` sets that bit; it is
independent of primary `g/G`. In particular this is a capped
any-match scan, not the first-success scan used for spatial
insertion. Use the resulting live flag (or derived authored flags
with verified live order and no overrides), not a map or role
allowlist (PAL5 `0x756bf5`, `0x757715`–`0x757777`, `0x698d40`,
`0x55e6a8`–`0x55e6c3`; PAL5Q `0x758ce5`,
`0x759776`–`0x7597d7`, `0x699f90`, `0x55edf8`–`0x55ee13`).

The authored Shushan inventory resolves every cold NOD row through
its own title's role directory and DFF. Applying the frame and
material User Data lookup to **all** serialized atomics, not just
16, found no bracketed `?` tag: 111/111 rows, 38 distinct role IDs
and 703 atomics in PAL5; 68/68 rows, 25 distinct role IDs and 90
atomics in PAL5Q (atomics counted per distinct role ID). This
eliminates authored `?` for these static props regardless of the
live link order. It does not certify script-created models or a
runtime override of an atomic's secondary extension word.

Another branch, gated by settings bytes `+0x9c`, `+0x40` and the
world traversal mode byte `+0x1e`, can update record `+0x318`
bit `0x1`. It takes the large-X-extent branch when the difference
between the two bounds returned by the record's virtual `+0x18`
exceeds `150.0f`; otherwise it queries a visibility table using
the current grid state. The query checks up to five nonnegative
record indices at `+0x398`. A large extent or a positive query
clears bit `0x1` unless bit `0x100` protects it; a negative query
sets bit `0x1`. All these branches still append the record to
`tree +0x110`. In contrast, the optional visibility query in the
terminal branch can suppress the append to the *other* list
(PAL5 `0x6fa4be`–`0x6fa5ef`, `0x758070`, `0x707fc0`;
PAL5Q `0x6fbf60`–`0x6fc091`, `0x75a0d0`, `0x7099e0`).
Do not treat the visibility query as a model-list filter. The
ordinary record's virtual `+0x20` callbacks (`0x756c40` / `0x758d30`,
vtables `0x977018` / `0x9c5220`) gate main dispatch on live opacity
strictly above `0.01f`. Their base helpers also require the model and
its `+0x1c` pointer, forward the opacity, and pass a flag based on
record state `+0x314 > 1` into the clump draw
(`0x735970` → `0x53a6e0` / `0x7373c0` → `0x53ae20`).
Neither directly reads the transient bit `0x1`. The record update
that prepares the state tests `0x10000` for initialization and
`0x100` for the protected branch, not `0x1` (PAL5
`0x7581a5`–`0x7583c6`; PAL5Q `0x75a205`–`0x75a459`).
This rules out a direct ordinary main-prop submission gate on the
visibility bit in these routines. The ordinary tick does use that
bit to fade the record, which can later affect admission and
queue routing (see below). A cold
NOD tree reconstruction still needs the successfully loaded live
clumps and their registration flags, followed by the live opacity
and clump-draw state, before comparing arrivals.

**Shushan held-out root prefix.** An offline structural reconstruction
uses the shipped `.mp` partition and cold NOD row order, resolves each
row to its DFF clump, and applies the first eligible atomic's authored
`^` exclusion and `g/G` bypass. The native registration scan requests
up to 256 atomics (PAL5 `0x772286`–`0x77229c`; PAL5Q
`0x774246`–`0x77425c`). The reference does not assume which of the
fresh-stream or one-clone paths built a live model: it tries both
reverse and forward serialized order. All 111 PAL5 and 68 PAL5Q
rows place inside the root without the frame-position fallback under
these inputs. Both atomic orders yield identical list membership,
node paths, and structural traversal order in each title. The root
pre-gate list contains five PAL5 rows and 15 PAL5Q rows. These are
authored predictions, not live registration counts; this pass does
not rebuild expanded node bounds or apply the ordinary camera gates.

The five predicted PAL5 root pre-gate node IDs, in order, are
`65, 69, 67, 68, 70`. Only after building the structural prediction,
join the first five rigid queue arrivals to unique NOD translations
using their captured `sphereLtm` translation. The exact prefix
matches in 166 complete main flushes across seven retained captures.
Two attaches with 62 arrivals and 70 drained entries lack the
prefix and are excluded as incomplete, not counted as matches.
These captures all share the same eye `(4403, 86, 2654)`; they
establish repeated agreement for one PAL5 fixture, not multiple
views. Prequel's prediction and PAL5's ordinary subtree survivors
are not qualified by this check. Do not publish this root prefix
alone as a production alpha stream: ordinary records and later
producers can still publish keys and affect queue order.

**Ordinary subtree, before per-record admission.** Extend the
structural reference by starting each content box at its partition
box and expanding the destination node *and every ancestor* with the
ordinary record's two NOD corners plus its placement. The root
pre-gate list does not expand those boxes. At the retained PAL5
camera and main traversal mode 0 (PAL5 `0x8223f8`–`0x822401`,
PAL5Q `0x8572ff`–`0x857308`), the camera-derived six-plane reference
visits 65 nodes and passes 41. The closest visited node-test
boundary is about 2.07 world units away. The boxes expand in
56 of 341 PAL5 nodes and 33 of 341 PAL5Q nodes. The resulting
ordinary **candidates**, in traversal order, are:

- PAL5: `26, 1, 45, 76, 2, 43, 77, 30, 27`.
- PAL5Q, evaluated at that same PAL5 camera: `1, 76, 2, 77`.

The independently attributed PAL5 building (node 1, arrivals 5–7)
and marker (node 43, arrival 8) survive this coarse gate in the
observed relative order. This neither predicts the exact draws
from each prop nor accounts for the native rejection or immediate
rendering of intervening candidates. The fixture camera gives the
same coarse output with partition-only bounds, but that is not an
equivalence: translating the probe eye 250 units along its right
basis, with direction and projection fixed, loses PAL5 node 4
if expansion is omitted. This is a synthetic geometry witness,
not a second retail capture.

**Source of the ordinary record sphere.** Both cold initializers
request a clump sphere before applying the fallback at radius
strictly below `1.0f` (PAL5 `0x7570ce`–`0x7570f2`; PAL5Q
`0x7591c4`–`0x7591e2`). The clump helper enumerates up to 256 live
atomics in link order and folds their **world** spheres from
`0x42dcb0`. It does not filter this scan by the atomic flags used
for tree insertion. That getter uses the live local sphere cache,
refreshing a dirty morph sphere and the world cache as needed;
the world radius uses the longest live frame basis vector unless
the matrix flags take the unit-length shortcut. The clump fold
copies the first sphere, then uses the ordered enclosing-sphere
update, including retail's strict containment and near-coincident
branches. A live model flag at `+0x74` adds a final transform:
transform the merged center by model matrix `+0xc8` and multiply
the radius by the length of the transformed normalized diagonal,
not by that matrix's longest basis vector (PAL5 `0x508300` →
`0x50f930`; PAL5Q `0x5088a0` → `0x510020`; shared atomic world
sphere `0x42dcb0`–`0x42de5f`). The ordered fold and optional
matrix path are why local DFF morph sphere zero, a union of
NOD boxes, and the transparency sort point are not interchangeable
with the live record sphere. Exact per-record admission still needs
those live initialization inputs or a verified reconstruction.

**Cold authored sphere check.** The cold model setup scales the
clump root's existing frame before post-appending NOD rotations in
Y, X, Z order and then translation (PAL5 `0x757580`–`0x757667`;
PAL5Q `0x759670`–`0x759757`). Do not discard the DFF root's
authored translation. An offline reconstruction for the nine/four
ordinary candidates follows the authored frame hierarchy, uses
the single rigid morph target in each atomic, then folds the first
256 world spheres. It evaluates both serialized and reversed live
order assumptions and takes the translated NOD fallback below
radius 1. This is the base cold state without the optional model
correction or runtime changes; the native model constructor
initializes the correction flag clear (`0x50a041` / `0x50a731`).

At the retained PAL5 camera, both order assumptions admit ordinary
nodes `26, 1, 76, 2, 43, 77, 27` and reject `45, 30`. Evaluated
with that same camera, PAL5Q admits `1, 76, 2, 77` in both orders.
Nodes 76 and 77 use the NOD fallback in both releases. The
nearest predicted ordinary-record test to the boundary is over
30 world units away in each reconstruction. This does not make
the sphere fold order-independent: PAL5's building at node 1 has
320 authored atomics, so the two capped inputs predict signed
plane margins of approximately -231 and -174, respectively. Neither
reaches the rejection boundary in this view.

Held-out PAL5 atomics at arrivals 5–7 independently validate the
node 1 transform: all basis components match, and each reconstructed
world origin is within `0.001` units of the native capture. The
animated node 43 marker's basis also matches, but its captured Z
is about 2.05 units beyond the cold authored origin. That placement
is not an exact live sphere check. The ordinary candidate list is
therefore a prediction plus a partial capture join, not a census
of live admissions or atomic submissions; PAL5Q has no comparable
held-out ordinary-prop trace at this camera.

**From an admitted record to a rigid arrival.** The ordinary main
record callback reaches PAL5 `0x53a6e0` → `0x506270` and PAL5Q
`0x53ae20` → `0x506800`. Descriptor word `+0x08` or `+0x18` must
equal 1 for the standard clump branch. This branch runs the skin
path, the separate `+0x44` path when requested by the caller, then
the rigid loop, and recurses into linked child models at `+0x230`.
Do not treat the alternate descriptor branches as the same
producer. The PAL5 clump selector can pick an alternate live model
through `+0x1c4` (`0x507450`); a reused model is also not a fresh
stream-and-clone input.

The rigid loop reads model `+0x28` in index order (`0x5094c0` /
`0x509bb0`), not the capped sphere array. Its collector walks live
clump links and appends eligible atomics (`0x507b78` → `0x50f870`,
`0x508118` → `0x50ff60`). Ordinary mode rejects primary mask
`0xc00c803f`, and the collector additionally excludes `l/L`
(`0x00100000`), which belongs to the separate `+0x44` list. The
alternate mode tests primary `0x80000000` instead. A model with
`+0x74` set dispatches a separate path before this loop. In the
loop, secondary `<` (`0x400`) saves the current atomic at manager
`+0xfc` and exits the **whole rigid loop**, before the current
atomic's ordinary callback and before updating model `+0x60`.
Do not skip just that atomic and continue. Secondary `u/U`
(`0x2`) adds to a separate collection and continues. Primary `&`
(`0x08000000`) requests atomic fade target `1.0f` before the
ordinary callback (`0x509525`–`0x5095f5`,
`0x509c15`–`0x509ce5`). Neither `<` nor `&` occurs among the
projected ordinary-list atomics at the retained Shushan view in
either title; adding these branches leaves the prediction intact.

The ordinary callback (`0x53a710` / `0x53ae50`) rechecks primary
eligibility. Secondary `o/O` (`0x8`) then wins over the sorted
test: it appends the atomic to manager `+0x11c`, whose separate
drain draws directly in list order and clears the list
(`0x53a970` / `0x53b0b0`, called at `0x822340` / `0x857247`).
Otherwise, primary `*` (`0x04000000`), a nonnull live particle
emitter list, or live opacity below `0.99f` takes ordinary
sorted insertion (`0x53a890` / `0x53afd0`). With none of those
conditions and finite opacity at or above the threshold, the
callback draws immediately. Both threshold operands contain
`0x3f7d70a4`. The shared `0x4917c0` reads the atomic's plugin slot
registered as `0x130` at `0x491070`; it does not inspect texture
alpha, material blend mode, or the number of particle draw calls.
The slot starts null and the particle stream reader can populate
it. The opacity getter reads the live atomic extension, not the
authored material alpha.

**Record fade and atomic opacity are distinct.** The ordinary NOD
constructor starts record `+0x31c` at `1.0f` and `+0x318` at
`0x10000` (`0x756ba0` / `0x758c90`). The tick calls virtual
`+0x74` with frame delta, before refreshing the distance at
`+0x310` and running `+0x78` state selection
(`0x756e46`–`0x756f41`, `0x758f36`–`0x759031`). The fade
step at `0x737db0` / `0x739800` tests either low bit of `+0x318`.
With one set, a positive opacity steps down at 2 per second and
snaps to zero at or below `0.01f`. Otherwise bit `0x10`, if set,
steps toward the requested `+0x320` value at 5 per second,
clamping at the target. Without those flags, opacity below one
steps up at 2 per second and snaps to one at or above `0.99f`.
The constants are identical in both executables. Thus a visibility
query that only sets bit `0x1` can indirectly change later queue
arrivals, without removing that record from the current tree list.
Recomputing a camera's tree walk alone does not reproduce this
history-dependent state.

**Prop draw-state hysteresis.** In both titles the ordinary record's
`+0x78` method (`0x758110` / `0x75a170`) compares the cached 3D
distance at `+0x310` against a per-model limit. The distance comes
from the record translation at `+0x44` and the selected camera
frame position (`0x756eb5`–`0x756f2e` / `0x758fa5`–`0x75901e`),
not from an atomic sort point. The limit multiplies model descriptor
`+0x48` by the truncated product of `VisibleRange`, `0.01f`, and
the current map distance scale. Prequel's regular map load reads
`VisLenScale` into `+0x34c`, defaults zero to 5000, and copies
it to the live range input (`0x730f0e`–`0x730f40`, `0x854f6f`–
`0x854f7d`, `0x76acc0`; PAL5 range helper `0x768db0`).

For descriptor `+0x4c` zero, an unprotected record enters the
protected fade branch (`+0x318` bits `0x101`) strictly beyond the
limit plus 50 and leaves at or within the limit minus 50. The
first update (`0x10000`) uses the unsplit limit and writes opacity
directly. Outside that protected branch, states 0/1 switch to the
alternate branch strictly beyond half the limit; an existing
alternate state returns at or within 40 percent of the limit.
The offset for newly assigned states is zero when `ModelLOD == 1`
and one otherwise: the protected branch writes offset plus 3,
and the distance-selected alternate branch writes offset plus 2.
Descriptor `+0x4c` nonzero reverses the steady protection tests
and writes offset plus 1 regardless of distance state. The
thresholds and branch directions match in both executables.

The draw callback first tests **record** opacity strictly above
`0.01f`. It then forwards the value to the model helper
(`0x7359dc` → `0x50c740`, `0x73742c` → `0x50ce30`). Before
the current rigid loop, that helper uses the list already selected
at model `+0x60`, and also the optional atomic at `+0x74`. The
normal loop selects `+0x28` on completion; other draw paths can
select `+0x44`. If `+0x60` is unset, the helper instead walks
model clump `+0x1c` when `+0x13c` is present. The atomic setter
(`0x697940` / `0x698b90`) skips the write when extension control
bit `0x10` is set or its material table is absent. Otherwise this
mode copies the opacity to the atomic extension `+0x10` and updates
material alpha from the original material bytes. The atomic getter
reads the float at `+0x10`, not the quantized material byte.

The separate `&` path writes a fade **target** at extension
`+0x14` and sets control bits `0x11` when the target needs changing.
It does not set the current opacity to one before the queue test.
The model tick advances that fade on both atomic lists
(`0x50994b`, `0x5099df` / `0x50a03b`, `0x50a0cf`); the
completion branch clears the active bit `0x1`, not the setter
interlock `0x10`. A rigid arrival therefore cannot be classified
from the record fade or raw DFF material alpha alone.

**The special routes are not sorted-queue submissions.** The
`<` write targets the `RwGlow` instance returned by `0x517660` /
`0x517d50`, not the model queue manager. This is a single slot:
later writes replace the previous pointer. The main loop calls
the screen-effect pass after sorted replay (`0x8225ba` →
`0x69b510`, `0x8574c6` → `0x69c760`). In the saved-atomic arm,
the pass sets up the screen texture/material path, calls the
atomic's live render callback at `+0x48` directly, and clears the
slot (`0x69ba08`–`0x69bd53`, `0x69cc58`–`0x69cfa3`).
Do not count that draw as replay or assume this arm always runs:
the `RwGlow +0x58` full-screen distortion branch takes precedence.

The `u/U` collection is independent of `RwGlow` and additive to
normal dispatch. Its late consumer (`0x822622` → `0x6a3530`,
`0x85752e` → `0x6a4a00`) reads the atomic list at its own `+0x0c`.
The inspected draw arm installs an alternate material callback and
calls the atomic's live `+0x48` render callback directly
(`0x6a39a0`–`0x6a3ccd`, `0x6a4e70`–`0x6a519d`).
It is a separate draw opportunity, not a second insertion into
the main sorted list.

The `o/O` direct-list drain is **earlier** than the ordinary
main world walk: `0x822340` precedes `0x822401`, and `0x857247`
precedes `0x857308`. The later sorted flush is a different
call. The ordinary main world walk's writes therefore cannot
appear at that earlier drain in the same invocation; they are
available to the next eligible drain unless cleared first.
The known explicit clears outside the draining routine are in
record/scene teardown (`0x7585e4`, `0x80eae5` /
`0x75a644`, `0x8411d5`). The trace does not assign all entries
at an early drain to the preceding main view: producers before
the drain can contribute too. Keep this list distinct from the
view-local sorted queue.

In both titles, full reflected-world traversal is one such
producer. The mirror consumers (`0x827440` → `0x759240` /
`0x85d41c` → `0x75b100`) call the reflected prop wrappers
(`0x756c80` / `0x758d70`). These require record `+0x3ac == 0`
and record opacity strictly above `0.99f`, not the ordinary
main-view `0.01f` admission threshold. They then call the same
rigid render path as main (`0x735970` / `0x7373c0`), including
the `o/O` append to `+0x11c`. The reflection exit flush
(`0x827485` / `0x85d461`) drains only sorted list `+0x10c`,
leaving those direct entries available to the following main
drain. A full mirror traversal can therefore contribute in the
same frame, or append another slot for an atomic already queued
by the previous main traversal. Both append helpers store the
atomic pointer at the current count and increment it without
testing for duplicates (`0x53ef10`–`0x53ef2d` /
`0x53f660`–`0x53f67d`). Do not deduplicate across views or infer
the source of a slot from its device draw alone.

The reflection veto is authored for cold placed props: both
native NOD construction paths copy the raw row word at `+0x9c`
to record `+0x3ac` (PAL5 `0x75884b`, `0x758aba`; PAL5Q
`0x75a8ab`, `0x75ab1a`). Across the four Mingzhou sectors,
799 of the 810 rows set it to `1`; the other 11 set it to
zero. All five placements of roles carrying any authored
`o/O` atomic set it to `1`: one each of 12795 and 13122,
and all three placements of 21302. The ordinary reflected
prop wrapper therefore cannot append these witnesses with
their cold flags, even at full opacity. The 111 PAL5 Shushan
rows likewise all set the veto. This removes the ordinary
mirror path as a cold source for these fixtures, not from
the general list model; the archive does not read the live
record or prove which prior invocation appended the slot.

The direct drain re-reads the live primary flags for each entry
and invokes the immediate draw helper (`0x53a970` → `0x6bcd20` /
`0x53b0b0` → `0x6be7b0`). The helper re-reads atomic opacity
and skips a finite value below `0.01f`. Exactly `0.01f` passes
that check, unlike the strict record-opacity gate earlier in
main world dispatch. An append or even a drained slot does not
therefore prove a device draw. Observe live atomic opacity and the
callback at drain time in addition to the append.

**Cold authored forced-sort projection.** Following the tree
order, fresh-clump atomic order, role descriptor words and DFF
tags predicts five forced PAL5 arrivals from nodes
`65, 69, 67, 68, 70`, three more from node 1 (atomic indices
`4, 5, 6`), then node 43's atomic 0. None of the 703 PAL5 or
90 PAL5Q atomics in the Shushan DFF census carries the authored
`0x130` extension. These nine predictions match the first nine
rigid arrivals in 142 complete retained PAL5 main flushes across
six captures at the same eye. The comparison uses local sphere
centers and frame bases, and checks cold origins within `0.001`
units except for the animated marker. These are placement and
arrival checks, not bit-exact key parity.

At the same camera PAL5Q predicts the five root `*` arrivals,
but the ten other visited pre-gate rows route to `+0x11c` by
authored `o/O`; neither ordinary building contributes an
authored `*` arrival. This PAL5Q result is unverified against
retail captures. At this view, 354 remaining PAL5 and seven
remaining PAL5Q projected ordinary-list atomics have neither
an authored force-sort tag nor the authored separate-list tag.
Their live opacity or a runtime-installed emitter can still
change the route. The retained flush data does not record either
opacity at dispatch. The next comparison needs record identity,
flags and opacity before and after the tick, the model's selected
opacity list, then atomic identity, flag words, opacity after
the setter, particle-list presence and actual route. Include a
visibility fade crossing as well as a steady camera; a queue-only
probe misses both immediate routes and rejected records. The
authored projection does not authorize replacing production order.

**A Prequel harbor capture target.** The authored census covers
all 810 placed rows in the four loose Mingzhou sectors, 76
resolved role IDs and 903 DFF atomics. It finds no authored `<`,
`u/U`, `&`, or `0x130` atomic extension. Of twelve `o/O` atomics
across three roles, only role 21302 atomic 0 also satisfies the
authored standard descriptor and ordinary primary mask. It has
both `o/O` and `*`, so it specifically distinguishes diversion
precedence from a forced-sort implementation. Its placements
are nodes 19 and 805 in `mingzhou_1_0.nod` and node 808 in
`mingzhou_1_1.nod`. These are capture targets, not verified
admissions or draw counts; the live clump, camera and cross-tree
registry still determine which records submit.

**Retained Mingzhou main arrivals.** The offline join matches the
local sphere center exactly, the three composed frame basis vectors
within `1e-5` per component, and the composed atomic origin within
`0.003` units. It uniquely identifies 282 of 2,594 rigid arrivals
across 143 complete main flushes with those fields. This is a
partial join, not a reconstruction of every world submission.
At the same recorded eye `(6396, 346, 4310)` and view direction,
`mingzhou_0_0` node 419 (role 27020, atomic 1) arrives before
`mingzhou_0_1` node 2 (role 21250, atomic 3) in all 24 steady
flushes. Their arrival order reverses in all 24 main flushes of
the separate reflected-rigid-source capture, but they still drain
at zero-based slots 25 and 26 respectively. Fixed authored sector
order alone cannot explain both arrival sequences; this comparison
does not identify the live tree registry order in either run. The
offline Rust queue model reproduces all 48 complete drain sequences
when fed the recorded arrivals and sort points. That verifies replay,
not independent generation of the arrivals or points.

As an order-sensitivity check, replay the same 48 queues with their
arrival arrays reversed, keeping the recorded eye, points, and flags
fixed. The recorded-order control matches every native drain; the
reversed replay changes the drain order in all 48. Each input queue
has unique atomics, so repeated key publication is not needed to
produce this result: same-priority distance ties retain arrival order.
The changed draw pairs include main-world rigid arrivals, but their
fingerprints do not uniquely identify authored sectors. A full
reversal also changes within-tree order, so this rejects arbitrary
arrival order, not a sector-only permutation. It does not show
whether any changed pair overlaps on screen or alters pixels.

**Whole-tree test.** Check all 24 permutations of the four Mingzhou
roots. All 810 authored NOD points are strictly off shared seams and
inside exactly one inclusive root box. Even adding the cold translated
root-frame fallback positions of eligible authored clumps gives no
row with two possible roots. Changing the tree order cannot change
cold geometric ownership in this fixture. This does not census
runtime-created/moved records or test other maps.

For the sorted queue, permute contiguous blocks of the seven observed
world-prop arrivals without reordering within a block or moving any
later producer. The 24 steady frames expose that boundary in their
producer chains; the other 24 lack chains, so applying the same boundary
there is a corroborating reconstruction, not direct attribution.
Preserve both exact authored sector joins in every partition. With
unknown ownership left unconstrained, some candidate cuts change the
drain; every such change splits adjacent arrivals with identical live
atomic XZ origins. Keeping those arrivals together leaves **zero
drain changes in 2,064 block permutations**. An independent assignment
using live atomic XZ origins as a sector proxy qualifies 36 of the 48
frames and also leaves all 120 permutations unchanged. It declines 12
frames with out-of-root atomic origins. Neither origin rule is a
native tree-ownership proof; the retained capture does not expose
tree IDs for the remaining tied arrivals.

The early direct witness is a confirmed ordering exception at the
command level: changing the relative root order yields `19,805,808`
or `808,19,805`. In all four archived frames, node 808 is entirely
clipped. In the chapter's line-147 static camera projection, nodes
19 and 808 are both in view, but no clipped triangle from one overlaps
a triangle from the other. Thus neither check demonstrates a
cross-tree pixel difference for this witness. The archived test only
covers these draws, not every direct-list or interleaved producer.

In the 47 flushes with producer chains at this eye, both props go
through the main world's record callback, but not the same model
branch. Node 419 reaches the return at `0x509f48` via `0x5068a5`:
record `+0x314 > 1` selected `0x509d40`, with model `+0x74` null
and no entries in `+0x44`, so the routine dispatched from `+0x28`.
Node 2 reaches `0x509cd4` via `0x5068af` and uses the ordinary
`0x509bb0` loop over `+0x28`. A `+0x28` atomic alone is therefore
not proof that the ordinary branch ran. The reversal capture lacks
these producer chains; its placement and queue evidence does not
give the two live record states or the tree addresses.

The static Mingzhou map range does not predict those live branches.
A cold comparison using the recorded render eye,
the installed `VisibleRange=100` and `ModelLOD=1`, and map
`VisLenScale=2800` gives node 419 a limit of 1680 and puts it in
the zero-opacity protected branch. It gives node 2 state 2 at a
distance of about 2420 against a limit of 2800. Retail instead
submitted both, and node 2 used the ordinary branch.

The shipped Prequel chapter explains the mismatch. `m001_1.lua`
lines 332–333 change to Mingzhou (map 1065) and call script 7002
(`m001_2.lua` in `scriptlist.ini`). Line 85 queues
`map.SetViewRange(7000)`, and line 101 sets the exact retained eye
`(6396, 346, 4310)`; its look direction agrees within `0.0001`
per component after normalization. The next range writes, 10000
and 2500, are later at lines 151 and 168. The binding
`0x8b3390` queues the range assignment, whose handler at
`0x8b3340` writes the live base at `+0x424` and uses `0x76acc0`
to update camera far clip. The ordinary prop state reads that
same range helper. It is not a camera-only command in retail.

At 100 percent visible range, replaying the scripted limit with
the recorded eye gives node 419 limit 4200 and unprotected state
2, and node 2 limit 7000 and unprotected state 0 or 1. These
predictions match the two retained branch stacks and hold across
the modeled prior states. This identifies a content-backed range
override, not a measurement of the live tick inputs. A capture
should record the queued range write, selected camera position,
cached distance, descriptor words, and pre/post flags, state and
opacity. Yaobow's camera-only `map.SetViewRange` implementation
does not model this prop-state input; leave rendering unchanged
until the producer has been qualified.

None of the 2,594 rigid arrivals carries role 21302 atomic 0's
local sphere center. Its composed atomic origins are approximately
`(8848.596, 397.321, 4727.773)`, `(6331.304, 635.247, 594.497)`,
and `(6866.651, 94.164, 8915.811)` for nodes 19, 805, and 808
respectively. The retained `atomicDraws` samples are all marked
`main-replay` and carry skin packet state; the reflected `immediate`
field is a counter by route, not a per-atomic record. Neither observes
the main `+0x11c` drain. Absence from the sorted queue is therefore
not evidence of admission or a direct draw. A positive test must
identify one of these placements at the ordinary dispatcher and
observe both its append and a subsequent direct-list drain.
With the static map range only node 19 projects to the ordinary
model branch at that eye. With the scripted 7000 range, the
role's limit is 14000 and all three placements project to the
ordinary branch. This does not establish tree admission, the
atomic's live tag bits, or a direct draw at any of the placements.

The witness's sole atomic uses frame 2, whose first User Data
string has the tag `[*XOG]`. In Prequel the tag contributes
primary `0x04020080` and secondary `0x8`: `G` selects pre-gate
registration, `X` would give sorted priority, and `O` diverts
before the `*` forced-sort branch. The authored XZ for each
placement is strictly inside exactly one root. Nodes 19 and 805
are NOD rows 154 and 192 in `mingzhou_1_0`; node 808 is row 48
in `mingzhou_1_1` (zero-based). With successful synchronous
registration of this clump, these records go on their roots'
pre-gate lists. Neither their individual spheres nor the root's
own frustum test gates that candidate emission.

Among just these three witnesses, if all reach the direct
append through main world dispatch, the cold relative order is
`19, 805, 808` or `808, 19, 805`, depending on live tree order.
The two `mingzhou_1_0` entries should not reverse relative to
one another under that registration path. Other props and
other passes may contribute slots, so compare this as a
subsequence and tag the producer. This sharpens the capture
target without claiming that the append or the draw was observed.

For an entry with this witness's `*` and `X` bits still set at
drain time, the immediate helper has a paired raster path in
both titles. It invokes the same atomic callback first with
depth writes on and alpha comparison `GREATEREQUAL`, then with
depth writes off and `LESSEQUAL`. The shared reference is the
truncated product of 200 and live atomic opacity
(`0x6bcfbe`–`0x6bd0c3` / `0x6bea4e`–`0x6beb53`).
These are the states requested by the wrapper; record the actual
device states for each callback rather than taking one draw per
drained slot or assuming the callback preserves every state.
Both helpers also have an earlier callback site for non-emitter
atomics with a missing resource entry. They check geometry
`+0x58` for a single morph target and atomic `+0x14` otherwise.
If the selected entry is null, the helper enables its setup
states, invokes the same saved callback and continues into the
normal path (`0x6bcd71`–`0x6bcdef` / `0x6be801`–`0x6be87f`).
A cold witness can therefore reach three callback sites; the
retail device draw count is still a separate observation.

The authored mesh is one rigid material, 36 vertices and 30
triangles. Its Bin Mesh has one strip of 43 indices (41
assembled primitives, including degenerates) and the material
names `jz_mingzhou_yuanshan` as its texture. A device trace
search for exactly 30 primitives would miss the original
strip if it is submitted unchanged. Offline triangle clipping at
the retained eye uses
the recorded forward direction and assumes an unrolled, 16:9
camera, near/far 10/7000 and vertical view window 0.375. None of
the three placements has projected area there. At the wider
0.80625 sensitivity setting, only node 808 has any projected
area. The retained queue capture does not record the lens, so a
pixel comparison at that eye is not a reliable direct-draw check.
At the same assumed ordinary lens, the chapter's next camera
at line 122 of `m001_2.lua` puts 20 triangles of node 805 inside
or across the frustum; line 144 exposes 20 of node 19 and 10
of node 805. These poses are better pixel-capture candidates,
not evidence of unoccluded pixels or live submissions.

The retained Prequel D3D9 archive independently confirms the
six early main-view device submissions in frame 65000 (Present
call `135120901`). The fixed-function world matrices and shader
constants join to the authored transforms, in order: node 19
(`135104647`, `135104656`), node 805 (`135104666`, `135104675`),
then node 808 (`135104685`, `135104694`). The three world matrices
agree with the cold reconstruction to within 0.001 per element.
All six submit the original 36-vertex, 41-primitive strip. At
the device, each pair uses source-alpha blending, `LESSEQUAL`
depth testing, and alpha reference 200. The first draw writes
depth with `GREATEREQUAL` alpha; the second has depth writes off
with `LESSEQUAL` alpha. After these pairs, call `135104698`
clears depth and stencil but **not color**, before the game
restores its shorter world projection. Their depth writes can
affect other draws in the early pass but cannot order the later
world pass. Identical strip dimensions elsewhere in the frame
are not this fingerprint; for example, the atlas issues
same-size pairs that change cull mode, not the main alpha/depth
pair.

The three draws immediately before those pairs (`135104628`,
`135104630`, `135104632`) independently join to the map's
authored sky: `envinfo.env` selects role 2016,
`_skybox_guanmuyuanye.dff`, whose three strips have
vertex/primitive counts `20/37`, `141/258`, and `120/218`.
The aligned main loop calls the sky wrapper, then the
`+0x11c` drain, then the camera clear (`0x822319`, `0x822340`,
`0x82236b` / `0x857221`, `0x857247`, `0x857272`); the sky
wrapper's optional flush consumes `+0x10c`, not `+0x11c`.
This places the six world-space witness draws in the direct
drain window rather than in the sky's sorted flush.

The actual early main projection has view window `2/3` by
`0.375` and a farther clip than the later world projection.
Using its recorded view and projection, the three submitted
strips clip to no projected triangle area at this particular
pose. Thus the archived draw calls are positive evidence even
though a screenshot cannot show these meshes here. This confirms
the Prequel device-stage order and state at one pose, not the
CPU append's invocation or origin, prior opacity history,
live root pointers, or the corresponding PAL5 device sequence.

Two held-out archive frames repeat the same ordered six draws:
frame 66000 at calls `145064300`–`145064347`, and frame 67000
at `153363622`–`153363669`. The three shapes again match the
authored transforms, share alpha reference 200, and follow the
sky immediately before a depth/stencil-only clear. The view
matrices give different eyes, approximately `(6359, 567, 5100)`
and `(5459, 593, 5022)`, but the strips still have no projected
area in either recorded projection. This extends the device
evidence to three poses, not to a fade crossing or a placement
with visible pixel coverage.

An archive transform scan from call `127448629` through the
last complete line at `149118490` matched the three witness
matrices in 1,079 long-perspective frames each. Only node 805
had projected triangle area, in 247 of those frames. Frame
65455 is a strong candidate: 20 projected triangles at eye
approximately `(6574.38, 420.55, 4370.15)`, from its world
matrix at call `139901028`. A transform identifies a camera and
placement, not a device draw or an unoccluded pixel. The
bounded draw dump of this frame independently confirms the
same six submissions. Node 805's draws at `139901035` and
`139901044` have the same paired states and alpha reference
200 as the off-screen frames. The preceding color baseline
can be sampled after `139901025`; all three pairs precede the
depth/stencil-only clear at `139901067`.

Headless replay of the archived calls confirms a real color
contribution from node 805. Comparing the 1280×720 early color
target after `139901025`, `139901035`, and `139901044` leaves
1,174 changed RGB pixels after the depth-writing draw and
2,212 more changes across the second comparison; the pair's
net change covers 3,385 RGB pixels. Its bounds, X `859..1143`
and Y `268..291` inclusive, are inside the projected strip
envelope. These are replay readbacks, not an original live
framebuffer dump or a Vulkan comparison. The replayer warned
that the requested driver module was unsupported, so the
counts do not establish parity across D3D9 backends. They do
show that merging or dropping either pass can change color;
the later clear removes only its depth and stencil writes.

**PAL5 controls and the port boundary.** An offline sweep of the
installed PAL5 `Map` NOD files decoded 41,342 rows in 197 files
and 11,738 atomics across 1,321 referenced roles. It found 68
authored `o/O` atomics across 15 roles; none also sets `X`.
This is not a negative result for runtime-generated flags or
non-NOD producers. There is no identical cold placed-prop
counterpart to Mingzhou role 21302 in that sweep. Outdoor
`shushan` (not `sn_shushan`) does have ordinary `*`/`O`
single-pass controls: role 3857 has five placements with
the reflection veto; role 11069 at `shushan_1_0` node 1 has
no veto. Both use the standard clump descriptor and pass the
authored ordinary atomic mask. This gives separate main and
potential mirror controls for PAL5; admission and actual
device submissions still need a native capture.

Yaobow's rigid atomic capture exposes both authored flag words
as `authored_flags` and `authored_secondary_flags`. Older captures
omit the latter; treat an omitted word as unknown, not zero.
This is provenance, not live queue state. The DFF loader does not
route `o/O` into an early phase, and Vulkan's main transparency
hook reorders only surviving transparency groups. It cannot
recover an off-view direct slot, insert a draw before the world
depth clear, or reproduce a separate depth-writing head and
read-only tail merely by changing sort order. Keep the early
direct path separate from the sorted queue replacement.

PAL5Q's main and reflection entry points reach `0x78c060` from
`0x857308` and `0x85d1cb`; that wrapper reaches the tree through
`0x771e00`. The atlas dispatch instead calls `0x78c230` from
`0x85cc6d` and `0x85cd17`, reaching the same tree through the
explicit-camera wrapper `0x771ed0`. Each tree wrapper clears the
candidate list at manager `+0x110`, traverses, then consumes that
list (`0x771e30`–`0x771eb3`, `0x771ef8`–`0x771f72`). PAL5 has
the corresponding paired tree wrappers at `0x76fe40` and `0x76ff10`.
This supports independent spatial queries into one persistent
structure, not reusing the main camera's admitted list for other passes.

NPC model updates are separate from those draw predicates. The inspected update branches pass the frame delta to the model tick (`0x7a786f` → `0x502ed0`, `0x7ab5af` → `0x503440`), which forwards it to the hierarchy animation path (`0x502f2a` → `0x5098c0`, `0x50349a` → `0x509fb0`). Those hierarchy loops do not test camera distance or frustum visibility before advancing their bound animations. This establishes that frustum rejection does not itself stop pose updates on these paths. It does not rule out earlier role activation gates or prove that every distant NPC is ticked each frame. No distance-based pose-rate tier was verified.

CPU skinning caches each joint's skin matrix by its published world-transform revision and shares the palette across meshes of the same armature with identical inverse bind matrices. Republishing an identical pose does not invalidate the palette. This leaves animation updates and both the weighted visible pose and first-joint shadow pose unchanged. The perf counters `mesh.skin_revision_hits`, `mesh.skin_matrices_built`, and `mesh.skin_vertex_rewrites` distinguish palette reuses without rebuilding, joint matrix builds, and render-object vertex rewrites.

For eligible PAL5/PAL5Q Vulkan meshes, animation still publishes each pose, but vertex deformation waits until draw preparation. Current-pose joint bounds enclose both weighted vertices and first-joint shadow vertices. Main and possible mirrored views request the weighted pose; shadow volumes request the first-joint pose, or the weighted pose for casters that share the color buffer. Each buffer keeps its own applied revision, so a pass that becomes visible later can still use the same published pose. Exact per-object tests still run for admitted draws. Unsupported bounds and render paths fall back to deforming both poses.

`mesh.skin_draw_skips` counts meshes that need neither pose, `mesh.skin_shadow_only` counts admissions that only need the separate shadow pose, and `mesh.skin_vertex_rewrites` / `mesh.skin_shadow_rewrites` count actual buffer rewrites. `mesh.skin_deform_ns` measures deformation in both the scene update and render preparation.

`mesh.skin_color_deform_ns` and `mesh.skin_shadow_deform_ns` isolate the weighted color and first-joint CPU vertex updates within that total. Vulkan now uses first-joint vertex shaders for eligible opaque and cutout casters with conservative posed bounds. Each submission slot uploads shared palettes once per pose and draws from persistent bind-pose vertices. An out-of-range joint keeps the bind position, and the cutout variant uses the same UVs and alpha test as the CPU path. Meshes without safe bounds or the required cutout UVs retain CPU shadow deformation; set `RADIANCE_CPU_SHADOW_SKINNING=1` before launch to force it for comparison. Weighted color skinning is unchanged. A fixed-input Vulkan comparison produced identical CPU and GPU depth maps for both caster types; this does not establish full-scene or retail image parity.

In a same-executable PAL5Q A/B with matched cameras, GPU first-joint skinning removed about 375 CPU shadow rewrites per frame at Mingzhou arrival and 234 looking up, saving 3.73 and 2.60 ms/frame of CPU deformation, respectively. Arrival went from 26.87 to 35.35 FPS, and looking up went from 35.40 to 48.70 FPS. The arrival sample uploaded about 16,073 joint transforms per frame for 379 GPU casters. Total shadow draws across cascades stayed near 3,317 per frame, and the measured GPU shadow interval went from 2.74 to 2.19 ms/frame. In the Shushan plaza view, FPS went from 37.11 to 41.02 and CPU shadow deformation from 0.80 ms/frame to zero rewrites. The GPU sample uploaded about 5,293 joints for 124 casters, with roughly 715 total shadow draws per frame in both runs. These are short live-play samples, not fixed-phase visual comparisons.

Retail also skins visible actors in vertex shaders. All 84 shipped PAL5Q `skin_attach_*` and `skin_env_*` vertex programs have byte-identical matches among the decompressed members of PAL5's `Shader.pkg`. The ordinary influence-count families use three rows per joint: the one-influence shader uses its first joint directly; the two- through four-influence shaders blend the rows by the corresponding input weights with no normalization of the weights in the shader. They transform positions by the blended affine matrix and normalize normals after applying its linear part. The ordinary plain variants read the palette at `c10` without the shadow atlas and `c23` with it.

The retail palette builder stores each transform at three registers per **original joint index**, not at the joint's ordinal in the used list. The upload groups consecutive used indices or sends a full register span (PAL5 `0x6ae4bf`–`0x6ae5d1`; PAL5Q `0x6afa4f`–`0x6afb61`). In the inspected multi-influence path, a used-list count above 70 advances to the next draw entry, not to a CPU fallback (PAL5 `0x6acdd1` → `0x6acc18`; PAL5Q `0x6ae361` → `0x6ae1a8`). The count comes from skin metadata at `+0x04`, the second byte of the serialized header in the native writer (`0x4a4cbb`–`0x4a4ce8` in PAL5Q). Do not cap a Vulkan storage-buffer palette at 70 or treat the used list as an index remap.

A read-only audit of shipped `NpcP5`, `MonsterP5`, and `ArmsP5` DFFs found 1,265 PAL5 and 1,702 PAL5Q skin chunks, covering 670,775 and 1,861,226 vertices. No nonzero influence addressed outside its on-disk matrix table and all weight sums were within `0.0001` of one. However, 184 PAL5 and 117 PAL5Q vertices had nonzero influences after an empty slot, and two PAL5Q vertices had a negative weight. A GPU path must not stop scanning at the first zero. Although only two PAL5 and three PAL5Q skins had more than 70 used joints, 759 and 1,281, respectively, had more than 70 matrices. Those are asset counts, not counts of draws admitted by the native runtime.

The Vulkan color path is enabled by default for PAL5/PAL5Q; set `RADIANCE_GPU_WEIGHTED_SKINNING=0` before launch to force CPU color skinning. It uses persistent bind vertices and the same submission-slot palette as first-joint shadows, without changing the lighting, UVs, or instance stride. It admits draw-gated plain opaque, cutout, and `x/X` two-pass alpha meshes with safe pose bounds, valid active indices, and finite nonnegative near-unit weights. If any draw in a mesh is unsupported, that mesh stays on the CPU; this includes bump skin and other blended passes. For the alpha pair, a position-only CPU loop computes the same exact posed bounds used for culling and transparent sorting before the GPU path. The GPU still draws the same adjacent inclusive alpha passes with their original depth and blend states. `mesh.skin_alpha_sort_bounds_ns` measures the retained CPU work separately. The shadow override is independent.

The default x86-64 bounds scan computes XYZ in parallel while preserving
each coordinate's arithmetic and influence order. It changes neither
the transparent sort key nor the admission thresholds. Other architectures
still use the scalar scan; set `RADIANCE_EXACT_ALPHA_SSE=0` to restore it
on x86-64. `RADIANCE_EXACT_ALPHA_SSE=verify` computes both on the same
live pose and checks all six bound coordinates bit-for-bit. All 134,185
comparisons agreed in PAL5Q Shushan (`6112a677`); with exact vertex dedup
enabled, all 791 in PAL5 Shenjiang (`b940bd35`) and 31,164 in PAL5Q
Mingzhou (`c1887f40`) also agreed. Same-build
scalar/SSE/SSE/scalar plaza runs (`12160658`, `39f2f0fc`, `9fdc48cc`,
`6b9e99db`) measured **2.728 / 1.806 / 1.761 / 2.731 ms/frame** of exact
bounds work including palette packing, with about 203 scans/frame and
deduplication and the producer-tree experiment disabled. This saves
about 0.9 ms in the scan; all four samples stayed near the 60 FPS cap and
do not establish an uncapped frame-rate improvement.

At the same Mingzhou arrival camera, a same-build scalar/SSE/SSE/scalar
series (`e2a2447c`, `2f24b80a`, `733e35a9`, `f9b844e7`) measured
**1.519 / 0.823 / 0.859 / 1.513 ms/frame** for that scan and
**43.90 / 46.00 / 45.35 / 43.84 FPS**. All four ran about 60 scans/frame,
with deduplication and the producer tree disabled. Animation phase was not
synchronized. The FPS gain is specific to this CPU-bound fixture, not
the capped Shushan views.

A reused palette-packing buffer matched the exact scalar bounds in
140,277 live comparisons (`54185de1`). In a same-build, uncapped
Shushan plaza series (`46054e86`, `fc72fa9b`, `df2aa6dc`, `43c23448`),
fresh/reused/reused/fresh buffers measured **1.476 / 1.422 / 1.444 /
1.436 ms/frame** at about 203 scans/frame. Throughput was
64.37 / 65.62 / 63.18 / 65.82 FPS. The ranges overlapped and the
fastest fresh run beat both reused runs in throughput. The trial
was removed; the existing exact SIMD scan is unchanged.

The alpha bounds loop now reads the packed bind vertices already cached for Vulkan and skips the divide by one guaranteed by affine admission. It keeps the same vertex order, weighted accumulation order, and AABB midpoint; it does not approximate bounds or switch to the retail packet sort. In matched-camera PAL5Q release replays, bounds time fell from **1.72 to 1.44 ms/frame** at Mingzhou arrival and **3.10 to 2.61 ms/frame** at Shushan plaza. Bounds plus remaining CPU color deformation fell from **2.33 to 2.05** and **3.30 to 2.81 ms/frame**, respectively. GPU reflection intervals were nearly unchanged (Mingzhou **1.05 to 1.06 ms**, Shushan **1.83 to 1.85 ms**). FPS rose from **39.88 to 40.86** and **54.79 to 55.58** in these short pairs; the overall FPS differences are small relative to prior run-to-run spread.

Manually unrolling the four influence slots kept the fixture bounds
bit-identical but did not improve the Shushan plaza scan consistently.
Same-build off/on/on/off runs (`5733f991`, `dbb8b94f`, `3f9140f8`,
`bd37f587`) measured 2.724/2.681/2.771/2.726 ms/frame at about 203
scans per frame. The experiment was removed; it did not reduce the
number of vertices the renderer must visit.

`RADIANCE_DEDUP_ALPHA_BOUNDS=1` skips repeated bind positions with
bit-identical joint slots and weights in the exact alpha scan. The
first occurrence stays in scan order, and draw vertices, bounds policy,
and sort keys are unchanged. Shushan plaza off/on/on/off
(`b1ce0b09`, `2cba55b9`, `f6060bf5`, `b170969d`) measured
2.71–2.80 versus 2.49–2.53 ms/frame at about 203 scans/frame, skipping
about 45,250 duplicate visits/frame. A Mingzhou arrival on/off pair
(`86413594`, `9f593dda`) measured 1.37 versus 1.55 ms/frame, skipping
about 23,830 visits/frame. This is a scan saving, not a demonstrated
full-frame gain. The index is built on first use and remains opt-in.
With fixed-size index allocations, an instrumented PAL5Q
Mingzhou-to-Shushan run (`0e0d34ce`) measured about 56.8 ms of cumulative
index construction across 265 first-use scans by Shushan arrival,
and another 18.3 ms across 206 scans by the plaza. The slowest
individual build was 0.63 ms. Index payload allocated over the whole
run was 2.70 MiB, including prior maps and excluding scratch hashing,
allocator overhead and the per-object cache field. These are cumulative
CPU and allocation measurements, not a peak live-memory or frame-hitch
measurement. The plaza steady-state scan was 2.50 ms/frame.

Measuring cumulative construction within each Vulkan bucketing call
(`9713e569`) found a peak of 18.96 ms in a single view. The opt-in path
now stops starting new builds after spending 1 ms per view; the current
build can finish, and uncached draws use the original exact scan until
they next need bounds. In a repeat of the same route (`abcedf62`), peak
construction was 1.41 ms per view while the plaza still skipped about
45,237 duplicate visits/frame. The plaza exact scan measured 2.63 ms
without the budget and 2.65 ms with it in these two runs. These are
construction peaks, not whole-frame latency peaks or a hard time limit.

A later budgeted off/on/on/off Shushan comparison (`80f95e81`,
`b1c9c8d9`, `2f4bfa75`, `19f69fd1`) did not support a default change.
Plaza throughput in run order was 29.36/33.41/34.02/35.89 FPS, and exact
bounds time was 5.12/4.21/4.25/3.71 ms/frame. The off runs bracketed both
on runs despite similar cascade draw counts, so this set cannot isolate a
throughput gain. Peak construction during the two on routes was 1.94
and 2.58 ms/view.

With the shipping x86-64 SIMD scan active, a same-build Mingzhou arrival
off/on/on/off series (`8e04238d`, `faa3fe9c`, `f8b07382`, `c321691b`)
measured **0.870 / 0.811 / 0.804 / 0.864 ms/frame** of exact bounds work at
about 60.2 scans/frame. Deduplication saved about 23,824 vertex visits per
frame, but FPS was **45.26 / 45.30 / 45.31 / 45.51**: the off runs
bracketed both on runs. Peak index construction was 1.43 and 1.40 ms per
view, and cumulative allocated index payload was 0.89 and 0.86 MiB
(not peak live memory). Deduplication remains opt-in: the incremental
scan saving is about 0.06 ms/frame, without a demonstrated throughput gain.

A fixed-pose Vulkan fixture compares the compiled color variants for opaque, cutout, and paired alpha draws, including a mirrored view with world-plane clipping and a switch back to CPU. To run it, point `PAL5_WEIGHTED_TEST_SPIRV` at the PAL5-enabled `shared` build's `out` directory and run `cargo test --release -p radiance --lib pal5_weighted_color_matches_cpu -- --ignored`.

In the first same-executable PAL5Q A/B, before admitting two-pass alpha, Mingzhou arrival went from 35.11 to 36.31 FPS and Shushan plaza from 44.30 to 38.10 FPS. Only five and two objects per frame, respectively, took the weighted path. CPU weighted deformation went from 3.57 to 3.43 ms/frame in Mingzhou and from 5.43 to 5.90 ms/frame in Shushan. These short live runs do not show a consistent win or establish the cause of the Shushan slowdown.

Per-material profiling with the experimental path enabled shows why its coverage is small. Plain `x/X` two-pass alpha accounts for **2.85 of 3.48 ms/frame** of CPU color deformation at Mingzhou arrival (about 60 of 85 CPU rewrites/frame) and **5.28 of 5.52 ms/frame** at Shushan plaza (203 of 227). Other plain blended draws account for 0.49 and 0.20 ms/frame, respectively. Bump skin costs 0.13 ms/frame at arrival and has no measured color rewrites at the plaza in these samples. No otherwise eligible opaque/cutout writes were recorded as blocked by mixed atomic materials or rejected pose inputs in these views. The first expansion target is the alpha pair, not bump skin or relaxing weight checks.

With the per-material probes disabled and no concurrent build, four sequential Shushan plaza replays at the same camera measured **39.58, 41.70, 44.55, and 44.50 FPS** (GPU on, off, off, on). Both on runs admitted two objects per frame. The last pair was effectively tied, and the two off runs themselves differed by 2.85 FPS. Bone tick and other CPU times also varied between runs. The original 6.20 FPS loss did not repeat; this is not evidence of either a reliable regression or a throughput gain. The runs still do not lock the scene's animation phase.

With the two-pass path admitted, a new same-executable PAL5Q A/B at the matched cameras measured **35.14 to 38.86 FPS** at Mingzhou arrival and **40.51 to 43.33 FPS** at Shushan plaza. The GPU path prepared about **64** and **198** color objects per frame, and full CPU color rewrites fell from about **90 to 25** and **229 to 24**, respectively. Including the position-only sort bounds, CPU color skinning fell from **3.60 to 2.33 ms/frame** at Mingzhou and **5.78 to 3.53 ms/frame** at Shushan. The measured GPU submission intervals rose from **3.24 to 3.64 ms** and **3.27 to 4.71 ms**; both views exercised harbor reflection and directional shadow draw counts stayed effectively unchanged. These are short live runs; Shushan's gain is comparable to its prior run-to-run spread. The fixed-pose fixture is not a full-scene visual comparison.

The default-enabled release prepared about **64** and **198** GPU color objects per frame at Mingzhou arrival and Shushan plaza. The explicit CPU override prepared none at the same Mingzhou camera and restored about 90 full CPU rewrites per frame, up from 25. With the default active, detached HAnim ticks still cost **5.58/5.15 ms/frame** in the populated views, versus **1.75/3.20 ms** for exact alpha sort bounds and **0.65/0.21 ms** for remaining full CPU color deformation (Mingzhou/Shushan). Looking up eliminated the sort-bounds cost but left **5.17/4.38 ms/frame** of detached ticking. The bone-tick timer covers traversal as well as sampling. A read-only audit of all 2,603 shipped Prequel `NpcP5` ANM files reconstructed 286,321 type-1 tracks using the loader's previous-key links: all had finite, strictly increasing timestamps, with 59/121/261 keys at the median/90th/99th percentiles and a maximum of 2,070. This is a corpus count, not a live sample distribution.

Both retail executables use the same RenderWare keyframe advance at `0x40c9e0`. The interpolator retains one cursor into the interleaved clip (`+0x08`) and a key pair per bone. When the next streamed key's **predecessor** time is at or before the sample time, it finds the bone whose current second key is that predecessor, shifts the pair, and advances the clip cursor (`0x40cb24`–`0x40cbd0`). It then evaluates all active pairs through the interpolation callback (`0x40cc1f`; type 1 is registered at `0x42a1f1`). Forward advance wraps only when time is strictly beyond clip duration: it subtracts the duration, reinitializes the pairs and cursor (`0x40c570`), and consumes keys up to the residual time. An absolute seek (`0x40ccb0`) dispatches by delta. In-range backward motion walks each pair's predecessor links and clears the forward cursor (`0x40c8f4`–`0x40c964`); the next positive advance reinitializes it. A backward wrap instead reinitializes and replays to the wrapped time. These are the RenderWare routines' rules, not a claim that all game wrappers pass through overshoot. The game wrappers call advance separately from hierarchy publication (PAL5 `0x54d793` and `0x54d7c5`, Prequel `0x54dee3` and `0x54df15`); hierarchy publication invokes the pose-to-matrix callback and composes the result with the parent matrix (`0x42b7e6`–`0x42b804`).

Yaobow already stores separate bone tracks, so its default interpolator reuses the current or immediately following interval on finite sorted tracks, with binary lookup after a larger jump, wrap, or backward seek. Unordered and non-finite tracks, and custom interpolators, keep the existing lookup behavior. This changes interval lookup only; it does not copy the retail clip clock or change interpolation arithmetic, update cadence, or pose publication.

A separate trial cached the default quaternion setup for the selected
interval, but still sampled and published each pose. It matched the
uncached local matrix bits in 764,877 PAL5 comparisons (`b52648a7`)
and 2,905,904 PAL5Q comparisons (`7dd0bd0f`). Same-build Mingzhou
arrival off/on/on/off (`f99e9b87`, `3616a113`, `11a5a681`, `754ce761`)
measured **3.000 / 3.017 / 2.924 / 2.914 ms/frame** for bone ticks and
**43.98 / 44.91 / 45.84 / 45.53 FPS** at the same camera. Workload
was about 170–171 ticks/frame. The fastest baseline tick was faster
than either enabled run. The trial was removed; the existing interval
lookup cursor remains.

Eligible PAL5/PAL5Q detached DFF skeletons use precomputed child-first
ticks by default. The list calls the same native bone
update without walking entity/component bags each frame. Only enabled
trees with known native default-interpolator bones and no other updatable
components qualify. Structure, component, enabled-state, and interpolator
changes invalidate the list and restore the generic traversal. Pose
publication, frame mirroring, blends, and animation cadence are unchanged.

Same-executable PAL5Q Mingzhou off/on/on/off runs (`e33ffabd`, `61baac16`,
`c115f7a2`, `06edde4e`) measured detached ticks at 4.88–4.94 → 2.86
ms/frame at arrival and 4.43–4.74 → 2.79–2.80 ms looking up. Detached
world propagation rose from 0.41–0.42 to 1.53–1.65 ms at arrival and
from 0.38–0.41 to 1.45–1.56 ms looking up, offsetting part of the
savings. Total armature advancement still fell from 5.89–5.95 to
4.94–5.10 ms at arrival and from 5.33–5.70 to 4.77–4.92 ms looking up.
The camera matched, not the live animation phase; look-up throughput
overlapped, and the cause of the publication cost shift is not yet
verified.

The default also publishes detached world matrices from the precomputed
parent-first list. It uses the same matrix composition, parent snapshot, offset,
and bitwise revision check as the generic path. The same invalidation
rules apply; frame mirroring still follows world publication.
Use `RADIANCE_COMPACT_BONE_TICKS=0` to restore both original paths, or
`RADIANCE_COMPACT_BONE_PUBLISH=0` to isolate the original publisher.

Holding compact ticks on in a same-executable off/on/on/off publisher
comparison (`e471d57f`, `fb969a28`, `e9200856`, `0590caac`) lowered
Mingzhou detached world propagation from 1.62–1.73 to 0.98–1.12
ms/frame at arrival and 1.55–1.78 to 0.92–1.00 ms looking up. Total
armature advancement was 5.06–5.39 vs. 4.47–5.01 ms at arrival and
4.91–5.54 vs. 4.16–4.47 ms looking up. The fixed-input fixture matched
matrix bits, world revisions and socket transforms across the three
paths, including a held pose and a disabled subtree. Live throughput
overlapped; this recovers part of the publication cost without
establishing why compact ticks made recursive publication slower.

With both switches toggled together, PAL5Q's same-build Mingzhou
off/on/on/off runs (`d761079b`, `219b1ad0`, `5f778442`, `9fa68cde`) cut
total armature time from 5.79–5.92 to 4.46–4.65 ms/frame at arrival and
from 5.32–5.61 to 4.32–4.50 ms looking up. The Shushan on/off pair
(`d7022d47`, `4e63a092`) measured 4.26 → 3.41 ms at arrival, 4.72 →
3.58 ms in the plaza, and 4.21 → 3.26 ms looking up. Mingzhou FPS ranges
still overlapped. Shushan plaza went from 56.70 to 59.57 FPS in that
pair, while the other Shushan views were near 60 in both modes.
Publication is still slower than the all-off path (Mingzhou arrival
0.45–0.46 vs. 1.00–1.05 ms), but the lower tick cost more than offsets
it. Camera and quality matched; these live samples do not establish
identical animation phases or a general FPS uplift.

With both switches enabled, capture-clock smoke runs in PAL5
Kuangfeng Mountain Road (`551afdd2`) and PAL5Q Mingzhou (`261ae2ac`)
showed identical repeated screenshots while paused and after six fixed
steps settled, with changed pixels across the step and no armature
ticks while paused. This checks the live clock path, not image
equivalence between the original and compact traversal.

`RADIANCE_VERIFY_COMPACT_ARMATURE=1` compares both paths in-process,
restoring the same bone clocks, key intervals, and transforms between
runs. It checks matrix bits and revisions before frame mirroring and
event dispatch, which still run once. Do not benchmark with it enabled.
The PAL5 Kuangfeng Mountain Road replay (`0a1a36e2`) passed 34,768
live tick and publication comparisons; the PAL5Q Mingzhou replay
(`8c412061`) passed 24,226 of each. The separate fixed-input fixture
covers event timing, blends, and fallback. These checks compare the
original and compact Yaobow paths, not Yaobow and retail images.

With the verifier off and the render roster at its shipping default,
the final Mingzhou opt-out/default/default/opt-out runs (`07657f08`,
`9ff816cc`, `6ea2cfeb`, `1264938b`) measured 5.95–6.04 → 4.45 ms/frame
of armature advancement at arrival and 5.58–5.80 → 4.16–4.20 ms
looking up. FPS was 42.21–43.05 → 45.01–45.07 and 51.74–54.44 →
58.36–58.66, respectively. Both defaults used flat publication;
the opt-out restored both original paths. These are matched-camera
throughput samples, not fixed-phase visual comparisons.

In short PAL5Q release replays at matching cameras with GPU color skinning enabled, the interval change reduced detached bone ticks from **5.47 to 5.11 ms/frame** at Mingzhou arrival and **5.10 to 4.30 ms/frame** at Shushan plaza. FPS went from **38.56 to 40.92** and **46.62 to 48.36**, respectively. Looking up also reduced the tick cost (Mingzhou **5.37 to 4.88 ms/frame**; Shushan **4.62 to 3.93 ms/frame**). These runs measure the whole detached tick, not lookup latency in isolation, and do not lock the scene's animation phase.

Normal-mapped variants need separate treatment. `skin_attach_n_*` consumes the tangent vertex input directly and builds its bitangent from that input and the skinned normal. `skin_attach_n_sm_*` and `skin_attach_n_plit_sm_*` do not consume a vertex tangent: they build the basis from the skinned normal and vertex constant `c254`. Both executables have a conditional two-register upload starting at `c254` (PAL5 `0x6b0838`–`0x6b083d`, PAL5Q `0x6b1dc8`–`0x6b1dcd`). The PAL5Q call is reached from the material dispatcher at `0x6ae60a` and sources its setup data through the material extension lookup at `0x41dcf0`; this conditional writer does not establish the effective value at a representative shadowed bump draw. Yaobow's generic CPU deformation instead transforms authored tangents with the joint directions and defensively handles invalid indices and non-unit weights. Start a Vulkan color port with the ordinary plain family and preserve the CPU fallback until the authored inputs and fixed-pose output agree. Before extending it to bump materials, verify how the native vertex stream supplies the tangent and capture the actual `c254` value; a common weighted-tangent implementation is not established as retail behavior.

In a back-to-back PAL5Q opening replay to Mingzhou, splitting the poses reduced weighted rewrites from 375 to 90 per frame at the arrival camera and from 234 to zero when looking up. Deformation fell from 13.75 to 7.21 ms/frame at arrival and from 9.24 to 2.65 ms/frame looking up, while the split build still rewrote about 374 and 234 shadow buffers per frame, respectively. Measured frame rates were 21.87 to 24.92 FPS at arrival and 26.45 to 30.93 FPS looking up. These runs used the same camera poses but did not lock animation phase for image comparison.

A separate PAL5Q release run loaded daytime Shushan (map 29) through a disposable save after the opening replay. The retail entrance XZ `(4859, 9551)` produced a close ground-only view in this fixture, so the benchmark also used a populated plaza view from `(4859, 3650, 8900)` aimed toward `(4859, 3050, 6800)`. Over 385 frames the plaza ran at **38.74 FPS** (25.80 ms/frame), including **6.16 ms/frame** of skin deformation, about 229 weighted and 124 shadow rewrites per frame, and roughly one CPU core of process time. Looking up from the same eye reached 59.75 FPS with 0.04 ms/frame of deformation. The plaza capture showed missing-texture placeholders; this is a current-build performance sample, not an A/B speedup measurement or evidence of retail image parity.

Follow-up release profiling split animation advancement from render-time deformation. At Mingzhou arrival, the frame took **37.22 ms**: armature advancement took **7.37 ms**, including **6.42 ms** ticking 170 detached bone trees. At the Shushan plaza it took **28.46 ms**: advancement took **6.53 ms**, including **5.71 ms** ticking 92 detached bone trees. Looking up from either camera barely changed that workload, even though deformation fell from 6.98 to 2.36 ms in Mingzhou and from 6.39 to 0.04 ms in Shushan. The draw gate runs after animation, so avoiding vertex rewrites does not avoid traversal and keyframe sampling. The bone-tick timer includes both; it does not attribute the whole cost to interpolation.

Mingzhou also spent **6.78 ms** in draw bucketing excluding deformation (including 0.40 ms in posed bounds and 0.56 ms finding possible reflection planes), **3.51 ms** preparing draw data, and **1.55 ms** recording Vulkan commands. The engine queued about 3,317 sun-shadow draws across all regions per frame. Acquire, fences, and present took about 0.26 ms combined in each populated view, while the process used roughly one CPU core. Those are CPU-side measurements, not per-pass GPU timings. A direct detached HAnim update path could remove generic entity/component dispatch while preserving authored interpolation, event timing, and attachment poses; renderer traversal and draw preparation are separate costs.

The detached HAnim update now bypasses armature lookup and component iteration on nodes with only a bone component. It still walks the live tree in child-first order, honors queued mutations, and retains general dispatch for other nodes. In matched release runs, the detached bone tick fell from **6.44 to 5.54 ms/frame** at Mingzhou arrival and from **5.39 to 4.78 ms/frame** in the Shushan plaza. FPS changed from 26.14 to 26.90 and 37.31 to 37.96, respectively. Looking up in Mingzhou also reduced bone time (6.41 to 5.81 ms/frame) but did not improve FPS in that run.

Visible-tree collection now walks borrowed child arrays instead of cloning each array. Bucketing resolves rendering components once and shares the resulting compact list with rigid-prop indexing and potential water-reflection discovery. Candidates keep their original visible-tree indices, so removing transform-only nodes from those scans does not change draw-order tie breaks. In matched-camera release samples, collection plus bucketing (excluding deformation) fell from **8.38 to 6.17 ms/frame** at Mingzhou arrival and from **5.45 to 3.38 ms/frame** at the Shushan plaza. FPS rose from 28.88 to 30.51 and from 38.62 to 43.09, respectively. These live samples do not lock animation phase or prove pixel parity.

Draw preparation now uploads only the vertex buffer a shadow-only caster uses and prepares material descriptors for it only when the shadow shader samples alpha. Shared materials are prepared once per submission, and host buffer writes reuse VMA's persistent mapping while still flushing non-coherent memory. In the final matched-camera release run, preparation fell from **3.43 to 3.28 ms/frame** at Mingzhou arrival and from **2.15 to 2.07 ms/frame** at Shushan plaza; FPS did not improve consistently. The `vulkan.prepare.color_ns`, `vulkan.prepare.shadow_ns`, and `vulkan.prepare.finalize_ns` timers showed that shadow preparation still accounted for **2.37 ms/frame** at Mingzhou arrival, while color preparation was larger at Shushan plaza (**1.24 ms/frame**). These are CPU-side times; fixed-phase visual parity remains unverified.

With `RADIANCE_PERF=1` on a graphics queue that supports timestamps, `vulkan.gpu.*_ns` reports cumulative GPU completion intervals for the main submission: directional shadow regions, water reflection, and the remaining scene work (including composition and UI). `vulkan.gpu.frame_ns` sums those intervals; divide counter deltas by the delta of `vulkan.gpu.sampled_frames` for a per-frame average. The counters resolve after the submission slot's fence signals, so samples lag the frame that produced them. Skipped passes do not increment their counters. These are intervals in queue order, not isolated shader costs, and exclude presentation and separate submissions.

With weighted color and first-joint shadow skinning enabled, the added `vulkan.bucket.*` and armature publication timers measured the following PAL5Q release samples (ms/frame):

| View | Detached tick | Detached world propagation / frame mirrors | Bucket total / candidate loop | Exact alpha bounds (inside loop) | Discovery / static index / ordering |
| --- | ---: | ---: | ---: | ---: | ---: |
| Mingzhou arrival | 5.49 | 0.40 / 0.48 | 7.75 / 6.56 | 1.59 | 0.26 / 0.49 / 0.03 |
| Mingzhou look-up | 5.07 | 0.38 / 0.41 | 4.66 / 3.89 | not sampled | 0.20 / 0.45 / 0.01 |
| Shushan plaza | 4.42 | 0.33 / 0.43 | 5.87 / 5.16 | 2.75 | 0.13 / 0.22 / 0.16 |
| Shushan look-up | 3.92 | 0.30 / 0.34 | 2.28 / 1.88 | not sampled | 0.13 / 0.21 / &lt;0.01 |

Detached publication is timed separately from detached ticks. These samples do not yet split traversal, interpolation, and local writes within a tick or individual admission and emission within the candidate loop. No candidate was counted as a main-view coarse static-index miss in these samples. That counter does not count per-object rejects or tell how many candidates were eligible for the index. Measure those separately before assuming that skipping coarse misses would materially improve these views. Sorting and flattening are small compared with the candidate loop, whose exact alpha bounds alone take about half its time at the Shushan plaza. These are profiling runs, not an optimization A/B.

A scratch build timed every 31st detached rig internally, using the same release fixtures. The Shushan plaza averaged 282 sampled matrices per frame: interpolation (including matrix conversion) took 0.053 ms, offset application and local writes took 0.038 ms, and the whole sampled ticks took 0.186 ms. The other 0.095 ms includes generic traversal/dispatch, clock checks, untimed work, and sampling overhead; it is not a clean traversal measurement. At Mingzhou look-up the corresponding split was 0.072 ms interpolation, 0.055 ms writes, and 0.252 ms whole sampled ticks. The Mingzhou arrival run was materially slower than the prior run even outside the sampled work, so it is not an A/B baseline. The per-bone sampler was removed after capture. An indexed traversal prototype can now test the remaining cost without changing which bones tick, but the measured residual is not a predicted speedup.

Each HAnim tick now borrows its entity's existing transform instead of cloning an entity COM handle and a transform `Rc`, and checks the track under the same borrow used to sample it. Child-first traversal, component mutation guards, keyframe interpolation, offsets, and attachment publication are unchanged. In two PAL5Q release comparisons run in opposite orders, the whole detached tick at Mingzhou arrival fell from **5.26–5.30 to 4.89–4.90 ms/frame**, and looking up from **4.98–5.22 to 4.65–4.73 ms/frame**. The two builds alternated between 170 and 171 ticks per frame in Mingzhou; both ticked 92 rigs at Shushan plaza, where the single comparison went from **4.28 to 3.91 ms/frame**. These are matched-camera live runs, not synchronized-pose captures or a PAL5 performance result.

The latest live PAL5Q HAnim samples (control to optimized) were **38.86 to 39.61 FPS** at Mingzhou arrival, **49.64 to 49.69 FPS** looking up, and **51.05 to 53.96 FPS** in the Shushan plaza. These short runs do not measure the later mirror-staging changes. Before a new optimization A/B, match the baseline and candidate's save and script state, camera and render options, actor roster, and initial animation and attachment poses. Verify those inputs before comparing fixed-step images and ordered per-pass draw identities in both titles. Same-build pause repeatability does not establish that two launches start in the same state.

For a fixed-phase fixture, use one immutable save per title, with identical bytes in the baseline and candidate runs. Load it while paused from a different map in a fresh process: same-map loads can reuse the loaded scene (and existing PAL5Q party actors), and saves do not serialize live armature clocks, NPC wander state, or socket transforms. With debug camera and fast-forward off, advance map initialization with the same fixed deltas, checking readiness after each consumed step. Loading queues the map-init script, which now counts as `script_running` even before the VM starts it. Enable debug camera and set the comparison view only after initialization; debug camera bypasses the story update. Before accepting the checkpoint, compare actor membership, transforms, animation phase and socket poses, not just `/v1/state` or elapsed capture time. In particular, runtime NPC wandering and light flashes can sample randomness; identical save bytes and fixed deltas alone are not evidence of equal poses. The archived pause captures have no equivalent pose inventory and cannot qualify as this checkpoint.

Once the fixed steps have drained, request `/v1/capture/actor_poses` in each build and compare the scene and actor data, excluding the process-local frame number. The snapshot includes published actor and bone world matrices, armature state and tick, and child transforms under sockets. It covers players and NPCs, not the whole world: match render options, scripts, non-actor effects and per-pass draws separately. No paired live snapshot has been collected yet.

The existing captures cannot supply this comparison offline. The pause captures contain screenshots and aggregate tick/rewrite counters, not actor-keyed transforms, and the retail trace cannot recover gameplay actor or socket identity. For each title, the missing inputs are a retained fixture save with a recorded hash (the PAL5Q gameplay save was not retained), baseline and candidate build IDs, the common map-load and fixed-step sequence, and one successful `actor_poses` response from each build after map initialization and queue drain. Record the camera and render settings alongside both responses; a matching inventory alone does not verify those settings or full-scene parity.

The archived PAL5Q D3D9 apitrace (`Pal5Q-Capture-20261221-222007-55f4a48a`) includes playable Mingzhou. Sparse native-D3D9 replay confirmed useful exterior views at indexed frames 65,000, 66,000, and 67,000 (ending at calls `135120901`, `145078423`, and `153375571`). These are reference points for retail draw order, render-target changes, and shader constants, not matched Yaobow benchmark poses. The trace was recorded at 1280x720 with 8x MSAA and immediate presentation. Replay throughput is not live retail FPS and does not measure retail CPU animation or culling.

The rigid index was enabled but received **zero tagged render candidates** in the PAL5Q Mingzhou and Shushan views. In Mingzhou, the loader excluded two of 810 map props for attachments, 20 for clip 0, and the remaining 788 at the armature-root check. A temporary prototype admitted frame-driven rigid HAnim clumps without changing clip, attachment, or detached-skin exclusions. At Mingzhou arrival, the index got 1,180 render entities with usable bounds and rejected 1,120 for the main camera. Nevertheless, the same-executable off/on runs went from 38.15 to 32.35 FPS at arrival, 50.42 to 44.82 FPS looking up, and 54.79 to 49.59 FPS in Shushan plaza. At Mingzhou arrival, index time increased from 0.47 to 1.69 ms/frame and total bucketing from 7.24 to 9.01 ms/frame. The generic candidate loop still staged about 2,232 mirror and 4,730 shadow candidates per frame with either setting. These are workload counts, not fixed-pose draw or image parity. The prototype was removed: greater main-view rejection alone did not save enough work. Any follow-up must avoid work before per-object staging for the relevant passes, not just add a main-frustum index.

The mirror-only path now stages object ordinals, world matrices, and bounds instead of cloning a render-object handle and building a full instance uniform for every main-view reject. It constructs the instance uniform and clones the handle only after mirror admission. Unbounded objects were already rejected in this path and no longer enter staging. Water selection, reflection clipping and order, and shadow admission are unchanged. A Vulkan fixture covers an indexed object visible only to the mirror, rejection outside both views, and exact preservation of the admitted model matrix. This is a reduction in staging work, not a measured frame-time gain.

In a PAL5Q release run through the opening, Mingzhou arrival took **31.55 ms/frame** (31.70 FPS), with **3.93 ms** in the measured GPU submission: 2.76 ms shadows, 0.67 ms reflection, and 0.49 ms remaining scene work. The staged Shushan plaza took **22.08 ms/frame** (45.29 FPS) with **3.80 ms** on the GPU: 0.66 ms shadows, 1.10 ms reflection, and 2.04 ms remaining work. Looking up reduced the GPU total to 1.80 ms and 0.35 ms respectively, with no reflection time added in either view. Both populated views used about one CPU core: CPU skin deformation alone took 6.70 ms in Mingzhou and 6.12 ms in Shushan, and detached HAnim ticks took 5.25 ms and 4.42 ms. These samples point to CPU work as the next optimization target on this machine; shadow rendering is Mingzhou's largest measured GPU pass, not its frame-rate bottleneck.

The full renderer A/B compared the unmodified Yaobow revision `ffae13ec` against the complete optimization set in consecutive PAL5Q release runs with the same assets, perf setting, and exact eye and target in each pair. Mingzhou was reached through the opening in both builds; Shushan used the disposable-save fixture above.

| View | Baseline FPS | Optimized FPS | Frame time | Reduction |
| --- | ---: | ---: | ---: | ---: |
| Mingzhou arrival | 21.82 | 31.91 | 45.83 to 31.34 ms | 31.6% |
| Mingzhou look-up | 23.58 | 46.27 | 42.41 to 21.61 ms | 49.0% |
| Shushan plaza | 37.48 | 45.33 | 26.68 to 22.06 ms | 17.3% |
| Shushan look-up | 45.20 | 59.95 | 22.12 to 16.68 ms | 24.6% |

The optimized Shushan look-up spent 5.51 ms/frame acquiring the swapchain image and was near the 60 FPS presentation limit. These live samples measure the combined changes, including the candidate's additional profiling instrumentation; they do not isolate individual patch speedups. Animation phase was not synchronized, so the comparison does not establish fixed-phase visual parity.

Before sharing the capture clock, `Pal5StoryDirector` used the agent-controlled delta but `DefaultSceneManager` sent wall delta to the scene. At the Mingzhou arrival camera, one paused run recorded 2,952 weighted skin-buffer rewrites over 36 frames and 16,484 differing RGB pixels across two shots. The director now supplies the same queued step to the scene and advances the Vulkan capture clock by that step. While paused without a step, scene/entity callbacks are skipped but manually edited world transforms can still publish. Normal gameplay keeps the existing clocks.

In release runs at PAL5Q Mingzhou and PAL5 Kuangfeng Mountain Road, each pair of paused screenshots was RGB-identical with no detached ticks or skin rewrites during more than 120 intervening frames. Six 50 ms steps advanced 1,020 and 768 detached rig ticks respectively; the screenshots changed, then became identical again at the new phase. Resuming restored live animation. These same-build checks used the debug camera to hold the view; cross-build parity still requires identical pose and world initialization.

For a map with a fixed sun, the same retail sun callback overwrites the camera-relative center with authored coordinates, then faces the active eye from that center (`0x60c74d`–`0x60c7fb`). The reflected Vulkan sun keeps that fixed center and faces the mirrored eye; only a camera-relative sun follows the reflected eye displacement. Prequel sun admission also honors `[video] ParticleEffect` at the native threshold of 3 (`0x60cdfa`–`0x60ce18`).

The retail producer chain includes props (`0x85d41c`), scene effects (`0x85d428`), NPCs (`0x85d436`), and players (`0x85d444`). In the saved retail reflection-queue samples, deferred kind-2 geometry matches the loaded role atomics for models 516, 524, 525, 532, 537, 540, 542, 681, and 749. The port already admits plain blended skin in the harbor pass and checks the mirrored frustum for those batches outside the main view. The two loaded hull clumps (13581) have no geometry match in that sampled queue, but some regular atomics submit immediately rather than through it (`0x53aebb`–`0x53af13`). The saved outbound-ship comparison shows a reflection below the hull in both engines, so the queue omission is not grounds for excluding ships. The queue also has unattributed kind-1 entries and does not resolve the nine gull attachments (carrier 13122) to actual reflected draws. The existing pose comparisons do not supply a synchronized per-model draw census. Confirming a missing or extra model requires an attributed retail submission capture that includes both immediate and deferred draws, paired with the port at the same camera, cast, animation phase, and quality. This is separate from the raw-target evidence needed to explain the color difference.

A device-call capture inside the retail reflection callback at title state 4 and runtime quality 3 sampled later-cycle cast 3 at 43.5039 and 43.5144 seconds. Both frames had main eye `(7754.7124, 258.5762, 2848.5762)` and mirrored eye `(7754.7124, -238.5762, 2848.5762)`. Each frame recorded 753 successful nonzero-primitive D3D9 calls and no rejected calls. Immediate calls attributed to models were: environment 28001 (3), props 21101 (8) and 21121 (255), and one of the two loaded 13581 hull clumps through the NPC producer (72). The other 415 immediate calls came from `0x46ba3e` outside a tracked model or atomic scope and remain unattributed. Successful calls establish submission, not fragment visibility.

The `0x5392e0` flush hook recorded two entries per frame but no device calls in either flush scope. The trace did not record per-entry regular/skin dispatch, so it cannot distinguish an empty or skipped batch from unobserved deferred submission. It also provides no attributed draws for the other hull, gull attachments, or cast 3 pedestrians. Cast 3 has no authored passenger effect; a separate cast 4 attempt only reported hook installation before timing out, with no confirmed cast pin or target frame. These captures do not establish that any of those models were culled, and no matched Vulkan submission census or renderer change follows from them.

The retail reflection also reverses face culling before its draw (`D3DRS_CULLMODE` 3 at `0x85d023`–`0x85d031`, versus 2 on return). It retains the camera's right axis, negates forward Y, and derives up as `right × forward` (`0x85ced6`–`0x85cfcb`). The five sampled title poses have right-axis Y within `2.4e-6` of zero, so that basis gives the same image orientation as Yaobow's upright mirror followed by the shader's V flip. Copying the retail cull swap into the upright Vulkan pass would instead reject the intended faces. The shipped `wavesbump0.tga` and `mask9.dds` also both decode to fully opaque alpha, so texture premultiplication does not change their wave or mask channels.

The shared Vulkan lit-model shader applies the harbor clip to regular dynamically lit meshes as well as static gloss and skin. Sky and sun use separate reflection cameras without this clip flag. The main view and other water paths do not set it.

The refraction raster copy dispatches to `0x4715a0` in the running game. The destination is allocated as a camera texture (`0x73e78e`–`0x73e7b4`). For a camera-raster or camera-texture source, the D3D9 backend uses `StretchRect` with linear filtering when the device reports linear support and `NONE` otherwise (`0x471439`–`0x47148c`). The sampled device reported caps `0x03000300` at `0x2637af4`, which selects the linear path and matches Vulkan's linear downsample.

The flush is not the whole reflected world. The prop producer at `0x758d70` requires an unsuppressed instance with opacity above `0.99` before submitting its model via `0x7373c0`. The static atomic dispatcher at `0x53ae50` can draw immediately rather than queueing. The separate NPC producer (`0x85d436` → `0x813570`) builds a draw list from the active roles and calls their virtual draw methods at `0x813858`. The model queue lives at offset `0x10c` in the renderer returned by `0x517d00`; a flush-only probe cannot enumerate draws sent directly by these producers.

Live queue snapshots during the mirrored pass identify deferred skin draws for title role models including 524, 542, 681, 516 and 525. The skin dispatcher takes the deferred flag/opacity branch at `0x6ae233` and still applies the atomic blend/test states through `0x6b6120`. The sampled NPC atomics had MatFX disabled and empty sector lists, including atomics with secondary bit `4`, so those atomics had no sector light for the `1 - SceneLit` multiplier to affect. These are attributed samples, not evidence that every title draw or later cast has the same state.

The reflected role list is not limited to the main camera's frustum. Yaobow also prepares blended plain-skin batches culled by the main view when their bounds intersect the harbor's mirrored frustum, then submits them in the deferred skin pass after the sun. Those batches do not enter the main draw list, and this does not add other translucent materials to the reflection.

Prequel distance fog follows `MapInfo.ini`'s `UseFog` (`0x731266`–`0x73127d`), which is `0` in the section with `ID=9999`. The sunset haze is a separate radial light-scattering pass, gated by `[system] LightScatter` and a positive exposure even with HDR off (`0x76a27c`–`0x76a2a3`, `0x6a5a9c`–`0x6a5ab8`). Both games default a missing or zero `ScatterExp` to `3` and multiply the signed value by `0.01` (PAL5 `0x72f9d2`–`0x72fa31`, `0x82060b`–`0x820634`; PAL5Q `0x7313fa`–`0x731457`, `0x85519c`–`0x8551c5`). The harbor's `scatterExp=12` therefore uploads `0.12`; negative values suppress the pass. Yaobow applies the same option and map-exposure gate in both games' shared map loader.

Retail does not feed the main scene or bloom bright-pass into `lightScatter.psh`. After the visible scene (`0x857567`), it changes only the active camera's color target, clears only color, and draws sky and sun with a temporary 50,000-unit far plane (`0x6a5aff`–`0x6a5b8f` → `0x7656b0`, `0x60cdd0`). Foreground occlusion comes from the depth already in that camera, not from redrawing its translucent surfaces. Yaobow now loads the completed scene depth for the sky/sun source pass at the scene's native or logical render extent rather than replaying silhouettes. The source pass does not write depth; the quarter-size radial buffer is composited additively after the scene and Glow, before UI.

The radial draw projects the sun model position when available and uses the light direction as a fallback (`0x6a6048`–`0x6a60d2`). Constants `c0`–`c4` are the screen anchor, density `0.5`, weight `0.15`, view-dependent decay (not the constructor's `0.99`), and exposure. The shader accumulates the initial texel and 80 steps toward the anchor, spaced by `Density / 128`, at one quarter of the source width and height (`0x6a5ed0`–`0x6a5ede`, `0x73e829`–`0x73e849`); a separate fullscreen draw resamples and adds the result with one/one blending (`0x6a5c08`–`0x6a5da4`). Retail also reuses both rasters for a separate water-visibility test, which reads pixels and gates water rendering (`0x73fb58`–`0x73fc4e`, `0x73df27`–`0x73df42`). That reuse does not establish that the water visibility mask contributes to the final haze.

The title map has no `VolumeFog` entry; that is a separate map setting parsed at `0x730d6f`–`0x730dcc`. The title's fog-like appearance has distinct contributors: additive sky/sun scatter, the independent Glow pass, and the distance blend in the shadowed terrain and static-gloss shaders described below. An additive scatter pass cannot darken the base scene as ordinary color-blended distance fog can.

The scatter anchor uses the sun clump's position, or `-10000 * lightDirection` as a world position if there is no clump. Projection truncates screen X/Y to integer pixels before normalizing and clamping them (`0x58a11b`–`0x58a185`, `0x6a62ca`–`0x6a6415`). An in-front anchor outside the viewport is clamped to the edge, not rejected. If projected depth is nonpositive after integer truncation, retail retries with the world position's X and Z negated; if that also fails, it resets decay to `0.9` and still runs the radial draw (`0x6a625c`–`0x6a62c5`). Decay is `0.9 + max(0, (degrees / 180 - 0.5) / 5)`, where `degrees` is the truncated horizontal angle between camera forward and the vector from sun to eye, computed before the retry (`0x6a60d2`–`0x6a6257`). Using the archived title-camera forward vectors and the authored sun direction gives 145–150 degrees and approximately `0.961–0.967` decay; this is a reconstruction, not a sampled device register.

Yaobow now uses the integer-pixel anchor and the behind-camera retry without changing the authored exposure, radial kernel, Glow, or general fog. The offscreen Vulkan regression distinguishes retained foreground depth (which blocks the source) from clear depth (which admits the sky beyond the ordinary view range). The saved final frames do not establish pixel-exact parity.

The title map's `gensui_timeev` callback (timer 13624) plays wave sound 1106 at 17.5% gain while title track 299 is active. The callback runs once a second. Retail `flag.SetValue` queues writes (`0x8c1027`), so the second write uses the old counter and the waves recur every five ticks, starting at tick two. While a different track is active the callback stops the newest remaining wave on each tick without resetting the phase. Yaobow scopes those stops to the harbor sounds so the gallery's UI sounds are unaffected.

Retail `global.AddTimer` initializes elapsed time to zero (`0x807a4f`–`0x807ab9`) and appends the timer to the scan (`0x8651d0`, `0x86613f`–`0x8661ce`). The wave timer enters first: `jiemian.lua` queues its `AddTimer` before `CallScript(3371)`, which in turn queues the ship's timer. The frame scan adds the delta as a 32-bit float, fires when elapsed time reaches the authored delay, removes the timer, and exits without advancing the remaining entries (PAL5Q `0x85ff91`–`0x860002`; PAL5 `0x829bda`–`0x829c70`). Each callback re-arms at the tail from zero rather than carrying over an overrun.

The registered Lua handlers for `CallScript`, `flag.SetValue`, `AddTimer`, and `ClearTimer` all submit to the same command manager in each executable (PAL5Q `0x8b7f72`, `0x8c1027`, `0x8b8641`, `0x8b86ef` → `0x804680`; PAL5 `0x879062`, `0x880247`, `0x879601`, `0x8796af` → `0x7dae70`). Both `CGameSpace` updates call the timer scan, drain commands, and later reach the guarded world/NPC pass in that order (PAL5Q `0x8561e8`, `0x8566f9`, `0x8567b7`; PAL5 `0x821415`, `0x8218a5`, `0x821963`). These are common world-update call sites, not harbor-only timer or command handlers.

Yaobow shares the FIFO for those four Lua commands and the timer scan between story and harbor. A flag or timer command cannot pass an earlier queued call. A clear removes timers still awaiting expiration, not a callback already dispatched by the scan. Both directors scan timers before Lua and tick NPCs after Lua, so movement and animation commands can affect the same frame's NPC update. NPC updates continue while Lua is waiting; a failed harbor script no longer freezes the actors it already spawned. The port still runs scripts as Lua coroutines: dispatch waits for the current script to return to the dispatcher, and the synthetic `map.Change` wrapper still runs map initialization inline.

The harbor runs `jiemian` and its callbacks in a separate instance of the gameplay `Pal5ScriptContext`, with the same Lua bindings and dispatcher. `global.AddTimer(seconds, script_id)` and `global.ClearTimer()` are shared; elapsed callbacks wait for the active coroutine rather than interrupting it. The harbor defers script calls and flag writes in retail queue order. PAL5 and PAL5Q use Lua 5.1.5, which runs the retail wave callback's remainder condition directly. The Lua 5.1 symbols are isolated from the Lua 5.0 runtime used by SWD5, SWDHC, and SWDCF.

Gameplay `npc.CreateSE` and `npc.StopSE` now use the same mounted model-effect playback as the harbor. In both retail binaries, `npc.CreateSE` appends to the actor's active SE list (`Actor::CreateSE`) and `npc.StopSE` reads only the NPC handle and stops all active SEs on that NPC (PAL5 `0x874610` → `0x7ae370`; PAL5Q `0x8a97c0` → `0x7b3c20`). In v114 type-3 records (`0x679860`), the child loop dispatches `kind == 1` model children independently from `kind == 2` nested sub-SE children and `kind == 3` particle children (PAL5 `0x6692e3`/`0x66946b`/`0x669b53`; PAL5Q `0x66a223`/`0x66a3ab`/`0x66aa93`), followed by `root[+0x14]` trailing `0x18`-byte event records. Yaobow extracts and plays all `kind == 1` model children from both model-only and mixed type-3 records, retires finite effects, and stops all effects on `npc.StopSE`. Non-model child kinds (`2`/`3`), trailing event cues, particle-only type-3 records, and PAL5 `type-1` effects are not yet rendered by this binding.

Retail `kind == 3` particle children in type-3 effects (PAL5 `0x669b53`–`0x669dc9`; PAL5Q `0x66aa93`–`0x66ad09`, update `0x669d50`–`0x66a0e5`, stop/destroy `0x66b470`–`0x66b4ea`) sample the owner socket matrix (`child[+0x1c] != 0`, socket byte `child[+0x2c]`), translate by `child[+0x0c]`, spawn `u16(child[+0x00])` via `ParticleMgr::Create`, and apply either the full matrix (`child[+0x24] != 0`) or position-only (`child[+0x24] == 0`) plus effect scale (`0x663130` / `0x662300`). While active with `child[+0x20] != 0`, each frame re-samples the socket matrix and updates visibility (`0x663470`); when `child_age > duration` or on stop/destroy, `child[+0xd4] != 0` calls `DeleteImmediate` (`0x663430`) while `0` calls `StopAndDrain` (`0x663370`). Across all shipped `npc.CreateSE` scripts, only `5/249` (2.0%) unique PAL5 particle IDs and `62/603` (10.3%) unique PAL5Q particle IDs pass Yaobow's current strict `ParticleTable` billboard profile (which rejects `(5, 2)` additive blend, animated rotation `0xa8`/`0xac`, and non-billboard particle types `1`/`2`/`3`), and `SpriteEmitter` lacks per-frame socket-follow, matrix vs position-only mode, stop-and-drain, scale, and visibility toggling—so `kind == 3` children remain unmounted until the shared particle runtime supports those features.

Both retail engines also use the same patrol walk base speed (`30.0` units/sec, scaled by the actor's speed scale) in title and gameplay scenes (PAL5 `0x7bd763`–`0x7bd77b`, `[0x969648] = 30.0`; PAL5Q `0x7c50a3`–`0x7c50bb`, `[0x9b7720] = 30.0`). `Pal5ScriptContext::update_patrols` now uses `NPC_PATROL_SPEED = 30.0` unconditionally instead of gating it on `self.title_scene`, and `create_npc` unconditionally cleans up any existing NPC with the same handle before inserting the replacement.

Both retail frame dispatchers tick the effect manager **before** the NPC pass (PAL5Q `0x856790` before `0x8567b7`; PAL5 `0x82193c` before `0x821963`). The type-3 update opcode reaches the child socket transform writer (PAL5Q `0x6767ea` → `0x6689d2` → `0x669b60` → `0x66cc6e`; PAL5 `0x67571a` → `0x667ad2` → `0x668c20` → `0x66bcae`). It copies the owner's current socket matrix into the effect's model transform, not a live attachment reference. The render opcode queues the resulting model without sampling the socket again (PAL5Q `0x668a3c` → `0x66ff80`; PAL5 `0x667b3c` → `0x66efc0`). Yaobow now samples those mounts after Lua but before NPC motion and scene animation advance, holding the sampled parent matrix through rendering. A later actor transform or bone update in the same frame moves the NPC, not the mounted effect; the next effect update sees the new pose. Ordinary role and weapon attachments still follow live scene frames.

The harbor stages the two ships, three fixed first-cycle NPCs, and one randomly chosen first-cycle crowd from `jiemian`. Ship and floating-NPC heights are explicit (`CreateFloat` bypasses collision). Ground NPCs face their scripted targets and take their initial height from the map's `.ctr` collision trees, not the dock render mesh or the terrain heightfield alone. In both retail games, `Create` casts from Y=10,000 to Y=-65,535 without the movement precheck; a miss still creates the NPC at Y=0 (`0x8ae5e0` in PAL5Q, `0x871ef0` in PAL5). Seven observed PAL5Q spawn heights agreed with the custom faces in `jiemian_1_0.ctr` within 0.0013 units. The shared PAL5/PAL5Q query combines the `.ctr` custom faces and its generated `.mp` grid triangles, applying the ground mask `7` and rejecting disabled or back-facing faces. NPC models, scales and animation clips come from the Prequel's own tables.

The harbor pedestrians use the shared PAL5 skin lighting path: unbumped materials avoid the generic environment gloss, while normal-mapped materials keep their dedicated lighting and specular. The sampled retail skin vertex shader variants match between the two games. `skin_attach_n` interpolates a UV-tangent basis, but `skin_attach_n_sm` builds it from the light vector and the posed normal. The shared skin shader makes the same distinction when directional shadows are enabled. The Prequel maps shadow quality 0 to disabled and qualities 1–3 to the projected cascade presets (`0x76a2a8`–`0x76a320`). Its cascade allocator uses the same fit depths and tile sizes as PAL5: 400/1200 with 512-pixel tiles at quality 1, and 400/1000/2000 with 1024- or 2048-pixel tiles at qualities 2 and 3 (`0x6a9d45`–`0x6a9e72`). The port applies these shared presets in the Prequel harbor, rather than the generic sun-shadow profile. Exact per-material shadow response is not established. Skinned DFF material groups deform only the vertices their triangles reference, retaining their original skin weights, UVs and tangent data.

The retail skinned normal-map callback (`0x6b1170`) selects pixel shader 46 (`normalmap_sm4p`) on the shadowed path unless atomic flags select another variant: `0x2000` chooses 64 (`_a`), while `0x1000` chooses 65 (`_b`). The unshadowed branch selects 44, 62 or 63 on the same flags. The flag reader (`0x699fb0`) reads an atomic extension, not a global map setting. The static normal-map callback (`0x6a1530`) uses separate pass state for its selection. Neither of the first-cycle crowds' authored skin materials uses the `a`/`b` flags for those variants. Runtime shader bindings and the use of `SceneLit` still need verification.

Retail aggregates leading `prt` material tags onto each atomic (`0x55ef80`). Both first-cycle crowds use mostly `[m(*x$]`-family tags, with some `[m($]` and `[m$]`. The skin draw sets `*` to blend without writing depth, `(` to blend and test alpha against `trunc(200 × atomic opacity)` while retaining depth writes unless another flag disables them, and `$` or `x/X` to disable culling above 0.99 atomic opacity (`0x6b6120`). The full-opacity harbor pedestrians now apply these states to all groups of the skinned atomic, independent of texture alpha classification for those tagged draws. This does not move them into the wake pass or change their lighting constants.

One skin callback (`0x6b31e0`) sets `1 - SceneLit` for secondary flags masked by `0x4004`, calls the local-light collector, then restores the multiplier to 1. The collector (`0x6bff20`) multiplies only the RGB of selected local lights (`0x6c01d1`–`0x6c020c`) and uploads them with their positions and radii. This skin branch does not scale scene ambient or sun. Separately, a static normal-map branch tests secondary bit `4` and sets its ambient vector to `SceneLit * first_material_rgb + max(1 - SceneLit, 0) * scene_ambient` (`0x6a19d0`–`0x6a1bf5`). Neither finding establishes which lights affect each harbor NPC or whether the pier takes that static branch.

For the plain skin path, retail calls the local-light collector before selecting the vertex program (`0x6ae2a4`, `0x6ae550`–`0x6ae5c1`). The shadowed variants are `skin_attach_sm` without selected lights and `skin_attach_plit_sm` with them. Both pass a signed vertex Lambert term to the pixel shader. `sm.psh` (or `dul_sm.psh` when a dual texture is active) clamps the interpolated Lambert term, applies shadow visibility to direct sun and the extra lit-side ambient, then adds the shadow ambient and interpolated point light before the final lighting clamp. The selected local lights can therefore contribute even in full sun shadow. This verifies the order of the plain-skin terms, not their per-actor values in the title scene.

The regular shadow-capable skin setup (`0x6b31e0` with a nonzero third argument) writes `c1.z = 5` and copies the adjusted ambient and directional vectors directly to pixel `c2` and `c3` (`0x6b368e`–`0x6b3718`). It uploads pixel `c0`–`c7` (`0x6b3ab0`–`0x6b3ac0`), so that upload alone does not establish the `c8` lift RGB. The alternate branch at `0x6b3ac8` instead uploads pixel `c1`–`c8` with a different layout. Its write to `c8` is not evidence for the regular shadow-capable path.

In the running retail harbor, the skin constant block (`0xa318c0`, vectors 4 and 6) contains ambient RGB `(0.527059, 0.476863, 0.307451)` and directional RGB `(0.927843, 0.846274, 0.601569)` in samples from both the main and mirrored camera. Those are the `envinfo.env` colors times map 9999's `Ambient=0.8` and `DLit=1.3`, respectively. Yaobow applies the two authored gains when it builds PAL5Q's `jiemian` lighting. Neither gain scales local lights, and other maps retain their current lighting. The sampled block is shared scratch state, not the fragment constants of an identified draw: retail `0x6b31e0` uploads different register ranges depending on the shadow branch. Do not use the base vectors to infer the shadowed lit-side ambient or Lambert gain.

A read-only sample of the D3D9 device's pixel constant store, located through `GetPixelShaderConstantF` on the test machine, reproduced that ambient and sun and `c1.z = 5` with `sm.psh` selected. All qualifying `sm.psh` reads saw `c8.rgb = (0, 0, 0)`. The reads include repeated observations of the same state and did not catch `dul_sm.psh`. They establish the device state at those instants, not what a particular role submitted at draw time or which draw last wrote `c8`. The later role-attributed snapshots below distinguish those values from the actual mesh submissions.

The pier node identifies model 21121 (`BuildingP5W/jianzhu/jz_mingzhou_matou.dff`). Its 265 serialized material records have no MatFX extensions or leading bracketed `m` tags, and its 43 distinct diffuse names have no matching loose `_N` textures. The sampled live prop instance was unsuppressed at opacity `1`, satisfying the reflected prop guard. Walking the live clump with the native iterator layout (`0x42e430`) found 194 atomics, all with MatFX disabled and no point-light candidates in their linked sector at the sampled instant. All used callback `0x42da70`; 184 shared an explicit pipeline pointer and 10 had a null pointer, for which the callback resolves the default pipeline. With the clump identities refreshed during map activation, the generic pipeline's active atomic (`0x2637510`) and cached pixel shader (`0xa49c9c`) were sampled together: 143 main-camera pier samples showed shader 17 (`gloss_lit_sm4p.psh`) and 48 mirrored pier samples showed shader 14 (`gloss.psh`). These are binding samples, not a census of all mesh submissions. They establish a main/reflected shader difference for the pier, but do not attribute any NPC shader or the pier's per-draw lighting constants.

The switch follows the frame's shadow-atlas lifetime, not a pier override. Static gloss (`0x69ff3e`, `0x6a0b0e`) and the skin dispatcher (`0x6adb90`) check the same atlas getter (`0x6a83e0`, manager field `+0x138`). Another live pier sample found that field populated in 33 main-camera draws and null in all eight mirrored draws; the suppression flag stayed clear. The frame calls the water reflection first (`0x857062`), publishes the main-view atlas afterward (`0x857082` → `0x86390a` → `0x6aa550`), then clears it after the main world pass (`0x857511` → `0x863980` → `0x6aa3a0`). Yaobow omits the shadow atlas from the Prequel harbor reflection camera only. The main and pre-water refraction views still receive it.

Twenty stable samples of the pier's main-camera shader 17 agreed on the lighting fields in the staging block consumed by the static gloss callback (`0x573e80` → `0xa63460`, upload at `0x69f927`). Pixel `c2` was the map-scaled ambient itself, `c3` the map-scaled directional RGB without an extra `0.6`, and `c7` the remaining ambient `(0.131765, 0.119216, 0.076863)`. The callback scales raw ambient by `Ambient` for `c2` and by `1 - Ambient` for `c7` (`0x69f4d1`–`0x69f55c`, `0x69f876`–`0x69f900`); `c1.z` is `5`. Yaobow routes the Prequel title pier's eligible opaque materials through static gloss and uses those coefficients when the main-view atlas is present. The unshadowed shader and NPC fragment coefficients are not inferred from that block.

The same pixel program saturates projected receiver depth after subtracting its bias and before comparing against atlas taps. The captured bias in pixel `c1.w` was zero. Yaobow clamps projected depth for the authored harbor static-gloss receiver, so a coordinate beyond the far plane does not shadow against a cleared atlas texel. Other receivers retain their existing policy. A GPU probe exercises the far-plane and beyond-far-plane cases against both cleared and occluded texels; this does not establish how much of the final-frame pier deficit came from depth saturation.

Thirty matching main-view pier state samples found vertex `c27 = (1100, 1/3900, 1800, 1/200)` and pixel `c4 = (0.47824, 0.30576, 0.42336, 1)`. The shadowed gloss program blends its result toward that fog color with the 1100–5000 range (`0x69f21d`–`0x69f25e`), even though the map disables general distance fog. The color is the environment's RGB bytes times the shader's `0.00392` conversion. Yaobow applies this only to the shadowed static-gloss receiver in the Prequel harbor; the mirrored path still uses unshadowed gloss, and other materials retain their fog settings. The same setup subtracts 200 from the last atlas region's far depth (`0x69f2bf`–`0x69f2ed`), so the pier's shadow fades over 1000–1200 at low quality and 1800–2000 at higher quality. Other receivers retain their existing fade.

Twenty mirrored pier samples paired `gloss_lit_np.vsh` (vertex shader 11) with `gloss.psh` (pixel shader 14). Thirty main-camera samples paired vertex shader 14 (`gloss_lit_np_sm4p.vsh`) with pixel shader 17 and had the same vertex lighting coefficients. Both vertex uploads start at `c2` (main `0x69f319`, no atlas `0x69fa34`). Vertex `c10` was raw map ambient `(0.658824, 0.596078, 0.384314)`, `c12` was full map-scaled sun `(0.927843, 0.846274, 0.601569)`, and `c13` was half of `c12`. The main shader negates the incoming-light vector in `c11`; the resulting `(0.59080726, 0.46947157, 0.65615797)` matches the port's direction from the shipped `envinfo.env` angles of 222 and 28 degrees. The shadowed vertex shader uses those terms for overbright and specular; the fragment shader still computes diffuse with its own map-scaled ambient and projected shadow visibility. When no atlas is bound, the retail callback uses the same unshadowed shader and constants for the main view as it does for the mirror (`0x69f085`–`0x69f0b8`, `0x69fa05`–`0x69fa34`). Yaobow now uses the authored harbor gains in both views when shadows are off, without changing skin or other maps.

Main-camera samples attributed to the pier and shader pair 14/17 found material RGB `150/255` or `255/255`, both with alpha 1 in vertex constant `c28`. Both colors are authored in the DFF and already decoded by the static-gloss loader. The samples do not cover every material or establish the reflected tint, but do not support brightening the measured materials with a tint override.

The atlas does not use the elevation of the visible sun. At the stationary harbor pose, the live shadow manager's three world-space matrices use yaw 222 degrees and elevation 45 degrees; the pier's lighting still uses elevation 28 degrees. Retail records the light-camera eyes and tile half-widths at manager offsets `+0x1a4` and `+0x1d4` (`0x6ab6b2`, `0x6ab9b6`). With the 45-degree direction, the port's existing 400/1000/2000 fit reproduces all three retail eye positions to within 0.001 world units and the half-widths (817.412, 2043.530, 4087.061) to within 0.001 units at 1280×720. The Prequel harbor now uses that separate direction for caster culling and atlas rasterization, without changing direct illumination, the rendered sun, or the mirrored pass.

Matching those matrices does not match the atlas contents. Retail's atlas callback handles terrain and static props for mode bit `1` and effects, NPCs, and player roles for mode bit `2` (`0x85cc3b`–`0x85cd88`); the manager can refresh the static part separately (`0x6aa94b`–`0x6aab0c`). The static prop caster pass skips model IDs 29001–29100 and applies an opacity check (`0x75b444`–`0x75b4b3`). The four shipped `jiemian` node files have no IDs in that exclusion range, so it does not explain missing static-node shadows there. Yaobow has not reproduced the separate retail static refresh.

The atlas NPC producer (`0x85cd72` → `0x813a20`) builds its own list; it does not reuse the visible NPC draw queue. Its shared role gate checks a scalar at role `+0x31c` against `0.01` and passes a position-relative sphere to the camera test (`0x7b34b0`–`0x7b3559`), then the producer invokes virtual slot `+0x84` for each admitted role (`0x813b71`–`0x813bb2`). Yaobow instead collects material groups with shadow-casting blend/flags and fits them to the atlas cascades. The existing retail receiver captures do not establish which groups actually write depth. To change the port's caster policy, capture the same cast and pose at the shadow producer and its actual device draws, with role and atomic IDs, alpha/cull state, and cascade index; compare atlas depth before lighting either scene.

The skinned material dispatch checks RenderWare MatFX type 1 before selecting the normal-map callbacks (`0x6ae3ce`–`0x6ae3d9`). Both first-cycle crowds' tagged materials have no authored MatFX bump record or matching loose diffuse-name `_N` texture. A fresh retail title run confirmed MatFX 0 on all inventoried materials of the sampled first-cycle models 516, 524, 525, 532, 537, 540, 542, 681, and 749. The Prequel harbor skin loader uses explicit MatFX bump textures rather than guessing sidecar names.

A separate fresh title run selected a later cast by returning cycle 2 to the title script without editing the saved profile. Models 8, 104, 105, 110, and 112 carried a live type-1 slot alongside plain materials; model 657 and ship 13581 had only MatFX 0 in the sample. The bumped mesh submissions used shader 65 (`normalmap_sm4p_b.psh`) and the native shadowed callback at `0x6b15b2`. Effective `c13.xyz` was `(0.5, 10, 2)` on the bumped surfaces of models 8, 104, 110, and 112, and `(0.5, 20, 2)` on model 105. The live surface fields were specular `0.05` and ambient `0.9` (model 105: `0.8`); the bump slot held coefficient `-1`. The shader uses `c13.x` as specular gain and `c13.y` as the exponent. The callback computes `10 * specular` and `100 * (1 - min(ambient, 0.99))` regardless of whether it uploads to `c13.xy` or to the unshadowed `c5.xy` (`0x6b1482`–`0x6b1577`). Yaobow's Prequel harbor skin loader now uses that gain and exponent instead of the generic PAL5 defaults.

Yaobow also missed the verified normal-map program on models 104 and 112. Model 104's DFF path uses `xiaooyanghui`, but its textures use the role table's `xiaoouyanghui` folder. Harbor pedestrians now use the same authored folder fallback as role effects.

The saved first-cycle main-view draw trace pairs model 516's `NPC_237_D`, 524's `NPC_231_D`, and 532's `NPC_219_D` with `sm.psh`. Their authored material RGB is `150/255`; that is not the ordinary plain-skin vertex tint. Yaobow previously sent all three through the unlit `Pal4Effect` fallback because the geometries have prelight data but no `LIGHT` flag. The white or near-white prelight let these surfaces bypass the sun and projected shadows that their neighbors received. The saved later-cast trace also records both plain and normal-mapped draws for model 112. Harbor skinned meshes with usable normals now use the PAL5 skin programs rather than the prelit effect fallback: plain surfaces use the plain skin program and resolved MatFX surfaces retain the normal-mapped program. This does not change prelighting for wakes or other unlit effects.

A targeted follow-up pinned the title script's later-cast roll to 3 and verified the same roster before intercepting the atlas lookup for model 104 only. The lookup initially returned a valid atlas; returning null for that model selected the native unshadowed callback without disabling shadows for the whole harbor. The live pixel constant upload at `0x6b1577` supplied `c5 = (0.5, 10.000002, 2, 1)`. The prior matched retail inventory recorded one type-1 material on model 104 (`NPC_143_body_D`), and the installed Yaobow draw object for that material uses gain `0.5` and the same exponent. The downstream retail draw hook did not return a material-pointer/shader pair before timeout, so this is a model-attributed upload, not a verified effective device register at draw time or a natural mirror sample.

The plain-skin ambient override is selected per atomic. Leading `prt` tags are aggregated over the geometry's materials: `m`/`M` sets bit `0x4` and `=` sets `0x4000` in the second extension word (`0x55ec68`–`0x55ec85`, `0x55ee34`–`0x55ee4a`, `0x55ef80`–`0x55f070`). When neither bit is set, the callback uses scene ambient. With either bit set it computes `SceneLit * overrideRGB + max(1 - SceneLit, 0) * sceneAmbient`. Bit `0x4` selects the **first geometry material's** RGB, even when drawing another group; otherwise `0x4000` selects the current global override color (`0x6b5257`–`0x6b5507`). The no-atlas plain branch computes the same blend and uploads vertex `c4` (`0x6b5949`–`0x6b5bfc`), which the unshadowed skin vertex programs add before applying material tint. The atlas branch instead uploads pixel `c2` (`0x6b593c`). This identifies the no-atlas code path, not effective mirror constants from a matched draw.

The map parser stores `SceneLit` and `PreLit` separately (`0x730aea`–`0x730b84`); `jiemian` has `SceneLit=1.2` but no map `PreLit` entry. The title map initializer (`0x7b4c32` → `0x8553b0`) reads the map `PreLit` field, immediately overwrites it with `7.0` in the render scalar, then multiplies by the live `PreLit` option divided by 100 (`0x85568c`–`0x85570a`). This is an initialization rule, not evidence that the option or scalar retains its initial value until every draw. The current disk option is `700`; the archived draw-state traces don't record the live option or the last scalar writer. The sampled effective scalar itself is consistent with `7`: `7 * (150/255)` reproduces the captured float `4.117647171020508` exactly.

The Prequel graphics preset handler writes `PreLit` values of 100, 200
or 700 (`0x8ff187`–`0x8ff1eb`). The installed `option.ini` was modified
after the archived harbor state export, so the current setting is not
evidence of the capture's setting.

Yaobow keeps the first material's RGB unscaled on the mesh and supplies
the native title initializer's option-scaled weight through scene lighting.
Both its vertex and fragment skin paths blend the override with the
remaining scene ambient; the mirror receives the same scene weight.
Original PAL5 uses the same shadowed blend formula (`0x6b39a0`–`0x6b3b55`)
but a different title initializer (`0x820a9f`–`0x820b22`), so the Prequel
title's base coefficient does not apply to PAL5 or to gameplay. This
models title initialization, not the later retail writers of that scalar.

The archived mirror atomics include bit `0x4` on the sampled pedestrians and neither bit on ship 13581. Across the two saved main-view traces, all 32 sampled pedestrian `sm.psh` records have that neutral `c2.rgb`; all 144 ship records keep map ambient. Both sets have zero `c8.rgb`. The shader adds ambient to shadowed sunlight and point lights, caps the sum at 1, then multiplies the tinted texture. The sampled pedestrian ambient therefore saturates that lighting term even in full shadow. The formula is not a map-wide ambient boost and does not justify applying the plain-skin registers to normal-mapped draws.

Yaobow applies the captured main-view scalar of `7` to the first-material RGB for `m`/`M`-tagged plain-skin atomics in the Prequel harbor, including the mirror. The atlas shader uses that ambient directly, with shadow visibility applied only to the sun term. Without an atlas, the same override feeds vertex lighting. The first-material override also applies to ordinary shadowed bump skins; see the opening-cutscene findings below. The `=`-only global color remains unimplemented.

An offline reflection follow-up found no separate ambient scalar in the mirrored plain-skin path. The title frame calls the mirror wrapper at `0x857062`, before main-view shadow setup at `0x8572ee`. The mirror invokes the regular NPC producer at `0x85d436` and flushes through the regular skin dispatcher at `0x85d461`. In the plain callback the atlas argument, not the camera, selects the branch (`0x6b5144`); both branches read the shared render scalar at `0xa31ae4`. With no atlas, tagged atomics compute the same ambient blend and upload it to vertex `c4` (`0x6b5969`–`0x6b5bfc`), before sunlight and material tint are combined in `skin_attach*.vsh`. The reflection wrapper and callback contain no direct write to that scalar, so `4.117647` for RGB `150/255` is the expected mirror upload **if** the shared scalar is still `7`; it was not measured at a mirrored NPC draw. In particular, the archived `retail-skin-constants.json` samples the shared scene block at `0xa31900`, not device vertex `c4`. Its warm map ambient is not evidence that tagged NPCs use that value in the mirror.

The first-cycle dock worker (455) follows all seven authored patrol entries, including the repeated endpoint. Retail patrol type 0 wraps forward (`0x7c528a`–`0x7c52c8`), with a base speed of 30 units per second (`0x7c50a3`–`0x7c50bb`) and a two-second idle at each waypoint marked with a dwell. Waypoint arrival casts from current Y + 10,000 and publishes the exact X/Z even on a miss, retaining the current Y (`0x7c54aa`–`0x7c5555`). The harbor's optional movement precheck passed through in retail because no server-map table was loaded. Ordinary walking casts from current Y + 20, rejects a drop of 50 units or more without retrying (`0x7c6a51`–`0x7c6ae4`), and tests a radius-5 sphere at `ground_y + 20` against `flags & 6` `.ctr` faces facing against `move_dir` (`dot < -0.01`; `0x78c3f0` → `0x7739f0` → `0x6fed70` / `0x774910`). On a wall hit (mode 2) or ground miss (mode 3, 8-octant cardinal axis from `0x7c76a8`), both PAL5 (`0x7bac96`, `0x7bfbb0`) and PAL5Q (`0x7c22b9`–`0x7c2470`, `0x7c76d0`) retry up to three off-axis steps scaled by `max(dot * 0.9, 0.2)` — sliding along the wall normal or cardinal axis, then the two perpendiculars to `move_dir`, flipping the persistent side preference when the third retry succeeds — and hold position without discarding the patrol if blocked (`0x7c7f30`). Yaobow implements this shared step resolver in `GroundCollision::resolve_npc_step` for both title and gameplay scenes that have `GroundCollision`, falling back to `scene.height_at()` only when no `.ctr` collision is present.

The docked ship (527) follows the `mz_stime`/`mz_stimes` timer: 18 seconds on animation 0, then 168 seconds on animation 1, repeating independently of the skippable logo clock. Retail `global.CallScript` (`0x8b7ee0`) queues its invocation through the same command path as the preceding `flag.SetValue`, so the re-arming script reads the newly selected phase. Both ships use NPC row 3149, which names role 13581 and default action 0. `npc.CreateFloat` takes the common NPC construction path (`0x8ae76b` → `0x8129c0` → `0x80f370`); spawn selects the NPC's default action or clip 0 (`0x80f4bd`–`0x80f51c`). `npc.SetAnim` passes the default-repeat sentinel (`0x737637`–`0x737650`), so the clip record word at `+0x20` determines repeats (`0x50ac78`, `0x5020a5`): clip 0 has zero (unbounded), and clip 1 has one (play 156.2 seconds and hold the final pose). Ship 528 immediately selects clip 1 in Lua. At each phase change, `mz_stimes.lua` queues the new animation, stops all effects on ship 527, then recreates the wake (3922 docked, 3921 sailing) and the cast-dependent passenger effect (3944 for the first cycle). These are type-3 `SETable.tb` model effects, not `Particle.tb` sprite IDs: 3922 references role 13580, 3921 references 13570, and 3944 references 13593 and 13594.

The departing hull blends into distance fog rather than fading its opacity.
Retail draw `9002214` matches the first strip of `EXW_BTHM_chuan03.dff`'s
large skinned geometry (1266 vertices, 2059 strip primitives). Its preceding
uploads include opaque vertex tint and a fog ramp of 1100–5000 in vertex
`c22` (`9002186`), and the environment fog RGB
`(0.47824, 0.30576, 0.42336)` in pixel `c4` (`9002194`).
The three-region plain-skin callback reads the active D3D fog state
(`0x6ada5b`, `0x6adadd`–`0x6adbda`, `0x6b344a`–`0x6b34ca`);
`skin_attach_sm_2.vsh` and `sm.psh` apply the depth ramp to RGB, not alpha.
Yaobow feeds the existing Prequel secondary fog to plain skin in the
three-region projected shadow pass. General fog remains off for the title
map, and the atlas-free harbor reflection, wake, and other skin programs
are unchanged by this change.

The retail reflection uses a separate fog path. In the 1280×720 mirror
target (`8990418`), sky renders with fog disabled (`8990436`–`8990438`).
After restoring the world projection (`8990447`), the pass enables linear
D3D9 table fog from 1100 to 5000 (`8990461`–`8990463`; table mode set at
`196`, vertex fog disabled at `197`). The perspective projection makes
clip W the mirrored camera's forward depth. The inherited fog color is
`0xff7a4e6c` (`4413484`). Both geometry-matched hull draws (`8991357`,
`8991522`) use a null pixel shader, so this is not the main view's
projected-shadow shader fog.

Replaying the frame with only `8990462` omitted leaves the raw mirror
unchanged before the reflected world draws. Across the 2,944 changed
pixels written by the visible hull batch (`8991507`–`8991636`), mean RGB
is `(111, 71, 97)` with fog versus `(35, 25, 17)` without it. Reflected
terrain also changes. This isolates a difference in the mirror source
before water compositing; the same toggle changes the scene color after
the water draws as well (`8993289`, before Glow and UI). Yaobow now applies
the authored secondary fog as linear distance fog on the harbor's reflected
world camera, including terrain and deferred skin. The sky and sun keep
separate unfogged cameras; the mirror remains atlas-free and the main
camera's fog policy is unchanged. Residual water-compositing differences
have not been isolated.

The retail NPC factory loads the hull through the common role loader, which supplies the DFF and texture directory from the role record (PAL5Q `0x539cfc`–`0x539d1d`, `0x559d26`; PAL5 `0x5395b5`–`0x5395d6`). Role 13581's DFF is in `Effect\LHuiling`, but all 17 referenced maps resolve in its authored `Texture\BuildingP5W\jianzhu` directory. Yaobow uses the same role-aware actor loader for the hull, pedestrians, and gameplay actors. The hull's two textured atomics are untagged; its six tagged atomics are untextured socket boxes. The shared loader skips those helper meshes without removing their attachment frames.

Ordinary NPC startup and `npc.SetAnim` do not depend on running under the menu. PAL5Q requests the NPC row's default action, or clip 0 when it is zero (`0x80f4bd`–`0x80f525`). PAL5 requests a nonzero default first, then separately requests clip 0 (`0x7e512d`–`0x7e51b8`). Yaobow keeps that order and falls back to looping the role's bound idle clip 200 only if no startup request starts an animation. For example, Prequel's opening NPCs 104 and 154 default to 0 but their roles bind only clip 200 for idle, with no clip 0. Lua `npc.SetAnim` explicitly requests playback even when the clip ID is unchanged (PAL5Q `0x8b106f` → `0x7375dd`; PAL5 `0x8740f4` → `0x735b8d`). Both pass the sentinel that selects the clip's authored repeat count (`0x50ac78` and `0x50a588`). Lua and internal locomotion requests do not use the startup fallback.

In PAL5Q, `MapInfo.ini`'s `Shadow=0` sets a shared disable flag during title scene initialization (`0x730cff`, `0x85578b`–`0x8557b5`). The directional shadow-map shader path checks that flag (`0x6a86a0`–`0x6a86e3`, `0x69e377`–`0x69e3cb`). Neither title's `jiemian` map overrides the default.

The title harbor runs through PAL5Q's shared `CGameSpace` world renderer (`0x856e60`; PAL5 counterpart `0x821f50`). Both titles' video-settings apply routines translate `ShadowQuality=0` to internal mode 1 and qualities 1–3 to mode 3 with the corresponding atlas tier (PAL5Q `0x76a2a8`–`0x76a320`, PAL5 `0x768368`–`0x7683e0`). Mode 1 releases the atlas (PAL5Q `0x6a908b`–`0x6a909e`, `0x6aa20b`, `0x6aa385`). The world renderer calls the shadow submission routine, which exits in mode 1 before dispatching its world and actor caster callback (PAL5Q `0x857082` → `0x8637a0`, PAL5 `0x82216b` → `0x82c0d0`). Later, the ordinary skinned draw uses the same callback with its directional-shadow flag cleared unless the atlas exists and mode 3 passes the shader's other gates (PAL5Q `0x6adb89`–`0x6adbea`, `0x6addcf`, `0x6ae2a4`; PAL5 `0x6ac5f9`–`0x6ac654`). These branches do not substitute a per-actor ground quad.

`MapInfo Shadow` defaults to 1 (PAL5Q `0x733343`, PAL5 `0x731913`). Both gameplay and title setup publish the map's zero-test as a render flag (PAL5Q `0x8552a7` and `0x85578b`, PAL5 `0x820716` and `0x820ba3`). Yaobow combines this map gate with the video quality when requesting projected shadows, including during Prequel gameplay. This does not model retail's separate lifetime for the allocated atlas.

A same-process retail A/B used the native video-settings setter and apply routine without editing the installed option file. At title time 30.004, quality 2 selected mode 3 and the main NPC pass had an active 3072×1024 atlas. At 30.189, quality 0 selected mode 1 and the NPC atlas pointer was null. The exact same NPC objects, including both hulls, produced the same 75 indexed NPC draws by call site and primitive count (`0x857381` → `0x813570`). The blended skin draws switched from `sm.psh` to the ordinary no-atlas path and kept depth writes. The harbor entry and its timers author wake and passenger model effects and wave audio, not contact-shadow effects. No separate contact-blob draw was identified in the sampled title frames.

Yaobow no longer adds synthetic `yingzi01.dds` quads to ordinary actors in the harbor or in gameplay, and no longer needs a hull-role exception. Directional shadows and authored effects are unchanged. In the archived PAL5 `kuangfengzhai.rdc` frame, none of the four captured 64×64 BC3 images had a top mip matching that DDS. This rules out an unchanged upload among those images, not a converted texture or a separately authored effect. The shared renderer trace establishes the ordinary actor policy; it does not identify every effect that might darken the ground in gameplay.

The v114 effect loader skips the initial four-byte data word (`0x67508c–0x6750a4`) before walking records in index order. Thus the type-3 payload starts four bytes after the stored index offset, with the indexed length unchanged. The v114 type-3 branch (`0x67710e` → `0x679860`) reads the type and `0x128` layout word, then a 32-byte root header. Each 216-byte child is immediately followed by its own 48-byte intermediate keys; the child count is at root `+0x04`, the key count at child `+0x38`, and the embedded first and last keys at child `+0x4c` and `+0x7c` (`0x66c542–0x66c674`). Wake 3922 has a 3.5-second child lifetime, a one-second spawn interval, and one intermediate pose/color key; wake 3921 has no intermediate keys and uses `EXW_BTHM_chuan_shui01.uva`. The socket bytes passed to the owner lookup are ASCII `1` for the wakes and `3` for passengers. The stock ship's `prt` frame metadata binds `[@1]01` to HAnim bone 2 and `[@3]` to bone 3.

Yaobow resolves those labels through the shared PAL5/PAL5Q socket lookup on the animated scene frames, without a ship-specific bone map. The effect player keeps up to four docked wakes alive at once, interpolates their scale and opacity, and restarts the sailing UV animation and cast-specific passengers when the phase changes. Later casts 1, 4, and 7 use effects 3942, 3943, and 3945; other later casts have no passengers.

Two retail main-view traces confirmed later-cycle cast 4 before sampling at native clock 52 seconds. The one-shot Lua pin was verified against the loaded model roster `(13581, 13581, 16, 15, 1601, 1606)`, resolving the four shore NPC IDs through the installed `npcdata.xml`. Both hulls had clip 1 selected. Ship 527 selected it at 44.285 and 44.342 seconds in the two runs; ship 528 selected it at 26.008 seconds in both. The model placements `(7180, -40, 4245)` and `(98, -34, 5439)` agreed with Yaobow's at the sampled sailing phase. Those event timestamps establish elapsed time since clip selection, not the native interpolator's keyframe time or the deformed hull pose.

The installed cast-4 effect 3943 names passengers 13591 and 13592 on socket `3`; sailing wake 3921 names model 13570 on socket `1`. The main-view enqueue and socket-lookup probes did not expose native matrices. The type-3 child updater (`0x66c400`, called from `0x669b60`, `0x669b91`, and `0x66a360`) did: immediately after the final model update (`0x66d463`), both model 13570 and model 13591 had key age `7.67027` at native clock `52.00003`, with no model animation clip selected. The wake still uses its separate UVA. Native clump origins were `(8463.902, 25.263, 3379.248)` for the wake and `(8277.379, 123.922, 3408.755)` for passenger 13591. Comparing passenger position relative to the wake exposed a roughly 15.6-unit error in Yaobow's passenger offset. After the fix, sampling Yaobow at the same child age and matching the hull pose from the wake matrix (at hull clip time `7.556`) put both origins within 0.05 world units of retail, with matching bases to within `0.00004` per component. This aligns the sampled poses without assuming that child age is the hull bone or UVA interpolator's independent clock.

Two verified cast-4 runs sampled model 13570's material UV plugin at entry to the deferred regular draw (`0x6be7b0`). The first observed update in the startup run had child age and delta `0.04194304` s, but the UVA phase was zero. The next update advanced UVA by its full `0.01048576` s delta. Near title clock 52 s the two runs had the same UVA phase (`7.65454` s) but different child ages (`7.67551` and `7.69648` s), so the offset is not a fixed delay. The sailing wake opts in through role `HaveUVAnim` at `+0x28` and supplies `UVAnimPath`. Both engines advance a UV-animated material only if it has a published UV matrix, then clear the matrix cache (PAL5Q `0x56d860`, PAL5 `0x56d110`). The color draw builds the matrix at the current phase before using it. In Yaobow, opted-in mounted model effects now start at phase zero and consume a fresh update delta only after their material has drawn, without accumulating undrawn time or singling out role 13570. Other UV-animation callers keep their existing clocks. The `EXW_BTHM_chuan_shui01` material has an `11.333334` s period, unit scale, and a six-repeat negative U scroll. At title clock `52.000877` s its cached matrix at draw entry had U offset `-4.0468516`, corresponding to the phase before that frame's delta; the Vulkan wake's material parameters reproduce this offset at the corresponding phase. The probe did not measure the final D3D9 binding, so no additional draw-time lag is assumed.

The harbor selects from two first-cycle casts or seven later-cycle casts with equal probability within each group. Only the first cycle stages the permanent pair of dockside actors and the dock patrol. `jiemian.lua` branches on `global.GetGameCycle()` and also changes the ship passengers: first-cycle effect 3944 becomes 3942, 3943, or 3945 in later casts 1, 4, or 7, with no passenger effect in the other later casts. The later casts use the authored placements, facing, and animation IDs. Cast six's sword uses the settled 115% scale (the retail transition takes 1 ms, `0x8b3854–0x8b387d`). Casts four and seven apply the three authored head turns to HAnim bone 115, after sampling the animation and before propagating the skeleton. At the authored speed the angle pair advances at 180 degrees per second, snapping if the remaining distance is under 5 degrees or a step would overshoot (`0x7b40e0–0x7b44cf`). The head offset composes with the sampled rotation about +X, then about +Y transformed by that X rotation (`0x50991d–0x509ac3`).

Yaobow resolves the harbor entry through map 9999's `scriptID` and runs it in a title-only Lua context that owns the loaded `Pal5Scene`, not a second map shell. Ground collision, props, grass, sun, lens flare, and emitters belong to that same world. The menu still drives the authored camera and the sky/water clocks, and it does not start the story director. The harbor scripts supply actor staging, patrol points, passenger effects, timer order, ship phases, wakes, and wave audio. If script setup fails before the handoff, the menu keeps the loaded backdrop and continues its view updates.

Retail `GetGameCycle` reads a campaign-wide value (`0x8bb500`); `m045_1.lua` advances it before restarting the title. The retail writer stores the signed cycle as the final word in the version-4 profile, after the CG block, option word, counted eight-byte records, and four music flag arrays (`0x911030`–`0x911249`). The retail loader tries `Save\global.sav` before `Save\global_backup.sav` (`0x9112d0`–`0x911358`) and reads the cycle at `0x911667`–`0x911685`. When Yaobow has no Prequel `game_cycle.json`, its title and story both read just that counter from the configured retail installation, trying the backup if the primary cannot supply a valid cycle. Yaobow progress takes precedence once saved. No retail files are written, no slot or gallery data is imported, and PAL5 is unchanged.

The effect table in both installed games has a 16-byte header. The index starts at the end of that header plus the relative offset at `+12`; its entries are `(record offset, record length, effect ID)`, with the entry count at header `+4` (`0x67502f–0x67503b`, `0x675242–0x675257`). The type-3 instance path calls the owner socket-matrix lookup (`0x66b944–0x66b95b`, `0x664f50`).

The wake's base offset (child `+0x0c`) is added to the resolved socket translation in world axes on both spawn and update (`0x66bb0c`, `0x66cc6e`, `0x66504f–0x665096`). The docked and sailing wakes therefore stay 15 and 45 units below their socket respectively, even when the ship pitches. Keyframe rotation slots are ordered Z, X, Y, each around the current model axis (`0x6662df–0x66634e`, `0x6663f2–0x666461`); the wake's third-slot `-90` is a yaw, not a roll. The role table supplies a texture directory separate from the model path. The title effects use it when the maps are not beside the model: for example, the YF passengers use `Texture\NpcP5\xiahou`, the docked wake uses `Texture\Effect\LY`, and the two bandit passengers use `Texture\MonsterP5\shanzei`.

The passenger records hold their authored starting translation (`+0xb0`) and, where flagged, their starting scale (`+0x40`), rather than moving to the terminal key's origin or growing from `0.27` to `1.0`. The spawn path applies keyed translation after scale and rotation (`0x66c26e`, `0x66c283`, `0x66c2f3`). On subsequent socket updates, retail restores the authored clump basis first (`0x66cc6e` or `0x66ccf3`), translates in that basis (`0x66cf5f` for held translation), then applies keyed rotation (`0x66cf86`–`0x66d053`) and scale (`0x66d22b` for held scale). For cast-4 model 13591 the held 20-unit offset is therefore neither rolled by the keyed rotation nor reduced to 5.4 units. Yaobow now preserves this spawn/update distinction. It also excludes the title's initial asset-load delta from the harbor timers so a slow load cannot start the sailing phase under the opening logo.

The retail model loader saves the authored clump root matrix (`0x539f5b–0x539f7b`), combines it with the socket (`0x6670a3–0x66712c`), then replaces the origin with the socket position plus the world-axis base offset (`0x66504f–0x6650ad`). Title ship effects now preserve that basis before applying keyed transforms. The wake clumps have a 180-degree authored heading, so resetting them to identity put the sailing trail on the wrong side of the hull. Passenger model 13591 also has a non-identity root basis.

The shipped role tables declare empty animation groups for passengers 13588 and 13589, even though same-stem `.anm` files exist. The title effect does not infer a clip for either passenger from the filename. The ship itself, role 13581, declares its two clips explicitly.

Model-effect child `+0x48` sets or clears atomic flag `0x01000000` (`0x66bba9`–`0x66bbd7`, `0x667970`, `0x6679d0`). The retail callbacks pair source alpha with destination `ONE` when the flag is set, or `INV_SRC_ALPHA` otherwise (`0x6b62df`–`0x6b6354`, `0x6be977`–`0x6be9ec`). Among the harbor ship effects, only sailing wake 3921 sets it. Its unlit DFF geometry carries graded vertex alpha, which Yaobow now retains with normal maps disabled. The sailing wake uses source-alpha additive blending; the docked wake keeps ordinary alpha blending and its keyed fade.

Both games' regular RenderWare lighting callback tests DFF `LIGHT` (`0x43091b`), while the material callback retains `PRELIT` vertex colors with lighting disabled (`0x422331`). MatFX type 5 installs a UV transform independently of lighting (`0x41dd74`–`0x41dd93`). The sailing wake is prelit and unlit, so texture alpha multiplies baked vertex alpha. The docked wake has both flags. Its color keys enable material modulation and scale the original material alpha, truncating to a byte (`0x698a80`, `0x698b90`). The draw skips opacity below `0.01` and explicitly selects material diffuse below `0.99` (`0x6be7d4`, `0x6bea01`); RenderWare's regular baseline also selects material diffuse (`0x46d707`). Texture alpha therefore multiplies keyed material alpha, not baked vertex alpha.

The shared lit prelight shader reproduces the regular material branches (`0x46cf1a`–`0x46d28e`). With modulation and non-white RGBA, baked RGB is the vertex ambient input, and world ambient supplies material emissive. Otherwise baked RGB supplies emissive and material diffuse alpha is one. Retail loads raw `envinfo.env` RGB into the RenderWare world lights (`0x765740`); the fixed-function callback sums ambient from those objects (`0x430900`) and copies directional RGB directly (`0x447650`). The port likewise supplies raw ambient and sun RGB to lit prelight, without changing `Ambient` and `DLit` gains in the programmable paths. All four harbor NOD blocks have zero authored local-light records; a transient per-draw light list has not been captured.

The wakes' material tags include `$`, which selects two-sided drawing in the retail blended branch (`0x55e850`–`0x55e864`, `0x6be94b`–`0x6be971`). The shared prelit path uses `$`, `*` and `)` for two-sided drawing, read-only depth and additive blending, without classifying these models as foliage or using the skin alpha split. Mounted effects in the harbor take their final blend mode from the effect record.

Both retail engines combine material and frame `prt` flags on rigid atomics (PAL5 `0x55e7b5` / `0x55e8e7`, PAL5Q `0x55ef05` / `0x55f037`). In the blended rigid callbacks, `$` disables culling (PAL5 `0x6bcebe`, PAL5Q `0x6be94e`); `(` selects an alpha test, not a cull mode. The shared loader uses authored `$` for rigid alpha groups instead of treating bracketed frames as two-sided.

For wind cards, both titles use a 20-unit crown lift in `tree.vsh` and a shadow alpha threshold of `0.8` in `tree_shadow.psh`. Both select the static color and shadow vertex shaders below `[video] TerrainQuality=3` (PAL5 `0x56f592`, `0x570135`; PAL5Q `0x56fce2`, `0x570885`). The loader applies this policy to wind cards in both titles without changing fog-exempt models or Prequel grass settings.

The fixed `[(]` card in `zw_bajiaoshu01` (role 5232 in both games) and the Prequel `[$(]` card in `zw_jianyecao` (role 5163) opt into custom clump setup through their role records. Their `LIGHT` geometry and ordinary materials select lit rigid gloss (PAL5 `0x53b668` → `0x69dc80`, PAL5Q `0x53bdb8` → `0x69eed0`), not the `W`/`w` wind collector. The ordinary rigid callback enables source-alpha blending and accepts alpha bytes at or above `trunc(200 × atomic opacity)` with depth writes (PAL5 `0x6bd1ae`–`0x6bd211`, PAL5Q `0x6bec3e`–`0x6bec9f`). Yaobow applies the full-opacity cutoff on lit-gloss draws with `(` and without `*`, from either tag source. Vulkan's `AlphaTest` pipeline already blends surviving fragments using premultiplied alpha, so these draws can stay in the cutout/reflection bucket. Their shadow cutoff is unchanged. The opacity-dependent cutoff and pixel parity at filtered edges have not been verified in Yaobow. Baked-gloss and read-only-depth cutoffs, and the legacy lighting fallback on other draw paths, are unchanged.

The visible scene queues model effects (`0x8573bd`/`0x8573d9` → `0x6625d0` → `0x53afd0`/`0x53b000`), draws phase-2 water color (`0x85741c`, `0x73dff4`–`0x73e052`), then flushes the model queue (`0x85744c`). Both submissions insert regular atomic entries into the same queue (`0x538e7f`–`0x538eac`, `0x53907d`–`0x5390aa`); neither chooses a pass by owner role, socket, or blend mode. Both wake DFFs carry `*`, which maps to `0x04000000` and selects the blended branch with depth writes disabled (`0x55e8ce`–`0x55e8e3`, `0x6b615a`–`0x6b6199`, `0x6bea2f`–`0x6beb8b`). The tag controls depth, not queue timing. Yaobow maps the title's regular prelit mounted effects with alpha/additive blending and read-only `LESSEQUAL` depth to the after-water translucent pass. It does not reclassify opaque, cutout, or skin draws. Ordinary transparency, scatter, and the wakes' separate fog/normal-map handling are unchanged.

PAL5Q's `NewGame.lua` stops the title timers and latest sound, starts the screen and one-second music fades, then waits two seconds before closing the title and calling `ui.ShowModelDlg`. Yaobow now fades the live harbor and title music for one second, holds black for the rest of the two-second wait, and hands off without replaying that wait. Retail uses the centered `ModeDlg1280.xml` or `ModeDlg1440.xml` artwork on black, with Normal selected by default. Easy, Normal, and Hard have native IDs 1, 2, and 3 (`0x8ddc9c`–`0x8ddd3c`); selecting one highlights it, but only Start commits the mode (`0x8dde26`–`0x8dde80`) and resumes the script. Yaobow reads both shipped layouts, preserves the confirmed mode in saves, and exposes it through `global.GetGameMode`. Difficulty-specific combat tuning is outside this title flow.

The difficulty picker binds atlas sprites before traversal and paints its
black backdrop and authored controls as retained layers. Selection and
Start settle after the outgoing frame paints.

Prequel's in-scene `effect.SetFadeTarget` is separate from the title transition and is absent from PAL5's Lua effect table. The Prequel binding (`0x9cc1f0` → `0x8c33a0`) queues a truncated integer percentage and writes it as a normalized blend limit (`0x8c3360`). The active fade advances by elapsed time times the authored speed, capping an increasing blend or flooring a decreasing one at a positive target (`0x9182d6`–`0x91843b`). A nonnegative target suppresses the next enabled fade's initial blend reset and is then cleared (`0x91af90`–`0x91b189`); it does not become the next fade's endpoint. Thus the white cover, target 40, and white reveal at `m001_3.lua:361`–`363` execute in order without a wait or a forced full-white reset between them.

`effect.SetFilterTexture(picture, mode)` sets or clears a nonblocking screen
raster in both games. PAL5 (`0x8820e0` → `0x8820c0` → `0x827ce0`) and
Prequel (`0x8c3250` → `0x8c3230` → `0x85dda0`) truncate both Lua arguments,
clear on picture `0`, and otherwise resolve the low 16 bits through the
texture registry. Both draws (`0x827da0` / `0x85de60`) stretch the whole
raster over the camera viewport with depth disabled. Mode `1` uses `ONE/ONE`;
all other modes use `SRCALPHA/INVSRCALPHA`. The Prequel callback does not
test the cutscene skip flag, so set and clear stay in queue order during
replay. The engine submits this raster before UI and keeps it separate from
the screen fade. The texture is data-driven: PAL5 `m001_2.lua:68,116` sets
picture `7005` then clears it; the Prequel's lake event uses `7010` (a TGA),
and its scripts also use DDS rasters such as `10259` and `10343`.
PAL5 draws the raster before Glow (`0x82256b`, `0x8225a2`), whereas Prequel
draws it after Glow (`0x8574ae`, `0x85756f`). Yaobow's transient quad pass
precedes bloom extraction in both titles; exact Prequel compositing with
Glow enabled still needs a post-composite, pre-UI quad pass.

`effect.Clear()` queues opcode `0x0b` with selector `0` in both titles
(`0x882000` / `0x8c3170`). Both ordinary dispatch and skip replay reach the
same disable loop (`0x8cec82`–`0x8cecb1` / `0x91b232`–`0x91b261`), which
clears 21 post-effect enable bytes without resetting fade progress or the
Prequel fade target. The separate screen raster is not part of that
registry; for example, Prequel `m006_3.lua` explicitly clears it with
`SetFilterTexture(0,0)` before its later `Clear()`. Yaobow disables the
currently implemented scripted fade while leaving the raster, map effects,
and pending fade target alone.

`effect.BlackWhite`, `Sepia`, `Heat`, `MotionBlur`, and `Transition`
also queue opcode `0x0b` in both titles. Their selectors are `1`, `2`,
`3`, `4`, and `17`, respectively. Each truncates the first argument;
`Heat` preserves the second as a float, while `Transition` truncates
both. The entry points are PAL5 `0x881660`, `0x881750`, `0x881840`,
`0x881960`, and `0x881ed0`; PAL5Q `0x8c27d0`, `0x8c28c0`, `0x8c29b0`,
`0x8c2ad0`, and `0x8c3040`. The dispatcher writes separate enable
slots (`0x8ced32` / `0x91b2e2`). PAL5Q `mainline/m006_2.lua:462–476`
enables motion blur and heat together before a single `Clear()`.

The shipped post shaders show distinct resource requirements:
BlackWhite samples scene color; Sepia additionally consumes a color
matrix; Heat takes a volume sampler and time; MotionBlur samples
the current render and a separate accumulation texture; Transition
uses source and destination color, a wipe mask, and a LUT. Selector
17 explicitly copies the current camera color into a separate raster
(`0x8cebde`–`0x8cec33` / `0x91b18e`–`0x91b1e3`). The exact
Glow-relative ordering and parameter lifetimes still need tracing.
Radiance's current custom fullscreen hook receives one scene sampler
and replaces the bloom composite rather than chaining with it. It
can supply a fullscreen draw primitive, but not the independently
enabled, ordered passes, history, and transition capture these
commands need. The five compatibility stubs remain unchanged.

**In-scene cutscene skip.**

In the inspected PAL5Q build, `CGameSpace` enters the skip drain only in state 3, on key code `0x60` (Windows `VK_NUMPAD0`, not Escape), and when the guard at `0x84fde0` returns false (`0x85a885`–`0x85a8af`). PAL5's matching `CGameSpace` virtual method (`0x824d90`) has no state-3 skip branch. PAL5 contains a drain routine at `0x7db540`, but no direct call, jump, or literal function pointer to that entry was found. Its player-facing trigger is not confirmed.

Both drain routines reset wait state and dispatch queued records while the skip flag is set (PAL5 `0x7db56c`–`0x7db62b`, PAL5Q `0x804dcc`–`0x804fc4`). Explicit delay (`0x22`) and condition wait (`0x2c`) do not block in this mode. Both treat `global.PlayCg` (`0x1d`) as a boundary: it clears skip and still requests the movie (PAL5 `0x7ddae6`, PAL5Q `0x8076cd`). PAL5Q's `global.EndScene` (`0x1f`) also clears skip before applying the usual scene-exit side effects (`0x807869`–`0x807942`); PAL5's `EndScene` applies its side effects without clearing skip (`0x7ddbda`–`0x7ddcfd`). A PAL5Q record immediately after `EndScene` stays queued for normal dispatch; PAL5 can consume it while still skipping.

NPC `RunTo` takes the grounded destination from the normal resolver but writes the final pose rather than starting ordinary travel during skip (PAL5 `0x876661` → `0x7a8670`, PAL5Q `0x8b5100`–`0x8b517d`). PAL5's producer reads only three arguments. PAL5Q's nonzero fourth argument still inserts a position wait at the front of the queue, even after the snap (`0x8b517d`–`0x8b5239`); the skip-aware wait dispatcher consumes it without blocking (`0x807e7f`).

PAL5Q's `huanmuxiaojing\daoluan_ren.lua` supplies a short fixture. On the branch that sets flag 12555 and queues `CallScript(13588)` at line 59, the registry resolves the call to `huanmuxiaojing\check.lua`. The callback runs the nested Lua function synchronously (`0x8b7e80` → `0x91c770` → `0x91e5c0`), but regular commands emitted by that function append to the same queue (`0x804680` → `0x80a9a0`); they do not run as an inline block. The parent's subsequent disables and `EndScene` therefore dispatch first, and the parent's camera reset and resume remain queued ahead of the nested scene's commands if the child takes its scene-producing branch.

Yaobow's interactive Prequel runtime buffers scene commands and nested `CallScript` records separately from immediate Lua queries. Normal playback honors waits; Numpad 0 drains pending records in order, bypassing delay, condition waits, and ordinary dialogue. The skip completes active field moves and applies the destination of subsequent skip-aware moves without playing their travel; the retail active movement states use their completion path while skip is set (`0x7c1cf5`, `0x7c20dc` → `0x7c2c93`). Map changes, battles, and interactive choices also end the Prequel drain rather than having their effects bypassed. Startup Escape, the passive harbor, PAL5's input, and agent fast-forward are unchanged.

PAL5Q `global.PauseTimer(value)` queues a global timer gate: a truncated
nonzero value pauses elapsed time, and zero resumes it. The native
gate (`0x8bac40` → `0x8c73b0`) is tested before advancing the timer
list (`0x85ff1d`–`0x85ffbc`); it does not clear timers or block already
dispatched scripts. The shipped `xueshilu` choice and ending scripts
bracket the interaction with `PauseTimer(1)` and `PauseTimer(0)`.

Both games queue `ui.ShowTimerDlg(show, seconds)` with integer arguments
(PAL5 `0x87e620` → `0x87e5c0`; PAL5Q `0x8beb00` → `0x8beaa0`).
Zero hides the overlay; any nonzero value shows it and replaces the remaining
time. The visible timer subtracts field frame delta and formats truncated
minutes and seconds as `MM:SS`, clamping the caption to `00:00` without hiding
it or firing a script (PAL5 `0x8c92e0`, PAL5Q `0x915780`). PAL5Q additionally
checks the byte set by `global.PauseTimer` before ticking (`0x85ff1d`,
`0x8bac67`); this freezes the caption while leaving it visible. The timed
encounter in `chengzhenshijian/tafang_begin.lua:65,70` shows the overlay and
schedules `global.AddTimer` separately.

The installed assets in both titles use `UI/TimerDlg.xml`: PAL5 centers
`LabelTime` near the top; PAL5Q right-aligns it on the left side beside
the authored `LabelTime0` caption. Yaobow reads that layout rather than
selecting coordinates by title and paints the timer text through the
authored retained label nodes. Retail saves store visibility and the
remaining float, then truncate the value when reopening a visible timer
(PAL5 `0x828748`–`0x8287ad`, `0x8290a9`–`0x8290c4`; PAL5Q
`0x85e86b`–`0x85e8d0`, `0x85f2cc`–`0x85f2e7`). Yaobow saves a visible
timer and opens older saves without one.

`ui.ShowCount(flag_id, show)` is a separate nonmodal flag counter in both
titles (PAL5 `0x87e4c0` → `0x7de2a7`; PAL5Q `0x8be9a0` → `0x808159`).
Zero hides it; any nonzero visibility shows it and replaces the watched
flag. The field update reads that flag each frame, defaulting to zero
when absent, and selects picture IDs `2020 + value / 10` and
`2020 + value % 10` using signed integer arithmetic
(PAL5 `0x88f290`, PAL5Q `0x8d4850`). This preserves the leading zero and
does not clamp values to two decimal digits. Both shipped `UI/CountDlg.xml`
files specify the same two picture rectangles relative to the plane;
the native fit centers the scaled 1024×768 reference area horizontally
and keeps its top edge at the top of the viewport
(`0x8c9e0c`, `0x9162ac`). After field command dispatch, Yaobow binds the
current atlas pictures to two retained digit nodes on the background layer.
A missing atlas picture hides only its own digit. Both
native map-change callbacks and save restore hide the counter through
field cleanup (`0x81ff50`, `0x854a90`); Yaobow likewise clears it and
does not serialize the overlay.

`ui.ShowPicDlg(picture_id, caption_id)` queues two truncated integer
arguments in both titles (PAL5 `0x880040` → `0x880020`; PAL5Q
`0x8c0e20` → `0x8c0df0`). The command sets the modal field latch until
the close-button callback clears it. PAL5 always uses `ShowPicDlg.xml`:
caption `0` hides the description, and a nonzero ID reads the string
table (`0x8c3430`, `0x8c3690`). Prequel uses that same framed layout
for positive IDs and instead centers `ShowPicDlg2.xml` for nonpositive
IDs (`0x90e62f` → `0x90e890`, close at `0x90eb60`). Both use the numeric
picture ID in the UI atlas. Prequel skips dispatch entirely while
cutscene skip is active (`0x8c0df3`); its `gz06_1.lua:242,244` places two
captionless dialogs around a sound, so normal playback must dismiss
each before continuing. Yaobow maps the authored controls to retained
nodes, presents the outgoing picture before closing, and preserves the
modal wait and Prequel's skip rule. The PAL5 Shushan
bestiary supplies `npc.GetMonsterPic(...)` to this binding.

`ui.ShowHelpDlg(id)` queues a truncated integer in both titles
(PAL5 `0x87efe0` → `0x897c00`; PAL5Q `0x8bf4c0` → `0x8ddea0`).
PAL5 treats the argument as a UI picture ID, e.g. `4505` in
`item/item501.lua:6`, and displays it in `UI/Help.xml`. PAL5Q instead
uses a topic ID: topic `5` in `battleevent/begin_huayao.lua:11` resolves
to picture `4502`. It starts at page one, reads `数量` and ordered
`图片idN` entries from `Config/Data/help.xml`, and uses the authored
`HelpWindow` layout. The page controls disable at their respective
boundaries and the caption is the current one-based page number
(`0x8de060`). In Yaobow the retained controls paint the old page and
number on the release frame; navigation or Return commits after paint.
Both set the modal latch until Return closes the panel.
Unlike `ShowPicDlg`, the Prequel callback does not omit this command
during cutscene skip. Yaobow implements the scripted viewer, not the
separate help menu or its native seen-topic registry (`0x8313d0`).
The shipped Prequel atlas has no entry for picture `4501`, the last
page of topic `4`; the viewer retains that page position and leaves
the missing picture blank rather than substituting a different ID.

`ui.CloseFan()` is a field-menu exit, not a script dialog dismissal.
Both retail exports queue a no-argument callback (PAL5 `0x87ec80` →
`0x87ec00`, PAL5Q `0x8bf160` → `0x8bf0e0`). The callback clears
the Fan controller's state, restores the field HUD through its
state-aware helper (PAL5 `0x8abf90`, PAL5Q `0x8f4d30`), and closes
the menu controls (`0x8aa560` / `0x8f3210`). Prequel's
`item/item920.lua:2–4` separately disables player control before
calling CloseFan and then continues with the item script. Yaobow has
no corresponding in-field Fan controller or HUD restoration path.
Closing a script dialog or the generic pause overlay would target
different state, so the existing compatibility stub is unchanged.

Prequel alone exports `ui.HideMiniMap(hide)` (`0x8bf820`). It truncates
the numeric argument and queues callback `0x8bf7f0`, with no skip or wait
gate. A nonzero value hides the field minimap control (`0x8f7c40` calls
its visibility method with zero); zero runs the normal HUD restore
routine (`0x8f4d30`), which checks HUD availability and selects the
controls to show from the current HUD state. This does not open the
world map or toggle a saved preference. Prequel's
`chengzhenshijian/tafang_begin.lua:11` hides it and `tafang_end.lua:56`
restores it. Both games ship `miniMap1280.xml` and `miniMap1440.xml`, but
Yaobow does not instantiate the field minimap HUD. The binding needs
that authored control tree and its restore path; a standalone Boolean
would not restore any visible HUD.

Both titles export `ui.AddMinimapTarget` and `ui.RemoveMinimapTarget`,
but neither had direct calls in the scanned Lua corpus. Add (PAL5
`0x87e890`, PAL5Q `0x8bed70`) truncates five numbers before packing
them into the queued float slots of opcode `0x3e7`. The callback
(`0x87e860` / `0x8bed40`) appends a five-word HUD marker only if its
first word (the key) is not already present (`0x8aed90` / `0x8f7c90`).
The field UI draw paths read that list (`0x8ad2a9`, `0x8addb5` /
`0x8f6129`, `0x8f6c75`).

Remove (PAL5 `0x87ea50`, PAL5Q `0x8bef30`) queues only the truncated key.
Despite the name, both Lua callbacks (`0x87ea20` / `0x8bef00`) call
the same add routine, not the separate native erase path (`0x8aeea5`
through `0x8aef01` / `0x8f7da5` through `0x8f7e01`). An existing key
is therefore left unchanged; the wrapper does not initialize the
remaining marker arguments for an absent key. Keep both unregistered
until the field HUD owns and draws its marker list; do not implement
Remove as an ordinary erase based on its name.

`ui.ShowInfoList` and `global.WaitForInfoList` are exported by both
titles, with no direct calls found in the scanned Lua. `ShowInfoList`
(PAL5 `0x87ee70`, PAL5Q `0x8bf350`) queues three truncated numbers on
opcode `0x3e7`. The callback (`0x87ee10` / `0x8bf2f0`) shows the field
scroller only when the first value is exactly 1; any other value
hides it. On show, the second value sets scroll speed and the third
sets the end threshold. The controller starts the text at the
viewport bottom (`0x82be70` / `0x862650`) and advances its offset
against a millisecond clock during drawing (`0x7f1720` / `0x81f4c0`).

`WaitForInfoList` ignores Lua arguments and queues opcode `0x2c`,
kind 9 (`0x879b50` / `0x8b8b90`). The field renderer clears that
wait only when the offset plus the content height is strictly above
the end in screen space, i.e. their sum is less than the end threshold
(`0x82bc60` / `0x862440`, calling `0x7f1620` / `0x81f3c0`).
The bindings remain unregistered: Yaobow has no field scroller that
owns the native list rows and supplies this render-time completion
signal. The title menu's Info panel is a separate, manually scrolled
caption, not a substitute. The source of the field list rows still
needs tracing.

`ui.ShowWorldMap(show)` controls the field travel UI, not the minimap.
Both retail titles truncate the numeric argument and queue a callback
(PAL5 `0x87e780` → `0x87e730`, PAL5Q `0x8bec60` → `0x8bec10`).
Zero dispatches the world-map controller's virtual close method;
nonzero enters the map (`0x8ca1d0` / `0x916670`), hides field HUD
controls, resets map interaction state, and refreshes destination
buttons from the live destination state (`0x8ca2d0` / `0x916770`).
Both ship `WorldMap1280.xml` and `WorldMap1440.xml`. Prequel's
`mainline/feixingshi_touch.lua:8` opens this interface from a flight
stone, and `mapchange/Map_chiyouyiji1_to_out.lua:5` uses it on a map
exit. Yaobow has no world-map prompt, destination availability and
selection controller, or matching HUD transition. Opening the
authored background alone would not let these scripts continue travel,
so the compatibility stub remains unchanged.

`ui.ShowSmallRender`, `ui.SetSmallRenderPos`, and `ui.CloseSmallRender`
control a live secondary scene view in both titles. `ShowSmallRender`
queues six truncated integers and configures the auxiliary pane and
camera raster (PAL5 `0x87fd10` → `0x87fc80` → `0x8c37d0`, PAL5Q
`0x8c0ae0` → `0x8c0a50` → `0x90edc0`). `SetSmallRenderPos` queues
six truncated placement values, resolves the NPC selected by the pane
controller, and writes the auxiliary camera pose (`0x87f890` /
`0x8c0660`). `CloseSmallRender` selects one of two slots by whether
the truncated argument is zero and dispatches its close callback
(`0x87fed0` / `0x8c0ca0`). PAL5's `mainline/m006_2.lua:114–126`
shows and repositions the inset twice without changing the main
view, then closes slot zero at line 146. PAL5's `mainline/m012_3.lua`
also opens live insets at lines 155 and 242. The Prequel exports use the
same paths, but the audited Prequel Lua corpus had no direct calls.
Yaobow would need independently posed auxiliary camera rendering
and composition of its live raster in the field UI. Neither the
main camera nor a readback of the main view can supply that inset;
the existing compatibility stubs remain unchanged.

PAL5Q `npc.GetCurrentAnim(handle)` reads animation slot 0 immediately
and returns its clip ID, or `-1` when the slot is inactive or stopped
(`0x8b2370`, `0x502900`, `0x50bd40`). A retained end pose is not a playing
clip. Town NPC AI branches on the returned IDs, for example
`chengzhenshijian/xueqiu_ai.lua` at lines 6 and 27.

Both games queue `npc.SetTimer(handle, delay, script_id, repeat)` as
opcode `0x2b` (PAL5 `0x878a40` → `0x7dde7e`, PAL5Q `0x8b7950` →
`0x807ac3`). Dispatch replaces the addressed NPC's timer and resets
elapsed time. The actor update advances it only in field state `1` and
expires it at `elapsed >= delay` (`0x7a795a` / `0x7ab6bc`). A positive
repeat argument resets elapsed to zero rather than carrying overshoot;
otherwise the timer is removed. This cleanup happens even if script
admission fails.

Expiry first tries to prepare the timer's script in the shared field Lua
state (`0x8d0180` / `0x91c730`). Only if that succeeds and the actor's
class is `1` does it set the numeric argument from the actor's own
context (`0x798bf0` / `0x79c670`, then `0x8d0020` / `0x91c5d0`) and
invoke the prepared callback during the actor update (`0x8d01c0` /
`0x91c770`). Yaobow's global timers enqueue a bare script ID for the
ordinary script scheduler, and `npc.GetCurrentID` reads the last
interaction handle. Neither provides this actor-bound callback entry,
with its independent numeric argument and native update-phase ordering.
No direct shipped call was found in either title; the binding remains
unregistered pending that dispatch path.

Both titles queue speech bubbles through opcode `2` (PAL5
`ui.Popo` at `0x87e120`, `ui.Popo_Auto` at `0x87e270`; PAL5Q
`0x8be5c0` / `0x8be730`). The first three arguments are truncated
integers: text ID, speaker kind, and speaker identifier. Dispatch
resolves kind `1` as an NPC handle and kind `2` as a party role
(zero means the selected leader). The auto variant passes its fourth
argument as a float lifetime. PAL5 uses one bubble controller and
sets its script wait for the non-auto form. PAL5Q rotates through
five slots (`0x909260`) and assigns the auto timer to the slot just
opened (`0x9093a0`). A nonzero optional fourth argument to PAL5Q
`Popo` (fifth to `Popo_Auto`) selects the independent mode; in
particular, plain `Popo` then does not set the immediate bubble wait
(`0x8057a8`–`0x80582f`). PAL5 parses but does not queue those extra
arguments.

Both titles export the queued `ui.SetPopoFontSize` and
`ui.SetPopoShowTitle`. The latter writes the title-suppression flag
as `argument == 0` on the one PAL5 controller or all five PAL5Q
slots (`0x87f0d0` / `0x8bfe70`); PAL5Q likewise applies font size to
all five slots (`0x909340`). Only PAL5Q exports `global.WaitForPopo`
(`0x8bb200`): it queues opcode `0x2c` with wait kind `17` and reads
no Lua arguments. Its exact release predicate remains unverified.

In PAL5Q `mainline/m001_5.lua:624–629`, the script hides titles,
opens three independent NPC bubbles followed by a blocking one,
then restores titles. Retail ships a separate `Popo.xml` alongside
`PopoChoose.xml`. The port's script choice prompt uses a retained tree
inside its existing centered window. Mouse release or keyboard
confirmation resolves the script choice only after that frame paints.
The port's choice and modal-dialog paths cannot
represent this sequence: it needs actor-bound speech bubble slots
that can be drawn concurrently and advance their own timers and
wait state. The existing bubble stubs remain unchanged; accepting the
title setter alone would hide the missing presentation and wait.

Both games queue `global.CreateCameraSE(npc_handle, effect_id)` with
truncated integers (PAL5 `0x87bfd0` → `0x87be40`, PAL5Q `0x8bbfc0` →
`0x8bbd90`). Dispatch resolves the NPC and passes the current camera
vectors to the actor effect path with task type 7. The effect manager
accepts only type-7 `SETable.tb` records, replaces prior camera effects
on successful admission, and draws them through a dedicated path
(`0x674810` / `0x675810`; draw at `0x6755af` / `0x6765af`).
`global.WaitForCameraSE` does not read a handle even where scripts pass
one: both bindings queue opcode `0x2c` with wait kind 8 (`0x879a90` /
`0x8b8ad0`). PAL5Q also takes an optional third argument in `CreateCameraSE`
(default zero); a nonzero truncated value queues the same wait after the
create callback's early guard. Only PAL5Q exports `global.ClearCameraSE`
(`0x8bb450` → `0x8bb400`); it uses the remembered effect ID to stop the
camera effect and resets the stored ID to `-1`.

Prequel's `mainline/m001_9.lua:346` creates effect 3890 with the implicit
wait. Its shipped record contains eleven timed Flash cues and a
50-second lifetime. Effect 2331, used by `battleevent/begin_duying.lua`,
instead contains a camera track and two type-16 commands.
The port needs a field type-7 composite player with its own cue clock,
draw path, camera ownership, and wait/clear lifecycle. Its world effects
only accept types 1 and 3, and neither the title-only composite playback
nor the single scene-title Flash slot handles these field records. The
bindings remain unregistered rather than emulating the wait with a timer
or silently dropping cues. The exact wait-kind-8 completion predicate
still needs tracing before implementation.

Both games queue `global.PlayFlash(id, loop)` with two truncated
integers (PAL5 `0x87a020` → `0x879fd0`, PAL5Q `0x8b9060` →
`0x8b9010`). This loads a registered Flash directly and appends a new
instance, not a scene-name composite from `SETable.tb`. The manager
sets one play for zero or unlimited plays for nonzero (`0x7a3600` /
`0x7a7200`). The player advances an integer millisecond clock and
wraps an unlimited instance modulo its playback duration
(`0x6378e0` / `0x6386c0`). The manager draws instances in insertion
order, fitted to a 1024x768 reference (`0x7a3980` / `0x7a7580`).
`global.ClearFlash()` queues teardown of that collection (`0x87a140`
→ `0x7a3840`, `0x8b92a0` → `0x7a7440`).

Yaobow can reuse its Flash asset parsing and draw primitives, but its
field scene-title slot replaces the previous title, samples a
one-shot composite on a frame clock, and draws in the foreground
ImGui overlay. Retail dispatches direct flashes separately before
later field UI draws (`0x822726`, `0x8576de`). The bindings need a
field Flash collection with native duration, looping, cleanup and
draw order; aliasing either binding to scene-title replacement would
change both what is drawn and what is cleared. No direct shipped Lua
calls were observed in either title.

Retail `map.StartWave()` and `map.EndWave()` are immediate no-ops in
both titles (PAL5 `0x87d8b0` / `0x87d8c0`, PAL5Q `0x8bda30` /
`0x8bda40`). Both Lua callbacks return zero values without reading
arguments or creating a dispatch record. Yaobow registers the same
exports without allocating a wave effect or adding a Prequel queue
barrier.

`map.CreateData()` is Prequel-only (`0x8bce80`), with no direct calls
in the scanned retail Lua. Unlike the wave exports, it ignores Lua
arguments but queues opcode `0x3e7`. The callback (`0x8bce60`) uses
the currently loaded map, not a map ID supplied by the script.
The initializer (`0x862a80`) walks three map-owned collections.
Its NPC pass (`0x862ad3`–`0x862e10`) uses the common NPC factory,
selecting explicit height or sampling ground based on the record.
Grounded records also drive yaw, flag-range visibility and optional
path setup. The second pass (`0x862e15`–`0x863268`) uses the same
field-monster factory as `npc.CreateMonster` (`0x80cb80`), after
checking a record's flag range. The final pass submits records to
the map-event manager (`0x863437`–`0x863442`).

Yaobow can spawn individual script-specified actors and events, but
does not load or materialize these map-owned placement collections.
Leave `CreateData` unregistered pending the placement decoding and
population lifecycle, including field monsters and event registration.
Reloading the whole scene or making the binding a no-op would not
reproduce the queued initializer. The exact mapping from loaded files
to the three collections still needs tracing.

PAL5Q `player.StopSE(role)` queues a stop of the named role's attached
effects, not the leader's effects or global scene effects. The callback
(`0x8a9780`) resolves the specified role and invokes the same actor
effect-list clear as `npc.StopSE` (`0x7b3c20`). A shipped field example is
`chengzhenshijian/genzong_re.lua:16`.

PAL5Q `map.ClearAllEvents()` queues removal of script-added map events.
The retail callback (`0x8b3480`) selects the filtered clear path
(`0x7e0c10`), which removes the record kind created by Lua
`map.AddEvent` (`0x7e126e`), not every native map record. Yaobow clears
only its Lua map event list, leaving object interactions intact.
The shipped `mainline/macro.lua:88` uses this binding.

PAL5Q `map.DestroyMonster(handle)` queues removal by field spawn handle,
not by monster template ID (`0x8b3230` → `0x80db10`). It uses the same
registry as `npc.CreateMonster` (`0x8b65b0`–`0x8b65b7`), separate from
ordinary NPC destruction. For example, `huanmuxiaojing.lua:219,367`
creates template 5736 at handle 303, then destroys handle 303.
`map.ClearAllMonsters()` queues a traversal of the same field-monster
registry and leaves ordinary NPCs in place (PAL5Q `0x8b3160` →
`0x80ccd0`). The shipped `binglindao/bingdao_beike.lua:16` uses this
binding. Neither map-level monster removal binding is exported by PAL5.

PAL5Q `player.AddRefItem(role, socket, model)` and
`player.RemoveRefItem(role, socket)` target the specified role's model
attachments, not inventory. The native handlers (`0x8a9da0`, `0x8a9f40`)
use the same model operations as the NPC commands (`0x50a790`, `0x50a890`):
add appends a socket reference and remove deletes the first match. The
shipped defense scripts attach weapon models at sockets 49 and 50
(`chengzhenshijian/tafang_begin.lua:54,56`) and remove those references
at the end (`tafang_end.lua:35,37`). PAL5 exports only the NPC variants.

The retail difficulty dialog disables the selected control (`0x8ddae0`–`0x8ddbd4`). Enabled controls play their authored `DownSound` on the press (`0x5a6150`–`0x5a6210`); selection and Start still require activation on release. Yaobow ignores clicks on the selected mode and plays the enabled control's sound on press, even if the player subsequently releases outside it.

The Prequel root buttons use the same retail button handler and author sound 1046 in both title layouts. The root, modal close buttons, CG cards, and soundtrack tabs and Play button now play their authored cues on mouse-down and still activate only on release over the pressed control. Disabled controls stay silent. PAL5 and controller confirmation retain their existing timing.

The retail hover handler selects pressed artwork only for the captured button (`0x5a6347`–`0x5a6380`). A press held while dragging onto an uncaptured Prequel root button now shows hover art rather than pressed art, matching the existing capture requirement for activation.

The Prequel soundtrack gallery keeps all 43 authored slots in place, showing system string 70 (`（未开启）`) until the corresponding track has played. The native music-start path marks IDs 151–170, 61–71, 113–120, and 221–224 as heard and writes the shared profile (`0x860883–0x860936`); the gallery reads those flags and substitutes the locked label (`0x912490–0x912f54`). Yaobow records the same gameplay unlocks in `Save\soundtrack.json` independently of save slots, with no retail profile import. Title track 299 does not unlock a slot.

Prequel's `global.GetMusicID` reads the active track ID (`0x8ba04b` → `0x7a5f80`), which music startup stores before updating the gallery flags (`0x86087d`). Yaobow reports the current scripted Prequel track, so `m011_5.lua` does not restart track 162 when it is already playing. Transferred title audio is not a scripted track; PAL5's getter is unchanged.

At 1280×720 the retail soundtrack gallery is modal, with the live harbor, title logo, and root buttons still visible behind it. The Right key leaves the initial tab selected and Escape does not close the panel. Yaobow composites the same title backdrop below the open gallery, suppresses the root controls while it is open, and preserves its own controller shortcuts.

The Prequel's Load, CG Replay, History, and Info dialogs use the same backdrop. Retail retained the logo and visible root buttons with each dialog open; Escape left each dialog open, and its X closed it. Yaobow keeps that root artwork visible but non-interactive behind those dialogs. PAL5's panel behavior and the controller back shortcut are unchanged.

The Prequel title Load panel embeds `PlaneSLContent` from `OptionDlg1280.xml` or `OptionDlg1440.xml` at `ButtonLoadContent` (`0x910621`–`0x91069f`). Both templates specify four 582×78 cards with an 84-unit pitch. The refresh path (`0x8ff911`–`0x8ffb2e`) switches slot zero to the automatic artwork and draws numbered slots with digit sprites. Retail shows Automatic and 01–03 first; arrows move one slot, track clicks move four, and the final page is 96–99. Empty cards highlight but do not load, and Down and the wheel do not scroll the picker. Yaobow uses the shipped card and scrollbar art and keeps D-pad scrolling. Only cards backed by readable Yaobow saves can activate a load. An existing Yaobow slot 100 remains accessible. The picker does not import retail saves.

The title Load panel, embedded cards, and Prequel confirmation replay in
that order before the director applies the selected action. With
`YAOBOW_UI_INSPECTOR=1`, the Load panel exposes those layers for inspection.
Rebinding a card invalidates its old slot highlight, and an active
confirmation blocks picks and pointer gestures on the picker underneath.
PAL5 uses the shared card list when the authored panel defines
`ButtonLoadContent` and its `PlaneSLContent` template loads; it does not
gain the Prequel confirmation.

The in-game Esc menu in both games keeps the existing five Yaobow save slots,
separate Save and Load actions, and status messages. The entire screen,
including the PAL5Q title picker and Resume button, uses retained painting.
Load is shown only for a readable slot. The title picker blocks the controls
underneath it, and `YAOBOW_UI_INSPECTOR=1` enables inspection of the pause
screen. Save, Load, Equip and Resume (including Escape) are applied after
the outgoing menu is presented. This is not a retail options layout.

Both games queue the no-argument `player.AutoSave()` as opcode `0x1b`
(PAL5 `0x870bd0` → `0x7dda84`; PAL5Q `0x8ad170` → `0x807644`).
The command sets a pending byte, then queues a separate notification command
`0x1c`. PAL5Q also calls the world render entry immediately
(`0x807674` → `0x856e60`). Both render paths capture the frame for the
automatic slot and consume the byte (PAL5 `0x822663`–`0x8226dc`; PAL5Q
`0x857577`–`0x8575f0`). Yaobow coalesces requests until interactive
world-frame completion, writes slot zero through its existing save writer,
and makes the automatic slot loadable from both title menus. It does not
re-enter rendering from Lua or reproduce the separate save notification.
The static audit found no shipped script calls in either title.

Prequel's save rows have no `DownSound`. In title Load mode (`0x8fe871`), releasing a populated row opens the authored `AskBox` with system string 33 (`0x901ce1`–`0x901d29`); opening it plays 1003 (`0x8f4801`–`0x8f480d`). OK starts the selected load (`0x8f4b50` → `0x8f4890`), and Cancel closes only the confirmation (`0x8f4bb0`). Both buttons use their authored press cue 1002. The picker remains visible and cannot scroll or select another slot while the confirmation is up. PAL5's picker is unchanged.

The shared PAL5/PAL5Q title picker binds each visible card to its slot before the retained input pass. A release resolves that card's binding, not the scrollbar's new position; scrolling a different slot into a pressed card cancels the gesture. A press inside the embedded picker belongs to that tree through release; a press outside belongs to the enclosing panel. PAL5Q's `AskBox` takes exclusive pointer ownership while both background trees continue to draw.

Prequel's scrollbar emits `DownSound` once on pressing either arrow or the thumb; clicks on the bare track still page, but make no sound. The hit test (`0x5f8b50`) assigns the three buttons IDs 0–2 and the track IDs 3–4. The press dispatcher skips the sound callback for IDs 3 and up (`0x5f70f5`–`0x5f7187`).

Populated Prequel cards resolve the saved map ID to `MapInfo.ini`'s GBK `DesTxt` field (`0x731780`, `0x730e1a`–`0x730e3b`) and put that text in the authored `LabelMapName` rectangle (`0x8ffd2a`–`0x8ffd8e`). Yaobow uses the same lookup and placement and falls back to the numeric map ID if no label is available. Retail adds the frame delta to an elapsed-seconds counter (`0x856573`–`0x85658d`), saves it (`0x900335`–`0x900344`), and restores it on load (`0x9006ce`–`0x9006e2`). Yaobow counts Prequel story updates using the effective gameplay delta and displays saved whole seconds as `HH : MM : SS` in the authored time label (`0x8ffd93`–`0x8ffe5a`). Both shipped layouts specify size 20, left alignment, and vertical midpoint alignment (`ALignV=3`, the `mid` mode at `0x5d5828`–`0x5d5850`) for the map and time captions. Yaobow vertically centers both captions within their authored fields. A save without elapsed-time metadata has no time caption; loading it starts the counter from zero. PAL5's save format and summary are unchanged.

Prequel cards also resolve the first four saved party positions by `cdata.xml`'s `编号` (role ID), using the `存档头像` (save portrait) picture rather than the regular party or battle portrait. Retail reads that field into the role record at `0x82d247`–`0x82d25d` and uses it when refreshing the row at `0x8ffc22`–`0x8ffd20`. Both layouts position the portraits at row-relative X positions 67, 129, 191, and 253, at Y 7 in 50×60 cells. Missing or unknown members leave their cells blank without shifting later portraits.

Retail reads levels from a separate saved array. Both `OptionDlg` layouts author four `LabelLv` children per row, each at `(-9, 41)` relative to its portrait in a centered 68×24 box with font size 16; the XML's `99级` is placeholder text. Yaobow reads its own slot JSON, which stores ordered party IDs but neither per-role levels nor experience. `player.GetLevel` and the agent snapshot report a placeholder `1`, `player.ChangeLevel` is a no-op, and battle completion only dispatches a script rather than awarding experience. The `cdata.xml` starting levels and `level.xml` experience thresholds therefore cannot supply a saved level. Both Prequel layouts leave the captions blank until current per-role progression is recorded or explicitly imported; the retail campaign-cycle import does not import slot data.

Retail renders the scene into a separate camera raster sized to the thumbnail label (`0x9000ad`–`0x9001ae`) and writes `Save\%02d.tga` (`0x900390`–`0x90041a`). Yaobow likewise captures the scene without the pause menu or other UI, using the existing offscreen scene draw rather than copying the presented frame. It stores an opaque 80×60 PNG in the Prequel save JSON and draws it in `LabelScreen` at row-relative `(489,10)`. Saves without a valid image leave that cell blank. The offscreen draw does not reproduce every main-pass effect.

Timed retail captures show that the Prequel scrollbar arrows and track move on mouse-down, then repeat after about 300 ms and every 100 ms thereafter. A held arrow keeps moving after the pointer leaves it. A held track press stops paging when the thumb reaches the pointer or the pointer leaves the held portion of the track. Release does not add a step. History's arrow uses the same cadence. Yaobow applies this to the shared Prequel Load, History, and Info scrollbar, leaving PAL5's release behavior and controller scrolling unchanged.

Prequel's shared scrollbar converts a captured thumb position to a row using the grab offset and available travel (`0x5f7dea`–`0x5f7e56`). It rounds a fractional position up and leaves exact integers unchanged (`0x5f7fdb`–`0x5f8051`), then clamps to the first and last page (`0x5f8980`). Yaobow snaps the thumb and visible rows together using the same rounding rule; merely picking up the thumb does not change the current row.

The scrollbar selects pressed artwork on capture (`0x5f70f5`–`0x5f713f`). While captured, retail does not highlight another scrollbar part on pointer entry (`0x5f79e9`–`0x5f7adc`) or clear the pressed art on pointer exit (`0x5f7be9`–`0x5f7c4b`). Yaobow now keeps the captured thumb or arrow visibly pressed until release, even when the pointer leaves the scrollbar.

The Prequel's CG Replay has ten slots, indexed by movie ID `0..9`. The native gallery checks the played flags (`0x910339`–`0x91040f`), showing question-mark cards (UV 2822) on a fresh profile even with every movie installed. Refresh changes the thumbnail artwork and enabled state, not the separate frame controls (UV 2654) that both XML layouts place over the thumbnails. Yaobow keeps that frame on both locked and unlocked cards. Playback sets the flag at startup and writes the shared profile (`0x7a5c2a`–`0x7a5c4c`). Yaobow records successful gameplay movie starts in `Save\cg_replay.json`, independently of save slots, and requires the movie file as well as its unlock to replay it. PAL5 still uses file availability alone. The Prequel History and Info panels use the shipped blue caption color (`0xff003c80`) from their XML.

Prequel CG replay draws the full movie texture across the game viewport (`0x7a55e5`–`0x7a5673`), not an aspect-fit rectangle calculated from the Bink dimensions. All ten retail CGs are 1280×720. Retail takes a movie-only render branch before water and world submission (`0x856ee0`–`0x856f55`). Yaobow fills the viewport and skips the harbor's draw passes during replay while keeping the scene loaded. PAL5's aspect-fit playback is unchanged.

The Prequel gallery registers all ten movie cards on the mouse-release callback (`0x9120c5`–`0x912184`, replay at `0x913f70`–`0x913fbe`), not on the keyboard callback. Yaobow does not move CG focus with the keyboard arrows or start a CG with Enter or Space. Mouse capture and release still activate the card; Yaobow keeps its D-pad and controller confirmation shortcuts. PAL5's keyboard navigation is unchanged.

The retail DirectInput table at `0x9c2fd8` maps Escape to `0x80` and Space to `0x20`. Key-down dispatch (`0x7157f1`–`0x715819` → `0x851c10` → `0x851550`) routes Escape to the movie teardown check (`0x85acde`–`0x85ad29`), which suppresses cancellation if flag 10710 equals 1. Space does not take this movie cancellation branch. Teardown restores music and clears the movie before the next render branch reads its active state (`0x7a5cb0`–`0x7a5d36`, `0x856ee0`–`0x856ef1`). Yaobow's Prequel title replay accepts Escape but not Space and redraws the gallery with its music on the cancellation frame instead of showing the bare harbor for one frame. Controller Back and PAL5 retain their existing handling. The native script flag is not modeled by the title gallery.

The Prequel History caption starts paragraphs with authored ASCII spaces, while Info uses full-width spaces for the credits columns. The Prequel panels wrap by glyph advance, retaining those spaces and explicit blank lines. This prevents a paragraph indent from taking up its own row and uses the same rows to measure scroll height and draw the caption. Retail wheel input leaves both captions unchanged, and keyboard Down leaves History unchanged. The scrollbar arrows move one line, and a History track click moves 13 whole lines, the number that fit in its caption rect. Yaobow keeps D-pad scrolling.

At 1280×720, the live retail edit controls both store an internal extent of 532×230. History stores a row step of 17 and Info stores 19: their authored sizes of 22 and 24, scaled from the 900-line layout and truncated to whole pixels. Retail draws from the first visible row index (`0x5abe03`), skips any row whose bottom exceeds the edit height (`0x5abef4`–`0x5abf06`), computes page capacity by integer division of the edit height by the row step plus spacing (`0x5df8b0`), and clamps the scrollbar to the row count minus that capacity (`0x5e2be0`). Yaobow truncates the scaled font size in framebuffer pixels for glyph drawing and row placement and shares the whole-row limit between drawing and scrolling, including thumb dragging and the bottom stop.

The first History paragraph spans rows of 36, 32, 29 and 22 UTF-16 code units excluding each stored terminator. Its advances are seven pixels for ASCII space, 18 for Han glyphs, and nine or ten for the sampled digits. Info uses 20 for an ideographic space and seven for ASCII space. Retail obtains these advances from the cached hinted FreeType horizontal advance, converted from 26.6 fixed point, plus one pixel of tracking (`0x548e26`, `0x547f0b`, `0x54b112`). The embedded version is 2.3.6 (`0x4c472a`–`0x4c473c`). A separate build of that release with the shipped font, 72 DPI and load flag `0x200` reproduced all 35 History and 369 Info rows at 1280×720, including blank rows, row widths and per-glyph advances. The earlier 25 History and 11 Info nonblank rows were subsets of those controls, not total row counts.

Info uses U+3126, which is absent from ImGui's full Chinese range. The Prequel atlas on platforms using that range now includes Bopomofo, so the credits draw the glyph rather than a replacement and use its full-width advance (20 px at 19 px text, 25 px at 24 px text, including tracking). This corrects the width of one Info row without moving its break. PAL5 retains its original atlas registration.

At 1280×720 the 19 px atlas underestimated the credits paragraph's `i` and `o` advances (6 and 10 pixels instead of 7 and 11). The extra space let rows 359 and 360 (zero-based) consume characters belonging to the next row. Using the two captured advances in both wrapping and drawing restores rows 359–361 to 60, 56 and 17 UTF-16 units, respectively, and matches all 369 captured Info breaks. Other advances remain approximate.

At 1280×720, using the measured 532-pixel History wrap width together with the captured advances for space, `1`, and `7` (7, 9, and 9 pixels, including tracking) reproduces all 35 retail breaks. Yaobow uses the same advances to place glyphs. This matches the measured wrapping, not every glyph advance, and leaves the standard layout unchanged.

The two shipped XML layouts have identical caption text and local edit-box size. At 1280×1024, the installed standard layout in Yaobow was compared with the offline model at its authored 22/24 px sizes and 664×287 edit extent. A runtime override did not yield a verified standard-layout retail capture. The line-boundary regression covers both port layouts; its standard-layout expectations preserve existing port behavior, not verified retail breaks. Remaining differences in Latin and punctuation hinting are not treated as verified retail layout corrections.

The retail list uses one pale framed backing (UV entry 2801, `UI\UIP5\rwbj@`) with a center divider. At 1280×720 the frame spans approximately `(335,214)`–`(939,454)`, and rows are 37 pixels apart. The five tabs start with 5/5, 5/2, 5/5, 5/2, and 4/0 visible rows. Each column owns up to six tracks: the sixth is not drawn initially, but the strip below the fifth row still selects it. Retail commits on mouse-down even for locked tracks; releasing elsewhere does not change the selection. A visible locked selection keeps the stripe and orange text after pointer exit but does not enable Play. Selecting in the other column replaces it, and changing tabs clears it. Yaobow matches these rules and requires both an unlock and a present audio file to enable Play. Like retail, it ignores the wheel and keyboard Up/Down/Page Down; D-pad selection and reveal remain available. Closing with X restores the root menu, where Quit exits directly.

Soundtrack Play (`0x912f80`–`0x913279`) and Return (`0x912420`–`0x91248b`) call the same music dispatcher. Retail registers `ButtonPlay` for mouse release (`0x9133c7`–`0x9133f2`, dispatched through `0x5bdf90`); the inherited keyboard handler uses a separate callback slot (`0x5be77c`–`0x5be79b`), not the Play callback. Yaobow does not start previews with Enter or Space and keeps controller confirmation. The music dispatcher returns before touching the stream when the requested ID already matches the current track (`0x86076e`–`0x86077c`). Yaobow preserves the stream when Play selects the active preview or when Return requests the title theme that is still playing. Returning after a different preview still restores track 299.

The soundtrack refresh enables the tab controls, then disables the selected tab (`0x91250e`–`0x91258d`). Yaobow uses the authored disabled artwork for that tab and ignores clicks on it, so they neither play the press cue nor clear the track selection. Clicking a different tab still changes pages on release and clears the previous selection.

The 1280×720 retail and Yaobow captures agree on the settled logo placement and button positions. In five diagnostic pairs using retail camera matrices and bracketed wave-clock samples, a representative sunlit-water crop had red above 190 in 26–29% of retail pixels and under 1% in Yaobow. Advancing only Yaobow's water clock by 20 seconds did not close the gap. These samples include final composition and readback resampling, and the animated cast was not synchronized. They rule out a large clock offset as the sole explanation for the sampled gap, but do not identify a correction. Exact reflected pixel membership remains unverified. The Prequel's shipped `Pal5QDLC.ini` instructs players to start the story and use the DLC button in the upper-right of the gameplay screen; it does not advertise a title entry. Yaobow therefore omits the overlapping DLC placeholder in the Prequel title layout.

After removing the atlas from the mirrored pass but before correcting static gloss, a second matched diagnostic separated Yaobow's glints from the water body. In the 1280×720 crop `x=420..490, y=570..630`, removing only glints changed mean red by 3–7 levels out of 255, while the full Yaobow frames still trailed retail by 47–52 levels. In the pier crop `x=780..880, y=615..645`, hiding water left Yaobow's red unchanged at about 65–71, versus 128–129 in retail. These are final-frame crops, not retail intermediate buffers. They establish that the main-view pier deficit was independent of Yaobow's water pass, not the cause of the water color difference or how much retail's glints contribute.

Replaying the same five camera poses and water times showed that the static-gloss coefficients alone did not move either crop: the pier loader was still selecting generic dynamic lighting. Routing the pier's opaque gloss materials through static gloss raised its mean red by about 23 levels and the water crop by 24–27 levels. The remaining gaps were 34–40 levels on the pier and 21–28 in the water crop. This measures the combined effect of routing the pier in both cameras; it does not separate main-view, reflection, and refraction contributions.

A second replay displayed each Yaobow water input directly on the water mesh, at full opacity and before the water shader's color gain and glints. In the same sunlit crop, mean red from the reflected input rose from 61 to 100 across the five poses. The refracted input stayed at 50–55; replacing it with the undistorted snapshot changed mean red by less than one level in every pose. The full composition reproduced the earlier 60–86 range. This separates the changing reflection from the near-steady refraction in Yaobow. Without retail intermediate buffers, it does not establish which input accounts for the remaining retail gap.

One logical-target regression run read back zero pixels above its glint threshold; later runs on both render targets did not reproduce it. In paired 1258×909 captures with wave scrolling disabled, the current mask sampler versus the former mipmapped sampler gave 5,989 versus 5,988 above-threshold pixels on the logical target, and 8,469 versus 8,468 on the default target. This rules out that sampler change as the explanation at the sampled poses. The isolated zero result is unexplained, and the focused captures do not establish full retail water-color parity.

Toggling only the reflected static-gloss gains within one Yaobow run raised red by more than two levels at about 41,000–46,000 pixels per presented frame; no pixel darkened by that amount. Neither diagnostic crop moved to one decimal place. Separate-process captures differed substantially in the sunlit water crop, so their difference is not attributed to the reflected gains. The referenced lighting state, effect phase, and camera pose alone are not a sufficient control for that comparison.

A same-process A/B at 1280×720 with quality-2 shadows and 1024-pixel atlas tiles replayed the five retail camera poses and water times. Changing only the projected shadow light from 28° to the verified 45° raised the pier crop's mean red by 21–28 levels out of 255, leaving it 27–28 below retail in these captures. The water crop changed by less than 0.14 levels; disabling the atlas entirely instead lifted the water crop by 10–18 levels without reaching retail. The port A/B did not include logical-canvas bloom (retail had Glow enabled) or synchronized actors, so the retail differences are diagnostic, not pixel-exact parity measurements.

Separate 1280×720 retail runs at shadow quality 2, `HDR=0`, and `LightScatter=1` isolated the `[video] Glow` setting. With Glow enabled, mean red rose by 33–38 levels on the pier and 29–34 in the water crop (`x780..880,y615..645` and `x420..490,y570..630` respectively). These are near-phase samples across launches, not frame-locked differences. With Glow disabled in both runs, removing the retail atlas changed mean pier red by less than one level and lowered water red by 3–6 levels. The earlier port captures are therefore not evidence that the pier needs a red lighting boost; compared with retail Glow off, they were already about 10 levels brighter in red, but 11–12 lower in green and 21–22 lower in blue. The port's sky was also brighter than retail's Glow-off sky. Those residuals still need matched intermediate captures.

Both retail world renderers require video option 5 to equal 1 for Glow (PAL5Q `0x857494`–`0x8574ae`, PAL5 `0x822588`–`0x8225a2`), independently of the scatter pass. The PAL5Q fullscreen pass (`0x69a3f0`) copies the camera raster, extracts brightness with `glow.psh` into a 512×512 target (`0x69db90`), blurs, and composites with a constant RGB source factor and additive destination in the harbor's blend mode 0. The live configuration matched the Prequel `jiemian` environment: threshold `(13,13,13)/255`, blend `(170,102,11)/255`, and five blur iterations. Both games' shared Yaobow map loader now honors `[video] Glow` for the authored environment bloom. This does not change PAL5's separate effect-built title backdrop.

In a later 1280×720 replay of five retail camera poses and water times, Yaobow's dry-pier crop was pixel-identical with and without water. Its Glow-off means were only 3–4 red, 2–3 green, and about 1 blue level below the near-phase retail Glow-off captures. In the water crop, hiding the water surface lowered Yaobow's mean red by 7–21 levels before post-processing. With water visible and Glow off, that crop was still 12–16 red, 6–10 green, and 9–12 blue levels below retail. Switching on the authored Glow raised Yaobow's mean red by 35–36 on the pier and 19–30 in the water crop. This separates the dry pier, water draw, and Glow contributions in Yaobow; it does not identify a retail shader correction. Actors and post-water effects were not synchronized between engines.

With retail Glow and scatter disabled, a constant-cyan shader output confirmed the active water shader and identified exposed water pixels. Repeating the reflection and refraction displays with a single full output-register write removed the red stipple from the initial partial-write diagnostic. The five retakes were within 0.16 seconds of the corresponding Yaobow water clocks, with the same camera positions. In the original mixed water crop, retail minus Yaobow mean red ranged from −8 to +9 for reflection and +2 to +6 for refraction; green and blue differences also changed sign. Those averages do not rule out localized input differences: in an early refraction frame, 673 pixels selected using near-solid cyan between the pilings (`x530..560,y568..610`) averaged approximately `(51,50,53)` in retail and `(18,34,21)` in Yaobow. These are sampled inputs drawn on the water mesh, not raw target dumps, and still include effects drawn afterward. The final water gap cannot be assigned to any one input, the water shading, or a later effect by these captures alone.

In that between-pilings patch, retail's undistorted refraction was within one level per channel of the distorted blend; returning zero water alpha showed nearly the same color. Rays through the patch hit submerged heightfield cells using terrain texture ID 239. Bypassing only the final fog blend in retail's shadowed `terra*_sm4p` pixel shaders moved a 564-pixel terrain subset from `(52,52,56)` to `(13,36,27)` with the stock distortion still bypassed. Retail PAL5Q's camera fog setup (`0x766020` → `0x764a60`, called from `0x8572ce` after writing camera far clip to `[0xa32018]` at `0x8572c2`) enables D3D9 linear fog whenever `env.fog_param_b > 0.01` (`0x764a84`), independent of `MapInfo.ini` `UseFog`; the world loop enables `FOGENABLE` (`0x857228`), and both `gloss_sm4p` (`0x69e586`) and `terra*_sm4p` (`0x78a21c`) read D3D9 fog state and scale fog color bytes by `0.00392` (`0x9c1f9c`). Likewise, both gameplay (`0x855093`–`0x8550f2`) and title (`0x855721`–`0x855780`) map loads upload `MapInfo.Ambient` to `[0xa31b04]` (or `1.0` underwater), and `gloss_sm4p` (`0x69e240`–`0x69e812`, 200-unit shadow fade at `0x69e63b`) runs identically on every PAL5Q map. Yaobow now applies both static-gloss lift and shader-local shadowed world fog across all PAL5Q maps rather than gating them on `jiemian`; the unshadowed mirror, general fog, and PAL5 are unchanged.

Attributing the broader harbor color residual requires matched raw reflection and refraction targets immediately before the water draw, plus a water-pass output before wakes, Glow, and scatter. Capture the targets with the same camera, wave phase, cast, and render options in both engines; final-frame color alone does not justify changing global lighting or water gains.

The existing D3D9 capture attempts only logged that the tracer loaded into the retail process; they left no replayable API trace or raw target dumps. The saved shader diagnostics are useful for comparing sampled inputs on the water mesh, but cannot substitute for those missing buffers.

On the same terrain pixels Yaobow's undistorted sample moved from `(14,33,20)` to `(52,49,51)`, against retail `(52,52,56)`. In three near-phase final-frame comparisons, the larger between-pilings crop moved toward retail with Glow both off and on: enabling local fog lifted its mean red by 11–15 and 19–24 levels respectively, while the dry-pier crop was unchanged. These controls do not establish parity across the rest of the water surface.

Run the start-menu logic tests with `cargo test -p yaobow --lib --no-default-features --features pal5,pal5q openpal5::start_menu`. They use synthetic inputs rather than asserting data from installed retail games.

PAL5 and PAL5Q dialogue and sound effects use the codec indicated by their `sound.lst` entries: the first Prequel voice, `speech\75365.mp3`, is MP3 even though sound effects can be WAV.

Prequel's first scene (`m001_1.lua`) moves the actor to `(2705, 1103)` and waits at `(2705, 1100)`. Retail's wait predicate (`0x804b42`–`0x804b8a`) uses a strict five-unit distance, ignoring height for the planar command. `m001_1.lua` and `m001_2.lua` also use scripted head turns, view-range changes, and speed-based camera interpolation. Retail `ResetLerpS` divides the greater of the eye and look distances by the requested speed (`0x5755fe`–`0x575667`); the head-turn callbacks default to 100% of 180 degrees per second and can wait for completion.

PAL5Q's `ResetLerpS` truncates its speed to a signed integer and captures
the current eye and look. The latch is consumed in static camera mode
(`0x8c26e0`, `0x577d70`, `0x57551c`–`0x575667`). The static blend
samples before advancing in field and cutscene, and publishes the look
directly when it is within two units of the captured look
(`0x57566f`–`0x575844`). PAL5 does not register this Lua command.

The Mingzhou map script uses `battle.GetRndNumber` to select ambient townspeople. Ambient NPC patrols and following, and the tutorial pop-ups at the end of the opening, remain deferred.

The opening's ordinary `npc.MoveTo` walk uses `40.0 * actor speed scale`.
PAL5Q dispatches walk task 4 from `0x7adf80`; its initializer `0x7c2d10`
captures the rate, and the ordinary NPC scale starts at `1.0`. PAL5 uses the
same walk branch from `0x7a9d10`. Yaobow now captures this rate when starting a
scripted walk instead of using the old default 90 or retaining a previous run
rate. This does not change animation playback, patrol speed, or move-path
collision and height handling.

Prequel's exploration movement uses the horizontal camera basis
(`0x821f58`–`0x821f61`). In Radiance the camera looks down its local
negative Z axis, so screen-right is forward crossed with world up.
Yaobow applies that basis to left/right input without changing scripted
movement or boosting diagonal speed.

The Mingzhou plaza also uses Prequel terrain IDs above PAL5's compiled
220-entry table. For example, the patch at `(6080, 4160)` in `mingzhou_1_0.mp`
references `264`, `229`, and `231`: `mingzhou02.dds`, `zhuan053.dds`, and
`shan054.dds`. Both titles now resolve these IDs through their own shipped
`Config/Data/T_textureConfig.ini`, preserving the full patch IDs and existing
splat weights. The compiled PAL5 table is only a fallback if the registry
cannot be loaded.

The opening's interior and exterior NOD files have no mirrored placements.
Textured story skin draws honor the atomic `$`/`x`/`X` two-sided flags,
including blended clothing. The port does not reverse winding or copy
the harbor's blended queue and opacity threshold to gameplay.

The cull override is authored in the DFF material's RenderWare User Data
plugin (`0x11f`), string field `prt`, not in a map or scene placement.
Retail reads the leading bracketed tokens and ORs the flags from the
geometry's materials into the atomic extension (`0x55ef80`; parser
`0x55e750`). `$` sets `0x20000000` (`0x55e850`–`0x55e864`) and
`x` or `X` sets `0x00020000` (`0x55ea18`–`0x55ea37`). The skin callback
tests either bit and atomic opacity **greater than** 0.99; if both
conditions hold it selects no culling, otherwise it uses the current
pass default (`0x6b62a5`–`0x6b62d7`). This does not test texture alpha
or whether the draw writes depth. The lead's `[+b$(m]` clothing
demonstrates that `$` is sufficient even with neither `x` nor `X`.
Original PAL5 uses the same parser bits (`0x55e100`, `0x55e2c8`) and
opacity predicate (`0x6b48a8`–`0x6b48d9`). Both story skin paths now
honor the tags without inheriting the harbor's blend or lighting setup.

The actor's part slots are also authored. The opening actors use the
**frame** `prt` string. The atomic initializer also feeds its geometry's
material tags through the same parser (Prequel `0x55efbe`, `0x55f037`);
the parser ORs a leading `@` token's slot into the atomic's low six
flag bits. It maps `1`–`9` to 1–9 and `a`–`z` to 10–35 (PAL5
`0x55e054`–`0x55e0d5`, Prequel `0x55e7a4`–`0x55e825`). `@0` does
not set a slot.
Both games exclude such atomics from default body lists (PAL5 `0x506707`,
Prequel `0x506c97`), and a separate slot collector records the atomics
and their frame data (PAL5 `0x55fb37`–`0x55fb8d`, Prequel
`0x560270`–`0x5602dd`). Texture presence and polygon count are not the
default-body exclusion test. The Prequel lead has a textured skinned
part and an untextured box on the same `[@1]` frame; both have atomic
stream flags `0x5`. The guard's untextured `[@1]` helper has a Skin
extension and the same RightToRender payload as visible guard atomics.
Original PAL5's Jiang Yunfan has textured, rigid `[@1]`/`[@2]` parts
without RightToRender. Neither RightToRender nor `SKIN` alone separates
slot content from the base body.

Both ports now exclude authored slots from the default story body,
regardless of texture or skin, while retaining their tagged attachment
frames. Runtime selection of embedded slot meshes remains separate work.
The installed regression checks the lead and guard's draw counts and
attachment frames, and verifies that the lead's cutout head is two-sided
and writes depth while the two-sided blended clothing retains its existing
depth-test-only path.

Skin shader selection is separate from slot selection. Both executables
test the first geometry material's MatFX type against 1 in the skin
dispatcher (PAL5 `0x6ace3e`, Prequel `0x6ae3ce`). Prequel then dispatches
the normal-mapped callbacks at `0x6ae452`/`0x6ae49f` or falls through to
the plain skin path at `0x6ae4ac`; pass and lighting inputs choose
variants within these paths. The lead's captured normal-mapped and plain
draws all come from DFF geometry with `PRELIT` set, so that bit alone
cannot be used to route story skin to the port's unlit prelit shader.
Story and harbor skin share the first-material MatFX gate and use authored
bump textures rather than diffuse-name sidecars. Both games also use the
same material-driven normal-map specular gain and exponent described above
(PAL5 `0x6afa51`–`0x6afaa9`, `0x6afef7`–`0x6aff58`; Prequel
`0x6b0fe1`–`0x6b1039`, `0x6b1487`–`0x6b14e8`). The port uses that formula
for both paths. Skinned draws with usable normals remain lit
even with prelight data; rigid and unlit effect meshes keep their
existing prelit path. Harbor pedestrians use the same skin loader as
story actors, with their role-folder texture resolver. Plain skin carries the authored ambient color independently of the scene.
For the ordinary shadow-atlas `sm.psh` path, both games upload full scene
ambient when there is no material override, full directional RGB, and
zero RGB in the ambient-lift register `c8` (PAL5 `0x6b3f75`–`0x6b3fe0`,
Prequel `0x6b58d1`–`0x6b593c`). The port adds local light and the visible
Lambert sun to that ambient rather than borrowing the static-prop lighting
split. For `m`/`=` atomics, the authored ambient mix still replaces scene
ambient. Normal-mapped and no-atlas skin remain separate paths.
Both retail engines initialize ordinary plain-skin vertex `c7.rgb` to white
and update only its alpha in the common setup (PAL5 `0x6b1c50`, Prequel
`0x6b31e0`), before either the shadowed or no-atlas draw. The bank close-up
confirms white RGB for the lead's plain body and head (`103295243`,
`103295259`), but pixel `c2.rgb` still uses the first-material ambient mix.
Yaobow had applied the authored gray to both inputs, darkening the face
even with the correct cinematic ambient. Only ordinary plain skin drops that
extra diffuse tint; bump and rigid material routing are unchanged.
Fix remaining parity differences directly against retail evidence rather
than retaining a title-specific profile to preserve a known mismatch.

The existing exterior capture `1065-40.png` shows overlap on the lead's
coat and robe, but does not identify which triangles contributed to the
pixels. In the lead's `103.dff`, textured body atomics 0–3, 5 and 6 share
`NPC_103_body_D` but carry three different `prt` strings. For all six
atomics the serialized triangles and expanded BinMesh strips contain the
same oriented triangles, but 6,620 of 6,626 positions differ.

Retail skin submission first calls the draw routine, then may enqueue a
whole skin packet. The wrapper tests the leading atomic for opacity
below 0.99 or flags `0x04000000`/`0x10000000` (PAL5 `0x53a7f0`–`0x53a86c`;
Prequel `0x53af30`–`0x53afac`). While building the packet, either game
promotes an encountered `x/X` atomic's `0x20000` flag to `0x10000000` on
the packet's leading atomic (PAL5 `0x509dc7`–`0x509e04`; Prequel
`0x50a4b7`–`0x50a4f4`). This admits the packet even if the lead itself
has no `x/X` tag and is fully opaque. The sorted insertion paths use
the `0x20000` priority class first, then far-to-near distance within
each class, passing equal keys (Prequel `0x538f41`–`0x53900e`,
`0x5391c6`–`0x539298`). The Prequel flush (`0x53b030`) sets `0xad944c`
and replays the packet. For the ordinary skin loops, that switch moves
atomics with flags masked by `0x04020000` or opacity below 0.99 from
immediate submission to the replay (`0x6add5d`, `0x6ae233`). In contrast,
the port's story path sorts individual blended render objects by pass
state and, for unordered draws that do not write depth, by distance with
entity/object ties. It builds their index lists from serialized triangles.

The Rust queue's skin submission runs the immediate callback before
reading replay admission and updating the lead's distance. One packet
can take both paths. In the PAL5 Shenjiang producer capture, the same
player packet identity was observed in immediate and replay in all
24 retained mirror frames.

The common field main sequence draws props and scene effects before
NPCs and players (PAL5 `0x82240d`, `0x822440`, `0x82246e`, `0x822484`;
PAL5Q `0x857314`, `0x857347`, `0x857381`, `0x857397`). A separate
effect producer follows both actor stages (`0x8224aa` / `0x8224c6`
and `0x8573bd` / `0x8573d9`). When executed, the main water step is
before the queue flush (`0x822508` → `0x822538`; `0x85741c` →
`0x85744c`). The mirror sequence instead has props, scene effects,
NPCs, and players before its flush (`0x827440`–`0x827485` /
`0x85d41c`–`0x85d461`). These call sites establish relative producer
stages, not membership or order inside each manager; reusing scene
graph order or appending all effect draws at one common point would
not model the observed sequence.
The queue reads one XYZ point from the skin packet at `+0x84/+0x88/+0x8c`
and uses Euclidean distance to the camera (PAL5 `0x538a15`–`0x538a64`;
Prequel `0x539155`–`0x5391a4`, length helper `0x45ba80`). This point is
the translation of the packet's RenderWare matrix at `+0x54`. The
packet itself is embedded at model `+0x74`, so that matrix is model
`+0xc8`. In both games, when rebuilding with a clump but no previous
lead, the first eligible skinned atomic triggers the matrix write. It
multiplies the inverse of the saved matrix at model `+0x17c` by the
clump root's current **modelling** matrix (RenderWare argument order),
then restores the root from `+0x17c` (PAL5 `0x509bba`–`0x509c2a`;
Prequel `0x50a2a4`–`0x50a31a`). A rebuild that starts with an existing
lead skips that write. A separate guarded reset restores the root and
explicitly resets the packet matrix to identity (PAL5
`0x50bcc0`–`0x50bdba`; Prequel `0x50c3b0`–`0x50c4aa`). The skin draw
also consumes this matrix for geometry placement (PAL5 `0x6ac3e1`;
Prequel `0x6ad971`), not as a freshly calculated pose bound.

The distance helper stores the sum of squares as a single-precision
value, then rounds its bit pattern by `0x800` before a 12-bit shift
into the square-root table (`0x45bad0`). Both titles generate the table
from normal inputs spaced `0x1000` bits apart (`0x45bef5`–`0x45bfa2`).
For normal scene distances, the Rust reference takes the square root
of that rounded input instead of copying the table. Using the capture
eye and packet point reproduced all 168 stored keys in the PAL5
Shushan and Shenjiang captures; an unrounded square root did not.
Distinct points can round to the same key, so their replay order
still depends on submission order.

Paused port captures now expose the model container's local transform
separately from the unique DFF root's authored and live modelling
transforms. In PAL5 Kuangfeng (`f56ab7af`) and PAL5Q Mingzhou
(`d27acb23`), all 9 and 148 source clumps respectively had unique
roots with matching authored/live local matrices, even though every
model container was translated. Some authored roots themselves have
nonzero translations (5 and 11). This explains why applying the
first-placement formula to Yaobow's DFF root alone would not recover
field position. It does not establish which placement path every
native packet or attachment uses.

The matrix multiply's translation stores (`0x45961a`–`0x4596b6`,
shared by both titles) confirm the first-placement order in
column-vector notation: `current_modelling * inverse_saved_root`.
The reference's typed packet point uses the translation of that
product, rather than the actor world origin. Its field-position setter
rounds `requested - current` to `f32` before adding the delta, matching
the retail setter and mode-2 post-translate. The caller still has to
identify the first-placement branch and supply its root snapshots.
Replaying the 72 PAL5 flushes with all 168 skin keys recomputed from
captured packet points (and recorded rigid keys) still matches all
4,248 replay positions.

The ordinary field position setter branches on the presence of a
leading skin atomic. For skin, it subtracts the current packet translation
from the requested XYZ and applies the delta directly to the packet
matrix with the post-translate helper `0x45ac60`, mode 2 (PAL5
`0x7a86a5`–`0x7a871a`; Prequel `0x7ac715`–`0x7ac78a`). The rigid
branch instead addresses the clump frame. The facing setter also
targets the skin packet: it translates by the negated current
position, applies the angle delta, then translates back (PAL5
`0x7a8bff`–`0x7a8ca4`; Prequel `0x7acc6f`–`0x7acd14`). Separately,
an indexed model-matrix getter caches a composition when its record is
dirty. In the skin branch it composes the source matrix with the packet
matrix into the record's allocated result and clears the dirty bit
(PAL5 `0x50e80e`–`0x50e883`; Prequel `0x50eefe`–`0x50ef73`). That
path reads the packet matrix; it does not publish movement to it.

The same queue interleaves kind-1 rigid atomics with kind-2 skin
packets: comparisons resolve kind 1 to its atomic and kind 2 to its
leading atomic (PAL5 `0x538660`, Prequel `0x538d50`). The ordinary rigid
sorted insertion stores distance on that atomic using its **world
bounding-sphere center**, not its frame origin or the skin packet
matrix (shared sphere getter `0x42dcb0`; PAL5 `0x53878f`–`0x5387f9`,
Prequel `0x538ecb`–`0x538f39`). The getter returns the refreshed
sphere at atomic `+0x2c`. Both sorted paths use the same camera
subtractions and length helper (`0x45ba80`) as skin; the input point
is what differs. A steady indoor Shushan PAL5 capture supplied the
refreshed centers and submission-time eyes for all 1,248 sorted rigid
entries. The Rust reference recomputed every rigid key and all 48 skin
keys bit-for-bit, and reproduced all 1,680 replay slots across 24
flushes, including 384 direct appends.

A separate steady PAL5 Shenjiang slot-01 trace checked both passes at
reflection quality 4. In 24 paired flushes the reference matched all
2,616 main slots (456 rigid keys, 96 skin keys, 2,064 direct appends)
and all 48 reflected slots (24 rigid keys and 24 skin keys). Each
mirror flush reused one rigid atomic and one skin lead also submitted
in the paired main flush. Their sphere center and packet point were
identical across views, but substituting the main eye changed all 48
reflected keys. For example, the reflected rigid key was 479.332855
instead of 478.798492, and the reflected skin key was 236.541748
instead of 237.352066. A cached point can be shared here, but its
distance cannot be reused across passes. These are replay checks, not
proof that the two passes admit the same objects. A separate Prequel
title-harbor control recomputed 3,898 rigid and 215 skin keys bit-for-bit
and matched all 4,113 main slots across 24 flushes. Its 24 mirror
flushes had immediate callbacks but no queued entries. That control
validates live Prequel main keys, not a reflected replay or an
exterior gameplay trace. A sort sphere is not a substitute for a
posed admission box.

In a later Prequel title-harbor capture, the mirror queue was populated.
Across 24 main/mirror pairs, the reference reproduced all 48 reflected
skin keys bit-for-bit and all 48 replay slots. The main pass independently
matched 4,974 rigid keys, 167 skin keys, and all 5,141 slots. Both
reflected packets in each pair reused their main-pass lead atomic and
placement point. The eye changed from approximately
`[7754.712, 258.576, 2848.576]` to `[7754.712, -238.576, 2848.576]`,
and all 48 distances changed (for one packet, `771.160156` to
`849.357422`). This establishes pass-specific Prequel skin keys in
actual reflected replay. No reflected rigid entries, direct appends,
within-flush aliases, or gameplay mirror were exercised.

A second capture matched all 48 reflected keys and slots again. Every
queued arrival was attributed to the mirrored NPC producer via
`0x53afb1` → `0x509c02` → `0x5068af` → `0x53ae3a` →
`0x737467` → `0x7ab812` → `0x81385a`, the same downstream chain seen
in the Mingzhou main view. The mirror context and eye still differ;
the chain alone is not a pass identifier.

For a Prequel gameplay fixture, authored water and a high quality
setting are necessary but do not prove a mirror submission. The
world's pre-shadow call (`0x857062` → `0x73dd80`) requires a water
request (the caller's force argument or manager byte `+0x134`), a
resource at `+0x2c`, and a nonempty list at `+0x40` before calling
`0x85cde0`. The mirror must then reach the full-world branch to
call the queue wrapper at `0x85d461`; merely entering the callback
does not establish replay. The retail Mingzhou environment has a
version-21 water record (132, mesh 29003); the opening shop
environment has none. A read-only title control at runtime quality
4 counted 550 eligible requests, 550 nonempty list checks, and
550 reflection callbacks and queue flushes. This validates the
probe on known water before using it to classify a field view.

In the opening shop, all 1,068 sampled requests were inactive. Just
outside the shop, the initial west-facing dialogue view also had
622 inactive requests at quality 4. Continuing that dialogue into
Mingzhou's scripted street camera produced 541 eligible requests,
nonempty lists, callbacks and mirror flushes, with 716 inactive
requests elsewhere in the 12-second capture. This distinguishes the
missing arrival-view mirror from a low reflection setting or the
absence of authored water.

The first 24 populated gameplay mirrors each queued two sorted
rigid atomics. The reference reproduced all 48 reflected world
centers, keys and replay slots, and all 528 slots in the paired
main flushes (408 rigid and 120 skin keys). Both reflected atomics
reused their main-pass world sphere centers. Their local centers
matched morph target zero and their world centers differed from
their frame origins in all 48 records. The mirrored eye changed
all 48 keys. Every reflected queue arrival followed the NPC
producer chain `0x53aff0` → `0x53af04` → `0x509cd4` → `0x5068af` →
`0x50694a` → `0x53ae3a` → `0x737467` → `0x7ab812` → `0x81385a`.
The 24 sampled mirrors also counted 4,632 immediate rigid prop
callbacks and 24 immediate skin NPC callbacks; those are not
replay slots or a fragment visibility census. No reflected skin
packet, direct append or within-flush alias was queued in this
gameplay fixture.

The two captured rigid local centers identify geometry 0 and 1 of
`Model\Effect\LY\EXL_MZCTKLH.dff` (role 12890) by exact morph-zero
center among 5,822 loose DFFs under `Model` and `Map`. Both geometries
have 234 vertices, 350 triangles and base texture `exl_mzclh`.
The only role-table attachment to 12890 is on ship role 21312, which
is placed in `battlemap_mingzhouDLC` but not in the daylight Mingzhou
NOD records. The live chain entered the recursive child-model
renderer (`0x506945` → `0x506800`); the live carrier ID was not captured.

On the recorded mirror matrices and cameras, every authored vertex
of those two matched geometries had negative camera-forward
distance (approximately −7,375 to −6,339 world units over 24 samples).
This makes those particular queued entries unsuitable as a visible
Vulkan ordering fixture. It does not establish whether the retail
callback issued device draws, or whether Vulkan loaded or submitted
the models. The source join here is by sphere metadata, not a live
vertex or material fingerprint.

Two later captures of different parts of the gameplay sweep supplied
seven skin-only mirror flushes with 11 entries, then one skin-only
mirror flush with four entries. All 15 keys and slots matched; all
arrivals used the mirrored NPC chain also seen in the title.
Neither trace hit the rigid phase, so the geometry/owner probe did
not produce live rigid fingerprints. These samples cover both
producer kinds in gameplay reflection, but in separate flushes.

In the steady retail Prequel Mingzhou exterior trace, the Rust
reference reproduced all 744 main slots (432 rigid, 312 skin) in 24
flushes, recomputing both kinds of key bit-for-bit. It also rebuilt
all 432 rigid world centers from the atomic's local center and the
frame LTM. The local center (`+0x1c`) matched morph target zero in
every sample. That is the local sphere the DFF loader already keeps
on the rigid mesh; it is not the frame origin, which differed in 216
samples. The runtime point-transform dispatch selected `0x48b670`:
it rounds the three basis products separately, then adds `z*at +
y*up` and `x*right + origin` before combining the pairs. A widened
sum matched only 355 of 432 centers. Keep this transform separate
from skin placement and from posed bounds. The measured Mingzhou
camera did not invoke the mirror flush or submit any direct append.

**Offline Mingzhou producer trace.**

The Prequel main-world call order establishes queue producer stages before
consulting the captured arrival list: world models (`0x857314`), NPCs
(`0x857381`), players (`0x857397`), active model
effects (`0x8573cb` on the normal branch), then particles
(`0x8573d9`). Phase-2 water and the queue flush follow. Within the first
stage, the renderer consumes the **current pass's tree output**, not
the persistent map roster. The spatial wrapper clears the world draw
list at manager `+0x10` once, then visits each registered tree. Each
tree first collects into its own `+0x110` candidate list, then appends
those candidates in index order to the world list, without sorting or
deduplicating. The append stores at the current count and increments
it (PAL5 `0x78a076`, `0x76feee` → `0x759710` → `0x73fd20`;
PAL5Q `0x78c0c6`, `0x771eae` → `0x75b610` → `0x741e30`).
`0x75afb0` consumes the result in index order, skipping nulls and
IDs 29001–29100. The Prequel mirror queries the trees again with its
own camera and wrapper argument 1 (`0x85d1c2`–`0x85d1cb`), then uses
`0x75b100`, whose downstream prop admission checks suppression and
opacity strictly above `0.99f` (`0x758d70`). That is not the main prop
raster path. An ordinary model processes its own clump before the
linked children at model `+0x230` (`0x5068af`–`0x50694a`), recursing
before advancing to the next child.

The NPC manager uses a different two-pass process. It scans its
persistent actor array in ascending index order, appends admitted
actors to a freshly cleared draw list (PAL5 manager `+0x14`, PAL5Q
`+0x18`), then invokes virtual `+0x80` in that compacted order. The
append helpers are `0x7f0dc0` / `0x81eaa0`; the dispatches are
`0x7e87ab` / `0x813858`. The ordinary admission test checks opacity
strictly above `0.01f`, then camera-tests a sphere with radius at
actor `+0x10` and center equal to actor translation at `+0x44` plus
the bound center at `+0x04`. This is neither a posed AABB nor the queue sort
point (`0x7adc00` / `0x7b34b0`). Mode 2 bypasses that sphere gate.
On the zero-argument branch, mode 3 skips actors with the nonzero
field at `+0xd5c` / `+0xda4` and disables their attached effects.
Prequel first grants four model IDs (`0x508`, `0x2f95`–`0x2f97`)
admission before both checks; PAL5 has no equivalent test in this
routine. Prequel also has a manager-wide disable byte at `+0x10`.

The mode is the game-space state, not the NPC manager argument.
The paired getters (`0x579200` / `0x579e50`) read scene
`+0x154` / `+0x2ec`, and the setters (`0x8279c0` / `0x85d990`)
write those same fields. The battle entry calls set 2
(`0x78f8e2` / `0x791a18`), and battle exit sets 1
(`0x78fa9e` / `0x791c1d`). The main argument instead starts at
zero (`0x81fa99`, `0x821d56` / `0x854546`, `0x856c48`) and is
the second argument of a separate scene setter
(`0x827aeb` / `0x85dbab`). Both titles have a direct caller that
passes one (`0x793167` / `0x796144`) and a wrapper that forwards
the value (`0x7aefde` / `0x7b4e9c`). A game-space state of 1
by itself is therefore not a sufficient qualification for the
main zero-argument branch.

The forwarded writer is the camera-effect scene callback
(`0x7aebd0` / `0x7b48c0`). It is installed in effect manager
`+0x130` (`0x81d4bf` / `0x85052f`), then copied to the
type-7 camera-effect instance's `+0x168` at admission
(`0x674a1e` / `0x675a1e`). Callback command 3 forwards the
scene argument and clears the old pointer list before rebuilding
it (`0x7aefae`–`0x7af016` / `0x7b4e6c`–`0x7b4eb3`).
The list is separate from the selector: a nonzero selector with
an empty list rejects every actor in the nonzero branch, not
none (`0x827c20` / `0x85dce0`). Composite cleanup calls
the setter with all arguments zero (`0x681154`–`0x681161` /
`0x682384`–`0x682391`). The nonzero direct writer is distinct:
it calls the mode-1 restoration path, clears the list, then sets
the selector to one (`0x793117`–`0x793167` /
`0x7960f2`–`0x796144`). The port does not yet
publish these controls to the main producer.

The attached-effect action is a state update, not an inline draw.
The color manager calls `0x7ae600` / `0x7b3fa0` with `0` after
appending an accepted actor, or `1` on explicit allowlist or
mode-3 suppression. A failed ordinary sphere/opacity predicate
skips the call entirely; it does not write `1` for the missed
actor. The helpers walk actor effect handles and pass an inverted
Boolean to `0x674ff0` / `0x675ff0`. For the matching live effect
record, the latter sends opcode `4` with `1.0f` for enable or
`0.0f` for disable, rather than issuing the late manager's color
opcode `3`. This is not a uniform draw flag across all effect
types. Type 3 maps values below `0.9f` to state 2 and values at
or above it to state 1 (`0x667af7`–`0x667b41` /
`0x6689f7`–`0x668a41`); the separate type-4 branch does not read
the float (`0x667d0b`–`0x667d3d` / `0x668c20`–`0x668c52`).
The dispatcher indexes its jump table by definition type minus
one. Do not propagate an actor's per-view body rejection to all
of its effect entities.

The actor predicate itself is the same in both retail binaries
(`0x7adc00`–`0x7adca9` / `0x7b34b0`–`0x7b3559`). The opacity
comparison rejects equality with `0.01f`. It adds the three
components of the bound center at `+0x04` to the actor position
at `+0x44` with scalar single-precision adds; the radius is copied
directly from `+0x10`. There is no transform of the bound center by
facing, no radius scaling, and no bone or vertex access in this
predicate.

The NPC constructor assigns vtables `0x978fac` / `0x9c73c8`.
During model assignment, their `+0x54` entries (`0x7a7360` /
`0x7ab000`) build a clump AABB at actor `+0x14` using helpers
`0x737c90` / `0x7396e0`. The per-atomic callbacks (`0x737fa0` /
`0x7399f0`) read morph target zero's vertex array starting at
vertex **1**, transform each sampled source vertex by the atomic
frame LTM (`0x45d7c0` → `0x45bcc0`), and accumulate the box.
They do not read bone indices, weights, or the skin palette.
Model assignment stores the box center as `min + (max - min) * 0.5`
at `+0x04` and the length of that half-extent at `+0x10`, using
the RenderWare vector-length routine `0x45ba80`. This is setup work
from unskinned geometry, not a per-frame posed scan.

The base constructor initializes actor `+0x44` to zero (PAL5
`0x75ac3f`–`0x75ac55`, Prequel `0x75cb5f`–`0x75cb75`). The
field position setter writes the requested translation there after
moving the model (`0x7a8782`–`0x7a8798` / `0x7ac7f2`–`0x7ac808`);
it does not rebuild the sphere. The bound center is the other
summand, at `+0x04`.

The in-place model swap **does** rebuild both the box and sphere
after a successful replacement load. It is virtual slot `+0x114`:
NPC `0x7e61a0` / `0x810d60`, player `0x7f45c0` / `0x822420`.
Their calls at `0x7e623a`, `0x7f4673` / `0x810dfa`, `0x8224d3`
use the same unskinned clump AABB builder and half-diagonal sphere
calculation as initial setup, before restoring position and facing.
The separate leaf `0x7ae2b0` / `0x7b3b60` only writes the box via
that builder; it does not refresh the sphere.

The ordinary scale setter `0x7a8820` / `0x7ac890` is different.
With a loaded model it divides each requested scale by the stored
scale at `+0x50/+0x54/+0x58`. It scales the skin packet matrix or
rigid frame with the three ratios, but updates **all six box
components with the X ratio** (`0x7a89d5`–`0x7a8a52` /
`0x7aca45`–`0x7acac2`). It does not update the sphere center
or radius. The positive-scale model-swap branches call this setter
after refreshing the sphere. A port of the retail admission sphere
must therefore cache that sphere at setup or successful model
replacement, not derive it on demand from the actor's current
scale or its mutable box.

Yaobow's existing `SkinnedMeshComponent::model_sphere()` is not
this sphere. The DFF loader populates it per atomic from morph
target zero's serialized center and radius. Retail's cached
admission sphere is built once for the actor's entire loaded
clump, including the frame transforms. Keep these two data
sources separate when wiring the actor-level gate.

Yaobow now builds that separate setup-time input for supported
single-clump story actors and stores it on the model root as
`Pal5ActorAdmissionSphere`. The builder follows atomic frame
parents and samples the original vertices before any material
splitting, with the retail `+65535/-65535` box seeds. It declines
unsupported or unusable input rather than substituting the
atomic sphere. The field NPC producer registers only skinned draws
from the model's original clump, matching its container identity
rather than assuming every descendant is body geometry. Players,
field monsters, and separately loaded attachments are not registered
through this route. For qualified identity-root placement the world
sphere adds the live translation without scaling or rotating the
cached values.

The mirror qualification first tested the ordinary body sphere
as an extra gate in the full planar reflection during interactive
field mode. The port bypasses the experiment during battle, cutscenes
and passive scenes. Both the main-visible
and mirror-only lists use the reflected frustum, not the main camera.
Prequel's four zero-argument model exceptions bypass this gate.
The port still applies its existing per-draw bounds and water clip
plane, and does not change the main or shadow buckets. That first
comparison did not yet replace the posed-bounds scan.

The qualification runs first compared the ordinary zero-argument
sphere in the main view during interactive field gameplay. That gate is
independent of the mirror flag and does not change caster admission.
The main gate is skipped if a potential mirror reuses the main draw
list or its reflection policy cannot be established. This is a
sphere-only comparison, not a port of the independent selector,
opacity, or camera-effect state.

The final policy lets an admitted field NPC sphere replace the additional per-draw
main-frustum box test for qualified deferred GPU skin. It preserves the
component-level conservative bound, uses the live packet sort point,
and does not change mirror or shadow admission. It is not used for
unregistered actors, PAL5Q model exceptions, auxiliary views, capture
paths that require exact inputs, or reflection policies that reuse
the main draw list. `mesh.skin_alpha_main_actor_gate` counts the
per-draw tests replaced; compare `mesh.skin_alpha_scan.main_frustum`
to measure scans saved, since some replaced tests already avoided a
scan and other passes can still request the same pose's exact bounds.

At PAL5Q Mingzhou arrival, four matched live windows
(`c32c6c54`, `aaef5a95`, `a7a16582`, `0edba487`) kept the actor gate
and outer proof on and switched only the per-draw replacement.
Main-frustum scans dropped from 3.61–3.64 per frame to zero;
total scans fell from 8.77–8.80 to 5.83–5.84. The mirror became
the first reader for some poses: its scans rose from 5.16–5.17
to 5.83–5.84 per frame. With the witness also on (`2a26bcf0`,
`78b63160`), the replacement removed the remaining 0.30 main
scans per frame, leaving 1.08 total scans per frame, all mirror
reads (536 frustum rejections and 34 admissions, no clip rejects).
Shushan plaza (`64630864`) exercised 117,992 replacements in 602
frames and stayed at zero full scans, as it already did with both
proofs. These are scan counts, not a visual or frame-time
qualification. Those experiments used opt-in switches.

The reflected path uses the cached body sphere against the reflected camera, independently
of the main decision, for eligible deferred GPU-skinned NPCs in the
PAL5Q full planar pass. It replaces the posed-box test both for
main-visible candidates and for mirror-only staging. The existing GPU
water-plane clip remains active for the admitted draws, as in the
retail queue flush. Exact-input captures, other materials and
unqualified actors retain the existing path. Original PAL5's scoped
planar pass requires the separate replay flag described below.

At PAL5Q Mingzhou arrival (`e0f12a4e`, `b74b08f9`, `2b168f9c`),
with the main-view replacement, both sphere gates and both proofs
enabled, toggling only the mirror replacement reduced **all** full
scans from 1.08–1.09 per frame to zero. The enabled run exercised
19,125 admitted mirror-only draws and 5,512 main-visible mirror
decisions across 457 frames. Shushan (`32f17c8e`) had 117,992
main-visible mirror decisions, no mirror-only admissions via this
route, and no full scans across 602 frames. These runs measure the
scan dependency, not draw-list equality, image parity or FPS.
With the sampled witness disabled, the same scan-free policies still
did zero full scans over 470 Mingzhou frames (`0226abe3`) and 601
Shushan frames (`fba46fdc`), with reflection and shadow passes active.

For original PAL5, `YAOBOW_PAL5_PLANAR_SKIN_REPLAY=1` additionally
requires `YAOBOW_PAL5_REFLECTION_SCOPE=1`. At qualities 3 and above it
routes supported deferred skin into the existing planar target after the
reflected sun, with the original planar camera and GPU water clip. It
does not enable the PAL5Q targets, refraction or shading. The same
mirrored sphere policy then applies to qualified field NPC bodies;
player draws do not inherit the NPC gate. At qualities 0–2 the replay
stays absent.

The original PAL5 Shenjiang live camera sweep recorded 525 planar skin
passes with replay enabled (`3fdbb25f`), versus none with scope alone
(`cb4f45a7`). In the unmodified fixture, enabling scan-free mirror
(`7c4daafd`) exercised no qualified NPC replacement and left about
0.39 mirror scans per frame. Replay coverage by itself does not
qualify scan elimination.

A controlled Shenjiang run added one real model-592 NPC through the
ordinary field registration path (`a7b44afb`). It exercised 519
main and 519 main-visible mirror replacements in 259 frames.
A paused ownership capture attributed seven recorded planar skin draws
to the NPC and seventeen to player role 2. The same capture without the
fixture NPC (`f360bbda`) recorded only the player's seventeen attributed
deferred skin draws. This validates the NPC's live replay and
replacement path, not a scene-wide zero-scan result: the six-view
fixture still made 605 full scans through main admission, and did not
exercise scan-free mirror-only staging. No fixture spawn code remains.

The player policy separately removes the extra posed-box
frustum test for supported PAL5 and Prequel player bodies in interactive
field mode. The player manager has no NPC sphere test. The port limits
this replacement to the player's original skin clump and to distances
of at least 20 from the gameplay controller eye to the actor position
plus `(0, 30, 0)`, where the traced near-camera veto cannot apply in
either controller mode. Closer or unresolved cases retain the existing
path; this does not implement the controller-mode veto itself.
Original PAL5's mirror path applies only with scoped planar skin
replay. Prequel uses its existing full reflection path. Both keep
the GPU water clip. NPC sphere admission is independent of the player test.

An original PAL5 Shenjiang 13-view live sweep with the sampled witness off,
NPC admission enabled, and both reflections and shadows active measured
1,171 full scans in 566 frames with player admission off, 992 in 563 frames
with it on, and 1,171 in 564 frames with it off again
(`789ebf96`, `0f3b3806`, `bc7e4d16`). The enabled run replaced 3,425 main
and 3,425 main-visible mirror tests. First-reader mirror scans fell from
216–217 to 43; main scans stayed about 1.69 per frame. The sweep did not
exercise mirror-only player replacement.

A separate attribution run (`47669be4`, `d9444eca`) found the remaining
main and staged mirror reads on the animated scenery mesh
`zs_sjmj_hehua04.dff`, not on the player or NPC roster. Temporarily
admitting non-instance-lit split-alpha skin regardless of surface role
did not uncover additional actor replacements. That broader rule was
removed; the scenery asset needs its own retail admission rule.

**Offline Shenjiang lotus trace.** Both retail role directories resolve
model 3650 to `zs_sjmj_hehua04.dff`, and the two installed DFFs are
byte-identical. The clump has five atomics; only the 1,109-vertex
geometry is weighted skin. All five geometries have one morph target.
The lotus tags include `X`, but no authored `?` or `g/G` marker.
In original PAL5 `shenjiangmijing4_0_0.nod`, all 14 placements of 3650
have raw word `+0x9c = 1` (node IDs `343, 157, 155, 169, 189, 330, 337,
377, 392, 396, 146, 471, 507, 583`).

- **Main:** The ordinary placed-prop path tests the tree and then the
  record sphere at `+0x04`, not an NPC sphere or a posed vertex box.
  Cold initialization fills the record sphere from the live clump's
  atomic morph-sphere caches, with the NOD fallback below radius one
  (`0x7570ce`–`0x757208` → `0x508300`, `0x42dcb0`; ordinary test
  `0x6fa3e4`–`0x6fa409`). The single-morph atomic cache copies the
  serialized sphere rather than walking positions (`0x42dac0`–`0x42db87`).
  At opacity above `0.01f`, ordinary dispatch forwards the model into
  its clump draw path (`0x759140` → `0x756c40` → `0x735970` →
  `0x53a6e0` → `0x506270`). Skin packet dispatch uses the existing
  packet, opacity, and alpha flags (`0x53a7f0`–`0x53a86c`); it does not
  request a posed AABB for the record gate.
- **Mirror:** NOD construction copies `+0x9c` into record `+0x3ac`
  (`0x75884b`, `0x758aba`); the ordinary reflected wrapper rejects
  nonzero before model dispatch (`0x756c91`–`0x756cb1`). Thus all 14
  lotus placements are vetoed on this authored path, regardless of
  the camera, cached distance, or skin pose. Original PAL5's standard
  planar callback calls terrain through world virtual `+0x10`
  (`0x827325` → `0x789070` → `0x770130` → `0x76d6f0`), then consumes
  the prop manager's existing `+0x10` roster (`0x827440` → `0x759240`),
  with the separate cached-distance limit below 2000. It does not
  rebuild that roster through the ordinary tree collector in this
  callback; the trace does not assign its last writer. Prequel does
  rebuild the prop roster with the reflected camera
  (`0x85d1cb` → `0x78c060` → `0x771e00`) and then applies its own
  model-ID filter and the same record veto (`0x85d41c` → `0x75b100` →
  `0x758d70`), without the original distance limit.

This is a binary and asset trace, not a live per-placement visibility
census. Yaobow applies the authored mirror veto before ordinary
reflection staging or reuse of main draws. The veto belongs to the
placed model loaded from the NOD row, not to separately attached models
or effects; it does not change main or shadow admission. The main pass
still needs the placed-record gate. Do not extend the NPC or player gate
to this asset, or use the cold asset sphere alone as a visibility verdict.

The original PAL5 Shenjiang 13-view replay with the veto
(`2c7b7325`) recorded **zero mirror first-reader scans** in 564 frames,
versus 43 in the 563-frame player-enabled run before the veto
(`0f3b3806`). The patched run still executed 521 planar skin passes
and had reflection and shadow work in all 13 views. Its 957 remaining
scans were all main first readers.

**Animated placed-prop main admission, both titles.** Ordinary exterior
collection uses the tree's content spheres and each ordinary record's
cached sphere at `+0x04`, not the current HAnim pose. Cold initialization
places the clump, folds its transformed DFF morph spheres, applies
model packet matrix `+0xc8` if the skin lead at `+0x74` exists, and
uses the translated NOD bounds only if the resulting radius is below
one. The fold is capped at 256 live atomics and follows their link
order. The initializer writes the record sphere before selecting the
default animation (PAL5 `0x7570de` / `0x757243`; PAL5Q `0x7591ce` /
`0x759333`). Both role directories list one clip for 3650, ID 0,
`zs_sjmj_hehua04.anm`.

The model preparation path can build the skin packet before the NOD
initializer applies the authored placement to the RenderWare frame
(PAL5 `0x757dbf` → `0x507b00` → `0x509a20`; PAL5Q `0x759e1f` →
`0x5080a0` → `0x50a110`). A build starting with a clump but no lead
can capture the root modelling matrix relative to the saved root,
then restore the frame; a rebuild starting with a lead clears and
rebuilds the packet lists without taking that capture again. The NOD
placement helper operates on the clump frame directly (`0x757578`–
`0x757662` / `0x759668`–`0x759752`). Neither the presence of skin nor
the placement origin supplies the numeric packet matrix by itself.

The ordinary record tick advances HAnim and refreshes cached camera
distance without calling the sphere builder (`0x756cd0` / `0x758dc0`).
It can change roster membership through callbacks, but the main
collector clears and rebuilds the roster before consumption. This
establishes the cached bound for ordinary stationary placement through
autoplay, not a lifetime guarantee for relocated or replaced props.
The main consumer still applies its ID handling and opacity gate
(`> 0.01f`). The Prequel branches for 170 and 171 clear local state and
still reach record dispatch; neither is a lotus admission gate. For
admitted weighted draws, transparent sort reads the packet matrix
translation, not the record sphere center or a posed centroid.

The original Shenjiang sector has a 16-by-16 placement grid with
320-unit leaves. All 14 lotus XZ positions lie strictly inside the
grid and select distinct candidate leaves. Their largest authored
horizontal extent is about 248 units, below the last nonterminal
node's 640-unit span. The corresponding Prequel exterior files
`shenjiangmijing3` and `shenjiangmijingxin` contain 13 and 51 lotus
placements in the same grid layout, all with the reflection veto.
Under ordinary insertion all 64 reach terminal nodes: the largest
extent in `shenjiangmijingxin` is about 472, which fits the parent,
and terminal nodes append without another size test. This is an
authored prediction, not a trace of successful live insertion.
Across the checked loose v20/v21 placed-model sections, PAL5 has
85 lotus rows in six maps and PAL5Q has 77 in five maps (including
battle maps); every matched row has the veto set.

An authored reference using all five DFF
spheres and NOD placements gave pre-packet radii of about 82–164 in
file order; reversing that order changed a radius by up to 4.62.
Translated NOD boxes alone would instead give radii of about 85–173.
These authored estimates are not exact native spheres. The older
Shenjiang replay has camera eye/forward but not the full frustum or a
placement-to-draw join. Use the dedicated record capture below instead.

**Live PAL5 Shenjiang qualification.** Two isolated slot-01 sweeps
(`retail-pal5-shenjiang-lotus-record.jsonl` and
`retail-pal5-shenjiang-lotus-build.jsonl`) joined all 14 cold records
to their NOD rows by exact placement XYZ. Across 67 sampled main views,
the captured record spheres and six frustum planes reproduced all
262 ordinary per-record tests (192 intersected, 70 rejected). Seven
placements crossed this gate in both runs. The cached spheres did
not change after autoplay. Every intersecting record reached the
ordinary draw wrapper; 77 failed its opacity gate and the other 115
submitted a weighted packet to the transparent queue. These counts
cover the sampled per-record tests, not records in rejected subtrees.

At the second run's sphere-builder entry, none of the 14 models had
a skin lead, so the builder used the transformed clump morph spheres
**without** packet correction (native radii about 81.895–163.791).
All 14 had a lead and a different packet matrix by cold-initializer
return. The saved root at the sphere call exactly matched the
authored DFF root, and the captured placed root matched the NOD/DFF
transform to within `1.2e-7` per component. Composing the final packet
matrix with the saved root reproduced that placed root for all 14:
in column-vector notation the packet is
`placed_modelling * inverse(authored_root)`. All 115 queued points
matched the packet translation. That translation is not always the
NOD origin: one queued lotus was about 36.3 units away from it. Do
not use the final packet matrix to correct the earlier cached sphere.
This lifecycle join is live-confirmed for original PAL5; the
corresponding Prequel code and authored placements were checked
offline, not through a Prequel gameplay capture.

**Authored reconstruction.** `reconstruct-lotus-record.py` reads only
the placement TRS, authored DFF frames, and the five morph spheres to
build the two inputs. The atomic sphere helper transforms the center
by the frame LTM. Unless the LTM is marked orthonormal, it scales the
radius by the RenderWare table square root of the largest squared
basis-vector length (`0x42dcb0`–`0x42de44`). The record fold uses the
same table approximation for inter-center distance (`0x50f995` /
`0x510085`); using ordinary square roots is not the native recipe.

The cached-clone route uses serialized atomic order, because the
stream reader and then the clone each insert at the list head
(`0x43011b`, `0x42ea59`, `0x42eb45`, shared `0x42ee20`).
The forward fold reproduced all 14 native record spheres within
0.00049 per component and all 262 sampled decisions across both
replays. Reversing the list missed by as much as 10.14; several other
permutations happen to match, so sphere agreement alone does not
identify the live link order. The authored reconstruction of the
root-relative packet matrix agreed within `2.4e-7` per matrix.
With the same inputs in Prequel, treating the NOD origin as the
packet point would miss by more than one unit for 6 of 13 placements
in `shenjiangmijing3` and 38 of 51 in `shenjiangmijingxin`; one
predicted offset is about 108.9 units. Those Prequel offsets are
authored predictions, not live queue measurements.

To remove Yaobow's main scan on this route, use the tree/record
decision both before skin color work and at the per-draw frustum
check, and supply the packet-equivalent sort point so admitted
transparent metadata does not request the posed centroid. Keep
mirror and caster decisions separate. The game layer already has
`SkinPacketPoint::from_first_placement`. The placed-model loader now
caches both inputs on the identified Shenjiang lotus placements and
their owned weighted draws, before mounting sockets or effects. The
Rust calculation matched all 14 original PAL5 captures within
`2e-6` per sphere component and `5e-7` per sort-point component.
The placed-prop path covers owned weighted lotus draws in these three
single-sector maps. It reconstructs the unpadded exterior
content tree from the MP header and successfully loaded placed models.
Ordinary insertion expands ancestor content bounds from the translated
NOD corners; pre-gate insertion does not. A draw needs both its node
path and its cold record sphere to hit. The sort point is separate and
uses the existing transparency comparator. A changed placement or an
unavailable tree leaves the existing bounds path in place. Reflections
and shadows keep their own rules. The retail node-padding mode, live
registration differences from authored flags, and the opacity transition
are not qualified by this reconstruction.

Matched live PAL5 Shenjiang sweeps (`bfc5393b` / `c727512a`) reduced
the exact CPU skin scans from 948 in 565 frames to zero in 567 frames.
Reflection and shadow work remained active in all 13 views in both
runs. In Prequel `shenjiangmijingxin`, a synthetic save and matched
camera sweep (`9fe4f9fe` / `6ce5c82a`) exercised the route but did not
lower the scan rate: 962 in 568 frames versus 960 in 566 frames.
A Prequel follow-up (`cf515f41`) attributed the 954 remaining scans
to missing transparent sort points (866) and main-frustum fallback
(88), with no mirror first readers.

An owner trace (`91bcd976`) tied every missing sort point to Mu
Changlan's player body, `/Model/NpcP5/muchanglan/104.dff`. The skin
draw inherits a small authored root translation; the old identity-root
rule rejected it. The player opt-in now accepts that translation for
owned Prequel field-player skin draws only, provided the root is
unchanged and the draw's world matrix still matches the container
times that root. It uses the container position as the sort point,
consistent with the native field setter writing the requested
position into the skin packet (`0x7ac715`–`0x7ac78a`), rather than
adding the authored root offset to it.

Matched 13-view sweeps (`7fc6654a` / `32bc6b76`) with only the
player opt-in changed reduced scans from 962 in 567 frames (874 sort,
88 frustum) to 261 in 566 frames (all first read by the mirror).
Reflection and shadow work remained active in every view. Zero
main-view scans does not mean zero scene-wide scans: Prequel mirror
admission is unchanged and can now be the first consumer of deferred
bounds. These sweeps do not establish retail visual parity or an FPS
gain.

The repeat mirror census (`6bec2ea7`) recorded 260 scans in 567
measured frames. All 351 first-reader log entries over the entire
run named Mu Changlan's body, reused from the main bucket; none
came from separately staged draws. Prequel's full-world reflection
pass passes zero to the player manager at `0x85d43b`–`0x85d444`.
That route takes the normal player dispatch in field mode, not the
nonzero-argument allowlist. It calls player color `0x821ce0`, which
uses the original controller eye, then the ordinary opacity gate
`0x7ab7e0` and clump submission `0x7373c0`. The deferred atomic
path (`0x53ae50` → `0x538e00`) uses submission flags and packet
distance, not a reflected posed-box test. The mirrored clip plane
is set by the reflection pass, independent of player dispatch.

Prequel's mirror experiment tested that admission rule independently
of the main camera. The resulting policy applies only to qualified
ordinary field-player skin in the full reflection route, and only
where the shader already supports the GPU water clip. Unowned,
unresolved, and near-camera draws retain the fallback. Other
reflection quality levels and original PAL5's gate are unchanged.

With only the new mirror opt-in changed, the same 13-view sweep
went from 260 scans in 567 frames (`6bec2ea7`) to zero in 568
frames (`cd622b83`). The enabled run took the new admission route
962 times for draws reused from the main bucket and did not exercise
it for mirror-only draws. Reflection and shadow work remained active
in all 13 views.

The early color-pose check now honors the same per-draw reflected
admission as the final bucket; otherwise a coarse box could discard
the pose before a mirror-only candidate was staged. The source veto,
material classification and shader water clip still apply. A
steep downward camera sweep with the main player opt-in off
(`c7c90aad` / `e70996aa`) exercised 956 mirror-only admissions in
11 of 13 matched views and 172 main-bucket reuses with the mirror
opt-in on. Mirror first-reader scans fell from 43 to zero across
564 frames per run. Remaining exact scans were main-frustum reads
(199 off, 209 on); the mirror opt-in does not replace those.
Reflection and shadow work remained active in every view. These
are draw-admission and scan counts, not pixel or frame-rate results.
With both player opt-ins on, a repeat of the original 13-view sweep
(`169f7db5`) still recorded zero scans in 568 frames.

Original PAL5's scoped planar route also exercised mirror-only player
admission in a steep downward Shenjiang sweep (`f9046af5` / `a65c098c`).
The isolated comparison kept normal main culling and sort behavior,
disabled the NPC replacement, and changed only the player mirror
admission. It went from 521 mirror first-reader scans in 565 frames
to zero total scans in 566 frames. The enabled run staged 3,962
mirror-only player draws across all 13 views, with no main-bucket
player reuses. The planar skin pass ran in 566 enabled frames versus
130 control frames; reflection and shadow work remained active in
every view. No new runtime flag or default was added.

Coverage with alternate party lead role 1 used matched 13-view sweeps
in both titles. Original PAL5 Shenjiang4 (`100e9842` / `1140ef30`)
had zero scans in both runs (566 / 561 frames); the enabled run
exercised 1,122 reflected player decisions, but this lead was not a
baseline scan bottleneck. Prequel Shenjiangxin (`d9b68073` / `a5cd3b74`)
went from 344 scans (129 main frustum, 215 mirror) in 563 frames to
zero in 565. The enabled actor capture confirmed role 1 as the player
with one skin clump.

Prequel Shenjiang3, map 38, used role 2 and a controller-to-debug-to-
controller sequence (`0a334ac6` / `434634e3`). Both runs restored the
same controller pose and used identical measured views. Scans fell
from 954 (780 missing sort point, 174 mirror) in 564 frames to zero
in 566, including both controller phases. Reflection and shadow work
remained active in all views across these three comparisons. This
covers the camera handoff.

A separate transition fixture exercised `global.BeginScene` / `EndScene`
and `battle.Begin` / victory through the current battle bridge in PAL5
Shenjiang4 (`6d143acf` / `e1583ac9`) and Prequel Shenjiang3
(`9069de8b` / `02b66118`). The player main and mirror admission counters
were positive in the initial field window, zero during both non-field
windows, and positive again after each return. On Prequel, each enabled
field window had zero CPU skin-bounds scans in 43 frames; the cutscene
and battle windows each retained the control's 86 scans in 43 frames.
Original PAL5's sampled pose had zero scans even with the gates off.
Reflection and shadow work remained active in every window. These runs
covered the Lua cutscene and battle bridge on the exterior map, not a
separate combat arena or a battle outcome script. No runtime changes
were needed.

The fallback battle bridge paints its summary and side-by-side Win/Lose
buttons in a retained tree. It resolves the outcome after painting the
outgoing window. A scripted choice, picture, or help modal blocks bridge
input and cancels any held bridge button.

The uncapped same-build benchmark (`scan-free-timing-20261231-200748`)
measured the combined player, NPC, and placed-prop scan-free opt-ins on
an RX 9070 XT at 1258×909. Each title ran off/on/on/off, with five-second
live windows at each of three fixed camera headings per launch. Vulkan
confirmed immediate presentation in all eight launches. Shadow and
reflection work stayed active with identical settings; PAL5's scoped
planar skin replay was enabled on both sides. The bounds witness was off.

| Exterior | Opt-outs FPS / ms per frame | Opt-ins FPS / ms per frame | Exact scans off → on |
|---|---:|---:|---:|
| PAL5Q Shenjiangxin | 196.79 / 5.082 | 232.57 / 4.300 | 11,816 in 5,910 frames → 0 in 7,002 |
| PAL5 Shenjiang4 | 287.84 / 3.474 | 282.56 / 3.539 | 14,919 in 8,661 frames → 0 in 8,499 |

Throughput is total presents divided by total measured time. PAL5Q
gained 18.2% pooled, with all three paired headings gaining 12.2–21.6%.
PAL5 did not speed up: pooled throughput was 1.8% lower, and even the
heading that removed about 5.5 scans per frame was effectively unchanged
(218.09 → 217.72 FPS). Average GPU frame time was effectively unchanged
within each title. This measures the combined opt-ins at these views,
not the sort point in isolation or a speedup across all exterior maps.

A follow-up (`scan-free-timing-20261231-202435`) used the same protocol
at PAL5Q Mingzhou arrival and repeated PAL5 Shenjiang4 with CPU stage
timings. Mingzhou kept the NPC sphere gates on in both arms, toggling
the scan-free policies separately. It went from 51.26 to 51.53 FPS
(19.51 to 19.41 ms/frame), with 12,606 exact scans in 1,542 control
frames versus zero in 1,555 enabled frames. The 0.5% increase is smaller
than the launch-to-launch variation. Exact scans cost 0.097 ms/frame
in the control, versus 5.15 ms/frame for all render bucketing.

The PAL5 repeat went from 284.84 to 282.37 FPS, with 14,704 exact
scans in 8,564 control frames versus zero in 8,496 enabled frames.
Those scans consumed only 0.009 ms of a 3.51 ms frame on average.
At the scan-heaviest heading (about 5.5 scans/frame), eliminating
0.030 ms of scans reduced bucketing from 1.944 to 1.916 ms/frame,
while wall time was about 4.65 ms/frame in the control. The local
CPU saving was real but too small to produce a repeatable overall
gain. The optimization bypasses posed-bounds evaluation, not pose
generation or GPU skinning. Reflections and shadows remained active
throughout both titles' follow-up runs.

The production scan bypass is enabled without benchmark flags for
ordinary interactive field views in PAL5 Shenjiang4 and PAL5Q Mingzhou,
Shushan, Shenjiang3, and Shenjiangxin. It retains exact fallback for
unsupported draws, ambiguous conservative bounds, and shadow consumers
without separate caster bounds. Unqualified maps and cutscene/battle
views keep their old admission path. The rollout does not change
reflection quality or enable original PAL5's separate planar skin replay.
The experimental switches, sampled witness, bounds comparison probes,
and runtime shadow-depth dump were removed. The measurements above are
historical comparisons from before the switches were removed.

The shared camera function (`0x457950`–`0x4579f2`) reads six plane
records at camera `+0x94`, with stride `0x14`. For finite inputs it
rounds the dot product to `f32`, subtracts the plane offset, then
rounds again. With that signed distance, it rejects strictly above
the radius, marks an intersection strictly above the negative radius,
and otherwise leaves the inside result unchanged. Outer tangency
therefore survives. The actor wrapper treats both intersection and
full containment as admitted.

Both titles' shadow NPC list builders call that same predicate on
both branches (PAL5 `0x7e8a09`, `0x7e8a97`; Prequel `0x813ab9`,
`0x813b47`). Neither shadow branch inherits the ordinary color
producer's mode-2 bypass. The zero-argument shadow branch still
checks the mode-3 actor field before admission. The NPC virtual `+0x84`
entries (`0x7a7ac0` / `0x7ab830`) then require a loaded clump and
opacity strictly above `0.1f`. They re-test the same sphere against
the camera in the RenderWare current-camera slot and submit the
model with argument `3` (`0x506750` / `0x506ce0`). This second
test is distinct from the list builder's test, but both use the
atlas camera, not the main camera used to fit the atlas. The
dynamic tile begins that camera's update, calls the caster callback
with argument `2`, and ends the update (PAL5 `0x6a9447`–`0x6a946b`
and `0x6a9551`–`0x6a9575`; Prequel `0x6aa9de`–`0x6aaa02` and
`0x6aaae8`–`0x6aab0c`). Both binaries install begin/end handlers
at `0x457c80`–`0x457c8a`; the begin handler writes the camera into
the current-camera slot (`0x4592e4`–`0x4592ed`). That is the slot
read at NPC list entry (`0x7e899e` / `0x813a4e`) and again by
the virtual draw. The caster callback forwards the scene's branch
argument to separate NPC and player producers (`0x826df8` /
`0x826e0e`, `0x85cd72` / `0x85cd88`).

The cascaded R32 path (`manager +0x154 == 3`) can run the
dynamic callback on a reused tile fit. On refit it sets the
far distance to the tile's configured fit depth
(`manager +0x160`) and uses the running source near distance,
initially the source camera's near clip. After every tile,
even a skipped one, the next near distance is the maximum of
the current near distance and `0.6f * fit_depth`
(`0x6a9745`–`0x6a9798` / `0x6aacdc`–`0x6aad2f`). It copies the
eight updated source frustum corners before calling the fit
helper (`0x6a932c`–`0x6a93af` / `0x6aa8c3`–`0x6aa946`).
That helper takes the midpoint of the source frustum's world
AABB and backs the light camera 2000 units along its viewing
axis, sets its near/far to 10/3000, then projects all eight
corners into light space. The square view-window half-width is
the larger of the two XY spans divided by `1.3f`. The helper
caches the eye at `+0x1a4` (12 bytes per tile) and both window
components at `+0x1d4` (8 bytes per tile). The paired anchors
are `0x6a9fb6`–`0x6aa1bd`, `0x6aa276`–`0x6aa43f` /
`0x6ab546`–`0x6ab74d`, `0x6ab806`–`0x6ab9cf`.

With an existing static tile raster and no forced-refit
countdown (`+0x170 <= 0`), the refit bit is set only when the
distance from the cached reference position (`+0x174`, per
tile) to the current reference position is strictly greater
than `0.05f * fit_depth`. Equality reuses the fit. A missing
static raster or a positive countdown forces the refit bit.
The dynamic bit is selected separately by comparing the tile
index against a global limit. The limit starts at 1 in both
images (`0x9df8b8` / `0xa318b8`), but a scene update virtual
(`0x821360` / `0x855ff0`) writes 2 when it reaches its normal
tail (`0x821ed0` / `0x856dc2`). Its early exits bypass that
write. The two recurring passes observed in the Mingzhou
capture are therefore compatible with the runtime limit;
the image initializer alone does not describe gameplay.
These tests are at `0x6a9196`–`0x6a9294` /
`0x6aa72d`–`0x6aa82b`. A dynamic-only refresh restores the
cached eye and window before beginning the atlas camera
(`0x6a9484`–`0x6a9551` / `0x6aaa1b`–`0x6aaae8`);
it does not fit again to the current view. At the end of the
tile loop the near/far restoration applies to the **source**
camera, not the atlas camera (`0x6a9828`–`0x6a9859` /
`0x6aadbf`–`0x6aadf0`). These rules describe mode 3, not the
separate mode-2 shadow path.

Radiance's projected profile implements the fresh-fit shape
(with a minimum half-width of 1), but rebuilds its projected
volumes from the current view. Its caster overlap also leaves
the light-facing near plane open. Neither a fresh Vulkan
volume nor its caster overlap therefore stands in for the
retail dynamic tile's six-plane test. A retail comparison
needs the per-tile refresh decision and the planes of the
actual cached or newly fitted light camera, independently of
Vulkan's caster overlap.

The ordinary scene wrappers (`0x82c0d0` / `0x8637a0`) supply
the fit's source camera and its movement reference as separate
arguments (`0x82c226`–`0x82c23a` / `0x8638f6`–`0x86390a`).
Field mode uses the selected actor pointer (`+0xfc` / `+0x110`
in the respective player manager), then looks for an actor
with lookup key zero, and returns the actor's `+0x44` XYZ or
zero if neither exists. The fallback scans records and compares
key `+0x6c`; it is not a request for roster index zero
(`0x81e880`, `0x7fc9a0` / `0x851930`, `0x82c2c0`).
Mode 2 uses the battle controller's stored vector
(`0x798c70` / `0x79c6f0`), and mode 3 uses the camera frame's
translation (`0x82c191`–`0x82c1be` / `0x863861`–`0x86388e`).
In particular, an orbit in field mode can change the fit inputs
without changing the reference used to decide whether to refit.

The wrappers also set the force-refit countdown to one through
`0x6a8f60` / `0x6aa4d0`. Cutscene entry and return to field
do this on a mode transition in both titles. PAL5's battle
branch sets it every wrapper invocation, *before* checking the
previous mode (`0x82c13e`–`0x82c176`); Prequel does so only
when the previous mode was not battle (`0x86382f`–`0x86384d`).
These calls are separate from map/light/cache invalidation.

The archived shadow-admission probe modeled that refresh decision and
the independent six-plane test. It takes the source slice's eight corners and the
current light frame as inputs; on reuse it takes only the
cached eye and window, not the current source corners. It also
models the wrapper's reference choice and title-specific forced
refreshes separately from the tile cache. This is a reference
model, not evidence of retail matrix bit parity or matched atlas depth.

The removed field NPC shadow probe was a read-only runtime comparison.
In interactive field play with the follow camera and a loaded party
leader, it uses that actor's live translation as the reference and the
port's camera optics and shadow-light direction to fit the first two
tiles, the recurring pair observed in the Mingzhou capture. The
second slice starts at the running near distance after tile zero,
even when tile zero reuses its fit. Each tile caches its own fit
and tests movement against its own fit depth.
Leaving that eligible state clears the comparison cache. A modeled
fit stands in for a valid static raster; the probe does not replace
the native cache lifecycle or assume that the leader is the retail
fallback actor in other modes. `PAL5 NPC shadow probe` debug rows
compare the modeled sphere test for `tile` with the Vulkan non-indexed
caster's cascade mask (bit zero is tile zero); info rows mark refits. It
samples registered NPC body draws that reach caster bucketing, not
retail opacity, packet lanes, Vulkan pre-bucket rejects, or depth
pixels. Neither the probe nor its reported mask changes any draw list.

A PAL5Q Mingzhou arrival replay (`2030fbde`), using the earlier
tile-zero-only probe, produced one modeled
tile-zero fit and 28,542 candidate observations. The modeled sphere
never rejected an observation that Vulkan admitted to tile zero. The
reverse disagreement occurred in 1,813 observations (15 unique
logged mesh/object/sphere/mask tuples); Vulkan admitted every one
of those observations to tiles one and two. Tuples are log values,
not stable actor IDs, so these are not counts of distinct NPCs.
The separately paused `actor_poses` snapshot attributed 94, 206,
and 407 NPC mesh sections to tiles zero, one, and two respectively.
This confirms the probe runs in gameplay and the capture preserves
tile membership. It is not a retail match, an atlas-depth comparison,
or a basis for enabling the sphere gate.

The two-tile probe was replayed in an isolated PAL5Q Mingzhou arrival
(`707a2cba`) with a paused `YSD2` capture. Neither modeled sphere
rejected a candidate Vulkan admitted to the corresponding tile in
15,925 observations per tile. The opposite disagreement occurred
1,022 times on tile zero and 3,361 times on tile one (11 and 3 unique
logged tuples respectively). These are repeated observations from
preraster caster bucketing, not actor counts. The paused actor
snapshot attributed 93/180/326 NPC mesh sections and 6/6/6 player
mesh sections to the three Vulkan cascades. The three 1024-square
depth layers contained 449,913/723,124/498,306 non-clear samples;
all depths were finite and in `[0, 1]`. Actor attribution and depth
come from the same paused interval, not a proven common submission.

The submitted `YSD2` matrices also show why this is not a direct
pixel comparison with archived retail frame 65,455. The depth
directions agree to within 0.00001 degrees, but the port's first
two half-widths are 368.386 and 920.963 world units, versus retail's
410.414 and 1026.630 (about 10% narrower in the port). Their XY
clip offsets differ as well. Matching the light direction alone
does not match the sampled world footprint, and the archive still
lacks direct actor ownership for these draws.

A separate PAL5Q Mingzhou arrival replay captured rasterized depth in gameplay
with the now-removed shadow-depth dump.
The `mingzhou-depth-4803b09a` capture contains three 1024×1024
layers, with 449,718, 723,052, and 498,484 non-clear texels;
all samples were finite and in `[0, 1]`. Actor poses were captured
in the same pause interval, not synchronized to the exact submitted
frame. These are aggregate port depths from all casters, not an NPC
coverage measurement or a match against the retail R32 atlas.

For a matched comparison, the ordinary retail skin casters
(`skinshadowmap*.vsh` with `shadowmap_r32*.psh`, identical in both
installations) write projected clip Z into R32 color. Mode 3 uses a
parallel light camera (`W = 1`), so the unbiased depth coordinate runs
from zero at 10 light-view units to one at 3000. That is also the
unbiased coordinate of Radiance's projected shadow volume after its
Vulkan clip remap. This does **not** make aggregate depth texels
interchangeable: the Vulkan depth attachment includes raster depth
bias, ordinary retail rigid shaders add an uploaded depth offset,
and the retail textured R32 skin path outputs `1.0` below raw alpha
`0.4` (equality retains the projected depth). The shader writes the
selected value to both R32 color and hardware depth, not just color.
The second recurring pass in the Mingzhou trace restores `LESSEQUAL`
before the caster draws (`139898774`), so below-cutoff fragments
cannot replace a nearer stored depth in that pass.

The retail mode-3 final atlas packs tiles left to right. The composite
quad uses tile-local UVs and subtracts `0.5` from both screen
coordinates for D3D9 pixel-center alignment; the X origin advances
one tile width after each quad (PAL5 `0x6a8a80`–`0x6a8b50`,
Prequel `0x6a9ff0`–`0x6aa0c0`). Match tile-local texel columns and
rows, not the physical atlas row stride or an extra half-texel shift.
Verify axis orientation against captured light transforms rather than
flipping the dump by assumption. In the composite branch, sampler 0
reads the recurring raster (`manager +0x150`) and sampler 1 the
per-tile static raster (`+0x140 + 4 * tile`). Pixel slot `0x33`
resolves to `shadowblend.psh`, which takes the smaller of the two red
depth samples (PAL5 `0x6a9664`–`0x6a96f5`, Prequel
`0x6aabfb`–`0x6aac8c`). The caster clear is white in both builds.
For NPC coverage, capture the dynamic input before compositing and
attribute the NPC caster draws separately. Compare the composited
atlas only when both inputs and their fit histories match.

The archived PAL5Q Mingzhou trace's frame 65,455 has two distinct
pre-composite passes into the same recurring target (`0x6b1eec0`).
Snapshot immediately after draw `139898704` or `139900940`, before
the target changes to the composite atlas at `139898718` or
`139900954`, respectively. The recurring target is cleared between
them; sampling it only at the end of the frame loses the first
pass. The two view/projection pairs are at `139896975`–`139896976`
and `139898738`–`139898739`. They give half-widths of approximately
410.414 and 1026.630 and the same 10..3000 light-depth interval.
The retained call window has 138 and 170 indexed draws in the two
passes; these are all recurring casters, not identified NPC draws.
The D3D9 matrices use row vectors: transpose `view * projection`
and negate its Y row for the YSD2 clip convention. Check raster
pixel-center alignment separately. This frame is not pose- or
camera-matched to the Yaobow Mingzhou arrival capture.

Native D3D9 replay at those two draw calls produced 1024×1024
8-bit grayscale previews with 33,757 and 166,979 nonwhite texels.
These previews confirm that the snapshot points see different
pre-composite contents, but quantization can turn depths near
one into white. Treat them as previews, not inputs to a float
depth diff.

The stock Win32 apitrace 14.0 replayer preserves R32F when using
`--snapshot-prefix=- --snapshot-format=PNM --call-nos` with those
snapshot calls. Capture stdout as **binary** (for example via
`Start-Process -RedirectStandardOutput`); named snapshots instead
go through the PNG encoder. Its `Pf` stream contains a call-number
comment, dimensions and a scale line before each tile. This build
writes little-endian `f32` in image row order despite emitting a
positive scale line. The two float tiles reproduce the previews
within half an 8-bit level and contain 33,757 and 166,979 texels
below clear depth, with minima of about 0.5467634 and 0.1809754.
The files and same-call light matrices are preserved under
`retail-mingzhou-shadow-65455`. These are still whole dynamic passes,
not NPC-only coverage, and are not matched to a port pose.

Shader creation disassembly and bound shader pointers identify 126
first-joint draws in the first recurring pass (118 textured, 8
untextured) and 134 in the second (123 textured, 11 untextured).
An offline replay omitted only those indexed draws and read each
target at the immediately following vertex-shader reset (`139898705`
and `139900941`). In the first pass, 32,869 texels became clear and
138 exposed a farther non-clear depth; in the second, 5,704 became
clear and 21 exposed a farther depth. None became nearer. This
measures what the two skin shader variants contribute to the
recurring R32 surface in this frame, including overlap with other
casters. It does not identify NPCs: players and other skinned
casters can share the shaders, and NPC rigid companions need not
use either variant. Do not use the omission counts as a culling
target.

For an attribution join within that frame, the retained D3D9
calls record stream zero (buffer, offset, stride), index buffer,
indexed draw parameters, and live vertex constants. Matching the
whole `c6` shadow palette upload to `c23` on a visible shader that
actually reads it, along with identical mesh bindings, links 30
shadow draws per pass to the same set of 26 main-view calls.
Only 15 draws per pass have one matching main-view call; passes
such as split alpha can draw the same mesh and pose more than
once. Between the two recurring passes, the same conservative
mesh-and-palette key matches 124 of 126 draws in the first and
128 of 134 in the second, with multiplicity retained. The trace
join is in `retail-mingzhou-shadow-65455`. These are frame-local
render identities, not actor handles. Absence of a match does
not imply culling: the join does not cover changed mesh bindings,
different palette layouts, or all visible shader variants.

The model caster first queries model state slot 0 (`0x50b8b0` →
`0x502390` / `0x50bfa0` → `0x502900`). The slot lookup reads
state and pointers, not geometry. A nonnegative result selects
the bit-2 branch; a negative result selects the bit-1 rigid
fallback, so argument `3` allows either branch. The skin-packet
branch rejects packet flag `0x10000` or calls
`0x6ad3d0` / `0x6ae960` with `0.65f` (PAL5 `0x5067b8`,
Prequel `0x506d5d`). This setup scalar is not the textured R32
pixel shader's `0.4` alpha cutoff. The rigid routes, including
bit 2 when no skin lead is present, choose collection `+0x44`
when nonempty and `+0x28` otherwise. Both titles skip null
atomics, any flags in `0x80000000 | 0x40000000 | 0x40000 |
0x10000 | 0x3f`, and a nonnull atomic particle plugin slot
(`0x4917c0`). The paired filter anchors are `0x50683c` /
`0x506de1` for bit 2 and `0x506929` / `0x506ece` for bit 1.
These are not the rules for the skin packet's rigid companion
lane. Both skin-caster wrappers use the same packet lanes and
order:

| Packet list | Visit rule | Select the textured shader pair when |
|---|---|---|
| `+0x40` secondary | Replaces all ordinary lanes only if selector `+0x94` is nonzero **and** this list is nonempty. Prepare each member immediately before its draw; failed preparation returns from the callback, leaving earlier draws submitted. | `0x02000000` is set. |
| `+0x2c` rigid companions | First ordinary lane. Compose the companion frame matrix at `+0x50` with the packet matrix at `+0x54` and use the rigid buffer draw. | `0x02000000` is set. |
| `+0x18` material effects | Second ordinary lane. Skip when the first word of the atomic skin extension at plugin offset `+0x2c` is zero. | `0x02000000` is set and `0x1000` is clear. |
| `+0x04` primary skin | Last ordinary lane. Apply the same nonzero extension-word gate. | `0x02000000` is set and shadow mode is `3`. |

The paired entry anchors for these lanes are `0x6ad564` /
`0x6aeaf4`, `0x6ad6f3` / `0x6aec83`, `0x6ad875` / `0x6aee05`,
and `0x6ad9c0` / `0x6aef50`. The secondary preparation helper
(`0x6ae160` / `0x6af6f0`) can build an instanced geometry resource
if absent. This is not a posed visibility test, and it is not the
color route's whole-list readiness check. The skinned lanes use
the palette draw (`0x6b0d20` / `0x6b22b0`); the rigid companion
uses `0x6b0f40` / `0x6b24d0` and does not upload a bone palette.
In every lane the raw `0x02000000` bit controls whether the draw
helper binds a section texture, even when the branch selects the
untextured shader pair. Do not equate that binding with alpha
testing or flatten the lanes into one flag check.

Vertex shader table entries 2 and 3 are `skinshadowmap.vsh` and
`skinshadowmap_t.vsh`. Pixel base index is 2 in atlas mode 3
(`shadowmap_r32.psh` / `shadowmap_r32_t.psh`) and 0 otherwise;
the textured selection increments both indices. These names
follow from the retail tables (PAL5 `0x9d78a8`, `0x9db8a8`;
Prequel `0xa298a8`, `0xa2d8a8`). The skin draw uploads bone
matrices starting at vertex register 6 (`0x6ae300` / `0x6af890`)
and submits mesh sections to the device. The shipped caster
vertex shaders use the first joint for positions. None of these
packet lanes tests CPU-skinned vertex bounds to choose a caster.
This does not remove Yaobow's separate cascade-AABB dependency
or its CPU vertex-update fallback when a GPU caster is unsupported.

There are two distinct shadow decisions in Yaobow. The early
pose-work gate in `culling.rs` already uses `SkinBounds::posed`,
which transforms cached per-joint bind boxes and covers both
weighted color positions and first-joint shadow positions without
a per-frame vertex scan. The envelope can also skip pose work in
shadowless views if it misses the main view and every potential mirror.
The mirror precheck includes the water clip height only for draws
whose shaders (including any follow-up pass) use that clip. Unknown
active cascade volumes keep eligible casters; surviving draws still
use their existing per-object bounds. The later cascade lists prefer a
separate caster bound: that same envelope for GPU first-joint
casters, or a box from rewritten vertices for a CPU shadow pose.
Only when there is no separate pose bound source do the lists
fall back to the color AABB. An existing GPU fixture
(`check_weighted_color_bounds_shadow_admission`) shows a cascade
that accepts the envelope but rejects the exact weighted color
box. It proves a possible membership difference, not a depth
or image defect. Retain the cascade bound for each surviving
caster after applying its independent retail admission. Vulkan's
light-space overlap leaves the sun-facing side open; it is not
the retail atlas camera's six-plane sphere gate.

The mirror's sky update ends before the reflected world update
starts. The latter begins on the reflected camera via
`0x827145` → `0x7640f7` / `0x85d0f9` → `0x766027`; the ordinary
begin handler sets the RenderWare current-camera slot. Before world
submission, both titles negate the normal and offset of plane
records 2 through 5 in that camera and leave records 0 and 1 alone
(`0x82714d`–`0x82720e`, `0x85d101`–`0x85d1c2`). The NPC producer
then reads this current camera (`0x7e85b7` / `0x8135a7`) for its
ordinary sphere test. This is separate from the transformed raster
clip plane installed immediately before the full-world producers
(`0x827431` / `0x85d40d`). A reflected admission test therefore
cannot reuse either the main-camera decision or a test of the
unmodified camera planes.

The reflected world uses the original far distance at quality 4
and above, 75% at 3 and 50% at 2; Prequel state 4 restores the
original distance regardless of quality (`0x8270b6`–`0x827141`,
`0x85d05d`–`0x85d0f5`). The terrain branch starts at quality 2
(`0x82720e`, `0x85d1d0`); the actor managers are called only in
the full-world branch at quality 3 or higher (`0x82732e`,
`0x85d2fd`). Prequel state 4 bypasses both gates. Both actor
managers receive **zero** (`0x827451`–`0x827468`, `0x85d42d`–
`0x85d444`); the main passes instead forward scene field `+0x16c`
/ `+0x304`. The mirror dispatches props, tree batches, NPCs,
players, and the sun before flushing; it does not call the main
branch's two effect managers between actor dispatch and flush.

The standard water wrappers call the reflected-world function at
`0x73c1ed` → `0x826e60` / `0x73ddcd` → `0x85cde0`. Checking
direct calls to the regular NPC and player color managers finds
exactly the main and standard mirrored world sites in each binary:
NPC `0x82246e`, `0x82745a` / `0x857381`, `0x85d436`; player
`0x822484`, `0x827468` / `0x857397`, `0x85d444`. This bounds the
ordinary manager route; it does not rule out direct model draws
or indirect callbacks in other camera passes.

The first late main effect manager is not part of the role or
tree producer. At `0x822495`–`0x8224c6` /
`0x8573a8`–`0x8573d9`, one branch walks the full live effect list
and the other walks only definition type 7 (`0x675310` /
`0x676310` and `0x6754c0` / `0x6764c0`, respectively). Both
send color opcode `3` via `0x6677e0` / `0x6686e0`.
Type 3 dispatches color to `0x66a2a0` / `0x66b1e0`; it rejects
instance state `+0x08` equal to `-1` or `2` and a nonzero byte at
`+0x98`. It then visits model records (ordinary draw argument
`0`, plus a separate wrapper for flagged records) before
dispatching its effect children with opcode `3`. The type-4
color route instead reaches `0x66a690` / `0x66b650`.
The ordinary actor sphere does not gate entry into these effect
managers. This does not qualify every effect or attachment.

Player managers do not run the NPC sphere predicate before virtual
`+0x80`. The normal zero-argument route calls one override actor
when the manager slot is populated (`+0xfc` / `+0x110`); otherwise
it dispatches in list order (`0x7fb6b9`–`0x7fb77e`,
`0x82aee7`–`0x82b022`). Before that override check, Prequel
scene state `0xd` takes a separate route: it updates up to four
indexed actors without drawing them in that loop, then dispatches
the selected actor, subject to the allowlist only for a nonzero
argument (`0x82ad2c`–`0x82addd`). With a zero argument and no
override, Prequel mode 2 draws the non-null actors from four
indexed slots instead of traversing the normal roster
(`0x82af1d`–`0x82af8e`). The nonzero-argument allowlist is a
pointer-membership test (`0x827c20` / `0x85dce0`), not a frustum
test. The player virtual callbacks and their effect/model gates
must be considered separately from manager admission:

- The player constructors install vtables `0x979638` /
  `0x9c7b90` (`0x7f33ef` / `0x82118f`). Both inherit the model
  setup slot `+0x54` and the model color submission slot `+0x20`
  from the ordinary role. Their color overrides `+0x80`
  (`0x7f3e70` / `0x821ce0`) first apply a mode-2 veto: PAL5's
  player field `+0x54c` equals `3`, or Prequel's `+0x57c` is
  greater than `3` and scene state is not `0xd`. If the effective
  camera mode getter (`0x577180` / `0x577c00`) returns `1`, both
  also skip the draw when the distance from the controller eye
  to the actor position plus `(0, 30, 0)` is strictly below `20`.
  The eye comes from the controller camera accessor
  (`0x577010` → `0x5791d0` / `0x5779f0` → `0x579e20`), not
  from the RenderWare current-camera slot. This is a separate
  near-camera veto, not a reflected-frustum test or a posed bound.
  At distance `20` it does not veto the draw. Surviving calls
  enter the shared role `+0x80` body for the opacity gate and
  model dispatch.
- The player shadow managers (`0x7fb7a0` / `0x82b040`) dispatch
  `+0x84` without a manager sphere test. Nonzero arguments filter
  the roster by pointer allowlist; zero chooses the override
  actor or the normal roster. Prequel does not repeat the color
  manager's state-`0xd` or four-slot mode-2 dispatch here. The
  player caster overrides (`0x7f4000` / `0x821e80`) apply the
  mode-2 player-field veto before calling the shared role caster
  (`0x7a7ac0` / `0x7ab830`). Unlike color, Prequel's shadow veto
  has no state-`0xd` exception. There is no near-camera veto in
  either caster override. The body route therefore uses a single
  atlas-camera sphere test in the shared role caster, rather than
  the NPC route's pair of tests.
- Both player overrides can submit combat-object weapon models
  independently of the result of the shared body call. Color
  checks the player byte at `+0x4dc` / `+0x50c` and passes actor
  opacity to the helper (`0x81ba00` / `0x84ea70`). Shadow
  additionally promotes the `f32` opacity to `f64` and compares
  it strictly above the double constant `0.2` before calling
  `0x81bab0` / `0x84eb20`. The stored `f32` representation of
  `0.2` is above that double threshold. When weapon visibility
  at combat-object `+0x2c78` is nonzero, the shadow helper submits
  either non-null model (`+0x04`, then `+0x163c`) as argument `3`
  to the ordinary model caster. It does not repeat the body sphere
  test. The color helper submits the same models with argument `0`
  and also dispatches their attached lists. Do not remove weapon
  candidates just because the body's opacity or sphere test failed;
  the weapon model and attached-list gates are separate.

The tree producer called by the mirror (`0x56f330` / `0x56fa80`)
is not a generic actor-effect draw. Its color shaders are
`tree.vsh` or `treelod.vsh` and `tree.psh`; the separate atlas
producer (`0x56ff70` / `0x5706c0`) uses `tree_shadow.vsh` or
`treelod_shadow.vsh` and `tree_shadow.psh`. Both producers read
the current RenderWare camera (`0x56f37f`, `0x56ffbf` /
`0x56facf`, `0x57070f`) and share the tree-group admission helper
(`0x56de70` / `0x56e5c0`). It takes the sphere directly from
group `+0x04`, requires positive counts at `+0x5c` and `+0x16d0`,
and calls the six-plane camera test. Before this helper the
producers check distinct configuration fields: `+0x308` for
color and `+0x30c` for shadow. Color enables the helper's
distance/intersection branch, which updates cached fields
`+0x16e0` and `+0x16d8` without changing the positive admission
result. Shadow passes zero to skip that branch. The batches
reach indexed device draws directly (`0x56fdc8`, `0x570717` /
`0x570518`, `0x570e67` → `0x46ba00`); they do not pass through
the actor skin caster. Keep their membership separate from
skinned actors and from script-managed effects.

Prequel has a separate, scene-byte-gated effect shadow hook
before NPCs and players (`0x85cd47`–`0x85cd61`, scene `+0xa5`).
Scene setup clears the byte (`0x85484c`); dispatch case `0x11`
sets it only when its value argument equals `1` and otherwise
clears it (`0x7b4905`–`0x7b492b`).
PAL5 does not make this call at the corresponding phase-2 spot
(`0x826de7` onward). Prequel `0x676670` walks live effect
instances in list order and sends opcode `0x3e7` to those whose
definition type is 7. That opcode's type-7 branch
(`0x668fef`–`0x66900c`) walks the composite's child list and
redispatches by each child's definition type (`0x680950`).
The type-3 branch calls `0x66b320`, which traverses model
children and submits each to the model caster with argument `3`
(`0x670ea0` → `0x506ce0`). The shadow entry walks the model
records without applying type 3's color state/byte veto or
dispatching its color-only child list. It can reach the same
skin packet caster as the player body without going through a
player or NPC sphere test. It is not evidence that every effect casts,
or that the whole effect list should be attached to a role's
visibility decision.

The persistent NPC roster and the temporary draw list are distinct.
The common factory appends to the persistent roster only after actor
initialization succeeds (PAL5 `0x7e7aac`–`0x7e7b34`, PAL5Q
`0x812a7c`–`0x812b04`). The append helpers write at the current count
and then increment it (`0x7f0e60`–`0x7f0e7d`,
`0x81eb40`–`0x81eb5d`). In PAL5Q the `map.CreateData` callback's
initializer at `0x862a80` walks the authored NPC list by ascending
index and calls that same
factory on both the authored-Y and ground-sampled branches
(`0x862b6a`, `0x862c15`). So does scripted `npc.CreateFloat`
(`0x8ae76b`); successful script-created actors follow whatever is
already registered. The PAL5 ground-sampled script entry also uses
the common factory (`0x871fab`). The retail binding tables identify
two other script-driven producers in both titles: `CreateChest`
and `CreateObject` (PAL5 `0x97d3e8`/`0x97d3f0`, PAL5Q
`0x9ca7d8`/`0x9ca7e0`). `CreateChest` appends after successful
initialization, then looks up the supplied key to select a state;
lookup result `1` does not suppress the append. `CreateObject`
instead checks its supplied key **before** allocation: result `1`
returns without appending, otherwise successful initialization
appends when its callback executes. PAL5 anchors: `0x87232b` →
`0x7e7e36`–`0x7e7e4e`, `0x8725df` → `0x7e7f44`–`0x7e7f63`
and `0x7e8065`. PAL5Q anchors: `0x8aea2b` → `0x812e03`–`0x812e1b`,
`0x8aecdf` → `0x812f14`–`0x812f2e` and `0x813035`.

**Field-monster roster producers.** Both titles rebuild a monster
group by cleaning up its previous actors, attempting the base actor,
then looking it up. A failed base lookup exits before the companion
loop. The base appends on successful initialization; the loop tries
companion ordinals 1 then 2 and appends each success immediately.
A failed companion does not suppress the next attempt (PAL5 rebuild
`0x7e2960`, base append `0x7e7b34`, companion call `0x7e2a97` and
append `0x7e7cd2`; PAL5Q rebuild `0x80c570`, base append `0x812b04`,
companion call `0x80c6b8` and append `0x812ca2`). The three direct
rebuild paths in each title have different ordering inputs:

- **Creation:** `npc.CreateMonster` queues opcode `0x3e7`, not an
  inline rebuild (PAL5 binding `0x877770` → callback `0x877670` →
  factory `0x7e2f00`; PAL5Q `0x8b6610` → `0x8b6510` → `0x80cb80`).
  PAL5Q's `map.CreateData` is also a queued command, not an
  unconditional load phase. Its initializer completes the ordinary
  authored NPC pass first, then walks authored monster rows in order.
  The flag-range check rejects a monster row before calling the
  same factory as `npc.CreateMonster` (`0x862e38`–`0x862f96`).
  Within that callback there is no separate batch that delays
  successful groups until after later rows.
- **Restore:** Both loaders clear and rebuild ordinary NPCs from the
  save before clearing and restoring the field-monster registry
  (PAL5 `0x828b04`–`0x828b37`; PAL5Q `0x85ecc7`–`0x85ecfa`).
  The monster loop walks serialized records in stream order. It
  registers the owner record before testing the saved countdown:
  a positive countdown restores the wait without adding actors
  to the NPC roster; a zero or negative countdown goes directly
  to rebuild (PAL5 `0x7e361a`–`0x7e36f0`; PAL5Q
  `0x80d39a`–`0x80d473`). Do not treat all restored monster owners
  as immediately registered NPC groups.
- **Timed respawn:** The regular scene first drains queued commands
  (PAL5 `0x8218a5`, PAL5Q `0x8566f9`). Later, the monster manager
  visits its owner slots in ascending index, before the particle
  tick (PAL5 scene call `0x821b66`, loop `0x7e3291`–`0x7e32e6`;
  PAL5Q scene call `0x856a43`, loop `0x80cf3c`–`0x80cf91`).
  An eligible expired owner takes the rebuild branch only when its
  configured respawn duration is strictly above `0.001f` (PAL5
  `0x7e1754`–`0x7e176a`; PAL5Q `0x80b2e9`–`0x80b2fd`). This
  branch returns zero to the manager, so a timed respawn by itself
  does not cut off the remaining owner slots.

These call paths establish the local order for creation, restore,
and timed respawn; they do not supply the actual command execution
and countdown history of a captured frame.

Pointer removal in both titles searches for the matching actor,
cleans it up, erases its slot, and clears the temporary draw list
(PAL5 `0x7e8246`–`0x7e82db`, PAL5Q `0x813226`–`0x8132c2`).
The erase shifts the suffix left, or only decrements the count for a
tail removal (`0x7f0820`–`0x7f08e8`, `0x81e2f0`–`0x81e3b8`).
Neither removal nor later admission reorders the surviving actors.

The normal model-effect pass walks the active `+0x118` list in
ascending index order (`0x6763a4`–`0x676424` in PAL5Q). The alternate
branch uses the same list order but dispatches only kind 7 (PAL5
`0x67554e`–`0x6755dd`, PAL5Q `0x67654e`–`0x6765dd`). NPC admission
can toggle attached effect visibility before either branch: the
actor's `+0x38c` attachment list is walked by `0x7ae600` / `0x7b3fa0`,
which looks up effect instances by handle in that manager. The ordinary
Prequel kind-3 render handler skips state `-1`, state `2`, or set
byte `+0x98`, then walks its `+0xc` child list in ascending index
order. A child with zero `+0xb8` takes the ordinary clump path; a
nonzero value takes a separate renderer (`0x66b206`–`0x66b293`,
`0x66e260`–`0x66e2bd`). This is why the active effect list must be
evaluated after the actor passes, rather than replayed from the
authored attachment list alone.

Both constructors copy descriptor `+0xb8` into the runtime model
child on the branch that supports the alternate renderer
(PAL5 `0x66b084`–`0x66b0a0`, PAL5Q `0x66c044`–`0x66c060`); the
other setup branch clears the runtime selector (`0x66b23a`,
`0x66c1fa`). For a nonzero runtime selector the child walks its
clump with a dedicated callback, not the ordinary alpha wrappers.
It checks the first material's raster format and pipeline node,
installs a temporary node render callback, calls the atomic's render
callback synchronously, then restores the node callback (PAL5
`0x636d90` → `0x6371f0`, PAL5Q `0x637b70` → `0x637fd0`).
The installed callback issues device draw calls through `0x46ba00`
or `0x46ba50` (PAL5 `0x637145`, `0x637164`; PAL5Q `0x637f25`,
`0x637f44`). If the checks fail, this path skips the atomic; it
does not retry the ordinary clump path. These draws are immediate
on the traced pipeline and contribute no model replay slots.
An unrecognized atomic callback or pipeline is not qualified by
this classification.

Prequel effect creation appends new instances at the tail of `+0x118`
(`0x67565c`, `0x675960` → `0x67c1a0`); the expiration path erases the
current index and continues at that index (`0x676865`, `0x6768cf`).
The erase helper shifts the surviving suffix left (`0x67c420`).
This preserves activation order among surviving instances, not
descriptor or owner order. Some expiration paths can create another
instance before the loop tests the current count again. In the
traced PAL5Q path an update result of `-1` triggers the erase.
Only kind 7 supplies a successor index (descriptor payload `+0x08`);
if nonnegative, the manager tries to activate it using a copy of the
expiring instance's data, then calls the optional follow-up when
instance payload `+0x58` was nonzero (`0x6767f5`–`0x6768cf`).
The activation routine rejects missing/non-kind-7 descriptors
(`0x67582b`–`0x675873`). The resulting list must be evaluated after
the update; inserting a successor into the expired slot would change
the order.

The ordinary rigid callback in both titles (`0x53a710`, `0x53ae50`)
first checks the common render predicate. Second-word bit `0x8` routes
to a separate queue. Otherwise the atomic goes to sorted replay if the
first word has `0x04000000`, its override pointer is non-null, or its
opacity is strictly below `0.99f`; the remaining ordinary path draws
immediately. The skin wrapper instead sorts a packet if the lead's
opacity is below `0.99f` or its first word has either `0x04000000` or
`0x10000000` (PAL5 `0x53a7f0`, PAL5Q `0x53af30`). The wrapper's
immediate setup is separate from that decision. Both titles use the
same threshold bits. Particle submissions bypass the ordinary rigid
classification: the manager walks `+0x8` in ascending index order,
skips kind 2, requires a live count above zero, and checks emitter
`+0x50` only when the pass argument is zero. It selects append or
sorted submission with `+0x4c`. Then the manager walks `+0x18`, where
non-kind-2 entries always use sorted submission and do not go through
those first-list count and selector checks (PAL5 `0x661827`–`0x66194a`,
PAL5Q `0x66264c`–`0x66276f`). PAL5Q also has an extra manager-level
admission branch at `0x662632` when neither regular mode nor quality
qualifies; the top-level conditions are not identical between builds.
The creation routines copy runtime descriptor `+0x04` to instance
`+0x10`, then put category 0 in the `+0x8` live list and category 1
in the `+0x18` list. A newly allocated or reused emitter goes to the
tail of its live list, independent of its slot in the per-descriptor
reuse pool (PAL5 `0x660ef6`–`0x660fd5`, PAL5Q
`0x661cd6`–`0x661db5`, `0x661efd`, `0x661fc4`). In Prequel the
update retires from both lists by shifting the surviving suffix
left (`0x6622f7`, `0x662447` → `0x663d30`), not swapping the tail
forward. List category and the emitter's sorted/append selector are
therefore separate decisions. Both loaders copy the first word of
each `Particle.tb` record (`+0x00`) to the runtime descriptor's
`+0x04`, then advance past the word before reading the shape/body
(PAL5 `0x660a2d`–`0x660a7d`, PAL5Q `0x66180d`–`0x66185d`).
All 2,797 PAL5 and 5,232 PAL5Q records in the installed loose tables
have category 0 and length `0x268`; the directory offsets agree
with the sequential loader's record boundaries. The secondary list
is a real code path, but these authored records populate the primary
list regardless of shape or direct-append selector. This check does
not cover dynamically supplied descriptors or additional tables.

The map model loader walks its authored attachment range forward.
At each runtime attachment with kind `2` at `+0x1c`, it calls the
particle factory immediately with the low 16 bits of the ID and the
attachment position. Other nonnegative IDs recursively load a model
before the loop advances. This is depth-first registration, not a
late scan of visible nodes or a particle-ID sort (PAL5
`0x53a325`–`0x53a513`, PAL5Q `0x53aa65`–`0x53ac53`). The type-3
effect constructor also calls the particle factory synchronously for
kind-3 child records, at the child visit, after computing the
placement and before setting matrix/position and scale (PAL5
`0x669b53`–`0x669dc9`, PAL5Q `0x66aa93`–`0x66ad09`). These rules
relate source visitation to registration; they do not imply that
every authored particle exists or has a positive live count at draw
time.

**Particle lifetime is separate from draw admission.** In both titles
the factory returns no instance if the table is unavailable, the
requested ID has no descriptor or does not match that descriptor's
ID, or descriptor `+0x08` is null (PAL5 `0x660e1e`–`0x660e79`,
PAL5Q `0x661bfe`–`0x661c59`). Reuse tests only slot zero of the
descriptor's retired pool: the pool must be nonempty, creation's
third argument must be zero, and that slot's emitter pointer must be
nonnull. It removes that slot, resets the instance, and appends it to
the appropriate live list. Otherwise the factory attempts fresh
creation (PAL5 `0x660e96`–`0x660fe3`, PAL5Q `0x661c76`–`0x661dc3`).
The retired-list removal shifts the suffix left (PAL5 `0x662e50`,
PAL5Q `0x663d30`); it does not swap with the tail or scan beyond
slot zero. On reuse, the factory clears the delete marker and
restores the instance's first two words to `1`, removes it from
the pool, dispatches reset with argument `1` for category 0 or
`2` for category 1, then appends to the corresponding live list.
An unsupported category on this branch returns without appending.

Fresh creation is distinct from retired-emitter reuse even when
an address repeats. The staging wrapper prepares records
before the inner call and refills them after it returns (PAL5
`0x660d50`, PAL5Q `0x661b30`). The world attachment loop instead calls
the forwarding entry (`0x53a4c5` → `0x660db0`, `0x53ac05` →
`0x661b90`), which reaches the same inner factory without the two
staging calls. The fresh branch consumes the manager
`+0x130` instance record and clears its emitter pointer. Category
0 also consumes the staged emitter record at `+0x134`, clears its
`+0x34` and `+0x3c` before initialization, and uses the fresh
create/setup pair; category 1 allocates a separate emitter record.
Only successful setup appends (PAL5 `0x660fe3`–`0x66122f`, PAL5Q
`0x661dc3`–`0x662012`). Trace the branch and creation generation,
not pointer identity alone, when selecting fresh versus retained
standard seed/clock state.

The mode/quality check at the common successful exit adjusts the
emitter's emission bit after registration; it does not reject the
instance or change its slot (PAL5 `0x66122f`–`0x661284`, PAL5Q
`0x662012`–`0x66207d`). At the manager boundary, both update and draw
first require nonzero `+0x12c`, then admit mode 2, mode 3, or quality
`+0x128 >= 2` (PAL5 `0x66135f`–`0x6613a0`, `0x6617e6`–`0x661827`;
PAL5Q `0x66215f`–`0x6621b5`, `0x6625f6`–`0x66264c`). PAL5Q has a
fourth alternative at both sites: a keyed lookup of `0x27af` must
return nonzero (`0x7e39a0` returns zero for a missing key). The
earlier interpretation that PAL5 mode 2 admits only draw missed the
first branch at `0x661379`–`0x66137c`. Draw admission still does not
prove simulation advanced: the field owner and field update have
separate guards before the manager is called.

The manager updates the secondary list `+0x18` **before** the
primary list `+0x8`, the opposite of render submission. Both update
loops shift the tail left on removal and revisit the vacated index
(PAL5 `0x66147c`–`0x66179f`, PAL5Q `0x662291`–`0x6625b4`).
The operation previously called `DeleteImmediate` is immediate
from the effect owner's perspective: it sets the instance's
16-bit delete marker at `+0x0c` but does not unlink it (PAL5
`0x662600`, PAL5Q `0x663430`). The next admitted manager update
checks that marker before simulating the instance; the secondary
path returns it to its retired pool, whereas the primary path
destroys it. `StopAndDrain` instead clears instance `+0x04` and
the emitter's emission bit `0x08`; on the primary path it also
clears bit `0x40` when the standard emitter's base lifespan is below
`0.0001f` (PAL5 `0x662540`, PAL5Q `0x663370`).
The primary path, after updating, retires a draining instance
when instance `+0x04` is zero, emission is off, and either the live
count is below one or bit `0x40` is clear. It pools that instance
only if the **emitter wrapper's** `+0x34` is zero and the base
lifespan is strictly above `0.0001f`; otherwise it destroys it
(PAL5 `0x661725`–`0x661757`, PAL5Q `0x66253a`–`0x66256c`).
The secondary path instead requires emission off, live count below
one, and instance `+0x04 == 1` for its unmarked retirement branch.

The primary decision reads the RenderWare standard property at
`[emitter + 0x28] + 0x54`, not a same-offset disk or descriptor
field. The primary constructor passes `descriptor payload + 0x20`
as source to the property copy, which reads another `+0x20` for
that field (PAL5 `0x65a3b2`–`0x65a3c0`, `0x65c9a8`–`0x65c9b1`;
PAL5Q `0x65b192`–`0x65b1a0`, `0x65d788`–`0x65d791`). The table
loader skips the four-byte category before copying the payload,
so this is disk `+0x44`, the base lifespan. Stock Shushan 2182 has
`1.20f` in both titles. Both the world attachment loop (PAL5
`0x53a4a0`–`0x53a4c5`, PAL5Q `0x53abe0`–`0x53ac05`) and the
ordinary model loader (`0x539bf7`–`0x539c1c`, `0x53a33e`–`0x53a363`)
pass zero as factory argument three. A primary instance of 2182 can
therefore be reused after an eligible drain; the marked primary delete path
still destroys it. Neither the asset alone nor a repeated pointer
establishes that a particular creation reused one.

**Pool history boundaries.** The world factories, regular update,
and initialized model-effect factories use the same particle
manager (PAL5 getter `0x500230`, effect binding `0x81d485`–
`0x81d498` → `0x6677c0`; PAL5Q getter `0x5007c0`, effect binding
`0x8504f5`–`0x850508` → `0x6686c0`). They do not have isolated
retired pools for the same descriptor. The full clear destroys
the secondary, then primary instances, then every descriptor's
retired entries, and frees the descriptor table (PAL5 `0x661b50`,
PAL5Q `0x662980`). Both the engine teardown and a particle-table
reload replacing an existing table reach it (PAL5 `0x81d997`,
`0x660926`; PAL5Q `0x8509f5`, `0x661706`). Do not assume a
generic map or save transition calls this full clear.

**Normal save and map transitions.** The normal save branch calls the
field transition with one map ID and the final flag set (`0x828ac6` →
`0x81ff50`, `0x85ec75` → `0x854a90`). The two traced script transition
callers in each title pass that flag clear (`0x87c37f`, `0x87c57f`;
`0x8bc3bf`, `0x8bc5bf`). On save load, ordinary NPC and monster
deserialization is downstream of the transition's return. The transition
calls scene-effect cleanup before world selection (`0x81ff8b`,
`0x854adf`). This clears the scene-owned effect, not the particle
descriptor table. The transition also skips its conditional loading
screen start/end calls when the final flag is set (`0x8200ea`,
`0x820759`; `0x854c3e`, `0x8552ea`); the normal save branch starts
its loading presentation before calling the transition.

The map selector (`0x80c160`, `0x83e850`) returns success immediately
if the requested ID is the active ID at `+0x420`. This bypasses that
selector's world replacement, not the outer transition's cleanup or
the later save restore. Otherwise the transition forwards its final
flag to the selector (`0x8201ab`–`0x8201c6`,
`0x854d2f`–`0x854d4a`). The normal-save flag `1` skips the cached
target search (`0x80c1b0`, `0x83e8a0`), runs the retained-map purge
loop, and selects cold creation (`0x80c323`, `0x83ea13`). With a
nonnegative outgoing map ID it first detaches that map with flag `1`
(`0x80c2fb`, `0x83e9eb`). The cached-target branch is available
with flag `0`: it can detach the outgoing map and apply retained
data (`0x80c221` then `0x80c236`; `0x83e911` then `0x83e926`).
Thus a changed-map normal restore is cold at the map level even
when the target was cached. It need not start with a cold model
cache or an empty particle manager.

On the initial sector path, the regular `rb` open is tried before
the resource-manager lookup (`0x784c01` then `0x784c8c`,
`0x786c01` then `0x786c8c`). The loose-open success flag is set
after invoking the importer and bypasses the packed retry; it is
not the importer's return value. Both installs provide loose
`sn_shushan_0_0.nod`. Neither provides loose `sn_shushan\SE.ini`:
that miss leaves the packed lookup eligible, so it does not prove
the scene-effect handler has no rows.

In the outgoing map's flag-0 path, the model lifecycle helper checks flags
`0x10000` and `0x10` at model `+0x7e4` (`0x80ea21` → `0x50e090`,
`0x841111` → `0x50e780`). With `0x10000` clear and `0x10` set, it
disables emission on existing attachments and clears model bit `0x10`.
For categories 0 and 1 the particle setter clears only emission bit
`0x08` in that mode; it does not clear instance `+0x04`, write the
delete marker, or move a live slot (`0x50dd90` → `0x662640`,
`0x50e480` → `0x663470`). The paired enable branch can resume an
existing instance with emission enabled and instance `+0x04 = 1`,
without taking a new slot, or call the factory for a missing instance.
This is distinct from `StopAndDrain`. The same outgoing map path also
hard-releases its separate two-slot model holder (`0x80eb30` →
`0x762f50` → `0x761ac0`, `0x841220` → `0x764e80` → `0x7639e0`).
The release flag is zero on those model releases; destruction walks
attached children and sets the particle delete marker rather than
clearing the manager (`0x53aaa6` → `0x506c10`, `0x53b1ed` →
`0x5071b0`). A marked primary cannot supply a retired slot to a
replacement factory. An already retired instance can.

With flag `1`, outgoing detach takes a different node path:
`0x80e99d` → `0x758510` / `0x84108d` → `0x75a570` calls each
nonnull node's virtual `+0x2c` before deleting the node. For the
dynamic NOD class that slot resolves to `0x736160` / `0x737bb0`.
It clears the node's model pointer and forwards the node's
`+0x2cc` as the model-release flag (`0x7361ff`, `0x737c4f`).
This makes outgoing dynamic NODs a direct source of reusable
models in PAL5: the default flag `1` takes the release branch
that clears requested enable, deactivates the model and appends
it to the reuse list (`0x53aa75`–`0x53aa9c`). PAL5Q forces this
release flag to zero at `0x53b17a`, bypassing the append and taking
the hard release even when the node requests caching. The
outgoing helpers at `0x80eae5` / `0x8411d5` clear model-manager
lists `+0x10c` and `+0x11c`, not the reuse list at `+0x12c`.

The cold loader imports the initial sector `.nod` before returning
(`0x80cacb` → `0x7846f0` → `0x77b0e0`, `0x83f1bb` →
`0x7866f0` → `0x77d0a0`; the loose-file fallback uses the same import).
The live initial reader can construct models inline; that path is
distinct from streaming. For version 9 and newer, it walks the `0xd4`
rows by file index (`0x77b1a4`–`0x77b1bb`,
`0x77d164`–`0x77d17b`). In PAL5 the row calls `0x758900` →
`0x757000` → `0x757510`; in PAL5Q it calls `0x75a960` →
`0x7590f0` → `0x759600`. The row constructor installs vtable
`0x977018`/`0x9c5220`, whose `+0x54` slot resolves to
`0x735780`/`0x7371b0`. Those implementations call the ordinary
model loader synchronously (`0x7357db` → `0x539080`,
`0x73722b` → `0x5397c0`). In its regular attachment walk, kind `2`
calls the staging particle wrapper with the attachment ID and third
argument zero (`0x539bf1`–`0x539c1c`, `0x53a338`–`0x53a363`);
the other branch can recurse into a child model. This happens before
the initial reader advances to the next row, not on a worker.
Descriptor and model admission still matter: an authored attachment
is a candidate, not proof of a successful registration or a live draw.

**Shushan source-only roster.** Original PAL5 slot 27 contains map
ID 104 (`sn_shushan`). Joining the shipped v20
`sn_shushan_0_0.nod` rows to the owned `role_00.bin`–`role_05.bin`
directories gives 39 of 111 PAL5 rows with 48 direct kind-2 attachment
candidates. In PAL5, row 66 (zero-based), node 64, role 11777 has one
attachment, particle 2182; it comes after the 1400 attachments on
rows 56–61 and before the 2504/2505 pairs on rows 72–75. The PAL5Q
v21 NOD has 68 total rows, 36 with 42 direct kind-2 candidates:
the 2594/2595 pairs are absent, and node 64 is row 17, before the
first 1400 row (25). Do not carry PAL5's map-row order to PAL5Q.
These are cold-import candidate orders computed only from authored
files and the loader; no captured arrivals or particle counts enter
the join. They precede the cold loader's `SE.ini` work and the save
restore when the fixture enters by that branch.

**Model and particle admission.** The node constructor sets its
model cache-lookup argument (`+0x2cc`) to `1` in both titles
(`0x7356e7`, `0x737117`). PAL5 honors the argument: the ordinary
loader can remove the first matching role ID from its model reuse
list (`0x539104` → `0x537f90`, removal at `0x537ff9`) and return
that model without executing the fresh descriptor attachment walk
(`0x539240`). PAL5Q explicitly overwrites the argument with zero
at `0x539804` before testing it, so that ordinary-loader reuse
branch cannot run there. This is separate from cached **maps** and
from the particle factory's own retired-slot reuse in either title.
Repeated DFF filenames are not model-cache hits: lookup is by role
ID and consumes the matching cached entry.

The PAL5 reuse list starts empty on model-manager construction
(`0x538d5a` → `0x53cbf0` → `0x53c950`, count zeroed at
`0x53c975`). On cacheable release the list checks its count against
the capacity derived from integer setting index 2
(`0x537ee0`–`0x537f41`). At or above that threshold it hard-releases
and removes the oldest entry when present, then appends the
incoming model (`0x537f48`–`0x537f71`). Lookup removes its first
ID match by shifting the suffix. This bounds what the save
fixture must supply: if no map or earlier cacheable release
has run, replay with an empty list; if restoring from a running
field, include previous cache contents and releases during
purge/detach before walking Shushan's NOD rows. Slot 27 by itself
does not identify the pre-load state.

For fresh loads, both ordinary loaders reject nonpositive role
IDs and `0x4e28`, and require a role descriptor (`0x5390d0`–
`0x5390e8`, lookup `0x539250`; `0x539817`–`0x53982f`, lookup
`0x539997`). The Shushan candidate rows use 12 distinct role IDs
in PAL5 and 10 in PAL5Q; all pass those authored ID checks, are
regular DFF descriptors, and name existing loose `Model` files with
a top-level RenderWare clump (four distinct paths in PAL5, two in
PAL5Q). All 14 distinct PAL5 and 12 distinct PAL5Q particle IDs
also have a unique directory entry in the respective loose
`Particle.tb`, with 616-byte standard-shape records and positive
sprite IDs. These checks do not prove the actual model load or
emitter creation succeeded. The runtime factory additionally
requires a live table and a populated, ID-matching slot with a
non-null template (`0x660e1e`–`0x660e74`, `0x661bfe`–`0x661c54`).
The table directory ID is not the first word of the on-disk
emitter record. For this fixture, PAL5 model-cache provenance,
packed scene effects and runtime template admission remain separate
inputs before counting registrations.

The streaming owners install separate model-load callbacks (PAL5
`0x783df9` and `0x6f6b3d`; PAL5Q `0x785df9` and `0x6f85fd`).
If dispatched, the streamed NOD reader walks its requests in record order and calls
the terrain model submission helper (`0x786e77` → `0x7861b0`,
`0x788ec7` → `0x7881b0`). That helper appends the request under a
critical section and starts a worker if needed (`0x7862a9`/`0x7862b7`,
`0x7882a9`/`0x7882b7`; `CreateThread` at `0x77cfc2`/`0x77efc2`).
The running worker reads index zero, calls its registered `+0x30`
callback, then shifts the queue suffix to remove the completed request
(`0x77d198`–`0x77d1d4`, `0x77f198`–`0x77f1d4`). That fixes order
within this queue, not its interleaving with the field thread.
The terrain callback reaches the world attachment loop via
`0x787212` → `0x757ab0` → `0x539ea0` or `0x789262` →
`0x759b10` → `0x53a5e0`. The other callback reaches the same loader
once per visited model record (`0x6f884a` → `0x6f5560` → `0x539ea0`,
`0x6fa30a` → `0x6f7020` → `0x53a5e0`). Both callers pass zero for the
loader's cache-lookup flag.

The presence of those terrain callbacks does not make them producers
on the traced cold-load path. In both audited unpacked images, the
terrain scheduler entries `0x785a50`/`0x787a50` and
`0x785040`/`0x787040` start with a zeroing `xor eax, eax` followed by
`je` to their epilogues (`0x785a6e`/`0x787a6e` and
`0x78506e`/`0x78706e`). The first hides the sector queue's append/start
(`0x785dc5` → `0x786420`, `0x787dc5` → `0x788420`); both hide calls
to the terrain processing helper `0x785df0`/`0x787df0`. The initial
NOD import calls `0x77b0e0`/`0x77d0a0`, not the streamed sector
callback `0x786f30`/`0x788f80`. The field tick's live terrain virtual
entry resolves to `0x789b90`/`0x78bbe0`, not either skipped scheduler.
Do not assume a worker race at save load unless another reachable
scheduling route is identified.

The successful cold path has a separate synchronous particle source
after terrain creation: the map `SE.ini` handler iterates its stored
rows. The loose and packed reads converge before the row walk
(`0x80cee9` → `0x6db020`, `0x83f5d9` → `0x6dcae0`). The walk skips
rows whose lookup returns `1`; other rows call the effect creation
helper with mode `3` (`0x6db166` → `0x674550`, `0x6dcc26` →
`0x675550`). The effect path can reach its particle attachment factory
inline (`0x67471c` → `0x6677e0` → `0x668760` → `0x660d50`,
`0x67571c` → `0x6686e0` → `0x6696a0` → `0x661b30`). For a
normal save taking this successful cold branch, those registrations
precede ordinary NPC and monster restore. The row handler runs even if the packed lookup misses
(`0x80ceb7` → `0x80cee2`, `0x83f5a7` → `0x83f5d2`); that miss
skips the parser. Outgoing detach calls the scene-effect reset
(`0x80eb54` → `0x6db270`, `0x841244` → `0x6dcd30`), which
releases prior effect handles and zeroes the parsed row count
at `+4` (`0x6db375`, `0x6dce35`). The handler uses that count
as its loop bound. After such a reset, a miss on both file routes
therefore creates no `SE.ini` effects. A successful lookup is
still a conditional producer, not a rule that each row creates a
particle.

The cached-map activation path also runs the `SE.ini` row handler
(`0x80f074`, `0x841764`) and only later reads `envinfo.env`
(`0x80f149`, `0x841839`). Affected environment slots can construct
models through the ordinary loader (`0x76159a`/`0x7615de`/`0x761605`
→ `0x539080`; `0x7634ba`/`0x7634fe`/`0x763525` → `0x5397c0`).
That loader has its own synchronous particle registration call
(`0x539501` → `0x660d50`, `0x539c48` → `0x661b30`). Replacement
can also enter the old-model release helper before loading the new
model (`0x76157b`, `0x76349b`). A cached map is therefore not
equivalent to a same-map no-op, nor does each environment row
necessarily construct a new model.

Do not confuse cached-map activation with **preloading** additional
maps. After selecting the first map, the transition starts this loop
at index 1 and compares against the map count (`0x820224`–`0x820254`,
`0x854d87`–`0x854db7`). The preload helpers call the synchronous
`.nod` readers `0x80d240`/`0x83f930`. Their `0xd4` rows create model
records in order; a nonnull model at `+0x2c8` gets flags `(0, 0)`
before the enable/disable helper (`0x80d75a`–`0x80d7b3`,
`0x83fe4a`–`0x83fea3`). A zero first argument clears requested
enable bit `0x10000` (`0x50d6c4`, `0x50ddb4`); this later call is
not itself the attachment-enable route. The normal save passes
map count 1, so it does not execute this preload loop.

Save restoration is itself a synchronous emitter producer, not
only a source of roster order. Before restoring NPCs, the normal
save reader restores the player roster (`0x828aee` → `0x802310`,
`0x85ecb1` → `0x832cf0`). Both titles walk a party list and then
an additional player-actor list; each actor reads a count and
`0x3c`-byte effect rows. Both lists can request mode-1 effects
inline (`0x80254c`, `0x80272a`; `0x832f2d`, `0x8331b2`).
These calls precede ordinary NPC restore, not the next simulation
tick. The ordinary NPC restore walks
serialized rows and calls actor restore before advancing
(`0x7eaded`/`0x7eae0a`, `0x816453`/`0x816470`); the actor restore
can create effects with mode `1` (`0x7e74ea`, `0x812245`). A
nonpositive monster countdown can also create effects through the
base/companion initialization path (`0x7e5405` → `0x7a90a0` →
`0x674550`, `0x80f7cb` → `0x7ad110` → `0x675550`). PAL5Q has a
further guarded mode-1 effect-row loop after its immediate monster
rebuild (`0x80d473`, `0x80d693`–`0x80d7d1`); the corresponding PAL5
restore tail has no such call. These effects use the same factory
when their descriptors have particle attachments. Model/actor
admission and effect-row inputs, not merely NPC append order, are
required to predict those particle registrations.

**Original PAL5 slot 27, serialized actors.** The save dispatch
consumes `0x68` bytes before calling the normal reader (`0x8b77c6`,
`0x8b77e0`, `0x8b7831`, `0x8b7856`, then `0x8b788c`). The saved
map is 104 at `+0x20`; the normal reader consumes version 19 at
`+0x68` and skips the version-20 preflight fields. Walking its
player reader from `+0x6c` yields party IDs `2, 1, 8, 4` in file
order, each with zero serialized effects, and zero additional
player actors. The ordinary NPC count is 32 at `+0x1775`.
For version 19, each NPC has a `0x28`-byte header, `0x860`
bytes before its effect count, then `0x3c` bytes per effect and a
four-byte suffix. Do not consume the extra suffix byte: the
reader only does so at version 22 or later (`0x7e7546`–`0x7e755e`).
The first NPC handles are `204, 201, 202, 203, 101, 150`, not
numeric order. Monster count at `+0x129b5` is zero.

Exactly one saved actor effect row is present: the sixth NPC,
template 3049 / handle 150, has effect 2259 at `+0x4ad5`. Its
binding kind is 1, so it skips the kind-3 coordinate remap and
requests mode 1 during restore (`0x7e748d`–`0x7e74ea`).
Joining that ID to the installed `SETable.tb` in both titles gives
six model children and four particle children, interleaved in the
table. The zero-based particle indices are `2, 4, 8, 9`, with IDs
`2174, 2175, 2218, 2219` in that order. All four have zero start
delay, duration and repeat interval. Thus the original slot
supplies those four ordered particle candidates through a saved
NPC effect, without needing to assume that the map script
replays its `CreateSE` call. No captured draws or arrivals enter
this join. This accounts only for serialized effect rows, not
actor model attachments, successful runtime admission or the
first frame's live draws.

The original PAL5 NPC constructor takes its base model from the
resolved template (`+0x244` → virtual `+0x54` at `0x7e50ef`),
and party actor initialization uses the same slot (`0x7f3a5f`).
Both vtables resolve it to `0x7a7360`, which calls the ordinary
model-load entry `0x735780` at `0x7a7394`. Joining the saved party
and NPC IDs to the loose `cdata.xml` and `npcdata.xml`, then
to the role tables, gives four party base roles (`2, 1, 4, 8`)
and nine distinct NPC base roles across the 32 rows. None of
these base-role records has a regular attachment row. The same
is true of the five distinct model roles used by SE 2259's six
model children. No extra role-table particle candidates come
from those base models or these SE model children. This does
not cover separate equipment or script-driven model changes.

Normal save restore starts a fresh **logical party roster** in
both titles, even when map selection keeps the current map. Before
reading any party rows, PAL5 resets the counts of the lists at
`+0xdc` and `+0xec` (`0x80235c`, `0x80236a` → `0x80ac30`); PAL5Q
does the same at `+0xf0` and `+0x100` (`0x832d3d`, `0x832d4b` →
`0x83cab0`). The reset writes only the count at list `+0xc`, which
is also what the insertion helpers read as their loop bound
(`0x79c100`/`0x79fce0`). Therefore the duplicate checks in
`0x7fbfd0`/`0x82b8a0` do not reuse an old party actor: a matching
ID in either *current* list makes insertion return false, and
the restore caller separately looks up the actor by saved ID.
Slot 27 has four distinct party IDs and no additional actors.
This roster reset does not itself destroy old models or clear
the model or particle cache.

PAL5Q party initialization likewise reads the resolved template's
model field at `+0x244` and calls actor vtable `+0x54`
(`0x82189d`–`0x8218af`). Vtable `0x9c7b90` resolves that slot
to `0x7ab000` → `0x7371b0` → `0x5397c0`, the ordinary model
loader. Both titles forward the instance's cache-permission field
at `+0x2cc` through that common loader wrapper
(`0x7357c9`–`0x7357db`, `0x737219`–`0x73722b`); the previously
traced PAL5Q loader override still disables model-cache lookup.
Thus new actor allocation is not evidence of fresh model
allocation in PAL5. The render-instance key is independent of
these roster and resource decisions.

The other PAL5 NPC-init virtual call at `0x7e5170` is distinct
from base-model selection. It forwards nonzero template `+0x36c`
to vtable `+0x5c` (`0x735b20`, debug label `SetAnimID  %d`);
the initialization branch passes zero for force. It uses the
existing model at `+0x2c8`, updates its animation speed, and
requests animation selection through `0x53a5e0` → `0x50a310`
when the animation ID differs. It does not go through ordinary
model construction to create role-table attachments. Animation
evaluation or later events are separate from this model-load
admission path.

#### Equipped weapons are a separate save-restore producer

The four-byte word after each party actor's `0xc8` payload is
read into a local, but it does not supply the model ID or even
the movement-mode argument at this call site. Both readers look
the actor up by its saved ID, then pass literal `1` to the move
mode setter (`0x80243b`–`0x802462`, `0x832e1c`–`0x832e43`).
That already equals the newly constructed map player's mode
(`0x7f3889`/`0x8216d9`); the setters return without notifying
the movement controller when the mode is unchanged. The actual
equipped weapon selection is in a separate counted table.

PAL5 reads each `0x1c` equipment/inventory record after the
actor lists and eight earlier counted tails (`0x802d0b`). If
the signed owner at record `+8` is positive, it looks up that
actor and applies the record (`0x802d2b`–`0x802d5c`).
Record kind `1` stores the selection and resolves the item ID
at `+4` to two authored weapon-model IDs (`0x7ff655`–
`0x7ff6a1`). It passes them to the **separate combat object**
of the field actor (`0x799460` reads actor `+0x434`).
PAL5Q has a corresponding branch for saves through version 21
that converts `0x1c` rows to `0x20` records and skips kind `5`
on this owner route (`0x833770`–`0x833929`). Newer saves read
`0x20` rows directly and also exclude kind `6` from that
ordinary owner route (`0x8339bb`–`0x833a50`); kind `6` has a
separate branch. Kind `1` still resolves the item record and
targets the combat object (`0x82f755`–`0x82f7a1`, `0x79cf20`
reads actor `+0x454`).

Even a combat-only model can produce a particle during a field
save load. In both titles the rebuild releases old weapon models
first, then calls the ordinary model loader for each positive
model ID, first column before second (`0x81b502`, `0x81b5c5`;
`0x84e572`, `0x84e635`). Both pass zero for model-cache lookup
and one for the following loader argument. Regular role-table
attachments can therefore reach the shared particle factory
before the caller finishes weapon setup. That does not imply
that the combat mesh or its particles draw in the field.

In original PAL5 Shushan slot 27, the table begins at `+0x14c4`
and contains 23 records. Of five kind-1 rows, one has signed
owner `-1` and does not take this route. Joining the four
equipped rows in file order to the installed `weapon.xml` and
role records gives:

| Row | Item / owner | Ordered model roles | Direct particle candidates |
|---|---|---|---|
| 0 | 2013 / 1 | 6013, 6023 | 2132, 2133 |
| 1 | 2046 / 4 | 6046 | none |
| 3 | 2080 / 2 | 6080 | 2141, 2142, 2143, 2144 |
| 4 | 2099 / 8 | 6099 | none |

These six candidates precede NPC effect restore. The fixture
IDs are evidence of the save/table join, not admission rules.
The same item IDs map to different model IDs in the Prequel
table. Factory admission, post-load enable state, and first
draw eligibility remain separate checks.

The group owner binds two callbacks, at worker offset zero and `+0x38`
(`0x6f6b3d`–`0x6f6b55`, `0x6f85fd`–`0x6f8615`). The second callback
walks the group's records for teardown, not model construction
(`0x6f8870` → `0x6f57c0` → `0x53aa20`, `0x6fa330` → `0x6f7280` →
`0x53b160`). The group sweep, gated by owner `+0x134 == 0`, walks
the list at `+0x88` in index order before a second pass over that list
(`0x6f7a00`, `0x6f94c0`). Its first pass calls `0x6f4050`/`0x6f5b10`.
In the audited unpacked images, that function returns early for group
state `+0x84 > 1` (unsigned); otherwise `xor ecx, ecx` makes the `je`
at `0x6f4088`/`0x6f5b48` always taken. The intervening append/start
calls (`0x6f40dd`/`0x6f40e9`, `0x6f5b9d`/`0x6f5ba9`) are therefore
not evidence that this sweep runs the group model-build callback.
The later `+0x324` path calls `0x6f8160`/`0x6f9c20` and clears the
field; it is not a fallthrough into the skipped enqueue. Do not admit
the group worker as a producer without a reachable submission path.
The taken branch can still be a synchronous producer: when group
`+0x74` is nonzero it calls `0x6f5da0`/`0x6f7860`. Its model-list
walk invokes `0x50e090`/`0x50e780` at `0x6f6066`/`0x6f7b26`.
For a model with `+0x7e4` bit `0x10000` set and bit `0x10` clear,
that helper enables attachments; a missing instance can then register
through the staging wrapper. This accounts for registration without
dispatching the worker model-build callback. No direct relative
call/jump or embedded absolute entry address for the sweep was found
in the audited images. That does not rule out computed dispatch, but
the synchronous branch is not evidence that the sweep runs on normal
save load.

The common stop/cancel helper (`0x77cea0`, `0x77eea0`) stops the
worker, then optionally visits pending entries with a cancellation
callback and clears the queue. It does not dispatch those entries
through the normal worker callback. Stop sets running or idle state
1/2 to 3 and waits for exit state 4; an already dispatched callback
can finish before that exit. Each wait iteration before `Sleep` calls
`0x787370`/`0x7893c0`, which refills particle and model-loader staging
(`0x662980` and `0x538fa0`, `0x6637b0` and `0x5396e0`). This can
unblock a callback waiting for a staged record, and is not an admitted
particle simulation tick. For example, the world attachment loader
waits for its staging slot `+0x170` under its `+0x154` critical section,
takes the record, clears the slot and releases the lock before the
attachment registration (`0x53a369`–`0x53a3c8`, `0x53aaa9`–`0x53ab08`).

Full terrain cleanup stops and cancels the sector worker at `+0xa0`
before the model worker at `+0xd8` (`0x7858a8`/`0x7858bb`,
`0x7878a8`/`0x7878bb`). The sector cancellation frees the request;
the model cancellation also releases any object at request `+0xc`.
The group cleanup stops its two workers in offset order with no
per-entry cancellation callback (`0x6f77b0`/`0x6f77bd`,
`0x6f9270`/`0x6f927d`). Do not apply these full teardown rules just
because the map selector calls detach: the conditional terrain call
inside detach (`0x80e93b` → `0x789a70`, `0x84102b` →
`0x78bac0`) is distinct from the terrain vtable's `+0xc` full cleanup
(`0x789930` → `0x7856c0`, `0x78b980` → `0x7876c0`). Which
transition branches reach cancellation through other helpers remains
to be established.

The field tick calls staging refill, terrain virtual update (vtable
`+4`), and monster update before particle simulation
(`0x821b06`, `0x821b34`, `0x821b66`, `0x821bab`; `0x8569e3`,
`0x856a11`, `0x856a43`, `0x856a88`). The PAL5Q branch that calls
`0x861ec0` at `0x85615f` then jumps directly to the field-tick epilogue
at `0x856dcc`; that invocation does not reach the regular particle call.
Neither the staging refill nor that early exit establishes the full
incoming registration interval relative to the first admitted
particle update. A QPC reset on successful
transition (`0x820781`, `0x855312`) stamps the scene-manager timer; it
does not reset emitter seed/clock or establish the first manager delta.
Keep separate records for sector import, model-load callback execution,
particle factory registration, and first simulation. None can be
reconstructed from deferred arrivals alone.

Periodic pruning is a separate path. A pool insertion stamps
instance `+0x18` with `timeGetTime`, not the frame's QPC clock
(e.g. PAL5 `0x6614e9`–`0x661511`, PAL5Q `0x6622fe`–`0x662326`).
On an admitted manager tick, the shared accumulator adds the
capped simulation delta. At `>= 30.0f` it resets to zero and
prunes **before** the live updates. The cutoff is the 32-bit
`timeGetTime` sample minus `trunc(f32(setting_2) / 100.0f *
300000.0f)`, with each float operation rounded separately
(PAL5 `0x6613da`–`0x661477`; PAL5Q `0x6621ef`–`0x66228c`).
The prune loop removes entries whose stored timestamp is strictly
less than the cutoff by unsigned comparison; it keeps equality,
shifts the suffix left, and revisits the index. It does not prune
live submission lists (`0x661dc0`, `0x662bf0`). A trace that starts
from a known-empty manager and runs before its first sweep can
avoid recording these clock inputs only if it also rules out a
nonzero starting accumulator and an intervening table reload.

Neither the delete marker nor the drain state is a direct draw
filter. An instance still in the live list can submit if it passes
the draw-time gates above. In particular, do not treat the
emission toggle used by mounted effects as the render pass's
separate `emitter+0x50` test. In both regular scene updates the
SE tick precedes the gated particle tick (PAL5 `0x82193c` before
`0x821bab`, PAL5Q `0x856790` before `0x856a88`), so a particle
stopped or created by that SE tick can be processed before
submission. This does not establish the same timing for every
script dispatch or alternate scene update.

**Standard emitter counts at submission.** In both titles the
admitted particle tick caps positive frame deltas at `0.1` seconds
(PAL5 `0x6613a0`–`0x6613cd`, PAL5Q `0x6621b5`–`0x6621e2`).
Before calling RenderWare, the primary wrapper checks the separate
game-side emission window: a duration above `0.001f` enables the
test. If elapsed is strictly greater than duration **at tick entry**,
it clears the emission bit; otherwise it adds the capped delta and
does not check the window again that tick (PAL5 `0x65ca60`,
PAL5Q `0x65d840`). This can admit a last burst on the tick that
crosses the duration. The wrapper still advances the atomic after
the emission bit is cleared (`0x65aa82`, `0x65b862` → `0x491840`).

For the shared standard callbacks, the atomic emitter runner
(`0x493210`) runs begin-update, then updates existing batches and
rebuilds the emitter count from the surviving batch counts, then
dispatches emission if bit `0x08` is set, and finally runs end-update.
Begin-update increments the standard emitter's clock
(`0x498500`–`0x498514`). A particle survives this batch update if
its age **at entry** is strictly less than its lifetime, then its
age is incremented (`0x495b1b`–`0x495b4a`). Crossing the lifetime
during the step does not remove it until the next eligible step.
Batch totals are committed before emission (`0x493485`–`0x4934d0`).
Births start at age zero and draw their lifetime from the authored
base plus signed bias (`0x496bbd`–`0x496c27`); they are not aged
in the step that created them.

The standard emit callback (`0x4966f0`) runs at most once per
update. It is due at `clock >= deadline`, computes the requested
burst count as the base plus the signed count-bias sample truncated
toward zero, and limits the request to available tank space if a
tank is attached (`0x496821`–`0x4968f4`). A successful append
increments both the batch and emitter counts (`0x498029`–`0x498065`).
The standard end-update callback uses the same due test and writes
the next deadline from the advanced clock plus interval and a
signed interval-bias sample (`0x498600`–`0x498696`). Its dispatch is
separate from the emission-bit branch, so the deadline can advance
even when emission was skipped or no particles were born
(`0x493581`–`0x4935ed`, `0x493657`–`0x4936b8`). It does not replay
missed bursts or clamp a sampled negative interval. These standard
count and clock slices agree between the two executable builds.

Two consequences for a source-driven predictor: a last particle
crossing its lifespan still makes the emitter eligible for this
frame's queue, and a stopped but still-ticking emitter does not
freeze its burst deadline. The port's Shushan timing probe uses
the once-per-update schedule but still ages then retains particles
and only reschedules when emitting. It is therefore not a general
native live-count oracle. The standard formulas also do not replace
the seed draws made by shape or optional callbacks. To predict an
actual exterior frame independently, the remaining inputs include
the emitter's creation/reset state, callback configuration, random
draw history, and the admitted tick sequence. No live count or
captured queue entry was used to derive these rules.

For the standard property, a fresh emitter and a recycled one do not
start from the same state. The allocator at `0x492bb0` clears the
emitter and plugin storage before invoking create callbacks. The
standard create callback (`0x498090` in both builds) sets seed `+0x00`
to `1` and enables low flags `0x7f`; the standard clock `+0x08` and
deadline `+0x40` remain zero. The game property copy (PAL5 `0x65c950`,
PAL5Q `0x65d730`) leaves those three fields alone. It copies batch
capacity, count/bias, interval/bias and lifetime/bias from disk
`+0x30/+0x34/+0x38/+0x3c/+0x40/+0x44/+0x48` to standard property
`+0x04/+0x44/+0x48/+0x34/+0x38/+0x54/+0x58`, respectively. The
traced pool reset methods instead zero the **game wrapper's** elapsed
`+0x08`, set standard deadline to the retained **standard** clock,
and leave the standard seed unchanged (PAL5 `0x65aeb9`–`0x65af3e`;
PAL5Q `0x65bc99`–`0x65bd1e`). Attaching the single-frame tank changes
tank-side state, not the seed (PAL5Q `0x65b23a`–`0x65b314`).

The standard RNG has the same wrapping recurrence as the port's
`random_word`: multiply by `0x0bb38435`, then add `0x3619636b`. The
signed sample converts the unsigned word using scale `2^-32`, doubles
it, subtracts one, then stores an f32. Matching that primitive does
not match the seed history. Standard emit takes the count sample from
a local seed; a nonpositive request after limiting or failure to get
a batch returns without publishing that sample (`0x496993`–`0x4969ab`).
The successful path publishes its final seed after committing the
births (`0x498029`–`0x49806e`). The due end-update callback samples
from the stored seed, even if the emit callback did not publish
anything (`0x498639`–`0x49868f`).

Standard births sample lifetime first (`0x496bbd`), then take draws
according to installed properties, not whether an authored bias
happens to be zero. The standard size block consumes two draws for
start size and two more if the particle size-interpolation property
exists (`0x497058`–`0x49722f`). The analogous color blocks consume
four each (`0x49724d`–`0x497589`), and the atlas-coordinate blocks
consume four each (`0x4976dd`–`0x4979e6`). Separately, the optional
2D rotate emit callback (`0x49f9f0`) consumes two draws for each new
particle in a valid batch span and writes back to the same standard
seed. Thus even rendering properties can change subsequent lifetime
and deadline samples. The counted standard and rotate instruction
slices agree in both builds. These slices are not yet a complete
per-class schedule: the position/shape path and other optional
callbacks must be resolved from the actual property tables and
callback bindings before predicting a full history.

Both loose tables give Shushan particle 2182 category 0, shape 0 and
sprite class 0, batch capacity 100, burst count/bias 3/1, interval/bias
0.05/0.10, and lifetime/bias 1.20/0.20 seconds. Its four rotation fields
and random-atlas flag are zero, so it is not a dynamic-rotation
case. This is a useful first profile for an independent count
prediction, but its authored values alone do not establish which
additional callbacks ran or the seed and clock history at a sampled
frame.

Following the ordinary box constructor narrows that callback
configuration. PAL5 `0x6591f0` and PAL5Q `0x659fd0` select the
standard shape branch. The class-0 profile's three color keys
install both standard color and advanced multikey color, not one
or the other (PAL5Q `0x65a1ad`–`0x65a1e2`, `0x65dbbb`,
`0x65aace`–`0x65ab05`). Its unequal start/end sizes install standard
size and size interpolation; its equal rotation fields omit the
dynamic rotation callbacks. For an ordinary nonmatrix billboard,
the standard birth path samples lifetime, three direction
components, speed, and three box position components, in that order
(`0x496bbd`–`0x496f65`). Standard size follows, then standard color
and UV if those properties are installed. For 2182, the installed
standard properties account for 28 draws per birth: eight for
lifetime/direction/speed/position, four for size, eight for color,
and eight for UV. The burst count sample precedes all births.

The atlas gate is **not** a count of distinct authored frames.
Both loose `uvlist.tb` tables give runtime sprite 10004 one authored
frame with a stored duration word of 10. The class-0 constructor
computes the repeat count by truncating `(lifetime + lifetime bias)
* 1000 / sum(runtime frame durations)` and multiplies by authored
frame count (PAL5Q `0x65a093`–`0x65a12a`). A result greater than
one selects advanced multikey UV in addition to the standard UV
properties; the constructor then writes repeated keys
(`0x65a217`–`0x65a245`, `0x65ad50`–`0x65afee`). The native UV
loader copies the authored frames verbatim, `0x18` bytes per frame
from record `+0x10`, then registers the runtime entry by the directory
ID (PAL5 `0x653229`–`0x653368`, `0x653562`; PAL5Q
`0x654009`–`0x654148`, `0x654342`). Walking both files the native
way, sequential records starting at file `+0x10` with the ID
from directory row `+0x08`, uniquely resolves ID 10004 to a single
frame with duration 10 ms in each. The emitter constructor sums
runtime frame `+0x10` directly, so 2182 gets 140 keys in both titles
despite having only one UV rectangle.

The ordinary box emit callbacks run standard (`0x4966f0`), advanced
color (`0x49d1b0`), then advanced UV (`0x49c3a0`) if installed, before
standard end-update. The ordering comes from the callback table
assembly at `0x49ac4f`–`0x49b088`, not from the observed draw order.
For a valid newborn span, each advanced callback advances the
shared seed once before looping its births. The advanced color
property holds only the `authored count - 2` interior keys
(PAL5Q `0x65e72c`–`0x65e780`); the start and end go into the
standard color property. Advanced color consumes five draws per
interior key, including the first (`0x49d37e`,
`0x49d4f6`–`0x49da7d`). Three authored keys therefore add five
draws per birth, not fifteen.
Advanced UV uses five draws for its first key and five for each
subsequent key (`0x49c45f`, `0x49c54b`–`0x49c9b8`), even when
repeating the same UV rectangle. Callback assembly and these RNG
instruction slices agree across both binaries. These are counts
for the traced valid-span paths, not a reconstruction of pool
history, failed allocations, or an entire exterior tick stream.

**Source-only checkpoint.** Start 2182 fresh, with emission on,
an empty tank and successful batch allocation. On a synthetic
first admitted tick of 0.03125 seconds, the count sample requests
three births. Standard emission advances the seed 85 times
(count plus 28 per birth), advanced color 16 times (one plus five
per birth), advanced UV 2,101 times (one plus 700 per birth), and
end-update once. The seed after these four stages is respectively
`0x74bd1744`, `0xa5f9f314`, `0x74bfc523`, and `0x9bec3faa`. The
three birth lifetimes have f32 bits `0x3f905d92`, `0x3f846d40`,
and `0x3f9c59d3`; the next deadline is `0x3dd31399` (about
0.103065 seconds). A second 0.03125-second tick leaves the three
births and the seed unchanged; a second 0.09375-second tick is due
and ends with six live particles and seed `0x8161555f`. These
predictions use authored inputs and static callback rules only,
not captured queue entries or a wall-clock estimate of the save's
history. Both regular scene dispatchers forward their incoming
f32 delta directly to the particle manager (PAL5 `0x821b99`–`0x821bab`,
PAL5Q `0x856a76`–`0x856a88`).

**Where admitted deltas come from.** The field owner stores its
scene at `+0x330` and samples its timer at `+0x338` before calling
scene vtable `+0x08` (PAL5 `0x81dc59`–`0x81dca8`; PAL5Q
`0x850ca9`–`0x850d2d`). Initialization reads `QueryPerformanceFrequency`
and `QueryPerformanceCounter`, stores the initial counter as the
previous sample, and computes scale by dividing `1.0f` by the
frequency converted to f32 (PAL5 `0x5a4e50`; PAL5Q `0x5a5bc0`).
Each sample calls `QueryPerformanceCounter`, converts **current
and previous separately** through f64 to f32, subtracts them in
f32, multiplies by scale in f32, and stores the current full
counter as previous (PAL5 `0x5a4f80`–`0x5a5007`; PAL5Q
`0x5a5cf0`–`0x5a5d77`). Subtracting the integers before conversion
does not match. For example, at a synthetic 10 MHz with four
samples spaced 100,000 counts apart starting at `2^42`, the
three returned deltas have bits `0x00000000`, `0x00000000`,
and `0x3d56bf95`, not three 0.01-second steps.

A nonzero owner word `+0x328` returns before sampling. Otherwise
the previous counter advances even if no scene exists, the owner
gate rejects the scene call, or the scene returns before the
manager. PAL5's owner requires byte `+0x337`; PAL5Q also admits
the disabled-byte case when mode is 2 and the subtype is `0x0d`
or a separate predicate succeeds (both alternatives still require
mode 2; PAL5Q `0x850cba`–`0x850d2d`). Once admitted to the regular
manager, a quantized zero is still a tick: there is no positive
minimum before forwarding it to the live emitters. For a fresh
standard emitter with emission on and clock/deadline both zero,
the inclusive due test therefore permits a first burst at zero
delta. This is different from a rejected update, which invokes no
particle callbacks.

The retained Shushan and Mingzhou queue fixtures do not record
the pre-frame clock samples, admitted deltas, or the factory/reset
event stream. The original slot and an observed camera do not
determine that history. To qualify an independent producer
prediction, a separate input trace must start before scene
registration and record ordered lifecycle inputs and admitted
delta bits. Include script creation calls and the keyed state
they read, group rebuild requests, manager clears/reloads, and
particle factory requests (descriptor ID, third argument, and
stable owner identity). Across a pruning sweep, record the
retirement/sweep millisecond samples and the sweep setting; QPC
deltas alone cannot reproduce those decisions. Track instance
generations separately from addresses. Keep counts,
seeds after stepping, submission identities
and queue slots out of the predictor's inputs; compare them only
as outputs. The existing fixtures remain useful for testing the
queue comparator and mutation rules with recorded submissions.

The Prequel rigid insertion pre-scan (`0x538e25`–`0x538e73`) looks
for an existing kind-1 entry with the same atomic pointer, but only
writes an unused local on a match. It does not suppress the second
submission. The original PAL5 routine has no such pre-scan. In both
titles replay slots may therefore share one live comparison key; an
implementation must not deduplicate by atomic pointer.

The offline checker (`check-pal5q-offline-lanes.py`, session artifacts)
mapped retained call stacks to those static stages. Each of 47
complete Mingzhou frames had seven world rigids, one NPC rigid and 13
NPC skin packets, two model-effect rigids, and eight particle-manager
rigids; none came from the following actor-manager call. The reference
matched all 1,457 drain slots in those frames and every recorded key
bit in both files. The first non-steady sample had only 25 insertion
records for a 31-slot drain: six identities had no insertion record,
the first at slot 12. Projecting the native drain to the recorded
identities matched all 25 slots. This is an incomplete input sample,
not evidence of an insertion-rule mismatch.

The checker also reproduced 24 Shushan drains with interleaved direct
appends. Across 37 retained trace files there were 993 populated
flush records, including repeated capture conditions. Of 801 records
with atomic identity for every entry, none showed a within-flush
alias. Of 825 with complete key fields, 559 contained a comparison
tie, but none contained a sorted rigid/skin tie. All 384 directly
sampled append keys had zero distance and unset priority. These
results validate static stage order and recorded-input replay, not an
independently generated producer list. The static follow-up establishes
how the world and NPC draw lists are assembled and how the inspected
effect and particle lists preserve order through registration and
retirement, including the distinction between stop requests and
actual unlinking. The common NPC creation and removal operations, map
attachment registration, and the alternate child's immediate draw
path are also traced. Still open are the full set of roster/activation
callers and the state feeding the traced emitter step (including
initial seeds, callback-specific random draws, and admitted frame
deltas) needed to derive a complete exterior producer list
independently.
Pre-submit snapshots can test the result but are not its source.
A Vulkan-visible draw list cannot distinguish unobserved, immediate,
and off-view queued producers. No renderer behavior changes follow
from this trace.

Using the frame origin in place of each offset rigid sphere, one
submission at a time, moved that producer in 192 of 216 substitutions.
The moved producers crossed 434 slots in total, all occupied by other
rigids. Applying all origin substitutions together changed 265 of
744 output positions, with at least one change in every flush.
A regression test keeps an actual crossing: the transformed sphere
key at native slot 20 sorts ahead of the slot-21 rigid (5922.68
versus 5910.22); substituting the origin reverses the pair. This
shows an ordering consequence in the exterior trace, not just
floating-point disagreement, but does not show a rigid crossing a
skin packet or a change to rendered pixels.

A controlled eye translation supplies a separate mixed-kind
discriminator from the same captured placements and arrivals.
The closest same-priority rigid/skin neighbors in the recorded eye
positions still differed by about 317 key units. At the first
flush's equal-distance eye `[6157.494, 335.78125, 4059.5928]`,
about 346 world units from the captured eye, both rounded keys are
315.2142. The rigid arrived at index 7 and the skin at index 15,
so replay puts the rigid first at the tie. Moving two units on
either side along the line between their sort points reverses the
pair. The Rust replay reproduced the tie and crossing for all 24
sets of captured placements, with only the pair changing in one of
the 24 full queues. A regression also reverses arrival at the tie
and verifies that the skin then goes first.

Both sort points are in front of the camera at the first fixture's
tie eye. An aim that bisects their directions spans about 40 degrees
on either side, but sort-point depth is not a geometry or admission
check. The translated eyes are counterfactual, with captured producer
inputs held fixed. This is a target for a live capture, not proof that
the same producers survive camera-dependent admission in retail or
Vulkan.

The paused Yaobow Mingzhou camera bracket (`d6119887`) found a
candidate pair by joining the captured skin placement to NPC handle 5,
role 11 (`NpcP5\gangzhan\106.dff`), and the rigid placement to the
animated frame of NPC handle 192, role 10132
(`Effect\Screen\EX_RMjiantou1.dff`). The skin root's X/Z matches the
retail point exactly. The authored marker has one four-vertex,
two-triangle geometry with a zero local sphere center. Its drawn frame
was at `[6127.134, 311.91708, 4372]`, about four units off the first
sampled retail X. In two 24-flush native traces, reading RenderWare's
right/up/at basis vectors as columns of the Vulkan matrix matches
within `0.000004` per element; Y/Z also match, and native X varies
from `6122.436` to `6126.704`. This strengthens the source join, but
does not establish an exact native atomic fingerprint or a matched
animation phase.

The retail Mingzhou field script and NPC templates narrow the source
join further. Handle 5 is template 5 / model 11, spawned at X/Z
`[5845, 4080]` and assigned looping clip 101 (`beizhan.anm`).
Handle 192 is template 4205 / model 10132, placed at
`[6129, 310, 4372]` facing negative X, with default looping clip 0
(`EX_RMjiantou1.anm`). The rigid clip adds 1.917094 to Y and moves
6.569622 units out and back along local Z in one second. Applying
the scripted facing gives the native sphere's fixed Y/Z and contains
all 48 captured X samples. At the two captured Yaobow animation
ticks it predicts the drawn center within 0.0004 units. A single X
sample cannot distinguish the outbound and returning parts of the
loop.

The authored skin clump has six skinned atomics. Under the explicit
control assumptions of an ordinary packet, live skin bindings,
ready lists and full opacity, the Rust model puts atomic 3 alone
in replay and the other five in immediate submission. Both clump
collection orders give that same replay member; their respective
lead ordinals 0 and 5 both produce flags `0x32001000` after promotion,
matching the retained native lead word. This makes the Vulkan
crossing of just atomic 3 consistent with one possible native
expansion. It does not identify the live lead ordinal, prove the
live opacity or selector, or establish which native device states
and commands were used.

Neither candidate entered the captured main-color buckets at the
original arrival camera or the initial tie-eye aim. Pulling back
along the equal-distance plane made both candidates survive main
admission on either side of the tie. With an unchanged pose and
target `[5986.067, 305.95853, 4226]`, the eyes
`[6447.263, 385.5375, 3788.2678]` and
`[6436.1504, 385.0681, 3776.7664]` gave opposite point-distance
gaps of about 4.83 units. Each view had the same six admitted skin
atomics and one marker draw in the Vulkan transparent bucket, and
restoring the first eye restored the exact bucket indices. Those
seven entries were interleaved with 67 and 64 other draws,
respectively, so neither view is a closed renderer replay span.

A separate capture repeated the wider A/B/A with one paused process
(`0ec1dfe9`, RenderDoc frames 514, 544 and 576). Actor snapshots before
and after each capture agree. Model matrices, authored mesh positions,
and normalized index streams join the same eight indexed commands on
the main color attachment in each capture. For CPU-posed color
vertices, the index stream matches position-verified depth-only draws.
The marker moves from after both commands for skin atomic 3 to before
them, then returns to the original event sequence. Atomics 0/1/5 stay
before the marker and 2/4 stay after it. Atomic 3 keeps its depth-write
head and non-writing tail with `LESS_OR_EQUAL`; membership, blend
enable, and depth state stay unchanged. There are 110 and 101 unrelated
device draw commands within the candidate spans at A and B. The
current Vulkan path therefore crosses one skin atomic, not an intact
skin packet.

Using these eyes instead of the original retail eye in the 24
complete steady retail arrival streams makes the candidate packet and
rigid adjacent in all 48 Rust queue replays.
The packet precedes the rigid at A and follows it at B. The prediction
holds across the captured marker motion, but only with the retained
arrival roster; it does not show what retail actually submits from
either new eye.

The kind-1 direct append only
queues the atomic pointer; it neither reads nor writes its comparison
key (PAL5 `0x538920` → `0x53ef40`; Prequel `0x539060` → `0x53f690`).
Later sorted inserts still compare against that atomic's live key. One
producer picks append versus sorted insertion with its record's
`+0x4c` field (PAL5 `0x6618b0`–`0x6618dc`; Prequel
`0x6626d5`–`0x662701`). The flush walks the resulting list in stored
order, dispatches by kind, then clears it (PAL5 `0x538ba0`–`0x538c1b`;
Prequel `0x5392e0`–`0x53935b`). A global sort of all recorded draws
would not reproduce the append path. Sorted skin insertion writes
its distance to the lead atomic before scanning. Each comparison
resolves the existing queue entry back to an atomic and rereads its
priority and stored distance (PAL5 `0x538a7e`–`0x538b47`; PAL5Q
`0x5391be`–`0x539287`). Updating a shared key does not move an existing
slot; it only affects subsequent insertion comparisons. The Rust
reference publishes a sorted submission's key before insertion and
holds a reference to the atomic key for append. Draining returns the
queue slots without clearing the atomic's key. A cross-view unit
control covers a later append that sees the retained key; it is not
a live cross-pass alias capture. The 72 PAL5 flushes still match
with keys shared by captured atomic identity, but no flush in those
samples contains aliasing key references; a separate control covers
that case. The trace verifier treats an append's recorded key as an
observation, not a write, and rejects an unexplained difference from
the last known key for the same atomic in the flush. With this check,
all 1,680 slots still match in the 24 indoor Shushan producer-trace
flushes. They contain 384 direct appends, 264 followed by a later
sorted submission in the same flush. All appended keys have zero
distance and no priority bit, and none share a live key in these
flushes. Interleaving alone therefore does not prove a global sort
would fail on this fixture.

Original PAL5 Shenjiang supplies a narrower live cross-view control.
Across 47 adjacent mirror-then-main pairs in two traces, the same
rigid atomic and skin lead each published again in the main view.
Within each pair both sort points were unchanged, but both distance
keys changed when evaluated from the main eye instead of the mirror
eye. The Rust reference recomputed the keys and matched 4,663 slots
in these 94 flushes. Reusing the other view's key for either shared
producer, one at a time (188 substitutions), did not move a slot.
A regression test adds a synthetic competitor within the measured
rigid gap and obtains opposite order in the two views. The live
evidence shows repeated sorted publication on the same identity,
not an append reading a retained key across views or two live slots
aliasing within a flush.

A separate regrouping control used 144 complete PAL5 Shushan and
Shenjiang, and PAL5Q Mingzhou main and mirror flushes (5,664 slots).
Keeping the order within each submission kind, all six fixed
groupings of sorted rigid, skin packet, and direct append happened
to reproduce every slot. Those samples have no shared live keys,
sorted rigid/skin key ties, or append keys with nonzero distance or
set priority. They do not qualify grouping by kind as a replacement
for producer arrival order. The capture can now retain only a flush
with a shared live key, cross-kind tie, or keyed append. The verifier
compares repeated queue identities as repeated slots without claiming
to distinguish the individual occurrences. Synthetic controls
exercise all three filters; the live discriminators remain open.

One authored route to the effect producer's append selector is a v114
type-1 projectile, not a type-3 model-child alpha flag. Prequel dispatches
type 1 through `0x66874d`; its reader at `0x679e30` skips the size tag
and copies `0x124` payload bytes. Original PAL5 performs the same copy at
`0x678e18`. The selector input is a signed height at payload `+0x120`
(the last four payload bytes), tested against `0.1f` at Prequel
`0x66d9e5` and PAL5 `0x66ca25`. The live state starts at 0, becomes
1 on the positive-height spawn branch, becomes 2 at the height
threshold, and returns to 0 at or below ground offset (Prequel
`0x66d6a1`/`0x66dacb`/`0x66df04`/`0x66dfa0`; PAL5
`0x66c6e1`/`0x66cb0b`/`0x66cf44`/`0x66cfe0`). Both nonzero states
select append when the model-effect renderer admits geometry.
Yaobow's v114 projectile decoder retains this signed field as
`arc_height`; playback and queue admission do not yet consume it.

The retail tables have four positive-height type-1 IDs in both titles
(`1046`, `1208`, `2084`, `2093`) and five more in Prequel (`4199`,
`4218`, `4221`, `4232`, `4239`). All nine refer to type-3 subeffects.
Prequel's `skill.xml` maps skill `1046` to composite `1367`, not
projectile `1046`. Skill `1208` maps to composite `4177`, whose
type-2 cue references projectile `4199` at 0.90 seconds, not
projectile `1208`. The first cue lists of the v114 type-7 records
contain one type-2 reference to each of the nine positive-height
projectiles. Their parent composite IDs, in the same order as the
projectile IDs above, are `1049`, `1377`, `2085`, `2092`, `4177`,
`4193`, `4181`, `4194`, and `4183`.

An authored capture route is the Ping Shan quest encounter:
`pingshan/caoyao_choose.lua` starts team `314` when the quest choice
is `1`. The team contains monster `5613`, which uses
`battle_ai019` and can cast skill `1021`. The skill points to
composite `1049`, which cues projectile `1046` at 1.17 seconds.
Another candidate is the Snowstone Road story battle in
`mainline/m032_battle3.lua`: team `16` contains three enemies whose
AI can cast skill `1238`, whose composite `1377` cues projectile
`1208` at 0.70 seconds. These are authored routes, not evidence that
the combat cue ran or reached a live queue.

Effect `1046` resolves through subeffect `1045` to model
`8341` (`EX_yanshi01.dff`); other projectiles also use that model, so
its geometry alone cannot identify the parent effect. Effect `1208`
resolves through `1205` to models `10016`, `8356` (used twice), and
`8605`. These joins come from `SETable.tb` and the role directories,
not from a captured queue.

Across 5,822 loose Prequel DFFs, seven of the 13 candidate model
geometries uniquely match on vertex count, triangle count, ordered
morph-zero position fingerprint, and material texture names. For
`1046`, geometry 1 of model `8341` is unique to that DFF, but geometry
0 has four matches. For `1208`, geometries 4 and 5 of model `10016`
and geometry 0 of each of `8356` and `8605` are unique. Model `8399`,
used by effects `2084`, `4199`, and `4218`, is an untextured proxy with
279 matching geometry rows. An append capture of that proxy needs
producer or instance evidence, not just the mesh signature. Even a
unique geometry identifies the DFF, not which effect spawned it.

The append-only capture mode drops the usual skin requirement and
records the live selector plus the comparison key's bits before and
after the append. At a type-1 arc activation, it fingerprints the
`0x124`-byte payload and records the child and submitted-object
pointers. It drops the association at child initialization or arc
reset and requires both pointers at append. The verifier joins the
payload fingerprint, height, and subeffect against the authored table.
Those tuples distinguish all nine positive-height Prequel records,
even when they share DFF geometry. A missing origin can mean the
probe attached after activation; it is not evidence that the draw
came from a different producer. The lifecycle hooks loaded in both
retail clients, but no live arc-to-append join has been verified.

The original PAL5 title is a negative control: the probe saw ordinary
flushes but no append calls. A one-shot D3D9 backbuffer read at device
`Present` recovered the visible title menu, load confirmation, and
loaded Shushan scene when desktop capture was white. With the append
probe attached before confirming slot 27, the verifier matched all
880 slots in 24 complete main flushes, including 240 appends. All
240 came through the effect wrapper with descriptor kind 0 and live
selector 1. Their distance bits stayed zero across append and none
had the priority bit set. In 81 cases a later sorted submission
followed an append in the same flush. No captured append was joined
to a type-1 arc activation. This verifies live selector and key
capture in original PAL5, not a Prequel append or the authored
origin of these draws.

The same backbuffer readback recovered the Prequel harbor title at
1280x720, with an eight-sample render target resolved before the
system-memory copy. No Prequel gameplay append was captured by that
readback check.

The extra pre-water pass is the live SmallRender UI inset in both
titles, not the water mirror. The frame calls the pass at PAL5
`0x8220a2` → `0x827630` and Prequel `0x856fc8` → `0x85d600`. Both
gate on the `CSmallRenderDlg` controller, switch to camera slot 99,
clear and begin its raster, then render the selected NPC and effect
lists before flushing. The flush returns are `0x8277c0` and `0x85d790`
respectively. The capture can select this inset independently and
retain rigid-only or empty flushes. No archived complete flush
exercised the inset. Do not count its draws as either main or
reflection coverage or assume its effect submissions represent the
exterior scene's producer stream.

Both retail reflection passes
call the same flush as their respective main passes (PAL5
`0x827485` through wrapper `0x53a8f0`; Prequel `0x85d461` through
wrapper `0x53b030`). The queue sees the wrapper's return address
rather than the pass caller, so a capture must distinguish the pass
at the wrapper or above it. PAL5 reaches
the reflected model producers at quality 3 or higher; Prequel also
allows them in title state 4. Immediate rigid draws, for example
Prequel `0x53af06`–`0x53af13`, never appear in the deferred list.
That immediate branch and the kind-1 replay callback (`0x5393a0`)
share the rigid draw helper `0x6be7b0`. The PAL5 kind-1 replay
callback (`0x538c60`) calls its counterpart `0x6bcd20`. Counting
helper calls without a producer or replay scope would conflate the
two paths.

The reflected prop producers do not share one admission rule. PAL5
excludes model 29001 and admits other resolved props only when the
cached distance is strictly below 2000 (`0x7592ad`–`0x7592ec`). The
prop update refreshes that cache when its accumulator reaches 0.25
seconds and resets the accumulator to zero. It measures Euclidean
distance from the prop position to the scene camera eye, not a
fresh distance from the mirrored eye (`0x756e74`–`0x756f2e`). Prequel
instead excludes the inclusive model-ID range 29001–29100 and does
not read that distance cache at this producer gate (`0x75b16d`–
`0x75b1ad`). Downstream submission can still cull.

Both reflection callers pass zero to the NPC manager. The ordinary
branch tests the actor's sphere against the active camera's six
frustum planes, with a scene-state 2 bypass (PAL5 `0x7e86f4`–
`0x7e871e`, `0x7adc00`; Prequel `0x8137a1`–`0x8137cb`,
`0x7b34b0`; shared sphere test `0x457950`). The actor-pointer list
check is on a different, nonzero-argument branch; it does not
establish harbor reflection membership. Prequel also dispatches IDs
1288 and 12181–12183 before this ordinary sphere gate
(`0x8136af`–`0x813757`). These are producer-side rules, not a substitute
for an attributed immediate-and-deferred draw capture. In particular,
Yaobow's reflected draw AABB test is not the same granularity as the
retail NPC sphere gate.

A live Prequel capture matched the six queue/replay entry-point
signatures against the retail disassembly before recording 24 main and
24 harbor-reflection flushes. The main samples replayed 3,630 rigid
entries and 215 skin entries (nine distinct skin packet addresses); the
mirror samples replayed exactly two of those skin packets per flush and
no deferred rigid entries. The replay contained exactly the enqueued
entries in each sample, but in a different order. All 263 observed skin
entries had nonzero packet translations and zero translations in both
the saved root matrix and the clump root modelling matrix. The same
moving main-pass packet went from X = 7408.21 to X = 7419.85 over its
23 appearances with both root translations still zero. Thus the
packet point is not a constant build-time key, even when those two
root translations are unchanged. This is one live Prequel view, not
a census of reflected draws.

The equivalent live probe on the Steam PAL5 unpacked executable
captured 48 main-pass flushes after loading an existing Kuangfeng
Stronghold save (`0x82253d` return address). These replayed 732 sorted
rigid entries, 94 direct rigid appends, and 48 entries for a single skin
packet. Every flush replayed precisely its submitted entries, with
reordering. The packet consistently held XYZ `(3728.72, 570.03,
3136.84)` while both root translations were zero. A follow-up write
watchpoint on that same actor during click-to-move captured six changed
XYZ writes from the position setter (`0x7a8712`), from Z = 3135.80 to
3130.57 in the sampled window. It also captured the facing setter's
temporary zero and subsequent restore (`0x7a8c6c`, `0x7a8c9c`); the
zero is an intermediate transform state, not the position submitted
to the queue. This confirms the field placement writer in live PAL5;
the equivalent Prequel branch is confirmed statically. Live
attachment transitions remain unverified.

A first PAL5 pass-attribution probe sampled an existing indoor Shushan
save. The 24 main flushes replayed exactly the submitted
members: 5,232 sorted rigid entries, 2,424 rigid appends, and 24 skin
entries. The wrapper also ran from `0x761a35`, not the water callsite,
and the water quality check at `0x827333` was never reached in the
sampled view. This is a negative fixture result, not evidence that
PAL5 water excludes those draws or that the quality setting was low.

At Kuangfeng Stronghold, the extended probe also recorded the active
camera eye and the distances stored on the leading atomics. An offline
replay of the `0x20000`-first, far-to-near insertion matched every
entry in order in 71 complete main-pass flushes across three camera
positions. One initial flush was partial because the probe attached
during submission and was excluded by comparing queue membership.
These samples had no direct appends; they validate sorted insertion,
not mixed insertion/append ordering. The stored skin distance agreed
with distance from the camera eye to packet translation within 0.012
world units. The map ships a water plane near `(2186, 577, 4537)`, but
neither the loaded view nor the sampled approach reached the water
quality check in those views.

A separate PAL5 capture from Shushan save slot 27 validates the mixed
queue. All 24 complete main flushes matched the submitted membership
and the exact reconstructed order: 1,248 sorted rigid entries, 384
direct rigid appends, and 48 skin entries. Of the sorted entries, 864
arrived after at least one direct append in the same flush. Replaying
submissions in arrival order, appending direct entries at the tail and
inserting sorted entries ahead of the first lower-priority or nearer
slot, matched all 1,680 replay positions.

The Rust `openpal5::alpha_queue` reference now implements lead-atomic
admission, ordinary replay membership, and mixed sorted insertion/direct
append. Fed the captured submission keys, it reproduced all 4,248
recorded positions across the Shushan and Shenjiang PAL5 captures
(48 main and 24 mirror flushes). It is not wired into Vulkan: the
port still needs to supply packet membership, native placement points,
and submission order. The check does not establish live PAL5Q queue
parity, and exact posed bounds are unchanged.

The PAL5/PAL5Q DFF loader now preserves source clump-instance and atomic
identity on skinned draw entities. Material splits share one atomic
record, and the record retains original frame and geometry indices even
when the draw is reparented under a synthetic skin root. Clump identity
is per load, not a filename or ordinal shared by all actors. This is
provenance only: a source clump is not yet treated as a verified retail
packet, and the loader does not guess the packet lead or placement point.

In the ordinary skin rebuild branch, both executables scan the model's
current atomic sequence at `+0x28`. The first atomic with a non-null
geometry skin plugin becomes the lead **before** the first-material
selector routes it to a skin draw list (PAL5 `0x509b63`–`0x509cb6`;
PAL5Q `0x50a253`–`0x50a3a6`). A rebuild with an existing lead clears
the lead and lists (`0x50a030` / `0x50a720`) and can pick a new lead;
it does not take the first-placement matrix write described above.
Both the skinned and rigid branches reach the `0x20000` promotion check,
but it only sets the lead's replay admission bit when a lead has
already been selected. Thus a rigid `x/X` atomic **after** the lead
can enqueue the skin packet; the same atomic **before** it cannot.
The Rust lead classifier models that distinction and takes live lead
opacity separately. It also models the pre-scan guards
(`0x509abf`–`0x509b44`, `0x50a1af`–`0x50a234`): the first collected
atomic must have a non-null **atomic** skin binding, and any bound
atomic with flag `0x800` bypasses the ordinary skin rebuild. These
checks use a separate getter from the **geometry** skin plugin used
to select the lead (`0x4a55f0` vs `0x4a5610`). The native hierarchy
setup walks the whole clump and supplies the binding pointer to the
atomic setter, including rigid atomics (`0x54d463`–`0x54d475` /
`0x54dbb3`–`0x54dbc5`). A DFF with skin geometry alone does not express
the live binding state.

The baseline model list at `+0x28` is populated by the clump iterator
`0x42e430` (PAL5 `0x507b78`–`0x507b90` → `0x50f870`; PAL5Q
`0x508118`–`0x508130` → `0x50ff60`). The callback appends accepted
atomics in traversal order. It always rejects `0x00100000`; in ordinary
mode it also rejects any of `0xc00c803f`, while the alternate global
mode requires `0x80000000` instead (`0x697300` / `0x698550`). This is
the `+0x28` list. The separately collected `+0x44` list applies the
same base filter but **requires** `0x00100000` (`l/L`) instead of
rejecting it (PAL5 `0x50f8d0`, PAL5Q `0x50ffc0`). After the primary
skin loop, the rebuild puts skinned `+0x44` members into packet list
`+0x40` (model `+0xb4`) and builds their joint list separately
(`0x509e35`–`0x509faf` / `0x50a525`–`0x50a69f`). These members
do not pick or promote the primary lead. One submission path enables
that secondary list when it is nonempty (`0x509681`–`0x5096bd` /
`0x509d71`–`0x509dad`); it is not an ordinary collector fallback for
`m`.

Collection itself invokes the skin rebuild if model `+0x124` is
nonzero or a collected primary member has bit `0x2000` in its
**second** flag word (PAL5 `0x507bce`–`0x507c3d`; PAL5Q
`0x50816e`–`0x5081dd`). The atomic parser initializes both the
words independently, but the collector reads the first and
the rebuild trigger reads the second. The packet reference's
collector accepts active flags; these trigger fields must not be
inferred from them.

The shared stream reader consumes serialized atomics forward
(`0x430066`–`0x430123`), but `0x42ee20` links each at the clump head.
So collection from a fresh stream sees **reverse serialized order**.
The clump clone walks the source list forward (`0x42ea59`) and inserts
its copies at the head again (`0x42eb45`), reversing the list a second
time. Both titles have model paths that call this clone (for example,
`0x5396f4` / `0x539e3b`). The Rust reference now accepts either a fresh
stream or a single clone of it, applies the collection filter, and
returns the lead's original serialized ordinal for the loader to join.
It does not assume which path created a particular live actor, nor does
it derive the full native flags from Yaobow materials.

In the cached-model constructor traced in both games, both clone
branches take the resource clump at `+0x100`, call the same clump
clone, and install the returned instance at model `+0x1c` (PAL5
`0x53968a`–`0x53969f`, `0x5396ed`–`0x539702`; PAL5Q
`0x539dd1`–`0x539de6`, `0x539e34`–`0x539e49`). This establishes the
clone for that constructor's cached branches, not that every runtime
model uses them or that none modifies membership afterward.

The DFF loader now retains authored atomic flags and geometry-skin
presence for the complete source clump, including rigid atomics and
members omitted from Yaobow's draw graph. Both native tag parsers
(`0x55e000` / `0x55e750`) read the leading bracket, consume the byte
after `@` as a slot, and OR the recognized flags. The aggregator
reads item zero of each frame User Data array and item zero of array
zero on each material (PAL5Q `0x55ee60`–`0x55f057`). Frame array order
and duplicate names survive decoding for this purpose. The source
flags do not include runtime overrides or live skin bindings. The
`m` token writes `0x4` **only** to the second word (PAL5
`0x55e528`–`0x55e533`, PAL5Q `0x55ec78`–`0x55ec83`); it is not the
first-word `0x4` slot (`@4`) tested by the collector. Likewise `A`
writes first-word `0x2000`, while `+` writes the same bit in the
second word. The loader and capture now preserve both channels.

The saved Shushan and Shenjiang PAL5 queue logs contain 168 skin-lead
submissions, and the older PAL5Q logs contain 263 with recorded flags.
None of these lead flags has a low-six-bit slot flag. This supports
keeping the ordinary collector filter, but these captures log the
lead, not every atomic rendered by a packet. They cannot establish
how every `m`-tagged material is submitted.

Yaobow's paused actor capture now includes clump-instance and atomic
source references. In Kuangfeng (`f8ea5961`), 50 draw nodes resolve
to 47 source atomics across 9 clumps; in Mingzhou (`147679aa`), 414
draw nodes resolve to 311 source atomics across 148 clumps. The
original collector eligibility counts from those captures used a
merged flag word and are superseded.

The actor capture also joins sorted Vulkan main transparency entries
to those source nodes. Kuangfeng (`a8617e53`) had 40 skinned-source
entries across 7 contributing clumps; Mingzhou (`828f1af8`) had 9
across 2. Two contributing clumps in each sample had noncontiguous
bucket indices. This is evidence that the current bucket interleaves
some source clumps, not proof of a visible mismatch or a count of
native packet submissions. Water/effect rows outside the actor
inventory still occupy bucket positions.

The paused capture also attributes the deferred mirror-skin bucket.
Mingzhou (`1a37a881`) reported 69 actor-linked entries with skinned
source records in 34 clumps at arrival and none looking up. Shared
render objects without a unique source remain unattributed rather
than being assigned to a guessed actor. The capture does not cover
other mirror lanes or prove native replay membership.

The source audit now also records material zero's authored MatFX
type, which the native rebuild uses for lane selection. The earlier
457-row audit's apparent `0x4` rejection was a merged-word artifact,
not a runtime collector rule.

With the two words separated, all 458 actor-linked skinned rows in
Mingzhou arrival (`9ec2af5c`) and Shushan plaza (`17713dbf`) pass the
authored ordinary base mask and carry `m` in the second word. These
rows represent 36 and 57 contributing clumps. Only 2 and 0 of those
clumps, respectively, contain a primary member with authored
second-word `0x2000`. The stock field-role wrapper supplies a
model-level rebuild request separately: PAL5 `0x7357c4` / PAL5Q
`0x737214` push third argument `1`, which the loader stores at model
`+0x124` immediately before collection (`0x539d2f` / `0x53a476`).
The stock NPC role-load vtable slot `+0x54` reaches that wrapper via
`0x7a7360` / `0x7ab000`; the traced player role methods use the same
wrapper (`0x7f464c` / `0x8224ac`). This explains why those roles do
not need the authored request bit. It is not evidence that every
attached clump follows the stock field-role path.

Applying that request as a hypothesis to the captured source clumps,
and assuming ordinary collection and bound primary members, gives a
skinned lead candidate in all 36 Mingzhou and 57 Shushan clumps.
Stream-vs-clone order changes the candidate in 26 and 49 clumps
respectively. Live membership, binding and placement must still be
verified before selecting those candidates for replay.

The normal role asset path resolves the role DFF into a resource
template before either clone branch (PAL5 `0x5395b5`–`0x53969f`,
PAL5Q `0x539cfc`–`0x539de6`). The resource helper installs the result
of the DFF stream reader at resource `+0x100` (`0x5509cb`–`0x5509d6`
/ `0x55111b`–`0x551126`, through `0x5595e2` / `0x559d32`).
The installed model clones that template once, even when loading
had to populate the resource first, yielding serialized order
before model filtering. The loader also has early paths that reuse
an existing model or create other model types; do not apply the
once-cloned assumption to them.

Under the stock clone hypothesis, with ordinary collection,
full binding and full opacity, 32/36 Mingzhou clumps and 57/57
Shushan clumps in the corrected capture would queue; 29 and 57
respectively would have lead priority. These are source-model
predictions, not a capture of native actor membership. In
particular, runtime flags, current opacity and any attachments still
need validation before activating the replay queue.

The same frozen source records were run through the Rust lane builder
with the stock single-clone order, full bindings and opacity, ready
members and the ordinary selector. For Shushan plaza (`17713dbf`),
all 196 linked main rows and 183 mirror rows belong to predicted
replay atomics. Among clump/pass pairs with at least two matched
replay atomics, every sampled within-clump order differs from the
current bucket's first occurrence of each atomic (49 main, 45 mirror).
Only 17 in each pass are exact reversals. At Mingzhou arrival
(`9ec2af5c`), 6/10 main and 50/69 mirror rows are predicted replay;
the rest are predicted immediate. This compares the existing port
buckets to a **source-only hypothesis**, not live native draw order.
It does not compare order between clumps, submesh order within an
atomic, or the resulting pixels.

Paused PAL5Q follow-up captures (`mingzhou-skin-d32721a2` and
`shushan-skin-584e7f42`) included opaque and cutout as well as
transparency. All contributing clumps joined directly to the actor
container and had a unique modelling root whose live local matrix
matched the authored one. This confirms source provenance, not native
phase eligibility. Under the same stock packet assumptions:

| View | Main bucket rows: predicted immediate / replay | Deferred mirror rows: predicted immediate / replay |
| --- | --- | --- |
| Mingzhou arrival | Transparent `4 / 6` | `19 / 49` |
| Shushan arrival | Transparent `3 / 3` | None |
| Shushan plaza | Opaque `2 / 0`, transparent `0 / 196` | `0 / 183` |

The newer paused plaza capture (`shushan-skin-097fe059`) retained
independent Vulkan world AABBs and distance inputs for all 196 linked
main transparent rows. Fifty of the 57 contributing clumps had more
than one distance input. The stock packet reference still differs
from the Vulkan atomic order in all comparable clumps (49 main,
45 mirror). This compares a source-derived packet hypothesis with
Vulkan buckets, not with live retail PAL5Q draw calls.

Both look-up views had no linked rows. No contributing view contained a
linked main cutout row. Shushan plaza represented every predicted replay
atomic in 57/57 contributing main clumps and 53/54 mirror clumps.
Within comparable replay clumps the orders still differed in 49/49 main
and 45/45 mirror; at Mingzhou arrival the corresponding counts were 0/2
and 3/16. Shushan plaza is a useful replay-order control, but Mingzhou
also needs explicit immediate-phase handling. Neither fixture justifies
restoring an atomic omitted by a pass, or establishes live retail PAL5Q
admission, opacity, or producer order.

The original PAL5 Shushan slot 27 probe (`6155d1f9`) now records
ordinary plain-skin atomic callback order, not just queue entries.
All 24 retained main flushes executed two packets with live clump
ordinals `[0, 2]` and `[4, 6, 8, 9, 11, 13, 15, 16, 25]`, respectively.
All nine atomics in the second packet had the second-word ambient
bit `0x4`, and none had first-word bit `0x4`. This is direct evidence
that ordinary replay draws `m` atomics. The sampled view did not
activate water reflection. The callback probe excludes other shader paths.

A second capture of the same view (`retail-alpha-pal5-shushan-layout.jsonl`)
matched all 264 replay callbacks across 24 flushes and joined the complete
live clump lists to their `role_00.bin` assets using the model ID at `+0x134`:

| Role ID and DFF | Atomics | Lead ordinal | Immediate, first seen | Main replay, every flush |
| --- | ---: | ---: | --- | --- |
| 592, `NpcP5\shushan\092.dff` | 5 | 0 | `3, 1` | `0, 2` |
| 3858, `BuildingP5\ZhuangShi\zs_baoxiangnew.dff` | 4 | 1 | `3, 2, 1` | Not queued |
| 2, `NpcP5\tangyoyo\tangyurou.dff` | 27 | 0 | `17, 14, 12, 10, 7, 5, 3, 2, 1, 0` | `4, 6, 8, 9, 11, 13, 15, 16, 25` |

All 36 second-word values agreed in serialized order. The only first-word
difference was the added `0x10000000` on the two queued leads. The stock-clone
Rust reference predicted the observed plain-skin sequences and queue admission
from the source DFFs with full binding, readiness and opacity and the ordinary
selector. The immediate column is the order of first observations, not a
per-frame immediate trace. This comparison does not establish mirror,
PAL5Q, other callback-path, or matched Yaobow draw parity.

The ordinary skin loops separately reject atomics with `0x80000000`
or opacity below `0.1`, then select immediate vs replay using
`0x04020000` and opacity below `0.99` (PAL5 `0x6ac777`–`0x6ac81f`;
PAL5Q `0x6add2a`–`0x6addaf`, with corresponding multi-influence loops).
Neither cutoff replaces the lead's queue-admission test. The packet's
rigid companion list at `+0x2c` is visited before the phase check in
both calls, skipping `0x80000000` and temporarily composing the packet
matrix into each companion's frame (`0x6ac367`–`0x6ac422` /
`0x6ad8f7`–`0x6ad9b2`). It is not a list that should be deduplicated
across immediate and replay submission. These rules cover the ordinary
path, not the alternate callback selected by packet `+0x94`.
That selector replaces the ordinary lanes (including rigid companions)
with a traversal of the secondary list at packet `+0x40`. Both retail
callbacks first check readiness for the entire secondary list, then
visit its members without the ordinary immediate/replay flag and
opacity split (`0x6b17c0` / `0x6b2d50`). Queue replay calls the same
packet dispatcher (`0x538cc2` / `0x539402`), so it reads the selector at
replay time. The Rust reference now emits callback candidates in stored
list order from these lanes; it does not model shader-specific rejection
or infer readiness or the selector from authored DFF metadata.

Packet rebuild list order is distinct from the collected model order.
A primary skinned atomic whose first material has MatFX type 2 or 3
appends to packet `+0x18`. Other skin uses `+0x04`: `0x04020000` members
append and the rest prepend. Rigid companions use `+0x2c`: `0x04000000`
or a non-null atomic particle binding appends; the rest prepend
(PAL5 `0x509c2f`–`0x509cb6`, `0x509d87`–`0x509dc7`; PAL5Q
`0x50a31f`–`0x50a3a6`, `0x50a477`–`0x50a4b7`). The helpers append at
head plus length or prepend at head minus one. The Rust reference now
constructs those lists explicitly before applying the draw phases.
The particle test requires the live binding, not just a serialized tag.

The replay checker also matches 2,520 main and 48 mirror positions in
the PAL5 Shenjiang slot 01 capture. A global sort happens to agree on
these PAL5 samples; a separate mixed-order control distinguishes it
from native insertion when a far direct append follows a near entry.
The older PAL5Q JSONL replay capture has membership but lacks comparison
keys, so it cannot validate the sort rule by itself.

The same capture locates the earlier PAL5 water gate. The water update
at `0x73c1a0` latches byte `[this+0xbc]` on a nonzero second argument.
The scene setup path (`0x78fa40` -> `0x820cf0`) sets a one-shot byte
at scene offset `+0x390`; the scene renderer passes it as that argument
and clears it after the call (`0x822129`–`0x822158`). The update
requires the latch, pointer `[this+0x2c]`, and a nonempty water
candidate list (`0x550190`) before dispatching the reflection callback
(`0x826e60`).

The regular latch producer runs **later** in the PAL5 main draw
(`0x822508` -> `0x73c270`, before the main alpha flush). It rebuilds
water candidates with active-camera sphere tests (`0x73c322`), then
resets the latch and draws each admitted water mask into a separate
raster (`0x73dc60`). It scans a copied raster and sets the latch when
it encounters a positive sampled byte (`0x73de95`–`0x73dece`).
A failed raster lock instead sets the latch conservatively
(`0x73de08`–`0x73de36`). This later draw can supply the latch to
the next scene-renderer update; the direct update does not prove
that any surface was visible in the current camera. Prequel has a
water raster visibility test as well, but checks it inline before
its water phases (`0x73df27`–`0x73df42`); the PAL5 ordering should
not be assumed for Prequel.

Shushan slot 27 recorded 2,579 requests with both the argument and
latch zero, 2,578 main wrappers, and no mirror wrapper or quality
sample. The title/load-menu control also recorded 5,396 inactive
requests. Kuangfeng Stronghold slot 26 had 6,313 inactive requests
in the load capture; an additional three-second sample of the
loaded view found zero frustum-admitted water candidates in all
1,294 occupancy calls, so none reached raster sampling in that
view. These captures do not show a resource, camera-clear, or
quality failure, or prove that visible PAL5 water never reflects.
The installed `Reflection=4` setting does not establish effective
quality on the unreached path.

The existing native Shenjiang Secret Realm save 01 (`shenjiangmijing4`)
does reach the PAL5 mirror path without moving the camera or forcing a
gate. This map authors water at about `(2495, 1.26, 2729)`. The live
occupancy pass admitted one surface, locked the coverage raster
successfully, and returned a positive latch. A separate queue capture
recorded 1,724 mirror wrapper calls at effective quality 4 and the same
number of main wrappers. The sampled eyes were `(2406.01, 114.18,
4577.52)` in the main view and `(2406.01, -112.18, 4577.52)` in the
mirror, consistent with reflection about `Y = 1`.

All 24 complete mirror samples replayed one sorted rigid entry and one
skin packet, in that order, with exact reconstructed membership and
order. The paired main samples also matched exactly: 360 sorted rigid
entries, 2,064 rigid appends, and 96 skin entries. A producer-scoped
capture independently matched the mirror replay identities and
observed two more helper calls per sampled mirror frame: immediate
rigid from the environment (`0x763780`, helper return `0x53a7d3`) and
immediate skin from the player producer (helper return `0x53a817`).
The player passes the **same skin packet** to the immediate helper
and later replay (`0x538cc7`); the dispatcher calls the helper before
deciding whether to enqueue (`0x53a812`–`0x53a86c`). Thus replay alone
misses the immediate submission, and deduplicating helper calls by
packet address would hide one of the two phases. These are attributed
helper calls, not a count of D3D submissions or visible fragments.

A separate per-atomic capture (`retail-alpha-pal5-shenjiang-slot01-atoms.jsonl`)
joined the reflected player packet to role 2 (`NpcP5\tangyoyo\tangyurou.dff`).
Its 27-atomic layout, lead 0, and both flag words matched the Shushan
capture and the serialized asset (with the same runtime lead promotion).
In all 24 retained mirror flushes, the same packet first issued the ten
plain-skin immediate callbacks and later the nine replay callbacks in the
orders listed for role 2 above. The two lists are disjoint. The paired main
flushes also replayed those same nine player atomics in order, plus a
separate effect packet. This checks the phase split in a live reflection,
not equality of hardware draws or visible fragments, and does not cover
other callback paths or live PAL5Q.

A paused Yaobow fixture (`port-shenjiang-0146eeec`) staged this map and
role using the same PAL5 asset installation and the recorded main camera
eye and look direction. All 27 source atomics joined by ordinal and both
authored flag words, accounting for native lead promotion. The current
main transparency bucket contained 15 player atomics: six from the
retail immediate list and all nine from replay. The replay subset was
`[15, 11, 6, 13, 9, 25, 8, 16, 4]`, versus retail's
`[4, 6, 8, 9, 11, 13, 15, 16, 25]`. Replacing the sort point alone would
not model the split into immediate and replay phases. This was a staged
fixture, not a native save import or a match for player facing, animation
phase, world state, or final device draw order.

The paused main-bucket capture now exports the candidate world AABB
and camera-distance input separately. In the staged Shenjiang follow-up
(`port-shenjiang-0e2ff6dd`), all nine native player replay atomics still
joined to one Vulkan transparent row each. They had distinct Vulkan
distance inputs (220.24–234.31 world units after taking the square
root) and different AABBs; the native trace used one packet point and
one distance (237.35) for the packet. These are matched-camera,
source-attributed inputs, not synchronized poses or an in-engine
packet-order change. The Vulkan bucket also has pass and depth-write
priorities, so the distance inputs alone do not describe its order.

The per-pass audit of those captures
(`compare-pal5-packet-passes.py`, `pal5-packet-pass-comparison.json`)
reproduced the player's stored packet distance in all 24 main and 24
mirror flushes with the rounded RenderWare lookup input. The first paired
flush keeps one placement point but uses different view eyes: the stored
distance is 237.352 main and 236.542 mirror. The nine replay callbacks
retain the same order within the player packet. The player occupies
zero-based slot 18 in the first main mixed queue and slot 1 in the first
mirror queue; the mirror is a separate producer traversal, not a rescore
of the same main queue. In the staged Vulkan fixture only role-2 atomics
`1, 2, 5, 14` have other-mirror membership, and none have a deferred
mirror row. The former field is an unordered membership bit, not an
ordered mirror draw trace. This is not a matched mirror-state comparison.

The mixed-queue follow-up feeds the original submission stream to the
Rust reference, recomputing each skin key from its packet point and
active eye rather than injecting the captured distance. All 168 skin
distances matched bit-for-bit, and all 4,248 slots matched across the
Shenjiang and Shushan controls. Later submissions changed the eventual
slot of 72 of 96 main skin entries in Shenjiang and 24 of 48 in Shushan.
Shenjiang's four main packets held slots 8, 15, 16, and 18 in all 24
flushes: role 3650, two distinct instances of role 3649, then role 2.
The mirror had only role 2 at slot 1 in all 24 flushes. In these two
controls all skin submissions preceded the first direct append.

Shenjiang is useful for packet membership, but is not a sensitive
test of the player's inter-packet distance. In the recorded main
stream, substituting each of the nine staged Vulkan centroid distances
for the role-2 packet distance, one at a time, left it at slot 18 in
all 216 substitutions. Its immediate neighbors in the sampled queue are
the rigid entry at distance 479.466 and a direct append with stored
distance zero, with the same comparison priority. This counterfactual
holds the rest of the retail stream fixed; it does not place nine
separate draws or predict Vulkan order. A qualification case needs
an attributed neighboring entry whose comparison changes when the
packet point replaces the legacy distance. A global sort happened to
agree in these controls and is still not a substitute for the native
insertion rule.

Indoor Shushan supplies a distance-sensitive offline control.
The attributed retail trace (`retail-alpha-pal5-shushan-layout.jsonl`)
puts role 2 at zero-based slot 51 in all 24 main flushes, with a packet
distance of 185.989. The next entry is the same non-priority rigid
atomic (`0x2900a408` in this recording), at 176.227–176.748. A paused
Yaobow capture (`port-shenjiang-ff19f437`) used the recorded camera and
player X/Z but incorrectly staged the outdoor map `shushanqigong`. All
27 player source atomics joined by ordinal
and authored flags, allowing for native lead promotion. Yaobow snapped
the player's Y to zero; retail's packet point was at Y = 5.209.

The Rust reference reproduced the whole native queue using the packet
point, then held the rest of the submission stream fixed and replaced
only that key, one captured centroid at a time. Atomics **4, 15, and
16** moved the packet behind the recorded rigid neighbor in every
flush. In particular, atomic 4's distance of 172.193 put the packet at
slot 53, two slots later. Translating the sampled centroid by the
height difference alone did not remove the crossing for any of the
three. This isolates a case where sorting from posed geometry can
change placement relative to a real queue entry. The rigid neighbor
is identified within the native recording, not yet joined to a port
object in this initial control; neither the scene nor the actor pose
was matched.

A second retail slot-27 capture (`retail-shushan-neighbor-live.jsonl`)
recorded the same camera eye and role-2 slot in 24 main flushes. The
immediate successor was one rigid atomic in that run, at 174.126–174.791
with flags `0x24010800`. It had four vertices and two triangles, with
local bounds from `(-10, 0, -10)` to `(10, 0, 10)`. Its world basis stayed
fixed while its translation varied. The raw position fingerprint
matched 115 geometry records under retail `Model`, all in effect DFFs.
The bounded texture name `EX_RMjiantou` in 24 further flushes
(`retail-shushan-neighbor-producer.jsonl`) leaves one match:
geometry 0 of `Effect/Screen/EX_RMjiantou1.dff`, model 10132 in
`role_02.bin`. The rigid insertion caller `0x53a8b0` sits below the
atomic traversal at `0x5094c0` and the field draw path at `0x759140`.
The alchemy-room transition points to `sn_shushan` (map 104), whose
`.nod` contains model 10132 at node ID 43, authored X = 4527.446.
This identifies a map prop, not one of the nine outdoor NPCs using the
same model. The corrected paused capture (`port-shenjiang-037bb100`)
used map 104, the recorded eye and direction, and the slot's player
facing. RenderDoc joined the prop using its four bound positions,
six indices, world basis, and animated translation. Its X/Y matched
retail, and its Z was within the recorded motion range. The marker was
Vulkan main draw 849 (event 3872), between role-2 replay atomics 25
and 8; retail put the whole player packet before the marker.

On the corrected capture, substituting only the captured centroid
keys for atomics 6 or 16 crossed the marker in all 24 native flushes.
Across nine substitutions per flush, 70 of 216 crossed with the
captured Y and 144 of 216 after correcting just the centroid height.
These are fixed-stream substitutions, not a new Vulkan scheduler or
cross-engine animation match. The live draw join establishes the
baseline for testing a separately submitted mixed queue.

The paused `YAOBOW_PAL5_SHUSHAN_MIXED_PROBE` control independently
orders the two attributed sorted producers, keeping the marker at its
existing anchor while making the nine admitted player members one
callback block. The marker arrived before the packet in all 24 native
flushes, so the control leaves it first on equal keys. With the same
Yaobow executable and camera, `packet` (`5c851650`) used the live
placement distance 188.298 against marker distance 176.748 and submitted
all 16 packet commands immediately before the marker. `centroid`
(`14d760d6`) used atomic 16's posed distance 175.789 against marker
distance 176.522; the marker immediately preceded the same 16 commands.
The attributed admission sets and captured pipeline states matched
between modes. The player still sits at Yaobow's snapped Y, and these
captures do not synchronize animation with retail or with each other.
This tests the crossing in actual Vulkan commands, not the ordering
of all native sorted producers and direct appends. It changes neither
default rendering nor the exact posed bounds scan.

A follow-up joined the marker's rigid sort source to the authored DFF
and to indexed Vulkan commands 3872, 3908 and 3826 from the three
indoor captures. Morph target zero has center `[0, 0, 0]`; the
live retail atomic agreed in all 24 new samples, and its refreshed
world sphere center equaled its animated frame translation. The
captured Vulkan draws have the same local quad, basis, world X/Y and
camera eye as retail. The Z animation was not synchronized, so the
captures do not give bit-identical live keys across engines. Using
the authored sphere and the Vulkan draw matrices gives the probe
keys for those Vulkan frames, including 176.748413 at event 3908 and
176.521957 at event 3826. The gated probe now uses the mesh's authored
sphere center and the world transform rather than assuming frame
origin. The marker itself has a zero center.

On the sphere-backed build, `efc33232` put the 16 packet commands at
839–854 and the marker at 855; `805cdf50` put the marker at 839 and
the 16 centroid-control commands at 840–855. The reported marker
keys matched the keys recomputed from its bound world matrix to the
millimetre gauge resolution in both captures. Admission and captured
pipeline state matched across modes. The centroid capture was stepped
to a measured crossing before capture; the two modes did not share
an animation clock.

The scoped Shushan control now submits the attributed rigid/skin pair
to the shared PAL5 alpha queue in producer arrival order, rather than
comparing their squared keys inside Vulkan. It passes the stored
distances without squaring them; only the centroid control reads a
posed distance. Vulkan still validates and selects the existing
admitted members before applying the placement, and expands the same
draws afterward. New captures confirmed the full 16-command packet
immediately before the marker with the packet key (`f6a1f4a8`), and
immediately after the marker with the centroid control (`e02d31ca`).
Membership and captured pipeline state matched. This is the first
renderer caller for the queue model, not yet a replacement for the
full per-pass transparent producer stream.

`YAOBOW_PAL5_SHUSHAN_MIXED_PROBE=closed-packet` tests a stricter
placement contract. The proposed order must cover a contiguous span
of already admitted draws exactly once, with no water or after-water
draws. An accepted move keeps each draw's metadata and any qualified
untested-alpha-head override attached to that draw, not to its old
slot. A rejected span publishes neither a new order nor an alpha
override. This fixture actually exercises the fallback: in capture
`45931114`, replay atomic 15 was at transparent bucket index 5,
immediate atomic 17 was unclaimed by the replay probe at index 6,
and the remaining replay members were at 13–21. All nine replay
candidates were present, but none was relocated. Player admission
and captured raster state matched the `packet` and `centroid`
controls (`c3d7fe5e` and `159828c5`), which still exercise the
deliberate relocation in both directions. The original modes
demonstrate the pairwise comparison; they do not prove that the
intervening producers can safely be crossed in production.

The first rejected span in `358831d0` identifies all seven unclaimed
entries. The retained indexed commands from `45931114` show how that
roster expands; command numbers below are draw ordinals, not event IDs.

| Bucket index | Vulkan commands | Owner and observed expansion |
|---|---|---|
| 6 | 830 | Player role 2, `tangyurou.dff` atomic 17; one depth-writing blended draw. |
| 7 | 831 | NPC handle 201, `NpcP5/shushan/092.dff` atomic 1; one depth-writing draw with `shusandizi7`. |
| 8 | 832 | `jz_shienei_shusanjingge.dff`, `bu 1_ss`; one depth-read `LESSEQUAL` draw. Placement, texture and mesh counts agree with the previously joined geometry 4 below. |
| 9 | 833 | Sprite emitter, `EX_luanyanzuhe1.dds`; one straight-alpha depth-read `LESS` draw. |
| 10–12 | 834–839 | NPC 201, atomics 2 and 0 across three sections; three `LESSEQUAL` head/tail pairs (3,414, 2,046 and 1,446 indices per draw, respectively). Heads write depth; tails do not. |

Two retained retail main traces identify player ordinal 17 and role 592
ordinal 1 as immediate (`0x22000000`). Role 592 matches NPC 201's model
and placement (native `[4531, 5.208984375, 2492]`, Vulkan
`[4531, 5.208833, 2492]`); its ordinal 3 is also immediate, and ordinals
0 and 2 replay in the same skin packet. The three Vulkan split sections
thus correspond to two native replay callbacks, not three queue
producers. The traces establish callback phase, not per-material native
draw expansion or split state.

The sprite draw's bound translation
`[4625.4560546875, 21.765457153320312, 2497.45458984375]` matches exactly
one sorted rigid arrival in each of 24 main flushes in both the
neighbor-sphere and offset-sphere traces. That arrival uses an identity
basis, a zero local sphere center, flags zero and submitter `0x53a8b0`;
its key is `279.4852294921875` and its zero-based replay slot is 50 in
all 48 samples. This is placement and queue evidence, not a native
texture, device draw or particle-expansion join, and it does not
identify a direct append.

The retained native skin-state probe samples `DrawIndexedPrimitive`
only while a skin callback is active and caps unsequenced samples at
eight per role, phase, and ordinal. It cannot establish that the rigid
sprite or buildings issued no draw, or that a main skin callback's
material expansion was complete. A parity capture needs an ordered
main-pass draw stream that also covers non-skin submissions, with queue
slots attached during the flush and immediate draws identified separately.

The session capture script now has a PAL5-only `--main-replay-device`
mode. It samples up to two eligible main flushes and records all four
D3D9 primitive draw methods in call order, the active replay slot (or
no slot), stage-zero texture identity, and depth/alpha state. Use its
queue inputs and order to reject partial flushes before interpreting
zero-draw slots. The mode also records pre-flush device submissions
from the main NPC and player producers (return addresses `0x822473`
and `0x822489`) separately from replay. This is not a capture of all
pre-flush producers. Texture addresses still need a native resource-name
join. The recorder was checked offline, not against a live retail frame.
The session checker `check-shushan-replay-device.py` validates the
arrival/flush membership and the five Shushan anchor slots before
reporting per-slot draws. It rejects unattributed submissions and
missing or failed device results rather than counting them as zero.
An empty slot in the report means no captured D3D9 draw call, not
proof that its producer had no effect on ordering.

The live PAL5 slot-27 capture `retail-shushan-device-1d74c622.jsonl`
qualified two complete main flushes at eye `[4403, 86, 2654]`.
Both produced the same 90 successful D3D9 draws across all 70 slots.
In particular, each of slots 39–49 issued a draw despite the retained
Vulkan main view having no matching device draw for those producers.
The three building slots 38–40 submitted 4, 4 and 29 primitives.
Slot 50 submitted 10 triangles with `SRCALPHA/INVSRCALPHA`,
`LESSEQUAL`, no alpha test and no depth write; the Vulkan sprite in
the retained fixture uses `LESS`. The native bound texture is stable
across the two flushes, but its resource name is not yet resolved.
These are device submissions, not proof that the off-view draws
produced pixels or that the two backends had synchronized poses.

The same native captures place role 592 atomics 3 and 1 and ten role 2
atomics in pre-flush producer calls. Slot 0 has three role 592 replay
pairs: one from ordinal 0, two from ordinal 2. Slot 51 has 16 player
draws; heads for ordinals 6, 8 and 13 disable alpha testing, and ordinal
15 uses reference 200. This is not a two-packet closed interval in the
port: native slots 39–49 cannot be treated as non-submitting, and native
immediate draws are not replay members. Keep production fallback for
this scope until the port's pass attribution and differing raster
states are qualified.

The repeat native capture `retail-shushan-frustum-a538b4e5.jsonl` and
rebuilt Vulkan capture `6f083a26` match the scene-color camera for
this placement: centered view window 0.6000 × 0.3750 and clips 10
and 5000. The Vulkan comparison uses target `ResourceId::9102` (253
draws), not the separate far-50000 target. In both native flushes
the transformed geometry bounds for building slots 39 and 40 are
wholly beyond the left plane (maximum unnormalized distances
−244.55 and −43.23); slot 38 is the positive control at +42.50.
For slots 41–49, the authored particle envelopes remain behind the
eye even after padding for spawn, travel and card extents; the
smallest clearance is 57.09 world units at slot 44. None have a
matching Vulkan scene-color transform; the slot-50 control matches
event 3743. These bounds explain why omitting those 11 device draws
is consistent with the matched view. The emitter calculation is an
authored envelope, not a readback of native particle vertices.
None of these results license removing the producers from the
queue or bypassing the sprite and skin raster-state differences.

The opt-in Shushan control now shares Shenjiang's role-2 replay
alpha policy. In rebuilt Vulkan capture `2371c81d`, only ordinals
6, 8 and 13 change split heads from tested `>=250` to untested;
the tails and other draw states remain unchanged. The strict
control `e697da84` rejected the span, relocated zero members and
retained the baseline draw membership and raster states. These
are separate launches, so they do not prove equal posed sort
order. Ordinal 15 was not an alpha-reference gap: RenderDoc
read `199.5/255` from its Vulkan material uniform, implementing
the native `>=200` cutoff. Sprite depth and complete production
queue attribution remain separate gates.

`YAOBOW_PAL5_SHUSHAN_SPRITE_DEPTH_PROBE=1` is an independent Vulkan
control for original PAL5 Shushan node 77, role 11063, particle 1400.
It changes only that emitter's depth comparison, not replay ordering.
Captures `b958c2d6` (off) and `73951eb7` (on) each contain 253
scene-color draws. The matching sprite remains event 3743 with 54
indices, depth writes disabled, and the same camera, transform,
cull and blend settings; `LESS` changes to the observed native
`LESSEQUAL`. The other draws' raster-state counts are unchanged.
These are separate launches, not a same-pose pixel comparison.
The source of the native depth state (set by the sprite or inherited)
is not yet qualified; the control is not a production particle rule.

Slot 53 is the sibling attachment on node 76 (also role 11063,
particle 1400), at `[4434.02246, 24.76627, 2494.96655]`. It arrives
before node 77 but replays after the marker at slot 52. In all four
complete device samples, slots 50 and 53 bind the same native texture
and use the same active depth, alpha, blend, and cull settings. Their
stored alpha references differ, but both tests are disabled. The probe
now covers both nodes. The same-build Vulkan captures `e4d2e258` and
`9a3c0a1c` have 253 scene-color draws each. Both 54-index sprite
draws switch from `LESS` to `LESSEQUAL` with depth writes still off,
the same camera and model transforms, and unchanged blend/cull settings.
All other draws retain their raster-state counts.

For the same retail placement, the role-2 immediate draw sequence is
`[17, 14, 12, 10, 7, 5, 3, 2, 1, 0]`. In the rebuilt Vulkan baseline
`6f083a26`, the corresponding atomics appear in order
`[1, 2, 5, 14, 0, 3, 7, 10, 12, 17]`; the cutout subset also uses
`LESS` while the sampled native draws use `LESSEQUAL`. This difference
is pre-replay and must not be hidden by treating those atomics as
queued entries. The baseline trace does not show whether correcting
the immediate sequence changes color/depth for this snapshot.

With `YAOBOW_PAL5_SHUSHAN_MAIN_IMMEDIATE_PROBE=1`, capture `0d2edaab`
joins all ten role-2 immediate Vulkan draws to retail by atomic ordinal
(events 3669–3720). Their order matches retail, with `LESSEQUAL` depth
tests, depth writes enabled, the six `>=200` tests, and the other four
draws untested. The baseline and control have identical scene-color
camera uniforms and 253 draws each. The 16 role-2 replay draws retain
their membership and raster-state multiset. The control is off by
default and does not qualify NPC/player phase ordering, the combined
replay stream, or same-pose color/depth output.

The same capture resolves the NPC 201 / native role 592 immediate draws
by their clump placement and exact triangle index sequences (renumbered
by first vertex reference). Vulkan events 3638 and 3732 match
`NpcP5/shushan/092.dff` atomics 3 and 1, respectively. Their 156 and 72
list indices correspond to 52 and 24 nondegenerate triangles; the
source strips account for retail's 97 and 27 submitted primitives
including degenerate connectors. In both complete retail frames in
`1d74c622`, the NPC draws occur in order 3 then 1 before the player
callbacks. In `0d2edaab`, the player block sits between them.

NPC atomic 3 is an opaque `LESS` draw in Vulkan but an untested,
blended `LESSEQUAL` draw in retail, with depth writes enabled in both.
Atomic 1 has depth-writing `LESSEQUAL` and an alpha test in both;
retail uses `>=200`, whereas Vulkan uses its material cutoff rather
than an explicit immediate reference. Neither NPC atomic belongs in
the reconstructed replay packet.

`YAOBOW_PAL5_SHUSHAN_COMBINED_IMMEDIATE_PROBE=1` stages the two NPC
draws and ten player draws together in the main cutout phase. It admits
the attributed opaque NPC draw and checks every rank and material
before modifying any bucket. In `a8bc68b0`, the twelve form one
consecutive block: NPC 3, NPC 1, then the ten player atomics in retail
order. NPC 3 now blends with `LESSEQUAL`, depth writes, and no alpha
test. NPC 1 uses the explicit `>=200` test. The matched scene-color
target still has 253 draws, and the 16 role-2 replay draws retain their
membership and raster-state multiset. The one-unit camera offset in
`80800bc8` stages zero. This does not qualify the other immediate
producers, same-pose pixels, or production replay sorting.

The seven intervening entries therefore expand to ten Vulkan commands
before player replay resumes at command 840. The closed-span fallback
protects real work from other owners and callback phases; these
attributions do not make the span eligible for production replacement.

The Vulkan main-view ordering handoff sits after legacy ordering and
before grouped atomics are flattened for recording. A scene preparer
may supply a full permutation of surviving draw groups, projected
from its live queue after all submissions, including those outside
the view, have been evaluated. Missing, duplicate, out-of-range,
or cross-phase entries leave the entire legacy order intact.
This hook changes neither culling nor raster state and does not
reorder auxiliary mirror draws. The PAL5/PAL5Q scene preparer can
accept an explicit queue source and invoke it for each main view.
That source must supply the complete producer stream in submission
order; the surviving draw groups are only used to identify payloads.
The stream supplies initial comparison keys and explicit rigid, skin
or append submissions. Evaluation uses the current camera, rigid
atomic world transforms and the qualified skin lead placement. Aliased
entries share their updated keys inside the view; an unsupported lead
or placement rejects the entire stream instead of substituting a posed
bound or carrying partial key writes to another view.
The handoff is available by default without a probe or environment
switch. No production publisher is registered yet, so normal scenes
do not use the retail queue permutation. Qualifying retail visibility
and reflection admission is separate from applying the main-view
ordering hook.

The PAL5/PAL5Q queue can project its drain onto that handoff by
live entity identity and render-object index. Empty payloads
still participate in insertion, so a hidden submission can
publish a key without producing a Vulkan draw. Projection declines
if a surviving draw is unmatched or claimed more than once.
The loader also exposes a live skin-packet point for the
identity-root modelling path: the authored and live root are
identity, the skin draws use modelling space, and the draw's
world matrix agrees with the live container matrix. It takes
the translation from that matrix, never from posed vertices,
asset names, or actor IDs. Other placement paths remain
unqualified.

Ordinary split-alpha weighted draws in the main view now use that
qualified packet point with Vulkan's existing distance comparator.
Unqualified draws, auxiliary views, and the explicit Shushan centroid
control retain the centroid. Water selection and visibility are
unchanged, so this does not remove the posed-bounds scan yet.

A separate indoor Shushan capture traced three sorted rigid atomics to
geometries 4–6 of `Model\BuildingP5\shinei\shushan\jz_shienei_shusanjingge.dff`.
Each had a unique authored match on vertex count, triangle count, local
position fingerprint and base texture. Their authored morph-zero centers
also matched the live atomic local spheres exactly. The queue reference reproduced
all 1,610 slots and all 1,196 rigid centers and keys in the 23 complete
main flushes; it excluded the flush already in flight at attach.
Geometry 4's six local positions matched the bound Vulkan input at
indexed event 3784 in both `efc33232` and `805cdf50` (12 indices,
maximum index 5). This joins one nonzero-center native sort source to
actual Vulkan geometry; it does not establish a draw join for geometries
5 and 6.

Geometry 4's native local sphere center was approximately
`[113.774, 47.791, -85.473]`. Both engines used the same 1.2 scale basis,
but their captured translations differed: native
`[4418.733, 33.064, 612.836]`, Vulkan `[4421.175, 45.657, 623.798]`.
Transforming the local sphere with the bound Vulkan matrix yields
`[4557.703, 103.005, 521.231]`, about 180.14 world units from the
frame origin. The native reference reproduces the captured world
center `[4555.262, 90.413, 510.269]` on the native matrix. The differing
placements preclude a bit-identical cross-engine key comparison here;
this qualification does not make the draw eligible for production
queue replacement or change admission.

Across both retained sphere traces, the Rust queue reproduced all
3,290 slots from raw arrival in 47 complete Shushan main flushes. One
additional offset-sphere flush started before attach and was excluded.
The same five attributed producers occupy the following zero-based
positions in every complete flush:

| Producer | Arrival | Replay |
|---|---:|---:|
| Building geometry 4 | 5 | 38 |
| Marker (`EX_RMjiantou`) | 8 | 52 |
| NPC role 592 packet | 9 | 0 |
| Player role 2 packet | 10 | 51 |
| Rigid entry at the sprite emitter transform | 42 | 50 |

The NPC packet's `0x16020000` flags put it in the priority lane ahead
of these ordinary entries; its immediate callbacks are not part of
that slot. Another 11 sorted rigid entries occupy slots 39–49, with
the same centers and flags in both runs. Slots 50–52 are adjacent,
but the interval that includes all five attributed entries spans
slots 0–52 and contains 48 other entries. The sixteen direct appends
are at 54–69 even though some arrive before later sorted insertions.
These are producer counts, not visible device-draw counts. The
captures did not exercise a live key alias or an append with a
nonzero key. The known owners of the Vulkan gap do not by themselves
define a complete native replay interval: unjoined entries need
view-specific admission evidence, not removal from the input stream.

The nine ordinary rigid entries at slots 41–49 now join the authored
`sn_shushan_0_0.nod` placements uniquely and bit-for-bit in all 47
complete flushes. Slot 50 joins node 77 by the same test. The matching
`role_02.bin` records each attach one kind-2 particle to socket `[@1]`
with zero offset; the two referenced DFFs have identity frame bases
and zero frame translations, and all ten map nodes are unrotated and
unit scale.

| Replay slots | Node IDs in replay order | Model role / particle ID | Authored atlas |
|---|---|---|---|
| 41–43, 47 | 86, 85, 87, 88 | 11990 / 2900 | `EX_luanyanzuhe1` |
| 44, 50 | 80, 77 | 11063 / 1400 | `EX_luanyanzuhe1` |
| 45–46, 48–49 | 91, 90, 89, 92 | 11996 / 2903 | `EXM_shujian09` |

For Yaobow's standard billboard update, bounding the spawn box,
maximum lifetime travel, and half the maximum billboard diagonal
gives padded radii of 62, 302 and 81 world units, respectively. All
three records have zero acceleration. At the recorded main camera,
even the nearest of these nine off-view envelopes (slot 44) ends
57.10 units behind the eye. This is a geometric exclusion for those
particle vertices in this view, not evidence that the renderer culled
each command or that retail did not submit it. Their native key
publication was observed and must be retained. The slot-50 join now
also has authored texture provenance: particle 1400 resolves through
UV entry 10171 to the atlas bound by Vulkan draw 833. It still lacks
a native device draw or expansion join.

Replaying the retained Vulkan frame `45931114` examined all 255 indexed
draws to the main-color target; every draw had a bound model matrix.
None matched the nine off-view emitter transforms. Slot 50's transform
matched **two** commands. Event 3795 is the particle sprite: 54
indices, no depth writes and blending. Event 3669 is the emitter's
opaque parent, geometry 1 of role 11063's `EXM_bangding.dff`, with
36 indices, depth writes and no blending. The same geometry submits
from neighboring node 76 at event 3665. At both events, decoding the
768-byte vertex buffer with its uploaded 32-byte stride matches all
24 authored positions in order and all 12 oriented triangles. The
bound no-light pipeline instead fetches with a 20-byte stride,
reading normals and UVs as positions after the first vertex. That
explains why the original position fingerprint, which used the
pipeline stride, missed the source geometry.

The loader uses the unlit fallback for this textureless material
but still packs the supplied normals into the vertex buffer. This
is a separate layout defect, not evidence that the opaque box is a
native replay command.

In both owned games, `sn_shushan` nodes 76 and 77 reference role 11063
at the same positions, and that role resolves to a byte-identical DFF.
Geometry 1's atomic uses frame `[%]box` and its textureless material
also carries `[%]`. Both games map `%` to `0x40000000`.
The common predicate (PAL5 `0x697300`, PAL5Q `0x698550`) rejects this
flag in ordinary mode; in alternate mode it requires `0x80000000`,
which this atomic lacks. Direct rigid submission exits on rejection
at PAL5 `0x53a740` and PAL5Q `0x53ae80`; the world callbacks also
filter it at `0x738483` and `0x739ed3`, respectively.

Yaobow omits these atomics when loading PAL5-family static map props,
without removing frames or changing the textureless fallback.
The neighboring `[@1]box01` emitter socket and its sprite are not
classified as percent helpers. Atomics with both admission bits are
not removed by this rule because they can render in alternate mode.

In the matched PAL5 Vulkan view `3c3b882f`, neither node emits an
opaque helper command. Both still emit 54-index sprites in the same
relative order (77, then 76), with `LESS`, depth writes off, blending
on, and byte-identical atlas data. This verifies the PAL5 submission
change; it does not fix the generic textureless vertex layout or
establish retail sprite device parity.

The same replay recovered all six authored positions of building
geometry 4 at event 3789. For slots 39 and 40 (geometries 6 and 5,
respectively), no command matched the native geometry fingerprint.
Even pooling indexed vertices from draws with the known building's
scale and X/Z placement found none of their local positions at a common
Y offset. This rules out their straightforward submission or batching
at that placement in this capture.

A follow-up held the scene paused at the same eye and captured the
original view, a view aimed at the building, then the original view
again (`c6470e7a`, frames 174/213/252). Both original views issued only
geometry 4 (event 3784). The centered view issued all three authored
vertex fingerprints to the same main-color target: geometries 4, 6
and 5 at events 4814, 4818 and 4823. Geometry 4's bound model matrix
was unchanged in all three views. Using the centered draws' bound
model matrices and the original draw's bound view and projection,
the maximum left-plane clip margin over the world AABB was `+73.37`
for geometry 4, `-405.07` for geometry 6 and `-69.51` for geometry 5.
All three margins were positive when centered. The two missing
geometries are therefore registered and renderable, but are outside
the original Vulkan view's left plane. This does not establish
whether retail issues their device draws after draining the queue.

The 37 earlier rigid slots (1–37) are also accounted for at the
placement or asset level. Across the same 47 complete flushes, 30
slots match a unique authored indoor node by exact frame translation.
They correspond to 24 nodes; six nodes each produce two distinct
slots at one origin.

| Replay slots | Authored roles at their placements |
|---|---|
| 1, 9, 33–34 | 11809, the stele effect DFF |
| 10, 18, 23, 25, 31–32 | 11063, particle 1400 |
| 11–12, 16–17 | 10387, two particle attachments (2829, 2830) per node |
| 13–15 | 11990, particle 2900 |
| 19–22, 26–29 | 11847, two particle attachments (2504, 2505) per node |
| 24, 30, 35–37 | 11777 (particle 2182), 11834 (path effect DFF), 11995 (particle 2902), respectively |

Slots 2–8 have no exact map-node match. They share X/Z `(546, 2232)`
with the recovery-point object's captured Yaobow root (NPC handle
150, model 11753). Every native atomic local sphere center matches a
first morph target in `EXY_huifudianxiaoguo02/03/05/06.dff`, roles
11756–11759, across all 47 samples. In replay order those are
`03:0`, `03:0`, `02:0`, `05:0`, `05:0`, `06:0`, `03:1` (suffix and
zero-based geometry).

PAL5's `shushanshinei.lua` creates template 3049 as handle 150 at
`(546, 2232)` and calls `npc.CreateSE(150, 2259)`; an alternate branch
uses template 4028/handle 61 and the same effect and position. Both
templates use model 11753. Authored SE 2259 in both games starts the
same six model and four particle children immediately. Against the
retail instance's base Y of `4.046875`, all 47 complete flushes give
the exact model-child offsets `15, 15, 10, 1, 35, 20, 15` for
slots 2–8. Roles 11758 at offsets 1 and 35 are two separately authored
children. Role 11757 is one child with three atomics: comparing their
frame bases to its geometry-1 atomic disambiguates the two geometry-0
atomics by their relative yaw of −120° and +120°. The authored frame
and geometry assignments give atomic ordinals `2, 0, 1` for slots
`2, 3, 8`, respectively.

The turned Vulkan view in `9f19cd87` submits all seven model-effect
draws. Bound vertex positions, child offsets and relative atomic bases
join the draws to native source slots `8, 5, 4, 7, 6, 2, 3`, in Vulkan
device order. The original retail eye differs in direction, so the two
sequences establish source identity, not a same-view order comparison.
Neither original-direction capture in the same paused bracket issues a
draw at the recovery placement. The stock Yaobow run reports playing
the six model children and
skipping four non-model children (particles 2174, 2175, 2218 and
2219); those are not part of this seven-draw join. The particle rows
use `SRCALPHA/ONE`; 2174 is a box emitter and the other three use
the external spline-pointlist shape. Both SE records request follow
and stop-and-drain, but PAL5 sets the full-matrix flag on these
children whereas PAL5Q clears it. The serialized difference is not
a live particle-parity result.

The two later device captures have the same camera and the same raw
recovery-atomic arrival order, but their live keys produce different
replay orders within slots 2–8. For the three atomics arriving at
indices 11–13, `1d74c622` replays 13, 12, 11; `a538b4e5` replays
12, 11, 13, with 11 and 13 tied. All other slots retain the same
arrival-to-replay mapping in the four device-sampled frames. The
Rust native-key reference reproduced all 3,360 slots in the 48
complete flushes from those traces. A runtime stream must sample the
current transformed spheres, even off view; replaying a fixed slot
roster from either capture would be wrong.

Paused actor snapshots now include the static-mesh sphere center in
local and world space, independently of draw admission. In the
single-process camera bracket `5bf2d3b0`, NPC 150 exposes the same
seven recovery-effect spheres and world transforms in all three views,
with main transparent bucket membership `0 / 7 / 0`. Their local
centers bit-match the seven native sources in slots 2–8; the unique
nearest world centers are within 0.051 world units in the independently
posed native trace. This qualifies the live geometry input on the
port side, not retail arrival order or a runtime queue source.

With rigid source capture enabled, paused bracket `4bd0f5cf` joins
each recovery mesh by serialized DFF identity, local sphere and live
placement, rather than by equal centers alone. Five model children
contribute here, including one three-atomic DFF. The seven replay sources are
`03:0`, `03:1`, `03:2`, `02:0`, `05:0` (offset 1), `05:0` (offset 35),
and `06:0`, in native arrival order 11–17 in the matched trace. The
captured port tree traverses these seven in that order, with the same
source identities and `0 / 7 / 0` main bucket membership across the
camera bracket. This is a fixture observation, not a general rule
that scene-tree traversal reproduces native submission order.

All seven report authored flags `0x24000000`; the native effect
manager sets `0x01000000` on the six additive atomics. Only `02:0`
retains `0x24000000` and uses `SRCALPHA/INVSRCALPHA`; the other six
use `SRCALPHA/ONE`. The difference does not change the queue priority
bit. Preserve live flags separately from serialized identity.

The paused `shushan_recovery_replay` audit now sources this block from
the active mounted SE 2259 children, publishes all seven live keys to
`AlphaQueue`, and projects admitted draws only after replay is built.
Capture `a00c4e30` bit-matches all seven distances and flags and matches
native order in the sampled `a538b4e5` frame. Turning with the same eye
changes survivor count `0 / 7 / 0` without changing arrivals or replay.
Moving the eye from Z 2654 to 2600 with the pose frozen moves local
arrival 0 ahead of 5 and 6 even though all seven remain off-view.
Restoring the eye restores all keys and order. The audit neither
reconstructs the surrounding producers nor changes the draw buckets.
In capture `a80991a0`, four batches of 12 fixed steps left the sampled
replay unchanged; the live crossing above is camera-driven, not pose-driven.

The two retained device traces also pin down the surrounding arrival
order. In all 48 complete flushes, 41 sorted rigid arrivals match a
unique `.nod` record by exact frame translation. The first five are
records 67–71; the later 36 visit nondecreasing record indices, with
two consecutive arrivals for each of the six paired nodes. The earlier
batch visits later records before the second batch restarts at record
56, so a single traversal by `.nod` index (or by node ID) is not the
native arrival rule.

The same flushes place the sixteen direct appends at arrivals **18–24,
40, 47–49, and 65–69**, in zero-based order. They drain at slots 54–69
without changing their relative order. Their observed comparison
distances are zero and none shares a key with another entry in these
flushes. Across the four device-sampled flushes, each append emits one
successful indexed triangle-list draw: `SRCALPHA/ONE`, `LESSEQUAL`,
depth test on, depth writes and alpha test off, D3D9 cull mode `CW`.
Normalizing textures by first use within the append lane gives labels
`A B C C B B C D D D D A E F G G` in all four frames. Triangle counts
change even between two frames at the same camera. Do not use the
index count as a stable append identity or the texture class as an
instance ID.

The live particle-manager capture `225623` joins all 16 append
producers by descriptor particle ID (`+0x08`), submitted atomic, and
its frame origin. The probe reads the same descriptor on both calls
from the manager (`0x6618c7` append, `0x6618dc` sorted); it does not
deduce resource identity from the device texture pointer. All 52
particle children (36 sorted and 16 appended) retain distinct live
identities and the same resource/placement assignments across 24
complete main flushes. The 16 append calls use descriptor kind 0 and
selector 1, with distance bits zero before and after the call.

| Arrival(s) | Authored owner | Particle IDs in arrival order |
|---|---|---|
| 18 | Node 98 | 2832 |
| 19–20, 21–22, 23–24 | Nodes 48, 49, 50 | 2594/2595, 2595/2594, 2594/2595 |
| 40 | Node 75 | 2159 |
| 47–49 | Nodes 83, 82, 84 | 2901, 2901, 2901 |
| 65 | Node 99 | 2832 |
| 66–69 | NPC 150, mounted SE 2259 | 2174, 2175, 2218, 2219 |

The last four origins match the recovery point plus the authored
Y offsets `35,35,8,30`. All four issue device draws at the matched
retail view (slots 66–69); Yaobow currently skips these children.
That is missing replay membership and draw expansion, not a sort
key discrepancy. Do not ignore these slots or substitute the seven
already joined rigid meshes for them.

The paused Vulkan bracket `9f9a1b0f` finds no draw at the four
2159/2901 attachment origins in either matched view. Turning toward
the 2901 group admits all three at their exact retail origins, in
Vulkan order **82, 84, 83**. They share bound atlas bytes and use
`SRCALPHA/ONE`, `LESS`, no depth writes and no culling. Their native
append order in the matched retail view is **83, 82, 84**, with the
raster state noted above. This identifies the port instances and the
legacy order in the turned view; it does not establish a same-view
order or pixel mismatch. The node-75 draw is not yet positively
joined in a turned view.

All four `Particle.tb` payloads and the three referenced
`Model\spline` files are byte-identical across the two titles.
The particle's stored sprite ID is one higher than the UV-list key.
Each resolved UV entry has one frame, under `Texture\Effect\LHuiling`:

| Particle | UV key | Atlas | Primary emitter shape | Source triples | Emission samples |
|---|---:|---|---|---:|---:|
| 2174 | 10036 | `EX_fsshuxian02` | Standard box | — | — |
| 2175 | 10201 | `EX_shazi` | `EXY_huidianquxian.rws` | 179 | 50 |
| 2218 | 10063 | `EX_luanyan2` | `EXY_huifudianquxian01.rws` | 55 | 30 |
| 2219 | 10063 | `EX_luanyan2` | `EXY_huifudianquxian02.rws` | 49 | 30 |

These `.rws` files each contain a named `0x29` group, a `0x0c`
spline chunk, and an empty `0x2a` group end. The spline payload
has its triple count at `+0x20`, form `1` at `+0x24`, then exactly
that many finite XYZ triples from `+0x28`. The retail point-list
initializer (PAL5 `0x65d354`, PAL5Q `0x65e134`) does not emit these
triples directly. It loads the primary filename at disk `+0xe0`
and builds the requested count from disk `+0x104`. It evaluates
the spline at the sample index times the single-precision reciprocal
of that count, not the reciprocal of count minus one. The three
profiles select sampler mode 1 and request a direction at every
point (`0x65d464`–`0x65d4e4` / `0x65e244`–`0x65e2c4`).
The separately gated secondary-spline motion branch is not the
point-list initializer. In particular 2219's filename at `+0x114`
is not its primary emission shape even though it points to the same
file as 2218's primary shape. Do not feed the serialized triples
directly into the box emitter or share the point list just because
the atlas is shared.

Yaobow now decodes the kind-3 spawn, mount and retirement fields,
preserving each particle child's ordinal in the mixed child stream.
The particle-table reader exposes the primary spline filename and
sample count without enabling shape 3 in the existing billboard
loader. The grouped `.rws` decoder returns finite open-form
interpolation knots. The new readers were checked against both owned installations:
all four children retain the title-specific mount mode, and the three
spline files decode to 179, 55 and 49 knots. Playback is
unchanged.

For open splines, PAL5 `0x4080c0` calls `0x406750` to fit one
control per knot, then reflects the second and penultimate controls
across the ends of the control sequence. The fitter uses a window of
up to ten knots, centered on the target and clamped at either end.
Every observed coefficient for widths 4–10 agrees with solving the
cubic interpolation system: diagonal 4, adjacent weights 1 (doubled
at the reflected ends), and right-hand side scaled by 6. Yaobow
generates the coefficients rather than embedding the retail tables.

The mode-1 sampling path reaches PAL5 `0x406fa0` with selector `0x0a`.
It scales the normalized time by `control_point_count - 3`, selects
four consecutive controls, and linearly interpolates adjacent
weight-table entries on a 256-subdivision grid. The four live position
tables agree within `2.0e-8` with the uniform cubic B-spline basis;
the four derivative tables match its analytic derivatives at the
same grid points. Retail normalizes with the quantized reciprocal
square root at `0x45b930`, falling back to `(0, 1, 0)` for zero.
Across all 110 cached PAL5 samples, the Rust fitter and sampler differ
by at most `3.4e-6` world units per position component and `1.05e-4`
per direction component. Rust uses ordinary normalization, so the
directions are not bit-identical. Both titles' assets yield identical
Rust samples.

The primary point-list emit callback is `0x49fdb0` in both titles.
The three recovery profiles enable directions and random selection
(disk `+0x108` and `+0x10c`); disk `+0x110` initializes the cursor to
one, but random mode never uses it. Live PAL5 property reads confirmed
these settings by matching both cached arrays for each emitter.
The cursor branch reads the current index, then advances and wraps;
the random branch takes a fresh signed generator value, scales it by
`2^-32`, adds `0.5`, and truncates after multiplying by the sample
count (`0x49ff49`–`0x49ffd0`). The generator advances for either mode.
Do not substitute a modulo index or use the sequential cursor for the
recovery profiles.

One selected index supplies both the position and direction. The
callback adds independent signed jitter to the local position axes and
transforms the result as a point (`0x49ffd0`–`0x4a00d2`). It adds
independent direction biases, normalizes, transforms as a vector
without translation, then scales by base speed plus signed speed bias
before writing velocity (`0x4a00d5`–`0x4a02a0`). The two retail
binaries use the same operation sequence. This traces the spawn
callback, not a live particle-by-particle Vulkan comparison.

`YAOBOW_PAL5_SHUSHAN_RECOVERY_PARTICLE_PROBE=1` enables the four
mounted emitters for unscaled SE 2259 on NPC 150 in original PAL5
`sn_shushan`. It loads all four templates before creating any emitter.
Live particles keep their world-space spawn positions when the mount
moves; ending the effect stops emission and lets the remaining
particles finish. The probe uses the existing billboard batch and
particle clock, not a retail-identical particle simulation or draw
expansion. It does not publish queue entries or enable production
sorting, and leaves PAL5Q and default playback unchanged.
Turned Vulkan capture `7c339579` admits four indexed `SRCALPHA/ONE`,
`LESSEQUAL` draws with the authored recovery offsets. The draws are
2218, 2175, 2174, 2219 in Vulkan submission order; the two 35-unit
emitters are distinguished by 128x128 and 64x64 atlas bindings.
Both use 600 indices; the 8- and 30-unit emitters use 1,650.
These are full batch capacities, not counts of live particles. The
capture disabled raster culling and did not implement native append
scheduling. The turned view is not a same-view raster or replay comparison.
The corrected probe also loaded all four templates at the matched
camera, but RenderDoc could not replay either matched-view capture, so
those captures could not establish admission.

The paused Vulkan main-bucket audit `d62ae158` established admission
without RenderDoc. In emitter ID order (2174, 2175, 2218, 2219), live
counts stayed at 25, 28, 95 and 113 with identical origins and all four
still visible and emitting. The matched, turned and restored cameras
admitted 0, 4 and 0 draws respectively. The turned order was 2218,
2219, 2175, 2174, with additive blending, less-equal depth testing
without depth writes, and no culling. This records bucket membership
and material configuration, not device execution or pixel equivalence.
The mounted probe now uses the existing index buffer's live quad prefix
instead of submitting its full capacity. Paused audit `0dc570bd`
again measured 0/4/0 admissions, with 26, 26, 99 and 107 live particles
and 156, 156, 594 and 642 indices in ID order in the turned view.
RenderDoc rejected the separate turned capture `45917d53` as corrupt;
the new counts are verified at the Vulkan bucket boundary, not by
device replay. Stock emitters are unchanged.

The retail PAL5 PTank indexed path fills its shared buffer with
`[0,1,2,0,2,3]` per quad (`0x4269bc`–`0x426a22`) and draws two
triangles per live particle (`0x4266a5`–`0x426732`). Its camera-basis
setup negates the RenderWare frame's right axis and keeps its up axis
at zero rotation (`0x429d83`–`0x429e9e`). The rotating billboard writers
emit bottom-left, bottom-right, top-right, top-left in that screen basis
(`0x427f84`–`0x428090` and `0x428753` onward). The matched retail camera
trace confirms that the negated frame-right vector points screen-right.
Yaobow keeps its existing top-left-first vertex and UV storage but
indexes the mounted probe as `[3,2,1,3,1,0]`, retaining the retail
counterclockwise winding and bottom-left/top-right diagonal after
the effect shader's Y flip and the positive-height Vulkan viewport.
With Vulkan's counterclockwise front face this uses back-face culling,
the equivalent of rejecting clockwise triangles. This change is scoped
to the four mounted probe emitters. A headless Vulkan readback matches
the RGBA output of the unculled legacy quad for the same rotated test
billboard. Live audit `53d4b9bc` retains 0/4/0 admissions and reports
`Back` on all four turned draws, with six indices per live particle.
Neither check qualifies the particle simulation, native append order,
or retail color/depth output.

In all 24 complete retail PAL5 flushes of `225623`, arrivals 18–65
are the 48 kind-2 map attachments in serialized `.nod` record order,
then role attachment order. Node IDs are not monotonic; node 49 also
authored its `2595,2594` pair in that order. The 48 arrivals include
36 sorted submissions and 12 direct appends. Earlier `.nod` matches
in the interval are rigid producers, not members of this particle lane.
The four mounted SE particles follow this lane.

The loader removes the four-byte record kind before passing the
body to the emitter constructor. PAL5 `0x659256`–`0x65925c` and
PAL5Q `0x65a036`–`0x65a03c` copy body `+0x250` (disk `+0x254`)
to emitter `+0x4c`. In retail PAL5 the manager rejects descriptor
kind 2 and a nonpositive live count before queueing. Its argument
zero also requires emitter `+0x50` (copied from disk `+0x264`);
the captured main lane uses argument 1 and bypasses that check.
At `0x6618b3` a nonzero `+0x4c` selects direct append; zero
selects sorted insertion. Neither blend mode nor atlas selects it.
All 864 sorted map samples have zero local/morph centers and an
identity frame basis: the sort point is the frame origin, not the
quad bounds. The existing RenderWare-rounded distance calculation
reproduces all 864 stored keys bit-for-bit; none set priority bit
`0x20000`.

The opt-in paused Yaobow audit `de38bb81` matches all 48 source
identities and selectors in that order. The 47 instantiated emitters
are live and match the retail origins bit-for-bit; all 35 available
sorted distances match too. Only nodes 76 and 77 appear in the
matched Vulkan main transparent bucket. The missing emitter is
`.nod` record 66 / node 64 / role 11777, attachment 0, particle
2182, a sorted submission in retail. Its box profile has one atlas
frame, but its authored interval `0.05` and bias `0.10` violate the
port's strictly positive minimum-interval guard for catch-up emitters.

The retail standard emitter advances its clock in the begin-update
callback (`0x498500`–`0x498514`), dispatches the emit callbacks once
per update (`0x493584`–`0x4935ed`), and emits when current time reaches
the deadline (`0x496821`–`0x496838`). The end-update callback
(`0x498600`–`0x498696`) schedules the next deadline from the current
time plus the authored interval and signed bias, without a clamp.
A negative sample leaves the next update immediately eligible; it
never starts a same-update catch-up loop. The single-frame PTank takes
its capacity from the same field used for batch allocation (`0x65c959`,
`0x65d0b1`–`0x65d0b8`), which is 100 for particle 2182.
`YAOBOW_PAL5_SHUSHAN_SPRITE_TIMING_PROBE=1` opts just this original-PAL5
attachment into the once-per-update clock and tank capacity. Other
emitters retain the existing guard and scheduler. This is a replay
producer probe, not particle clock, seed history, or pixel parity.

With the timing probe enabled, paused audit `e5721934` reports
particle 2182 live with 74 particles and a bit-exact retail distance
of `3507.760498046875`. Its origin matches retail and it still has
no main transparent draw at the matched view. All 48 map emitters
are live, and their origins, selectors, and 36 sorted keys match.
Reconstructing the map-only queue from that snapshot agrees with
the map projection of all 24 native flushes, including ties and
12 appends. This comparison does not yet splice the map arrivals
into the full mixed stream. The timing probe remains off by default.

#### Leading rigid replay arrivals

Paused audit `5cde4c5c` joins the nine leading native rigid arrivals
in `225623` to live Shushan map roots and DFF atomics. The retail
role tables resolve 11809 to `EXY_shibei_xiaoguo01.dff`, 11834 to
`EXY_qigong_daolu01.dff`, 3324 to `jz_shienei_shusanjingge.dff`,
and 10132 to `EX_RMjiantou1.dff`. The building role path agrees with
the independent native geometry fingerprints. The audit captures the
roots before Vulkan draw filtering and compares authored flags and
local sphere centers, not just nearby frame origins.

| Arrival | Map record / node | DFF clump:atomic:frame:geometry | Native replay slot | Last Vulkan main transparent bucket |
|---:|---|---|---:|---:|
| 0 | 67 / 65 | `0:0:1:0` | 1 | — |
| 1 | 68 / 69 | `0:0:1:0` | 34 | — |
| 2 | 69 / 67 | `0:0:1:0` | 9 | — |
| 3 | 70 / 68 | `0:0:1:0` | 33 | — |
| 4 | 71 / 70 | `0:0:1:0` | 30 | — |
| 5 | 2 / 1 | `0:4:6:4` | 38 | 8 |
| 6 | 2 / 1 | `0:5:7:5` | 40 | — |
| 7 | 2 / 1 | `0:6:8:6` | 39 | — |
| 8 | 46 / 43 | `0:0:2:0` | 52 | 19 |

Local sphere bits, authored flags and replay slots agree in all 24
native main flushes. The five stele/path arrivals also match frame
origin and sort distance bit for bit in every flush, despite having no
Vulkan main transparent draw. The building and animated marker fail
the placement and sort-distance bit comparison. In this sample the
building's candidate distances are about 10.5–11.0 units shorter than
retail, and the marker's is about 0.93 units longer than the first
native flush. An offline control reproduced all 70 slots in all 24
flushes, then substituted just those four Vulkan distances while
retaining native arrival, flags and every other key. No slot changed.
This tests sensitivity at the matched view only; it does not qualify
the transforms, a camera crossing or a fully live mixed queue.
The three building atomics and marker remain distinct entries. The
runtime audit changes no queue admission, draw state or order.

#### Live skin keys and combined replay control

Paused audit `bad9906f` captured both packet owners alongside the
nine map rigids, seven mounted rigids and all 52 emitters. The
stock-clone reference derived lead 0 for each clump and the native
lead flags (`0x16020000` for NPC 201/model 592 and `0x32000000` for
player role 2). The predicted immediate and replay atomic lists match
the recorded native phases in the table above. No immediate atomic
from either packet remained in the audited Vulkan transparent bucket
with the combined immediate probe enabled. This does not establish
replay command order or shader state.

Both modelling roots are identity matrices, and the live candidate
points come from the corresponding actor containers. NPC 201's
`[4531, 5.208833, 2492]` gives the same quantized key as retail in
all 24 samples. The player load calls the X/Z placement setter, so
the port fixture reports Y=0 even though the fixture save includes
Y≈5.20877. Its key is about 188.298 instead of the native 185.989;
the audit does not replace that Y with the retail value.

`check-shushan-live-mixed.py` assembled the 70 candidates offline
from that single Vulkan snapshot, using the established fixture
arrival lanes and keeping all 16 direct appends. Its reference pass
first reproduced every native slot in `225623`. With the port keys,
only off-view mounted rigid slots differed: 7–8 in 17 flushes and
3–8 in seven. Projecting each sequence onto the last Vulkan
transparent bucket retained the same six producers in all 24
comparisons (native slots 0, 38, and 50–53), without dropping off-view
key updates. The 16 append emitters were live but had no matching
port main transparent draws at this eye; this projection is not a
qualification of their retail visibility or raster. The closed-span
probe still rejected replacement on unclaimed commands. The
surviving producer order is an offline result, not a submitted
Vulkan sequence, and does not qualify ordering within either packet.

#### Direct append view and raster control

The paused camera brackets `e84c09a2`, `c4576bee`, and `8ef4cc6c`
held emitter origins and live counts constant within each run. All
16 append bounds were outside the Vulkan main frustum at the matched
view, and all 16 produced a transparent bucket draw when aimed into
view, with none left on return. None were routed to an opaque or
cutout bucket. Against the retained retail camera's forward axis,
even the nearest of these sampled Vulkan bounds ended about 287
world units behind the eye. This explains the missing Vulkan draws
without licensing omission of their queue entries. It does not
inspect the native live vertex streams or establish pixel parity.

Both `225623` device samples drew all 16 appends as indexed
triangle lists with `SRCALPHA/ONE`, `LESS_OR_EQUAL`, no depth writes
or alpha test, and D3D9 CW cull. In turned Vulkan views, the 12 stock
map emitters instead used additive `LESS`, no face cull, and full
buffer index counts. `YAOBOW_PAL5_SHUSHAN_APPEND_PTANK_PROBE=1` now
selects the already-qualified PTank winding/diagonal, `Back` cull and
read-only `LESS_OR_EQUAL` for those exact map sources, guarded by their
authored append selector and additive material. With the probe enabled
all 16 issued six indices per live particle in the tested turned
views. The same-build disabled control preserved all 12 stock map draw
states and the same camera admission. Neither probe changes particle
timing or makes the combined replay interval eligible to reorder.

#### Offline mixed replay audit

The `shushan_replay` integration test combines all 70 captured
candidates offline with `AlphaQueue`. It
validates the scoped producer roster before reporting a projection,
retains all hidden keys and all 16 direct appends, and filters to
Vulkan bucket ownership only after draining. NPC 201 atomic 2
accounts for two Vulkan sections of one native atomic; the audit
retains their bucket order within the atomic and does not claim
native section or split-pass parity. The fixtures retain the queue
inputs and historical replay outputs for the matched and crossed
views from capture `65da1cda`, in a test-local format that does not
depend on the agent's snapshot types or runtime capture code.
Run them with
`cargo test -p yaobow --no-default-features --features pal5 --test shushan_replay`.

At the matched view in `65da1cda`, the audit agreed with the independent
offline comparison: the six admitted producers have the same ordering
as all 24 native projections, despite differences in the hidden
mounted-rigid order. It claims 16 Vulkan transparent bucket entries
with no holes in the claimed interval. Moving the paused camera to
`[4403, 86, 2485]` keeps both the player packet and the marker admitted
but puts the marker before the player. On restoring the camera, the
entire audit result matched the original sample. The crossed view also
exposes two unclaimed intervening commands: player atomic 17 and
NPC 201 atomic 1. Both are native immediate callbacks, and the
matched-view-only immediate control leaves them in the stock
transparent bucket at the crossed eye. Do not treat this projection as
a safe in-place reordering across those commands.

The historical capture with the particle timing probe disabled
(`05e77471`) lacked a live emitter for node 64 / particle 2182. The
offline test recreates that omission and requires an error, not a
partial order.
The audit never mutates draw order, raster state or posed bounds.
A crossed **submitted** sequence still requires qualifying the
immediate phase at that eye and comparing device commands and output.

For SE 2259, the parent and all four particle children have zero
duration. Each child also has zero delay and repeat interval. The
child's duration expiration branch requires a positive duration
(PAL5 `0x668dfc`–`0x668e49`, PAL5Q `0x669d3c`–`0x669d89`);
one second is the individual particle's authored base life, with
a 0.2-second bias, not the emitter lifetime.

All four children disable socket lookup (`+0x1c = 0`), so the
serialized socket byte 42 is unused. The actor-bound path copies the
owner's clump-frame matrix and applies the optional owner correction
(`0x6640d1`–`0x66410c` / `0x664fb1`–`0x664fec`). At spawn both
titles add the authored Y offsets `35,35,8,30` to translation in
world axes (`0x669cef` / `0x66ac2f`, combine mode 2). Follow is
different: PAL5's full-matrix branch transforms the offset by the
sampled basis first and adds the result to that frame's translation
(`0x668f73`–`0x6690f6`). PAL5Q's position-only branch adds it in
world axes and leaves the emitter basis alone (`0x66a03d`–`0x66a094`).
For an upright unit owner the origins agree; a tipped owner can
distinguish the PAL5 spawn and follow conventions without using
the socket byte. The visibility setter runs after the follow branch,
including on updates that do not move the emitter.

SE teardown with `+0xd4 = 0` transfers retirement to the particle
manager (`0x66a506` / `0x66b4c6`). `StopAndDrain` clears the
externally-owned marker and emission bit `0x08`; it does not
delete the active particles. The manager still updates the emitter,
then admits retirement only with ownership and emission cleared and
either no live particles or no retain-live bit (`0x40`)
(`0x6616ba`–`0x6616ff` / `0x6624cf`–`0x662514`). That bit can
also be cleared by `StopAndDrain` when the internal standard-emitter
field at `+0x54` is below `0.0001`. This describes the native
retirement decision, not a measured drain time or a live capture
of these four children. Spawn selection and draw-pass membership
remain separate.

Two other commands at the same X/Z belong to the carrier and its
helper, not slots 2–8. Event 3854 matches the 26 positions of carrier
role 11753. Event 3829 matches all 24 positions and 12 oriented
triangles of SE child role 8399 (`EX_bangding.dff`) when decoded at
the upload's 32-byte stride, not the bound 20-byte unlit layout.
This child has a `[%]box` frame. Both retail type-3 model factories
load it as an ordinary role (`0x663d20 -> 0x539080` in PAL5,
`0x664c00 -> 0x5397c0` in PAL5Q). The fresh role factory builds
the model lists at `0x539d3b` / `0x53a482`; role 8399 sets the
`role.bin` `+0x08` list flag in both titles. Both collectors apply
the common predicate before splitting accepted atomics into lists.
That predicate rejects `0x40000000` in ordinary mode and requires
`0x80000000` in alternate mode. This is an upstream admission rule,
not a blanket replay rule: the mounted manager has sorted and append
paths that bypass the immediate rigid wrapper, and the kind-1 replay
callback does not repeat the flag check.

Yaobow applies the helper filter to mounted roles with the ordinary
model-list flags, preserving the child and its frame tree. A model
with only filtered helpers remains valid when keyed color is authored,
even though no mesh needs the tint. This matters beyond SE 2259:
three PAL5 and nine PAL5Q type-3 records reference role 8399 with
nonwhite or nonopaque color keys. The change does not fix the generic
textureless vertex layout or implement the four skipped particles.

The matched PAL5 Vulkan bracket `5c64f420` (frames 166/205/243)
changed recovery-placement indexed draws from `0/9/0` to `0/8/0`.
In the turned frame only role 8399 disappeared. The carrier and
seven replay meshes kept their order, bound position fingerprints,
index counts, model matrices, blend enable, and depth-write state.
This is not a live PAL5Q draw capture or a performance measurement.

All 37 captured native sort sphere centers are behind the original
eye, with the closest at depth `-508.62`. None of the 255 main-color
draws in retained Vulkan frame `45931114` matches any of their bound
origins to 0.001 units, and none matches the recovery cluster even
on X/Z alone to 0.01 units. The two known slot-50 draws were positive
controls. A center or missing exact transform is not a full bound or
proof that transformed descendants cannot draw. In particular,
colocated effects remain separate native queue entries; matching a
node or its attachments does not identify which attachment emitted
each slot, and these observations do not permit dropping their
native key publications.

All six two-slot nodes are same-kind, bit-identical key ties. Within
each pair, the native replay preserves raw arrival in all 47 complete
flushes. Swapping just the two arrivals at one node in the Rust
reference swapped exactly its two replay slots, with all other slots
unchanged, in all 282 counterfactual replays. The node, pass and key
alone cannot reconstruct even this fixture: a producer stream must
retain both identities and their arrival order. The swap test does
not identify which arrival belongs to which particle attachment.

The two attachments at each node have different authored atlas
fingerprints in both PAL5 and PAL5Q. All four use `SRCALPHA/ONE`,
so the blend factors alone cannot distinguish the pair:

| Role | Particle | Zero-based UV entry | Atlas basename | Frames |
|---|---:|---:|---|---:|
| 10387 | 2829 | 10146 | `EX_huowen3` | 1 |
| 10387 | 2830 | 10145 | `EX_huoyanxulie2` | 8 |
| 11847 | 2504 | 10043 | `EX_junyunguang` | 1 |
| 11847 | 2505 | 11514 | `EXY_daguangyunguangdianHU` | 1 |

Across all 282 native pair observations, every captured field
except the two pointer fields agrees within each pair, including
the full frame transform and both local and morph sphere centers.
The second atomic is always at the first atomic's address plus
`0x238`. That layout observation does not identify either attachment.
The four archived Shushan traces with replay-atomic draw records
contain 94 complete main flushes and 1,034 draw records, none
keyed to these paired atomics or the slot-50 control. There is
therefore no retained texture-to-native-slot join.

The later complete device captures `1d74c622` and `a538b4e5` supply
two distinct native texture bindings per tied node, consistently in
the same texture-class order at both role-10387 nodes and at all four
role-11847 nodes. This separates the paired submissions; it does not
name either native texture or establish a retail/port order mismatch.
Capture `225623` resolves the attachments themselves: nodes 93/94
submit 2829 then 2830, and nodes 71–74 submit 2504 then 2505, in all
24 main flushes. This joins particle IDs to the existing texture
classes without requiring a texture-name read from the device.

In the paused PAL5 Vulkan camera bracket `9f19cd87` (frames
179/218/255), the eye stayed at `(4403, 86, 2654)` and only the
target changed. The original views submitted none of the six pairs;
aiming at `(1040, 62, 1320)` submitted all 12 indexed sprite draws.
The bound RGBA bytes matched the decoded authored atlas for every
draw, with `SRCALPHA/ONE`, `LESS`, and no depth writes. Current
Vulkan ordering is not a uniform attachment order: node 93 draws
2829 then 2830, node 94 reverses them; nodes 71/72 draw 2504 then
2505, and nodes 73/74 reverse them. This establishes Vulkan admission
and attachment identity, not a native order mismatch. A matching
retail trace must join each queued atomic to its texture or particle
resource when it actually submits.

For the same 47 Shushan flushes, inserting all producers and then
projecting out slots 39–49 yielded the same survivor order as
dropping those producers before insertion. The same was true in a
broader hypothetical control also dropping slots 1–37, where the
origin census alone does not establish draw rejection. These captures
had unique live atomic keys and their appends all compared with zero
distance, so neither result licenses early filtering in general.

A queue regression test supplies the missing discriminator: a visible
append shares its key with a skin replay entry that has no admitted
draw. The skin submission still updates the shared key, so a later
sorted rigid goes behind the append. If the skin producer is removed
before insertion, the same rigid goes ahead of the append. Native
queue membership and actual draw admission therefore need separate
stages even when an observed fixture happens to give the same order.
The discriminator is synthetic, not a captured Shushan alias.

The archived PAL5Q capture supplies 48 membership samples but no keys.
Two keyed follow-ups reached the main field flush (`0x857451`). The
opening Mingzhou shop dialogue supplied 24 skin-only flushes: seven
packets per flush, including two distinct instances of role 515. All
168 placement keys matched bit-for-bit, and the reference reproduced
every slot from the captured arrival stream. The skin producer chain
was `0x53afb1` → `0x509c02` → `0x5068af` → `0x53ae3a` →
`0x737467` → `0x7ab812` → `0x81385a`.

The scene outside the shop supplied 24 mixed flushes: 432 sorted rigid
entries and 312 skin packets. The reference reproduced all 744 slots
using the captured rigid keys and recomputed all 312 skin keys
bit-for-bit; later insertions moved 192 skin entries from their initial
slots. All 744 arrivals had producer chains. The skin chain was the
same as indoors; the rigid wrapper (`0x53aff0`) led to six distinct
chains, including one through the same actor traversal and others
through different field paths. The process timed out before the
capture footer; the audit covers the 24 complete flush records only.
Neither trace exercised direct append, shared live keys, or mirror
flushes. Global sorting happened to match these samples, which does
not establish equivalence to native insertion. This qualifies the
sampled PAL5Q main replay, not Vulkan producer parity; it does not
change ordering or skip exact posed bounds scans.

The opt-in paused main-view probe (`YAOBOW_PAL5_SHENJIANG_REPLAY_PROBE=1`)
restricts replay to the traced original PAL5 Shenjiang role-2 player
clump at the staged camera and placement. It groups the nine already
admitted members using their observed replay order and one quantized
placement distance. The default renderer still decides admission and
computes the exact posed boxes. Unmatched, incomplete or duplicate
members leave the legacy list in place. The main probe runs after
reflection bucketing and neither changes reflection ordering nor
substitutes render states. Its insertion point is relative to the
existing Vulkan list, not a reconstruction of the native mixed queue.

The same-build disabled/enabled comparison (`port-shenjiang-f11c2c62`,
`port-shenjiang-51fa69bd`) kept role-2 main transparent and cutout
membership unchanged. With the probe enabled, the nine replay atomics
were contiguous in the main bucket in retail callback order at a shared
distance of 237.352. The other six transparent role-2 atomics retained
their relative order. These captures did not synchronize animation or
verify native device submission, blending, or pixels. The immediate
phase and mirror replay still need their own scheduling work.

RenderDoc follow-up (`port-shenjiang-cb8b0d69` off,
`port-shenjiang-2fa94e8d` on) identified actual indexed commands by
matching the bound index bytes to the authored role-2 sections. The
captured role-2 main view submitted 26 commands in both runs. With the
probe on, the nine replay atomics expanded to **16 consecutive indexed
commands** in native replay order (seven pairs and two singles).
Per-atomic Vulkan pipeline state and index count were unchanged by the
gate. The paired depth writes and `LESS_EQUAL` comparison matched the
attributed native replay states.

The order-only probe exposed a coverage mismatch. Reading the captured
fragment specialization constants shows that all seven first draws
test `>=250` in Vulkan. Native disables alpha testing on the first
draw of atomics **6, 8, and 13**; the other four first draws and all
seven `<=250` tails agree on the comparison and threshold. Vulkan
uses `ONE / ONE_MINUS_SRC_ALPHA` for replay RGB versus native
`SRCALPHA / INVSRCALPHA`; Vulkan's premultiplied shader output means
the different factor names alone do not measure a color error.

The gated probe now disables the first alpha comparison for atomics
6, 8, and 13 only, without changing their depth writes, blend factors,
or `<=250` tails. Same-build RenderDoc captures
(`port-shenjiang-6302def8` off, `port-shenjiang-41a9d40e` on) confirmed
that these are the only changed role-2 main pipeline states, all 16
replay commands remain consecutive, and the mirror commands are
unchanged. This matches the seven native pairs' alpha comparisons, not
the whole native renderer or final pixels.

The planar mirror submitted the same four role-2 draws `[1, 2, 5, 14]`
with or without the main gate, and none of the nine replay atomics.
The separate original-PAL5 mirror probe
(`YAOBOW_PAL5_SHENJIANG_MIRROR_PROBE=1`) now collects the traced role-2
packet before main color rejection and admits members using the mirrored
frustum, clip plane, and existing posed bounds. It uses the original
planar target and does not enable PAL5Q harbor water resources.

RenderDoc (`port-shenjiang-36f76715` off, `port-shenjiang-2a760fe2` on,
both with the main probe off) confirmed unchanged role-2 main commands
and four unchanged mirror cutouts. The enabled mirror adds **16
consecutive indexed draws** for all nine replay atomics in native
callback order. The mirrored packet distance is **236.542**, and the
seven pairs match the recorded first/tail alpha comparisons and depth
writes. All nine members were also visible in the main view.

A second off/on RenderDoc comparison (`port-shenjiang-a45dda37` /
`port-shenjiang-99d6d9bd`) kept the original eye and yaw but pitched the
camera down 53 degrees. All nine members had finite, ordered posed
AABBs and `mirror_only: true`, and none appeared in the main color
buckets or indexed main color commands. The three existing mirror
cutouts `[1, 5, 14]` and the role-2 main commands were unchanged. The
mirror again added 16 consecutive indexed draws in the traced callback
order at 236.542, with the expected alpha comparisons and depth writes
on the seven pairs. This deliberately tilted diagnostic view verifies
that main rejection does not prevent mirror preparation and submission.
Neither view reconstructs retail inter-packet placement, immediate
callbacks, or matched-pose pixels.

The immediate-phase audit replays the original-camera pair
(`port-shenjiang-36f76715` / `port-shenjiang-2a760fe2`) and joins indexed
commands to the separate retail state samples by source atomic ordinal.
The mirror replay gate changes none of these commands. Vulkan main
submits all ten retail immediate members once, but splits them between
the four cutouts `[1, 2, 5, 14]` and six transparent draws
`[0, 3, 7, 10, 12, 17]`. A later native slot 01 trace scopes device
calls to the main player producer (return `0x822489`) and pairs them
with the main flush (`0x82253d`). In all 24 complete frames, the same
role-2 packet issued ten successful nonempty indexed draws in order
`[17, 14, 12, 10, 7, 5, 3, 2, 1, 0]` and then appeared once in the
queue at zero-based slot 18. The nine replay members remain a separate
sequence. The Vulkan baseline reverses 36 of the 45 pairwise orders
among those ten immediate draws. All 2,520 main and 48 mirror queue
slots in the new native trace replay exactly.

The retail mirror immediate order is
`[17, 14, 12, 10, 7, 5, 3, 2, 1, 0]`. Vulkan's original planar mirror
only submits the four cutouts, in reverse relative order. The regular
original-PAL5 planar classification excludes the six alpha-blended
immediate members; the replay gate only supplies the nine later replay
members. Sorting either existing list cannot recover the missing six.

All ten retail immediate members write depth with `LESSEQUAL`. Retail
disables the alpha test for the four shared mirror cutouts; Vulkan uses
`LESS`, enables the material alpha test, and blends alpha with
`ONE / ONE_MINUS_SRC_ALPHA` instead of retail's
`SRCALPHA / INVSRCALPHA`. The other six retail immediate members test
`>=200`; Vulkan main agrees on `LESS_EQUAL` depth writes, but that
does not establish the same fragment coverage. Cull enable agrees on
the shared draws; front-face equivalence and matched pixels were not
tested.

The separate paused `YAOBOW_PAL5_SHENJIANG_IMMEDIATE_PROBE=1` gate
replaces that packet's legacy mirror cutouts only after collecting its
complete, unique ten-member set. Admission still uses the mirror frustum
and program-aware water clip with the existing object bounds. The
ordered block uses the world cutout slot before deferred replay, not a
recreation of retail's surrounding producer calls.

In the matched-camera RenderDoc comparison (`port-shenjiang-d81fb11a`
off / `port-shenjiang-840fd65e` on), the immediate block submitted all
ten indexed draws consecutively in the traced order. All wrote depth
with `LESS_EQUAL`; four disabled alpha testing and six used the
quantized `>=200` threshold. Alpha blending used `SRC_ALPHA /
ONE_MINUS_SRC_ALPHA` for the alpha channel; RGB remained premultiplied.
The role-2 main commands and all 16 deferred mirror replay commands
were unchanged. With both replay gates off (`port-shenjiang-e27f5554`),
the same ten immediate commands still submitted, with no deferred
role-2 mirror draws. This tests indexed submission and selected
pipeline state, not synchronized poses or pixel equivalence.

The independent paused `YAOBOW_PAL5_SHENJIANG_MAIN_IMMEDIATE_PROBE=1`
gate moves the complete, already-admitted role-2 immediate set from the
legacy main cutout and transparent buckets to the end of the main
cutout slot. It carries the existing object and bounds metadata into
that slot and does not change reflection or shadow admission. In the
same-build RenderDoc pair (`port-shenjiang-d6c8ae06` off /
`port-shenjiang-79532c48` on), main admitted the same 19 role-2
objects. All ten immediate draws became consecutive and matched the
native order, `LESS_EQUAL` depth writes, four disabled alpha tests,
six `>=200` tests, and the sampled alpha blend factors. The 16
later main replay commands and the mirror commands were unchanged.
A 53-degree downward control (`port-shenjiang-78b542c6`) staged no
main immediate draws and still admitted all nine mirror replay
members. Poses were not synchronized between captures. This is a
single-packet main ordering probe, not native inter-producer
placement, matched pixels, or an exact-bounds optimization.

The PAL5Q control compares only the current Vulkan buckets and the
stock model. All 183 captured Shushan plaza deferred-mirror rows join
one main object and retain their relative main bucket order. In Mingzhou
arrival, only 3 of 68 join a main row; the other 65 have no captured
main row to supply bounds. The results are consistent with Vulkan's
admission path: it filters ordered main buckets for the mirror, then
appends deferred mirror-only candidates. The audit never assigns a
main distance to a mirror row. Mingzhou is the useful fixture for
capturing mirror-only admission bounds; Shushan alone would miss that
case. Live PAL5Q binding, opacity, readiness, selector, and producer order
are still unverified, so neither fixture qualifies a packet sort switch.

The paused deferred-mirror capture now exports the candidate AABB and
whether it came from mirror-only admission. A new Mingzhou arrival
capture (`mingzhou-skin-4530a1c5`) recorded 66 mirror-only rows with
finite bounds and no main-bucket counterpart, plus three rows carried
over from main. The Shushan plaza control (`shushan-skin-1d6354c3`)
recorded 183 carried-over rows and no mirror-only rows. The carried-over
bounds matched their main rows exactly in both captures, and their
relative main order was preserved. No mirror row emitted a distance.
This exposes the separate admission inputs without rescanning skin
vertices or changing culling or sorting. That bucket capture does not
expose ordered draws from the original PAL5 planar world buckets.

The separate `planar_mirror_draws` trace records indexed commands at
submission, after bucket selection and draw expansion. In the fixed-camera,
paused original PAL5 Shenjiang fixture (`port-shenjiang-1c44fce3`),
RenderDoc replay of the 640×400 prototype mirror found 77 indexed commands.
The four actor-attributed commands matched their GPU ordinal and index
count. All four were role-2 cutouts, in order `[1, 2, 5, 14]`; retail
issued that subset in the opposite order, as part of ten immediate
callbacks, and also issued nine separate replay callbacks. None of those
nine replay atomics reached the Vulkan mirror. The four Vulkan commands
wrote depth with `LESS` and used `ONE / ONE_MINUS_SRC_ALPHA` for color.
The independent native trace showed `LESSEQUAL`,
`SRCALPHA / INVSRCALPHA`, and alpha testing disabled for the same source
ordinals. A sort-point change alone cannot address these differences.

The mesh-section follow-up used the owned role-2 DFF and the four recorded
Vulkan index buffers. Each of the 27 atomics has one material section.
All 304 retail device samples across 38 phase/atomic combinations match
the corresponding authored strip primitive count, including degenerate
connectors. For atomics `1, 2, 5, 14`, the authored strips have
`372, 618, 1733, 1196` primitive positions but only `272, 448, 1290, 822`
nondegenerate triangles. The rendered Vulkan index buffers are byte-for-byte
the serialized DFF triangle lists after widening to 32-bit indices.
Removing strip connectors gives the same oriented face multiset as
those lists, but a different face order. This accounts for the counts
at the authored section level; the native trace did not read back the
live index stream or synchronize poses. It does not resolve phase,
blend/depth state, or pixel parity.

The follow-up capture (`port-shenjiang-0dd3fa93`) adds the main opaque and
cutout buckets. The four immediate atomics absent from the transparency
bucket (`1, 2, 5, 14`) were all cutouts. Across those three buckets,
Yaobow had exactly one row for each of the 19 callbacks predicted by the
stock packet reference and none for other player atomics. The sampled gap
is therefore phase assignment and order, not missing player atomics.
This comparison does not establish equivalent blend or depth state.

Retail device-state capture (`retail-alpha-pal5-shenjiang-slot01-states.jsonl`)
sampled 304 `DrawIndexedPrimitive` calls for role 2, eight per atomic and
phase. The probe associates the draw with the caller's atomic loop after
shader setup (`0x6ac844`/`0x6acd19`), not merely with the shader setup
callback's lifetime. All sampled draws used straight `SRCALPHA` /
`INVSRCALPHA`, `LESSEQUAL` depth testing, and no separate alpha blending.

| Retail phase | Serialized atomics | Ordered alpha/depth state |
| --- | --- | --- |
| Immediate, main and mirror | `1, 2, 5, 14` | One draw: alpha test off, depth writes on |
| Immediate, main and mirror | `0, 3, 7, 10, 12, 17` | One draw: alpha `>= 200`, depth writes on |
| Replay, main and mirror | `4, 9, 16, 25` | First: alpha `>= 250`, depth writes on. Second: alpha `<= 250`, depth writes off |
| Replay, main and mirror | `6, 8, 13` | Same two depth modes, but alpha testing is **off** on the first draw; second still tests `<= 250` |
| Replay, main and mirror | `11` | One draw: alpha test off, depth writes off |
| Replay, main and mirror | `15` | One draw: alpha `>= 200`, depth writes on |

The one-sided immediate draws reversed the D3D cull mode in the mirror.
The retained samples do not establish fragment coverage or prove the
first-draw rule for arbitrary materials, opacity, or PAL5Q. Yaobow's
current `two_pass_alpha_split` always tests the first draw at 250, so
moving bucket rows alone would not reproduce this device sequence.

Paired static reads explain why `x/X` is not sufficient to select two
device draws. Both ordinary dispatchers clamp the live influence count
against packet `+0x98` (PAL5 `0x6acd73`, PAL5Q `0x6ae303`). The dedicated
single-influence list does not use this pair, and first-material MatFX
type 1 selects the bump helpers instead. The ordinary plain multi-influence
helpers (PAL5 `0x6b0670`, PAL5Q `0x6b1c00`) pair on `x/X` without another
opacity check. Their directional-shadow variants (`0x6b0330` /
`0x6b18c0`) also require live atomic opacity **strictly greater than 0.99**.
That is a draw-helper test, not the queue's replay threshold.

The paired loop sets the reference to 250 and enables depth writes
without setting the first comparison. The ordinary atomic setup had
selected `GREATEREQUAL` for `(` or `ALWAYS` otherwise. The second draw
sets `LESSEQUAL` and disables writes, then the loop sets `GREATEREQUAL`
unconditionally and restores the old depth-write state before advancing
to the next mesh (PAL5 `0x6b08de`–`0x6b09e9`, `0x6b0502`–`0x6b05fd`;
PAL5Q `0x6b1e6e`–`0x6b1f79`, `0x6b1a92`–`0x6b1b8d`).
Thus an untested first draw on one mesh does not imply an untested first
draw on subsequent meshes of the same atomic. The shared D3D9 state
manager enables the actual alpha test only when its raster/vertex alpha
state is active and the comparison is not `ALWAYS` (both titles
`0x46e410`, `0x46e980`, `0x46efb2`). The Rust reference now models this
ordinary paired state given the already resolved helper and live alpha
inputs. It does not model extra material-specific overlays or change
the Vulkan path.

The attributed rerun (`retail-alpha-pal5-shenjiang-slot01-helpers.jsonl`)
confirmed live opacity `1.0` and active RenderWare alpha in all 38
sampled atomic/phase groups. The plain observations used `0x6b0670`;
the five bump atomics, including replay atomic 15, used `0x6afbe0`.
The Rust reference matched the 14 paired groups and their 112 sampled
draw states and did not predict a pair for the remaining groups.
The opacity-gated helper and multi-mesh state carryover were established
by code inspection, not observed in this rerun.

A separate Prequel harbor device trace sampled 24 complete title
mirrors. Before the flush, hull role `13581`
(`Effect\LHuiling\EXW_BTHM_chuan03.dff`) issued 67 indexed draws from
atomic 1 followed by five from atomic 0. Neither atomic entered the
queue. All 1,728 immediate draws wrote depth with `LESSEQUAL` and
disabled alpha testing, despite active RenderWare alpha. The two
queued roles were `542` (`NpcP5\kaifeng\308.dff`) then `524`
(`NpcP5\kaifeng\231.dff`). Their one and five replay atomics respectively
each expanded into a `>=250` depth-writing head and `<=250` tail with
depth writes disabled. All 288 replay calls succeeded. The Rust
reference matched expansion for all 192 immediate and replay callback
groups from the observed flags, opacity and helper (`0x6b1c00`).
The queue reference also reproduced all 48 reflected and 432 main
slots in that trace. The hull's many draws are mesh groups, not extra
queue entries or split-alpha pairs. This is native title evidence,
not a mixed gameplay mirror, Vulkan command match, or test of the
opacity-gated helper.

Two 1280×720 Vulkan captures of the Prequel title (`jiemian`, RenderDoc
frames 772 and 2091) identify the mirror by the image actually sampled at
the water shader's `waterReflectionMap` binding. The main and mirror
attachments are the same size, so extent alone cannot identify the pass.
Exact serialized index buffers identify the replay mesh groups of roles
542 and 524. Small proxy buffers shared by multiple roles are not unique
source evidence.

Both mirrors draw `542:0` first. Role 524 follows in order `4, 3, 1, 2`
in frame 772 and `4, 1, 2` in frame 2091; retail draws `0, 1, 2, 3, 4`
in the sampled native fixture. Both Vulkan main passes draw all five 524
atomics, in order `4, 3, 0, 1, 2`. Thus the order differs even on the
common reflected members. Each identified mirror mesh still emits an
adjacent `>=250` depth-writing head and `<=250` no-write tail, both
blended with `LESS_EQUAL`: ten indexed calls in the first mirror and
eight in the second.

The initial raw-index check missed the hull because the shared loader
compacts each skinned material's vertices in first-reference order.
Applying the same remap to the authored DFF and requiring exact index and
UV0 matches identified both hull instances in the saved Vulkan commands.
The per-draw world origins identify ship 527 at `(7180, -40, 4245)` and ship
528 at `(98, -34, 5439)`. Ship 527 contributes 37 sections to the sampled
mirror in frame 772 and 56 in frame 2091; ship 528 contributes none and 21,
respectively. The main view of frame 2091 draws all 72 sections of ship
527. The exact matches prove that the hull was present; they do not
explain why each missing section was not submitted to the mirror.

All 1,728 native hull calls in the 24-frame device trace agree with the
DFF BinMesh section sequence by atomic and strip primitive count. In
Vulkan, both sampled mirrors draw the identified hull sections before the
pedestrian replay pairs and do not split the hull sections. However, the
port interleaves hull atomics 0 and 1 rather than completing atomic 1
first; that difference remains after filtering the native order to just
the matched sections. Vulkan writes depth with `LESS`; 15 of ship 527's
37 sections in frame 772 and 23 of its 56 in frame 2091 enable alpha
testing. Ship 528 does so for 11 of its 21 sections in frame 2091. Retail
uses `LESSEQUAL` with no hull alpha test in the native sample.

A second native run identified the submitted hull as ship 527. All 24
complete mirrors had the same `542`, then `524` replay roles and the
same 72 successful immediate hull calls as the first trace. At both
hull callbacks, the packet point was exactly `(7180, -40, 4245)`,
matching ship 527's Vulkan instance origin and distinct from ship 528's.
The native clump root LTM and saved model root both had zero translation;
neither is the placement to use for this join. The two native callbacks
shared a changing local atomic LTM.

The captured Vulkan slot-0 skin transform came within 0.133 world units
in translation and 0.00015 per basis component of the nearest sampled
native local atomic LTM. That comparison covers one transform, not
the whole pose. The reflected eyes agreed within 0.002 world units, but
the closest sampled forward directions still differed by 0.57 degrees
for Vulkan frame 772 and 6.10 degrees for frame 2091. The section-count
and pedestrian differences therefore do not establish an admission
defect. No renderer behavior or performance changed.

The follow-up sampled the actual joint uploads instead of reading a
fixed register window at the draw. In 24 more mirrors of ship 527, the
plain helper (`0x6b1c00`) called the palette builder (`0x6af890`). An
initial three-register write at `c10` was initialization, not an
influencing joint. The subsequent sparse writes used `c10 + 3 × joint`
and covered exactly the authored active joints: 19 for atomic 1 and
17 for atomic 0. None of those original joint IDs were 0–2.

On Vulkan, exact mesh vertices and their authored weight bits identify
the remapped GPU slots. The captured main and mirror palettes agree
bit-for-bit for the same ship, atomic and joint within each frame.
Frame 2091's main draw set exposes all 36 atomic/joint pairs; its mirror
exposes 28, as does frame 772's mirror. The earlier close slot-0 match
was not an active hull influence in either sampled mirror. Even against
the closest of these new native frames by maximum joint translation
error, frame 772 differs by about 53 units on the available joints and
frame 2091 by about 1,686 units on the complete palette. These are
unsynchronized pose differences, not evidence that either skinning
implementation is incorrect. A synchronized admission fixture must
match the active joint palettes as well as the reflected camera, rather
than the ship root or a single inactive slot.

An offline admission replay provided that input control without
changing the renderer. It rebuilt the current per-material joint-box
envelopes from the authored bind vertices, captured local joint
matrices, instance transform, mirror frustum and water height. Against
the Vulkan captures it reproduced all 114 identified hull submissions
and 100 rejections by section ID across three ship/frame combinations.
Two other sections had no captured matrix for a required joint and
were not counted.

The next 24 native mirrors captured the complete hull joint uploads,
identity packet basis with ship 527's placement, and mirror camera
basis and lens (view window `1.4333334 × 0.8062500`, zero offset,
clip 10–5000). With those inputs held fixed, the Vulkan admission
rules would keep the same 37 sections in every frame, exactly the
set observed in Vulkan frame 772. They reject the other 35 above the
mirror frustum's top plane, not at the water plane; native still issued
all 72 device calls. This isolates a submission-policy difference
without requiring a pose mismatch to explain it. The offline result
does not establish pixel parity or require restoring off-frustum
draws; a paired live fixture is still needed for those claims.

The retail pose trace now reads the active animation clock at the
palette builder, alongside the camera and joint uploads. Prequel's
model seek path reads the interpolator at hierarchy `+0x20`
(`0x5024d1`–`0x502547`); the interpolator advances time at `+0x04`
and reads the current clip's duration at clip `+0x0c`
(`0x40c9fa`–`0x40ca79`). Both ship 527 hull atomics reported the same
clip and time in each of 48 retained mirrors. The clip headers match
the installed `ting` file (4,238 keys, 3.333 seconds) and `zou` file
(196,790 keys, 156.2 seconds). The 24 `ting` samples cover
2.597–3.195 seconds; the 24 `zou` samples cover 4.341–4.677 seconds.

Offline replay of those native inputs admits 37 sections for every
sampled `ting` frame and 40 for every sampled `zou` frame. The top
plane still rejects every excluded section, not the water-height test.
The `ting` fixture has the larger minimum plane margin (4.14 units
versus 0.18), making it the better first target for a live paired
capture. The captured clock supplies an authored clip and seek time,
not proof that the Vulkan pose matches: verify the rendered camera and
all active joint matrices before comparing commands or pixels.

`YAOBOW_PAL5Q_HARBOR_HULL_CAPTURE=1` is a title-only diagnostic.
Launch Prequel without an agent and use a 1280 × 720 client. At harbor
reveal it seeks ship 527 to the retained `ting` sample at 2.5973544
seconds, sets the camera from the recorded mirror inputs, and runs a
zero-delta scene step to publish the pose before freezing. It does
not change the default rendering path or synchronize the other title
actors, water, and effects to retail.

In the fixed-input RenderDoc capture, the reflection sampled by the
water drew exactly the 37 predicted hull sections, with no extras or
omissions. The bound mirror eye was within 0.00033 world units of
retail, and the maximum basis-component difference was 0.000037.
Matching the authored joint IDs to GPU slots recovered all 36 active
atomic/joint pairs from the bound palettes, including eight joints
loaded in the atomic 0 palette but not referenced by its surviving
mirror sections. The largest joint translation difference was 0.118
world units; projecting 8,458 vertices inside both views gave at most
0.032 pixel of displacement. This compares projected geometry, not
rendered pixel colors or bit-identical pose math.

The fixed-input Vulkan baseline still interleaves the two atomics
(34 sections from atomic 1 and three from atomic 0). All 37 draw with
depth-writing `LESS`; 15 enable alpha test. Retail runs atomic 1 then
atomic 0, with depth-writing `LESSEQUAL` and alpha test disabled.
Set `YAOBOW_PAL5Q_HARBOR_HULL_IMMEDIATE_PROBE=1` alongside the fixed
capture switch to test that callback policy. The probe requires the
complete attributed 72-section hull, but only moves its already-admitted
mirror draws to the end of the reflected world, before sun and queued
skin replay. It uses authored material indices to preserve the measured
BinMesh order, without restoring the 35 off-frustum draws or changing
main-view state. This placement does not reproduce the hull's order
relative to every native world producer.

Same-build RenderDoc frames 1323 (off) and 1338 (on) retained the same
37 mirror sections, bound camera and all 36 active atomic/joint pairs.
With the probe on, all 34 admitted atomic 1 sections precede the three
atomic 0 sections in authored material order. All 37 use depth-writing
`LESSEQUAL`, no alpha test, and blending (`ONE`/`INVSRCALPHA` for
premultiplied RGB, `SRCALPHA`/`INVSRCALPHA` for alpha). The 50 main hull
draws retained their membership and state; the ten identifiable
reflected pedestrian draws retained their sequence.

The independent launches differed at 37,847 RGB pixels across the
mirror, so that comparison does not isolate the callback change. Within
frame 1338, the contiguous hull draws changed 24,612 RGB pixels and
1,942 alpha pixels relative to the attachment immediately before the
packet. Alpha started at 255 everywhere and reached a minimum of 156.
The attachment after the packet was byte-identical to the texture
sampled by the water in that frame. This measures the probe-on hull's
contribution, not the difference between callback policies on identical
inputs or parity with retail pixels.

For a same-process comparison, set both hull capture switches to `1`
and set `YAOBOW_PAL5Q_HARBOR_HULL_PROBE_CONTROL` to an absolute path
to a text file. Once the harbor has frozen, replace the file with
`off` (baseline), `order` (move the packet and sort it with legacy
draw state), `depth` (same order, change only to `LESSEQUAL`),
`untested` (also disable the material alpha test, retaining the legacy
blend state), or `full` (also apply the callback blend policy).
Bracket the experiment with `off` captures to check
whether the sampled reflection stays stable. Without the control file
option the immediate probe still runs in full mode.

One frozen process produced frames 1373 (`off`), 1410 (`order`),
1447 (`full`), and 1486 (`off`). The two baseline mirror textures
were byte-identical. Moving and sorting the packet with legacy state
changed 317 RGB pixels and no alpha pixels. Applying immediate state
to that same ordered packet changed a further 605 RGB pixels and
1,942 alpha pixels relative to `order`. The total baseline-to-full
change was 920 RGB pixels and 1,942 alpha pixels. Both relocated
packets started from byte-identical color and depth, and their
post-packet color was exactly what the water sampled. All modes
retained the same 37 hull sections, camera, active palettes, 50 main
hull draws and identifiable pedestrian sequence. This separates
ordering/placement from the combined raster state; it does not
isolate depth comparison, discard, and blending individually, or
establish retail pixel parity.

A second frozen process bracketed `order`, `depth`, `untested`, and
`full` (frames 1408, 1444, 1477, and 1509) with byte-identical `off`
captures. The four ordered packets retained the same 37 sections and
started from identical color and depth. With order and placement fixed:

| Change | RGB pixels | Alpha pixels | Post-packet depth texels |
|---|---:|---:|---:|
| `LESS` to `LESSEQUAL` | 1 | 0 | 0 |
| Disable the material alpha test, retain legacy blending | 604 | 0 | 1,815 |
| Apply immediate blending | 0 | 1,942 | 0 |

The depth comparison changed green and blue by one byte at `(364, 6)`.
Immediate blending changed only attachment alpha in this fixture and
left it at 156–255. The harbor water paths sample mirror RGB directly;
even the generic fallback's alpha threshold of 0.5 would not be crossed
by these samples. This is a staged comparison at one pose, not a
factorial test of state interactions, a retail pixel comparison, or a
reason to change default ordering or bounds.

The original PAL5 fixture's baseline produced no deferred mirror-skin
rows for the player. The
port only supplies `FullWaterPass` to PAL5Q; original PAL5 water uses
the fallback quad and material mode `0`, below the full-water eligibility
test (`> 2.5`). Mode `2.5` is for an authored Prequel mesh without a full pass.
Its renderer therefore does not take the same deferred skin path as the
retail quality-4 reflection. Do not treat the empty bucket as a replay
admission result or simply enable the PAL5Q water path for PAL5 without
checking the original game's reflection and refraction behavior.

Original PAL5 shares the broad retail reflection quality ladder, not
the entire Prequel water pipeline. Its mirror draws the sky before the
quality gates (`0x8270a5`), uses the original far distance at quality
4+ and scales it by `0.75` or `0.50` at qualities 3 or 2
(`0x8270bb`–`0x827139`). Quality below 2 exits before reflected terrain
(`0x827213`); quality 2 exits after terrain but before props, scene
effects, NPCs, players, sun and the model queue flush (`0x827333`,
`0x827440`–`0x827485`). The visible-water callback selects its low pixel
shader at quality 1 or lower, independently of those producer branches
(`0x73e108`–`0x73e12d`). These lower tiers are static branch findings,
not captured device draws.

The original callback binds bump, refraction and reflection textures to
stages 0, 1 and 2, respectively (`0x73e212`–`0x73e25b`). Its high shader
uses only those three samplers; the Prequel high shader uses a fourth
coverage sampler. The installed low shader files are identical. In
original PAL5 the refraction flag is a byte: it gates the water-clump
mask traversal, not the subsequent raster transfer
(`0x73af80`–`0x73aff9`). The two sampled-water rasters are created at
half the camera raster width and height (`0x73cb29`–`0x73cbce`). A
shared quality policy does not by itself establish the mask, blend,
or refraction behavior needed for an original PAL5 Vulkan port.

In the live quality-4 Shenjiang capture
(`retail-pal5-shenjiang-water-device.jsonl`), all 24 visible-water draws
bound a 256×256 bump raster and the two identified 640×400 scene
rasters, with no stage-3 texture. A distinct mask mode issued another
24 sampled draws with alpha-only writes, separate alpha blending
(`ZERO` / `ZERO`), and a 1024×1024 texture on stage 1. Visible water
instead wrote RGBA with `SRCALPHA` / `INVSRCALPHA` and separate alpha
blending disabled. Both modes used alpha testing and `LESSEQUAL`
without depth writes. State was read at the actual D3D9 indexed draw,
after the deferred state cache flushed. The water-clump traversal and
raster transfer were both observed with the refraction flag set. This
does not identify the mask texture's content, alpha comparison, or
refraction-off pixels.

A same-process follow-up toggled only the runtime refraction byte and
restored it (`retail-pal5-shenjiang-refract-{on,off,restored}.jsonl`).
Mask-clump traversals were 302 / 0 / 308, but raster transfers were
302 / 308 / 308. The alpha-only mask draw disappeared when the flag
was off and returned when it was restored. Visible water
continued to bind both half-resolution rasters and used identical
device state in all three windows. With the flag on, the mask and
visible draws both had alpha test `GREATEREQUAL 200`; the visible draw
retained that state with refraction off. This is measured device state
at Shenjiang, not a map-independent cutoff rule.

The installed `refractiveMask` shader pair is position-only and emits
constant alpha 1 without a texture fetch. The stage-1 raster seen at
the mask draw is therefore not a coverage input to that shader.
The native mode-1 traversal is inside the refraction stage, before
the raster transfer; mode 2 draws visible water afterward
(`0x73c360`–`0x73c463`). A Vulkan port should not replace this with
PAL5Q's sampled shoreline mask. No pixel or target-content comparison
was made in the on/off follow-up.

A separate same-process readback (`retail-pal5-shenjiang-raster-{on,off,restored}.jsonl`)
locked the 640×400 refraction raster for reading immediately after the
native transfer and before visible water. Each setting yielded two
32-bit samples. Across 72 main-view queue samples the camera was fixed;
animation was not synchronized. With refraction on, 73,522 pixels had
zero alpha; with it off, only 32 did. Restoring it brought the zero-alpha
count back to 76,264 in both samples. The on/off comparison also changed
RGB at 101,342 of 256,000 pixels and alpha at 158,486. The two samples
within the on and off windows matched exactly; restored samples did not
reproduce the original on pixels. This confirms that the transfer with
refraction off still supplies scene color and nonconstant alpha, not a
blank or opaque substitute. The unsynchronized comparison does not
establish final water-pixel parity.

The blend operation was measured separately at the indexed draw
(`retail-pal5-shenjiang-mask-blend-{4,1,off,restored}.jsonl`).
All 72 sampled mode-1 draws used separate alpha `ADD` with `ZERO`/`ZERO`,
alpha-only writes, and `LESSEQUAL` without depth writes. The D3D9
blend-factor value `1` denotes `ZERO`, not `ONE` (`2`). The installed
mask shader outputs alpha one, but both blend factors zero it out and
clear covered destination alpha. This permits distortion in the
original water shaders and agrees with the higher zero-alpha count in
the refraction-on raster.

The optional call at `0x73af96` passes the selected water record's
first pointer to `0x42e3b0`. The callee walks the clump's atomic list
and dispatches only entries with render flag `0x04`. The visible-water
stage uses the same call and record pointer (`0x73af34`); the manager's
mode is the difference. The former trace label `refraction-world`
therefore denotes the water-clump traversal, not a second traversal of
the terrain, static props, or actors.

In both original PAL5 water shaders the distorted refraction sample's
alpha is the weight of the **undistorted** scene color: zero chooses
distorted RGB and one chooses undistorted RGB. Both shaders output
alpha one. The high shader then applies depth attenuation, reflection,
and glint; the low shader mixes the refraction result with tinted
reflection at equal weight. Neither uses the Prequel shoreline texture
to set output alpha. The current original PAL5 Vulkan shader instead
uses procedural body tint and partial output alpha, so adding a
refraction texture binding alone would not bring it into parity.

At quality 4, 72 Shenjiang device samples
(`retail-pal5-shenjiang-constants-{on,off,restored}.jsonl`) had identical
pixel registers and sampler state across all three refraction settings.
Used register components were:

| Register | Shenjiang value | Role in the high shader |
| --- | --- | --- |
| `c0.x` | `0.01` | Refraction UV perturbation scale |
| `c1.x` | `0.025` | Reflection slope and UV perturbation scale |
| `c2.x` | `150` | Depth attenuation scale |
| `c3.rgb` | `(0.7, 1.1, 0.8)` | Glint tint |
| `c4.rgb` | `(0.8, 1.1, 0.8)` | Tint of the transmitted contribution |
| `c5.xyz` | `(0.2, 5, 0.03)` | Fresnel bias, exponent, and glint tuning |

The first two values match the environment record's wave UV scale and
wave speed, not its authored `RefrBump=0.0026` and `ReflBump=0.016`.
The original callback uploads overlapping four-float reads from the
water record (`0x73e33a`–`0x73e3be`); the extra uploaded components are
not additional authored pixel parameters. All three live samplers were
linear min/mag with no mip filtering; the bump sampler repeated and
both scene samplers clamped. These are captured inputs for a separate
original PAL5 port, not a match for the final rendered water.

A fixed-camera Shenjiang capture at quality 4, forced 1, then restored 4
(`retail-pal5-shenjiang-water-vertex-{4,1,restored}.jsonl`) verified 24
visible-water indexed draws per setting. Vertex projection rows `c0..c3`
were identical across all 72 draws. Vertex `c5` was
`(0.0026, 0.016, clock, 0)`: the authored `RefrBump` drives scroll and
`ReflBump` scales **local** XZ for the first bump tap
(`0x73e1af`–`0x73e20f`). The vertex program takes the signed fractional
part of `clock * 0.01` before applying scroll speed; for a positive
clock it wraps every 100 clock units. The original Vulkan fallback uses
world XZ and different coefficients, so it cannot supply this tap.

The retail low pixel program is byte-identical to Prequel's, and the
quality-1 visible draw uploaded `WaterColor = (0.7, 1.1, 0.8)` in pixel
`c0.rgb`. The vertex program produces projective numerators equivalent
to `((clip.x + clip.w) / 2, (clip.w - clip.y) / 2)` with `clip.w` as the
divisor. The low shader adds the same normalized offset to the
refraction and reflection lookups in retail. Any vertical flip for the
Vulkan mirror must account for the different target orientation, not
change the native refraction offset. With the refraction flag on,
quality 1 still emitted mode-1 mask draws and bound both half-size scene
rasters for visible water. Reusing the low pixel math therefore does
not justify using Prequel's low-tier resource policy or skipping the
original mask. This capture checks device inputs, not target contents
or final pixel parity at quality 1.

The original PAL5 Shenjiang mask and visible-water callbacks use the
same authored grid (`retail-pal5-shenjiang-water-geometry.jsonl`).
Both reported 441 vertices, 800 triangles, prelight and one UV set.
Their ordered position-word checksum and local extrema matched the
installed `Model\BuildingP5\water.dff`. The sampled atomic had identity
local placement and a world basis scaled `(60, 1, 60)`, with origin
approximately `(2501.7024, 1.26, 2730.5027)`. The authored environment
position is `(2494.5044, 1.26, 2729.1096)`. The shared DFF's root frame
already carries the offset `(7.19804, 0, 1.393158)` above its identity
atomic child; that unscaled offset accounts for the live grid center
within 0.001 world units. The agreement with the stored X/Z bounds
midpoint in this view is not evidence that retail centers the grid
from those bounds. The fallback quad is close in exterior extent but
does not reproduce the native subdivision or local coordinate origin.
This attribution does not compare index bytes.

The original environment loader sends the water placement through
the normal model frame setup (`0x73d19f`–`0x73d283`, `0x757510`).
That setup scales the existing basis without scaling the DFF root
translation (`0x757596` with combine mode 1), then applies world Y,
X and Z rotations in that order (`0x75760d`, `0x75762d`, `0x75764d`
with mode 2) and finally adds the authored position (`0x757662`).
The world rotations also rotate the unscaled DFF offset. For the shared
grid's identity root basis this means scaling the vertex, adding the
DFF offset, rotating the result, then translating it by the map record.
The loader stores the serialized min/max separately; do not use their
midpoint as a transform input.

An offline corpus check decoded 142 installed map environments with
57 water records. The transformed shared grid matched all six stored
bound faces within 0.01 map units for 50 records, including
6 of the 13 rotated records. In each of the other seven rotated records,
five faces still matched but one stored face was inside the transformed
grid, by up to 38.64 units. This supports keeping the stored bounds
separate from mesh placement, and rules out using them as conservative
replacement mesh bounds. This is a static transform/corpus check; it
does not establish live rotated draw coverage or final water pixels.

Loading the existing Kuangfeng slot 26 captured the rotated water's
root transform immediately after native model setup
(`retail-pal5-kuangfeng-water-placement.jsonl`). The live model is
role 29001, which `role_05.bin` resolves to `BuildingP5\water.dff`.
The constructor receives the authored position, scale `(7, 5, 9)`,
and rotation `(0, -100, 0)`. Its root origin is approximately
`(2183.7761, 576.6146, 4543.6182)`. Rotating the unscaled DFF offset
before adding the position reproduces that origin within 0.0001 map
units; the scaled, rotated basis matches within 0.000001 per component.
This confirms placement for a live nonuniform, yaw-rotated plane,
without requiring a water draw. It does not validate multi-axis
rotation live, mask coverage, or the final water pass.

`YAOBOW_PAL5_AUTHORED_WATER_GRID=1` enables the original PAL5 geometry
prototype. It resolves role 29001, requires the verified root/atomic
frame layout, and uses the grid's authored positions, prelight and UVs.
The entity transform applies the native placement above. If the asset
is missing or its layout differs, Yaobow logs the failure and keeps the
fallback quad. This switch changes only the original PAL5 geometry
and transform: shader mode, depth/blend state, reflection/refraction
scheduling, and PAL5Q remain unchanged. Mesh attribution alone does
not make the current water compositing retail-accurate.
Staged Shenjiang runs with the same asset installation and camera
confirmed the default quad (`11244e71`) and the opt-in 441-vertex,
800-triangle grid (`2acb7df5`). The rotated placement regression uses
the captured Kuangfeng basis and origin. These are geometry checks,
not matched retail images.

The original main frame requests reflection before directional shadow
rendering (`0x82213c`, `0x82216b`). It processes refraction and visible
water at `0x822508`, before the ordinary model queue flush at `0x822538`.
The original PAL5 target trace
(`retail-pal5-shenjiang-targets-{on,off,restored}.jsonl`) captured two
instances of each water stage per setting at quality 4:

- The refraction helper did not clear or set either D3D9 target. It
  issued one successful **linear** full-rect stretch from 1280×800 to
  640×400 after the optional redraw. The earlier occupancy pass is
  outside this helper and was not instrumented by this trace.
- The mirror helper issued a full color/depth/stencil clear with
  RGBA `(0, 128, 200, 255)`, bound a 640×400 color target, and issued
  two successful point-filtered 640×400 full-rect transfers. The
  trace did not identify the surfaces in those two transfers or prove
  which surface was bound at the clear.

The target sequences were identical with refraction off and restored,
though the refraction mask traversal was absent when off.
The existing Vulkan main-color snapshot is a candidate for the
downsample step; it is not evidence that the whole PAL5Q preparation
pass or full-resolution mirror target can be reused unchanged.

The Vulkan linear downsample now belongs to the sampled destination
target rather than the Prequel water-pass owner. It still restores the
source color attachment layout and preserves the depth synchronization
needed to resume the main pass. PAL5Q Mingzhou (`cc761aec`) exercised
348 snapshots through the extracted operation without using the replay
fallback. Original PAL5 does not yet request this copy.

The Vulkan full-resolution mirror and half-resolution refraction
resources are allocated independently from the compiled frame plan.
The refraction owner retains the snapshot, mask, and replay fallback
resources; the mirror owner keeps its sky and sun descriptors. This
lets a future original PAL5 pass request a scene-color snapshot without
allocating a Prequel-sized mirror. PAL5Q Mingzhou (`ac755667`) allocated
each resource once and executed 352 snapshots.

`YAOBOW_PAL5_REFRACTION_SNAPSHOT=1` enables an original-only diagnostic
copy of the existing scene color before the first water draw. In staged
Shenjiang (`4e065ea6`) it executed 111 snapshots with one refraction
allocation and no extended mirror allocation. The flag-off control
(`36bf1f5a`) allocated neither resource. PAL5Q Mingzhou (`7267b7c2`)
still allocated both and ran 365 snapshots with the flag set.
The copy by itself does not add a mask.
`YAOBOW_PAL5_REFRACTION_MASK=1` additionally enables the original
alpha-zero mask on this snapshot path when `YAOBOW_PAL5_AUTHORED_WATER_GRID=1`
loads the retail grid and `[video] Refraction` is enabled. The mask
writes only alpha and tests depth with `LESSEQUAL` without updating
depth. PAL5Q's existing alpha-zero mask and all defaults are unchanged.
In a same-build Shenjiang control, flag-off (`f2b4e0ec`) copied 157
snapshots with no planar mask draw; flag-on (`a099da90`) copied 111
snapshots and submitted 111 planar mask draws. Neither run allocated
the extended reflection target. These counters establish submission,
not an FPS comparison. A capture of the corrected alpha-zero build
(`639f49e5`, event 3767) then verified the actual draw on the
1258×909 `B8G8R8A8_UNORM` source attachment: RGB was bit-identical
across the draw and 384,416 alpha bytes went to zero. Pixel history
showed a passing sample going from 255 to zero and a depth-rejected
sample retaining 255. These counts describe the full-size Vulkan
attachment before downsampling, not a comparison to the half-size
retail raster.

A second paused Vulkan capture (`dc65c2f4`, mask 4045, blit 4048)
matched the retail Shenjiang extent of 1280×800 and its 640×400
refraction texture. Compared with a CPU 2×2 average of the actual
Vulkan source, the GPU output differed by at most one byte in any
BGRA channel. Projecting 59 visible grid probes using the captured
Vulkan matrices and retail vertex constants moved them by less than
0.05 full-size pixels in either axis. This checks the transfer and
water projection, not equality of the source image.

The 640×400 Vulkan texture had 81,460 zero-alpha texels versus 73,522
and 76,264 in the retail on/restored windows. The zero-alpha sets
overlapped at 69% and 70% intersection over union, versus 91% between
the retail windows. Mean absolute channel differences for Vulkan
versus retail were about 23 blue, 20–21 green, 16 red, and 35 alpha
levels. The camera and extent matched, but cast and animation were
not synchronized. The measured blit and water projection do not
explain this difference; isolate the pre-copy scene and depth inputs
before attributing it to any particular producer.

`YAOBOW_PAL5_WATER_LOW=1` enables an experimental original PAL5 consumer
at authored reflection quality 0–1, with the authored grid, reflection
scope, and snapshot enabled. It uses the local grid's first bump tap
with the original wrapped clock, the copied refraction image, and the
sky-only reflection. It does not classify the water as Prequel harbor
water. The low consumer follows `[video] Refraction` for mask
submission, and falls back to the original color shader math if either
scene texture is unavailable. It does not select a lower quality than
the map requested, change PAL5Q's quality policy, or enable itself
by default.

At quality 1 with `[video] Refraction=1`, the flag-off Shenjiang
control (`cf1ebfe7`) ran 254 snapshots and submitted no mask; the
flag-on run (`cfb88d1f`) ran 225 snapshots and submitted 225 masks
without allocating the extended mirror. These are activation controls,
not final water-pixel parity or an FPS comparison.
In the paused quality-1 capture (`96772e58`, visible draw 3714),
RenderDoc confirmed both 640×400 scene textures and a 256×256 bump
texture were bound. For pixel `(655,473)`, an independent CPU
evaluation using the captured matrices and texture data matched the
GPU RGB within `0.000008` and the shader output alpha was one. The
capture clock was zero and the distorted refraction sample's alpha
was one; this does not exercise scrolling or the fully distorted
case.

The surface-identity follow-up
(`retail-pal5-shenjiang-target-identities.jsonl`) attributed the
quality-4 clear to the **1280×800 scene target**, before the
640×400 mirror scratch surface was bound. Sky, props and the
model replay all drew into the scratch surface. Both point-filtered
copies transfer the same scratch surface into the same sampled
reflection texture: one after sky and before props, and one after
the replay. In the retained samples the refraction downsample
instead copied the scene target to the separate texture sampled
by water. These identities were stable in both traced stage
instances and all 24 visible-water binding samples. The second
mirror copy overwrites the first for visible water, but this
trace does not exclude other readers between the copies or cover
the lower-quality branches. Do not copy the scene-target clear
onto the Vulkan mirror target based on dimensions alone.

The follow-up quality sweep
(`retail-pal5-shenjiang-mirror-quality-{4,3,2,1,0,restored}.jsonl`)
temporarily changed the runtime reflection quality at the same camera
with refraction enabled. Both traced mirror instances at every setting
still copied scratch into the eventual sampled reflection texture
twice, including at the sky-only settings 0 and 1. Props and model
replay appeared only at qualities 3 and 4. In all 12 traced instances
the sampled reflection texture was absent from the pixel,
displacement and vertex sampler slots after the first copy, and
there were no bindings of that texture before the second copy.
The second copy is therefore sufficient for the observed shader
consumers in this fixture. A single final resolve or direct rendering
into the sampled Vulkan image is a candidate; this is not a full
non-shader resource-usage audit, a retail copy-suppression experiment,
or a measured speedup.

`YAOBOW_PAL5_HALF_REFLECTION=1` enables the original PAL5 planar
target prototype independently of the authored grid. It uses half
the active Vulkan scene width and height instead of the default
512×512 extent, and renders directly into the sampled image.
The swapchain retains both planar allocations when switching views
so an earlier frame can finish using the other extent. The flag
does not change PAL5Q's full-water resources, or the reflector's
draw lists, shaders, clear color, and pass order. It does not
implement original PAL5 refraction or establish final water parity.
The staged Shenjiang run (`e9383e9a`) selected 629×454 for a
1258×909 active scene; the paired flag-off run (`7e770cb5`) did not
allocate the experimental target. PAL5Q Mingzhou (`ecaa455f`) also
did not select it with the flag set.

`YAOBOW_PAL5_REFLECT_BEFORE_SHADOWS=1` enables the original PAL5
pass-order prototype. It moves the contiguous mirror pass group before
the main shadow cascades, drops only the mirror's shadow-map dependency,
and disables shadow-atlas sampling in that reflection. Main-scene
shadow reads, mirror draw buckets, and water/refraction compositing
are unchanged. Custom plans without the standard prefix are not moved.
Staged Shenjiang flag-off/on runs (`7f5c280e`, `2453bdac`) confirmed the
compiled order changed only when enabled while the main shadow draws
remained active. PAL5Q Mingzhou (`c7dda014`) kept the existing order with
the flag set. This checks execution order, not image parity.

`YAOBOW_PAL5_REFLECTION_SCOPE=1` applies the retail quality ladder
to the existing original PAL5 planar buckets. Qualities 0–1 keep only
sky, quality 2 keeps sky and opaque terrain, and quality 3 and above
keep sky plus the existing opaque and cutout candidates. The planar
world projection uses the quality scale (0.50 at quality 2, 0.75 at 3,
and 1.0 otherwise). Reflected sky draws use a separate camera with a
50,000-unit far plane, matching original PAL5's temporary distance
at `0x827057`–`0x827068`. The planar path allocates only the sky
uniforms and descriptors it needs, not the Prequel water targets.
At quality 2 or above, the planar pass also collects supported opaque
and cutout objects outside the main frustum but inside the mirrored
frustum, subject to the tier's terrain/world filter. It appends them
to the regular reflection buckets without admitting them to the main
view. Scope alone does not enable transparent skin replay; original
refraction/shading remain unchanged. Defaults and PAL5Q behavior are
unchanged.
The staged Shenjiang flag-on capture (`32288e79`) reported nonzero
mirror-only staging; the flag-off control (`fcce943b`) reported none.
A Vulkan fixture checks that a cutout rejected by the main view reaches
the planar reflection bucket with its original transform.
The same scope flag truncates the planar mirror height toward zero,
matching the signed integer height the original mirror camera reads
at `0x826f4b` and `0x826f66`. Early reflection admission, final mirror
culling and the rendered mirror camera use that same plane. The water
mesh itself stays at its authored elevation (1.26 in Shenjiang; its
mirror plane is at 1). At quality 2 and above, the planar world camera
supplies this height to clip-capable shaders. The CPU rejects an
entirely submerged draw only when its base and any follow-up shaders
honor the plane. Sky uses its separate, unclipped camera. This follows
the native world-plane setup before terrain (`0x82723b`–`0x8272ff`)
without reproducing the D3D9 plane transform and every retail callback.
Final water-pixel parity is unverified.
At full reflection quality only (3 and above), the original planar
prototype also submits the existing sun background list with its own
reflected camera, after reflected world draws. Retail calls its sun
producer after players and before the model replay (`0x827468`–`0x827485`);
the callback still checks whether a sun is enabled and loaded, and
whether particle quality is at least 3 (`0x60bff0`–`0x60c038`).
The Vulkan sun list does not require allocating Prequel water targets.
In a staged quality-4 Kuangfeng view with water and authored sun
model 3663, the compiled planar sun draw activated its separate
camera with the scope flag (`ca25b1b0`), but not in the flag-off
control (`b0941b67`). Shenjiang has no authored sun model in its
environment record, so it is not a positive control for this draw.
This does not add the missing transparent packet replay or establish
matched sun pixels.
The opted-in path also retains authored blended skybox materials in the
sky bucket. Staged Shenjiang (`28db3f4f`) activated the separate sky
camera; the flag-off control (`7aeb2eb9`) did not. This checks camera
selection, not the reflected pixels.

There is no identified attachment transition in the PAL5 slot 01
capture. The Prequel title harbor's timed switch between wake effects
3922 and 3921 is a candidate for a separate transition capture, but
the archived child-pose and draw traces do not span that switch in a
single run. To establish attachment replay membership, record old and
new child identities and poses alongside immediate and deferred
submissions on the same frames on both sides of the switch. A Prequel
title-harbor result would not establish PAL5 field behavior. The
archived D3D9 trace confirms the harbor departure sequence, but its
draws, targets, and constants do not identify the owning engine object,
parent socket, or immediate/deferred producer. Capture those identities
and child world matrices with a shared frame ID and main/mirror pass
identity in a single live run across the change. PAL5 still needs a
separate natural transition fixture; repeating slot 01's steady-state
replay would not fill that gap.

Yaobow already selects the nearest water draw admitted to the main
view. Its earlier mirror precheck now uses the same main frustum to
rule out static water bounds before staging mirror-only draws or
preparing offscreen skins for reflection. Water with dynamic geometry,
billboards, or uncertain bounds remains conservative. This skips
preparation when no reflection-only view is possible; it neither
adds retail's raster coverage test nor changes water selection.

An isolated PAL5Q release comparison used the same executable for
`RADIANCE_REFLECTION_PRECHECK=0` (control) and `=1` (default behavior),
in off/on/on/off order at the same two Mingzhou cameras. Both modes
used compact mirror candidate records; the switch
only controls the offscreen static-water bounds check. Looking up,
the check removed all 2,231 staged mirror candidates per frame, with
zero mirror-only admissions in either mode and about 4,589 shadow
candidates in both. Bucketing was 4.63-4.65 ms/frame off and 4.71-4.76
on; FPS was 46.08-46.14 off and 44.70-45.25 on. At arrival, both modes
staged about 2,232 mirror candidates and admitted about 236, and FPS
ranges overlapped (36.28-37.65 off, 37.24-37.54 on). These short runs
did not fix animation phase, so they demonstrate removed staging work
but not a throughput improvement or fixed-pose parity. The look-up
result does not justify treating compact mirror staging as the main
cost: the scan and per-object work for other passes remain.

With `RADIANCE_EARLY_SHADOW_ADMISSION=1`, the Vulkan prototype computes
the same cascade mask before staging an unindexed caster. It avoids
cloning the render object or preparing its shadow instance if no
cascade admits it. Indexed casters retain their existing path, and
unbounded casters remain conservative. The submission still emits
opaque casters before cutout casters, with their original order within
each list. This is per-object admission, not a group broadphase.

In a same-executable off/on/on/off PAL5Q release comparison at Mingzhou,
arrival shadow staging fell from about 4,730 to 2,171 objects/frame,
with about 3,317 cascade draws in both modes. Looking up, staging fell
from about 4,590 to 1,214, with about 1,860 cascade draws. Compare
bucketing plus the later shadow-cull timer, because the prototype moves
tests into bucketing. In the last on/off pair that sum was 6.99 ms
on versus 7.71 ms off at arrival, and 4.24 versus 4.75 ms looking up.
Arrival FPS was 40.10/41.75 on and 29.81/36.42 off; look-up FPS varied
substantially in both modes (44.52/54.86 on and 35.04/49.28 off). These
short matched-camera runs do not establish fixed-pose parity or a
stable whole-frame speedup. The prototype remains opt-in.

A separate rigid-group trial extended the index to 1,180 frame-driven
render entities and skipped the per-object loop only when a group's
bounds missed the main view, every possible mirror view, and every
shadow cascade. It used the same executable in off/on/on/off order
with early shadow admission enabled in both modes. At Mingzhou arrival,
596 groups (1,106 objects) were skipped. Looking up, 905 groups (1,444
objects) were skipped. Aggregate shadow and mirror draw counts stayed
close. However, index time increased from 0.43-0.47 to 1.47-1.49
ms/frame at arrival and from 0.41-0.42 to 1.35-1.44 looking up.
Bucketing plus shadow culling ranged from 7.00-7.45 off versus
7.21-7.32 ms on at arrival, and 4.23 off versus 4.58-4.72 looking up.
The trial was removed. Rejection is sufficient to skip substantial
work, but expanding the existing world-space index is too expensive
for these props. A follow-up should avoid rediscovering and validating
the same prop groups every frame, while retaining a fallback for
geometry or transform changes.

Water discovery now records which render components contain water as
objects are inserted. Material overrides preserve the program's
surface role. This skips scanning objects in dry components without
caching moving water bounds, changing water selection order, or
removing the fallback for uncertain mirror views.

In a same-executable off/on/on/off run at the two Mingzhou cameras
(`8f142fa4`, `0fb4b297`, `72105768`, `79d49757`), with early shadow
admission and the water bounds precheck enabled throughout, mirror-view
discovery dropped from 0.358-0.371 to 0.024-0.025 ms/frame at arrival
and from 0.352-0.363 to 0.022-0.024 looking up. Mirror-only admissions
stayed near 236 and zero, respectively; shadow candidate counts were
also stable. Total bucketing did not improve at arrival (7.88-7.94 ms
off, 8.00-8.30 on) and was lower looking up (5.01-5.18 off, 4.81-4.98
on). These short runs establish a discovery saving, not a general
FPS gain or matched-phase visual parity.

Another shadow admission trial projected only the AABB corners that
determine the light-space extrema, rather than all eight corners.
The decisions matched the original test over a grid of bounds under
a mixed-sign transform and at cascade boundaries. The same-executable
off/on/on/off Mingzhou run (`72284f55`, `4522fe14`, `70205444`, `bd045d7a`), with
early shadow admission on, showed no repeatable bucketing or FPS gain.
Bucketing was 7.01-7.20 ms off versus 7.15-7.19 on at arrival and
4.38-4.41 versus 4.36-4.38 looking up. The trial was removed.

Mingzhou's loader tagged zero of 810 map props for the static broad phase:
788 had armature roots, 20 had a clip-0 asset, and two had attachments.
The scene preparer now requests the static index only when the loader
actually tagged a prop. Maps with tagged props keep the existing index;
this does not reclassify frame-driven geometry or change pass admission.
In the same-executable scan/skip/skip/scan comparison (`0bbc6dac`,
`0c8b1386`, `74d80309`, `2ad103cb`), with early shadow admission on,
index time fell from 0.41-0.44 ms per frame to 0.001 ms. Total bucketing
fell from 7.28-7.35 to 6.56-6.58 ms at arrival and from 4.30-4.38 to
3.90-3.93 ms looking up. Observed rates were 39.61-40.40 versus
42.78-43.09 FPS at arrival and 53.44-54.02 versus 55.28-56.40 looking up.
There were zero indexed groups in all runs; aggregate mirror and
cascade draw counts stayed close. These are matched-camera, not
matched-animation-phase, samples.

A per-object cache also tried reusing the exact world AABB when the
world matrix matched, with invalidation on local bounds writes and a
fallback for dynamic or view-dependent bounds. In the off/on/on/off
Mingzhou run (`126e418a`, `1c15068f`, `49cef3eb`, `14e5a59f`), arrivals
overlapped (7.07-7.21 ms bucketing off, 6.99-7.14 on). Looking up was
lower with the cache (4.41-4.48 off, 4.03-4.36 on), but the smaller
gain was only 0.05 ms, and the run-to-run spread was larger. Aggregate
mirror and shadow counts stayed close. The cache was removed: it adds
a matrix and bounds to every Vulkan render object while still visiting
every object. A prop-level broad phase should avoid that visit, not
replace a bounds transform with a lookup at every draw.

`RADIANCE_RIGID_GROUP_PREFILTER=1` tries a component-owned alternative:
cache a union of eligible rigid draw bounds, refresh it after geometry
or eligibility changes, and reuse its world bounds while the published
matrix is unchanged. A group is rejected only if it misses the main
view, all relevant mirror views, and every active shadow cascade.
Uncertain bounds, view-dependent geometry, mutable material overrides,
and deferred producers use the existing path. Groups that survive
still use the original individual draw tests and ordering.

With early shadow admission on, the initial off/on/on/off Mingzhou
comparison (`864dabe7`, `878dff8b`, `272c8863`, `6fc6c8cd`) skipped 613
groups/1,123 objects at arrival and 956 groups/1,508 objects looking up.
Arrival mirror staging fell from about 2,232 to 1,109 records/frame;
aggregate mirror-only and shadow admissions stayed close. Bucketing
went from 7.17-7.18 to 6.46-6.91 ms at arrival and from 4.25-4.33 to
3.93-4.04 ms looking up. One on run spent 14 ms/frame acquiring a
swapchain image looking up, so its FPS was not comparable. A follow-up
on/off pair with lazy allocation and stricter override fallback
(`1415e02f`, `1c6a7169`) reproduced the same skip counts. Bucketing was
6.92/6.85 ms at arrival and 3.84/4.04 ms looking up; FPS was lower with
the prefilter in that pair. The experiment remains opt-in: looking up
showed less bucket work, but neither a repeatable whole-frame gain nor
fixed-phase draw and image parity has been established.

That pair still collected about 19,000 visible scene nodes and
resolved about 3,930 render components per frame with the prefilter
either on or off. The visible-node walk plus renderer discovery cost
1.13-1.81 ms/frame in those samples, before the candidate loop. A
retail-aligned next step is a persistent exterior index queried before
flattening the prop list, with independent main, reflected, and light
queries and a separate fallback for records that cannot be spatially
rejected. Preserve original entity/draw ordinals when emitting the
admitted set; keep node visibility, transform, and attachment updates
independent of render admission. Do not assume the collision/grass
`.ctr` tree is this retail render tree.

PAL5/PAL5Q windowed Vulkan scenes using the PAL5 scene preparer reuse
an ordered list of visible render producers by default until a structural, visibility,
or component-presence change. Transform-only nodes still contribute to
the original depth-first ordinals, but are not visited on cache hits.
Transforms, components, and pass admission are read live; offscreen and
headless rendering still use the original traversal. The invalidation
epoch is shared by scenes on the render thread because entities can be
shared. It may rebuild more often in scenes with frequent edits.

Same-executable PAL5Q Mingzhou off/on/on/off runs (`0db7f6c9`, `be8ef0c0`,
`e81837ec`, `d2445dea`) matched the camera and left early shadow admission
and the rigid-group prefilter off. Collection plus discovery went from
1.36–1.74 to 0.15–0.16 ms/frame at arrival and 1.28–1.66 to about
0.13 ms/frame looking up, with no roster rebuilds during the measured
windows. FPS went from 38.80–41.29 to 42.06–43.92 at arrival and
46.98–51.94 to 56.81–57.29 looking up. Live starts differed by up to
76 visible nodes and two rendering components; these are throughput
samples, not fixed-phase image parity. A fixed-input Vulkan fixture
compares ordered draws and preparation transforms after visibility,
component, and attachment changes. Shushan on/off/off/on
(`c3eb6860`, `e57933c2`, `e318e366`, `1b7910ab`) reproduced the lower
collection cost at arrival, plaza, and look-up, though plaza FPS
overlapped and the other views were near 60 FPS. To diagnose a regression,
set `RADIANCE_RENDER_ROSTER=0` to restore the original walk. The roster
removes repeated discovery but still sends every producer to bucketing;
retail's independent spatial queries before candidate emission are not
yet implemented.

The rigid prefilter now counts eligible bounds reused versus refreshed.
PAL5Q census runs with both the roster and rigid prefilter enabled had
zero roster rebuilds in the measured windows:

| Map and views | Producers/frame | Eligible groups/frame | Reused/frame | Refreshed/frame |
| --- | ---: | ---: | ---: | ---: |
| Mingzhou arrival and look-up (`daec3182`) | 3,932 | 1,279 | 1,257 | 22 |
| Shushan arrival, plaza and look-up (`f11f2080`) | 1,891 | 468 | 456 | 12 |

Both maps still have zero loader-tagged static props. A cached-bounds
hit is not a static classification: these are visits, not a count of
distinct producers, and refreshes include invalidated geometry or
eligibility as well as changed world matrices. The figures cover only
groups the prefilter can bound conservatively. They support trying
sparse, change-driven index maintenance rather than picking targets
solely from the loader's static tag or rescanning every producer each
frame. A changed producer must be updated in the tree or returned to
the live fallback before the next query. These runs measured churn,
not a new speedup.

The Vulkan bounds tree now supports sparse refits. The existing tagged
prop path uses them when bounds change without a producer or indexed
membership change: it recomputes the affected leaf and propagates the
union upward until it stops changing. Membership changes still rebuild
the tree. Main, mirror and cascade queries share the new bounds; leaf
membership and the original per-object tests remain unchanged. This
does not make the existing tagged path eligible for Mingzhou or Shushan.

The experimental `RADIANCE_PRODUCER_INDEX=1` uses that tree with the
render roster in windowed PAL5/PAL5Q Vulkan. Published
world changes, rendering replacements, and changed presentation state
queue producer slots for refresh. Roster changes or invalidated rigid
geometry rebuild membership. It unions the results of separate main,
possible mirror, and cascade queries before ordinary bucketing, then
keeps the original producer and object order. Unbounded, deferred,
water, billboard, skinned, and other unsupported producers remain on
the live path. An unknown mirror set or missing shadow volumes bypasses
the tree. This is a conservative producer broadphase, not a copy of
the native tree format or an implementation of its `0x80` rule.

The first PAL5Q Mingzhou off/on/on/off runs (`62024bef`, `3439b6f9`,
`bf923bec`, `5a2fed52`) held the roster on and the flat rigid and early
shadow prefilters off. The tree handled about 22 dirty producers per
frame with zero steady-state rebuilds. It rejected about 570 producers
at arrival and 865 looking up, at a measured update/query cost of
0.045–0.058 ms/frame (excluding reflection-view discovery). Bucketing
went from 6.63–6.69 to 6.05–6.47 ms at arrival and 3.73–3.87 to
3.24–3.53 ms looking up. Full-frame throughput overlapped, and the
matching camera did not fix the live animation phase. Keep the
experiment opt-in. Component discovery still walks the compact roster;
the tree bypasses the heavier candidate work, not the discovery walk.

The same-state Vulkan fixture now compares the original walk, the cached
roster, and the roster with the producer tree enabled. It checks ordered
main and reflection draw identities, each cascade, and color and shadow
instance matrices through movement, visibility, component changes, and
child detach and reparenting. The indexed scratch state persists across comparisons, so
moving a child exercises the existing tree's refit path. The fixture also
checks a nonempty mirror-only draw list and switches between scenes
with equal producer counts but different geometry before switching
back, reusing the same renderer scratch state. This covers fixture draw output,
not full-scene image parity.

The opt-in tree now retains separate color and shadow admission bits.
A producer admitted by the main or reflected view but missed by every
cascade no longer stages shadow candidates. Unindexed producers keep
both bits, and admitted casters still use the original per-object
cascade tests. A Vulkan fixture verifies the color-only case with
the separate early-shadow option disabled.

The updated tree matched live ordered signatures, preparation inputs,
and final pixels in both paused Mingzhou views (`b9359f94`). A separate
live off/on pair (`e120e16b`, `7dd2f6fb`) staged about 4,730/3,673
shadow candidates at arrival and 4,590/3,220 looking up; those counts
measure the whole tree, not the incremental bit split. Bucketing
was 7.52/7.09 and 5.01/4.32 ms/frame, with 38.90/39.08 and
44.18/46.39 FPS respectively. The Shushan repeat (`64f56b6c`) stopped
during map loading after a memory allocation failure. The single live
pair is not enough to promote the tree.

The opt-in tree also keeps mirror admission separate from main color
admission. A producer admitted for another pass but outside all possible
mirror frusta skips reflection-only staging. The final mirror frustum
and water-plane tests still run for staged objects, and an unknown
mirror set still bypasses the tree. Paused Mingzhou arrival and look-up
matched ordered draw signatures, instance inputs, and final pixels
(`5c10469a`). With the current defaults, tree-off/on/on/off runs
(`5e7afe76`, `ef6c1c84`, `ddfcd970`, `84baa865`) cut arrival
mirror staging from about 2,232 to 381 per frame while admitting about
236. Arrival bucketing was 6.55–6.74 versus 5.84–6.01 ms/frame,
and FPS was 44.62–45.40 versus 46.27–48.14. Look-up bucketing was
3.78–3.88 versus 3.34–3.41 ms/frame, with both on runs near 60 FPS.
This comparison measures the whole tree and does not isolate the
incremental mirror bit.

The updated tree also matched paused Shushan arrival, plaza and look-up
draw signatures, instance inputs, and final pixels (`52901764`). With
the same defaults, Shushan off/on/on/off runs (`3618ba6a`, `2893d912`,
`b4f9cece`, `d16a6f8b`) reduced bucketing from 1.93–1.99 to 1.64 ms
at arrival, 5.09–5.29 to 5.02–5.03 ms in the plaza, and 1.70–1.71 to
1.44–1.49 ms looking up. Plaza mirror staging dropped from about 286
to 126 entries/frame. All runs presented near 60 FPS, and total plaza
render time did not improve consistently. The agent's request-to-ready
transition took 1.84–3.53 s with the tree off and 1.85–1.87 s with it
on; the two enabled transitions each rebuilt once and spent about
0.9–1.0 ms in total tree update/query work during that window. The
coarse readiness polling and first baseline's longer load preclude a
load-speed claim. Keep the tree opt-in: Shushan confirms the bucketing
savings, but not a repeatable end-to-end improvement.

With the default SIMD bounds scan active, a new same-build Mingzhou
arrival off/on/on/off series (`36fef648`, `d92ee540`, `ea7e817d`,
`39331c3e`) measured **6.173 / 5.591 / 5.546 / 6.318 ms/frame** in
bucketing and **45.68 / 46.57 / 46.86 / 45.14 FPS** at the same camera.
The tree rejected 570–571 producers in the enabled samples' final
frames, cost 0.057–0.059 ms/frame to update and query, and had no
steady-state rebuilds. Exact alpha scan counts stayed near 60.2/frame
and GPU frame time stayed within 3.69–3.78 ms. This confirms the benefit
at CPU-bound Mingzhou independently of the scalar bounds scan. It does
not replace the capped Shushan evidence or qualify a global default
across both titles.

The now-removed benchmark override explicitly selected Vulkan
`IMMEDIATE` presentation for throughput experiments. Production uses
normal mailbox/FIFO selection. With immediate presentation
confirmed, Shushan plaza tree off/on/on/off (`7250adb5`, `907c76af`,
`740bb89c`, `2015fead`) measured **62.39 / 64.02 / 65.64 / 65.61 FPS**
and **4.263 / 4.097 / 3.994 / 4.086 ms/frame** in bucketing. Both enabled
runs rejected 94 producers in the final frame and had no steady-state
rebuilds. Each enabled transition rebuilt once, and all four
request-to-ready times were within 1.81–1.86 s. The final baseline was
effectively tied with the faster enabled sample despite clearing 60 FPS.
Keep the producer tree opt-in; removing the presentation cap did not
isolate an end-to-end gain at this plaza camera.

Original PAL5 also showed no repeatable end-to-end gain in two
same-build immediate-present series at fixed cameras. Kuangfeng's
mountain path (`ddeb40d6`, `f7cad78c`, `6507426e`, `92d9c219`) measured
**54.93 / 59.37 / 58.26 / 58.73 FPS** off/on/on/off; bucketing was
8.488 / 8.215 / 8.148 / 8.273 ms/frame. The staged Shenjiang view
(`31c640a7`, `648963cc`, `42bd1f48`, `d7d8bbd0`) measured
**225.07 / 261.77 / 267.02 / 272.91 FPS** with bucketing at
1.574 / 1.232 / 1.239 / 1.279 ms/frame. Enabled runs rejected 353 and
410 producers respectively in their final frames, with no steady-state
rebuilds. The faster baseline in each series overlaps or beats an
enabled run. Neither series synchronizes animation phase, and the
Shenjiang fixture is not a native save import. The tree remains opt-in
in both games; Mingzhou's result does not justify a global default.

The paused pose-demand census now joins actor nodes to the main buckets,
all mirror buckets and shadow cascade buckets. Counting captured actors
with a playing armature and a nonempty palette, PAL5 Kuangfeng (`7a24ce0c`)
had 10: eight linked to main and shadow, one to shadow only, and one
without a linked bucket. PAL5Q Mingzhou arrival (`f05f8dde`) had 164:
81 linked to shadow only, 33 to mirror and shadow but not main, and
47 without a linked bucket. Looking up removed main and mirror links
but still left 81 shadow-only actors. PAL5Q Shushan plaza (`319edc03`)
had 87: 25 without a linked bucket and four linked to shadow only.
Shushan arrival and look-up had 86/87 and 85/86 without a linked bucket,
respectively.

These are actor-level bucket observations, not a count of independent
rigs, final device submissions, or actual bone reads. A missing link
does not rule out shared render ownership, sockets, effects, gameplay
or a future view. In particular, main-view visibility alone would miss
114 of the linked Mingzhou arrival actors. No pose work is skipped by
this diagnostic.

The structural follow-up counted valid compact tick and publication
plans among actors with no linked bucket. PAL5 Kuangfeng (`bfcb5d29`)
had none; PAL5Q Mingzhou (`37a2a416`) had 40 at arrival and 70 looking up;
PAL5Q Shushan (`2af2e457`) had 77 at arrival, 17 at the plaza, and 76
looking up. Shushan arrival also had one unlinked playing actor with an
observable structural dependent (a mirrored frame with a render
component or non-mirrored child, or a child of a detached palette bone).
These counts describe the captured root armatures only.

The DFF loader binds detached bones to scene-graph mirror frames, and
the armature copies their local matrices separately from detached world
publication. PAL5/PAL5Q field weapons and ref-items attach to socket
frames; point lights can retain a socket as their anchor; projectile
effects can resolve and read a socket's world transform directly. These
paths are not gated by the actor's main bucket. No child or render
component on a mirrored frame does not exclude these direct reads.
Separate live timing captures measured bone sampling, detached world
propagation, and frame mirrors at about 2.94/0.99/0.49 ms/frame in
Mingzhou (`bdd81233`) and 2.51/0.85/0.48 ms/frame in Shushan plaza
(`7250adb5`). These are whole-view totals, not the cost attributable to
the unlinked actors or a forecast of savings from deferral.

An opt-in per-armature timing census counted work over 60 fixed animation
steps at each frozen camera. The table counts only root armatures with
valid compact tick and publication plans, no linked main/mirror/shadow
bucket at either endpoint, and no observed structural dependents at
either endpoint. Publication time includes the frame-mirror copies.

| View | Matching armatures | Tick / publication (ms per step) |
| --- | ---: | ---: |
| PAL5 Kuangfeng (`20eacc6f`) | 0 | — |
| PAL5Q Mingzhou arrival (`d26faaa8`) | 40 | 0.996 / 0.632 |
| PAL5Q Mingzhou look-up (`d26faaa8`) | 70 | 1.328 / 0.709 |
| PAL5Q Shushan arrival (`b45ccb50`) | 76 | 2.055 / 1.103 |
| PAL5Q Shushan plaza (`b45ccb50`) | 17 | 0.419 / 0.212 |
| PAL5Q Shushan look-up (`b45ccb50`) | 76 | 1.965 / 0.994 |

Every timed root in these captures ran exactly 60 ticks and 60
publications. The bucket memberships were sampled at the endpoints,
not at every intermediate frame; the results include timer overhead
and do not check direct socket/transform reads or nested armatures.
These are measured CPU costs for a candidate group, not demonstrated
savings or proof that the group can defer its pose.

A follow-up captured bucket membership after each of 60 individual
animation steps at fixed cameras. None of the endpoint candidates
acquired a main, mirror, or shadow link at an intermediate sample:
40 at Mingzhou arrival (`eb19c5d6`), 76 at Shushan arrival (`736b9497`),
and 17 at Shushan plaza (`2dbb3cde`). Their compact eligibility and
observed structural-dependent flags were also unchanged. Per-armature
tick and publication counters confirmed one update per step; the
presentation counter can advance on paused frames and was not used
to count animation steps. These remain bucket observations for the
sampled views, not coverage of direct bone reads or moving cameras.

The opt-in pose census also counts projectile endpoint and anchored-light
world-transform reads on registered mirrored bone frames. Both counters
were zero for the captured roots over 60 steps at Mingzhou arrival
(`dda01952`, 172 roots with counters) and Shushan arrival (`d5a7bed8`,
88 roots). These idle field fixtures did not exercise those paths.
Other readers and writes are not counted: for example, NPC head rotation
can resolve the mirrored head frame and retain its HAnim component.
The zero counts do not establish that the candidate poses can be deferred.

Controlled fixtures exercised the actual projectile endpoint resolver and
scene light resolver with registered mirror frames and no draw buckets.
With the census enabled, each attributed one read to the correct
armature; falling back to the actor origin did not increment either
counter. World positions were unchanged with counting disabled. These
are positive checks of the instrumentation, not observations from a
retail or live scripted effect scene.

The renderer also has an earlier pose consumer: `CoreEntity::update_tree`
advances the detached armature before visiting child meshes and dispatches
its events after the child update. `SkinnedMeshComponent::on_updating`
reads published bone world transforms and refreshes the skin palette
before submitting a pending pose. Vulkan uses that pending palette for
its conservative posed bounds *before* deciding main, mirror, and shadow
admission. Moving publication after the final bucket decision would
therefore be circular with the current bounds path. A deferral experiment
needs either admission independent of the current palette or a separate
pose-preparation boundary that still supplies it before culling; it must
also preserve the scene-graph mirror updates and event order.

Per-armature instrumentation separated eager palette refresh from bone
ticks and publication over 60 fixed animation steps. For compact roots
with no linked bucket or structural dependent at either endpoint, the
palette loop alone measured:

| PAL5Q view | Roots | ms/step | Joint visits/step | Matrix rebuilds/step |
| --- | ---: | ---: | ---: | ---: |
| Mingzhou arrival (`c8c35970`) | 40 | 0.179 | 6,302 | 4,770 |
| Shushan arrival (`5574f5d5`) | 76 | 0.408 | 28,628 | 10,620 |
| Shushan plaza (`647ed333`) | 17 | 0.109 | 6,589 | 2,631 |

PAL5 Kuangfeng (`c127ed4c`) had no compact roots in that group. Joint
visits include revision hits across mesh consumers, while a rebuild
does not necessarily change the resulting matrix. The timings exclude
posed bounds and vertex deformation. They show eager work even with
no linked bucket, but not how much could be removed without changing
pass admission.

The same census now separates nonempty refresh calls where every joint
revision hits. Across all timed roots, these scans cost only about
**0.050 ms/step** at Mingzhou arrival (`032b64ca`), **0.071 ms/step**
at Shushan arrival (`70707d0e`), and **0.063 ms/step** at Shushan plaza
(`0f86da79`). The compact, unlinked groups accounted for 0.006, 0.067,
and 0.013 ms/step, respectively. Shushan arrival's unlinked group
made about 17,798 joint visits per step in all-hit scans, but those
visits were cheap relative to palette refreshes that rebuilt matrices.
The measurement includes timer overhead, and all-hit scans are not
necessarily duplicate reads of a shared palette. It does not justify
adding a pose-generation cache solely to bypass those scans.

A lane-parallel x86-64 palette matrix multiply matched the scalar
matrix bits in 1,709,591 live comparisons in PAL5 (`0689a8ef`) and
3,628,442 in PAL5Q (`8a5fada0`). It did not materially reduce palette
refresh time. For Shushan arrival's 76 unlinked compact roots, scalar /
SIMD / SIMD / scalar (`48039578`, `3266f66c`, `69fbbda8`, `22b880de`)
measured **0.503 / 0.488 / 0.505 / 0.508 ms/step**, with 28,628 joint
visits and about 10,620 rebuilds per step. The trial was removed; it
neither avoids matrix rebuilds nor changes pose timing.

The authored DFF morph sphere is not a drop-in pre-pose bound. A
diagnostic compared its local AABB with already computed exact weighted
alpha AABBs over 60 animation steps. Escapes occurred in **540/540**
samples in PAL5 Kuangfeng (`084acfba`), **3,221/3,221** in PAL5Q Mingzhou
arrival (`65d9ed9e`), and **12,060/12,300** in Shushan plaza (`e1839c17`).
Process-wide peak face excess was about 37, 146, and 167 local units,
respectively, including frames outside the step interval. These are
updated draw samples, not distinct meshes or observed false culls.
The comparison rejects direct reuse of the stored sphere in the current
pose space; it does not qualify a different coordinate mapping or a
clip-wide conservative bound.

The live per-joint envelope that Vulkan already computes for coarse
admission contained every sampled exact weighted alpha AABB over 60
fixed-camera steps: **3,221/3,221** in Mingzhou arrival (`13e6ce78`) and
**12,286/12,286** in Shushan plaza (`c89f4c3d`), with no invalid comparisons.
Unlike the authored sphere, this envelope uses the current palette.
It can be loose: the process-wide maximum outward face slack was about
51 local units in the Mingzhou run and 484 in the Shushan run, including
frames outside the interval. Do not substitute it wholesale: containment
prevents false rejection but does not prevent extra admissions. A
candidate refinement is to skip a scan only where the envelope makes
every applicable pass test decisive, with the exact path retained for
boundary cases, unsupported bounds and any remaining exact consumers.
The containment census does not estimate that hit rate or remove scans.

A separate decision census ran alongside the exact path over another
60 fixed-camera steps. It counted only newly scanned weighted-alpha
objects and compared decisive coarse decisions against the exact
world AABBs. At Mingzhou arrival (`cfa934c3`), the coarse envelope
settled every applicable test for **2,700/3,240** scans (83.3%);
at Shushan plaza (`3ac5d623`), it settled **12,030/12,209** (98.5%).
Neither run had invalid bounds or a disagreement on a decisive test.
Both exercised the mirror for every sample. Mingzhou had 180 ambiguous
main tests and 480 ambiguous mirror tests (with overlap); Shushan
had 179 ambiguous mirror tests and no ambiguous main tests. No sampled
shadow test fell back to the exact color AABB, so these runs do not
qualify that fallback. These are counts of scans, not vertex-weighted
work or an FPS estimate. The current sort input still uses the exact
centroid, and the census leaves all bounds and submission behavior intact.

The census also reports vertex-weighted totals before optional
deduplication. Over 60 fixed-camera steps, decisive samples represented
**6,445,811/7,662,299 vertices (84.12%)** at Mingzhou arrival
(`8d82e797`) and **16,325,571/16,471,491 (99.11%)** at Shushan plaza
(`3f161846`). There were no invalid bounds or decisive disagreements.
Neither run exercised a live color-AABB shadow fallback. These are
sample weights, not avoided scans or measured frame-time savings.

The census now records the bound selected by the actual caster
admission path, before its cascade result. The `mesh.skin_bound_proof_shadow_`
counters distinguish `color` (the fallback), `separate` (shadow pose or
billboard bounds), `unknown` (conservatively admitted by the bounds test),
and `no_candidate` (no cascade admission for this sample). Their sum
accounts for every sampled scan, including invalid envelope samples.
`shadow_tests` counts only color fallbacks compared with the envelope.
An unknown separate bound does not trigger a color fallback.

Three PAL5Q runs used the source counters over 60 fixed-camera steps
each. The counts distinguish an unused color fallback from a run
that did not exercise caster admission at all:

| View and shadow path | Exact scans | Separate bounds | No candidate |
|---|---:|---:|---:|
| Shushan plaza, default (`cac7a6bf`) | 12,176 | 6,958 | 5,218 |
| Shushan plaza, forced CPU first-joint (`ce9027cb`) | 12,276 | 6,960 | 5,316 |
| Mingzhou arrival, default (`ab3ad942`) | 3,238 | 3,238 | 0 |

No sample had unknown bounds or used the color fallback. These were
separate runs at fixed cameras, not synchronized pose comparisons.
The loader opts PAL5 skinned components into first-joint shadows, and
the current weighted color path requires that opt-in. When an ordinary
weighted object requests a shadow update, both the GPU first-joint
path and its CPU fallback publish their own caster bounds. A different
camera angle or forcing CPU skinning is therefore not a sufficient
way to exercise the color fallback. This does not rule it out for
other material or pose paths; a deliberate runtime fixture would
qualify the engine fallback, not establish that retail or a stock map
uses it.

A synthetic color-AABB shadow control puts two exact boxes
inside one coarse box on opposite sides of a cascade edge. The coarse
test must defer to the exact box; the exact test admits only one caster.
The Vulkan weighted-color readback test also routes a real Vulkan
weighted-alpha object with no separate caster bound through the
production cascade candidate code. One cascade admits the object;
the other intersects only the coarse envelope and rejects the exact
color box. Both early and deferred cascade admission produce the
same lists. This verifies the engine fallback, not shadow-map pixels
or the presence of that caster path in a stock map. Outside of
admission and transparent sorting, Vulkan can also use a centroid as a
fallback for instance light selection. The PAL5 skin programs do not opt
into that path; an eventual generic scan bypass must still exclude or
preserve that use. The weighted skin path also invalidates the rigid
producer bounds cache, so it must not begin publishing reusable rigid
bounds as part of this optimization.

The consumer audit distinguishes the per-palette scan result from
per-view admission. The weighted split-alpha path now retains the
applied GPU palette and computes its exact local AABB and midpoint on
the first read of either value. Both reads share the same result for
that pose. Publishing another pose invalidates the result, and a CPU
vertex update replaces it with the CPU-derived bounds. A deferred
atomic with supplied admission no longer forces an unused bounds
read in the Vulkan candidate loop. Ordinary per-draw culling still
requests exact bounds; no envelope has replaced those decisions or
changed public bounds metadata. Current Vulkan reads fall into three
groups:

| Consumer | Requirement for a future scan bypass |
|---|---|
| Main, mirror and shadow admission | Keep decisions independent for each view. The mirror also tests its water clip plane. When an eligible caster has no separate shadow-bound source, the cascade test falls back to the color AABB. A present source with unknown bounds is not the same as no source. |
| Centroid-dependent rendering | Preserve legacy transparent order outside native replay and the explicit centroid comparator control. Generic water-plane/nearest-water selection and instance-light sampling can use the midpoint; exclude those consumers unless their exact value is preserved. The PAL5 weighted skin programs are neither water surfaces nor instance-light programs. |
| Bounds exposed outside admission | Main/mirror captures expose world bounds and main distance metadata. The generic editor also reads `RenderObject::local_aabb` for scene framing. Keep exact diagnostic values when requested or label bounds by provenance; do not silently publish an envelope as the previous exact result or populate the static/rigid caches with it. |

An admitted or rejected envelope is a decision for a particular view,
not an exact bound for that palette revision. A second view can need
the exact box without advancing the pose. A first-view bypass must
leave exact bounds unmaterialized, not mark them current merely
because the GPU palette is current; a later ambiguous view needs
access to that same palette for the exact scan. Qualify this with a
frozen camera bracket whose first view is decisive and second view is
ambiguous. For the live caster prerequisite, setting
`RADIANCE_CPU_SHADOW_SKINNING` alone is not a fallback control:
the CPU first-joint path publishes a separate shadow bound too.
Verify that an eligible live caster actually reaches the cascade
test without either shadow-bound source. The lazy publication changes
when the exact scan runs, not which bounds an existing consumer reads.

The first Vulkan admission trial used a switch that is no longer needed.
For qualified pending weighted split-alpha bounds, the main
frustum may reject from the envelope without resolving exact bounds.
A mirror-only candidate carries that envelope to the selected mirror;
its frustum and clip height are tested independently. An ambiguous
result resolves exact bounds, and an admitted mirror capture still
records the exact box. Shadow selection requests color bounds only
when no separate caster source exists, not when a separate source
exists with unknown bounds. PAL5's frame planner does not read candidate
geometry. In ordinary main views with a resolved skin packet sort point,
the planner can use the existing order without an exact centroid or
box. These draws still test mirror admission independently and resolve
exact bounds on an ambiguous mirror result. Captures, auxiliary views,
and materials that sample lights at the centroid retain their exact
metadata. The trial compared `mesh.skin_alpha_sort_bounds_ns` calls
and `mesh.skin_alpha_bounds_scanned_vertices`; the vertex counter
counts the deduplicated path's inputs, and
`mesh.skin_alpha_bounds_deferred_main` counts draws whose main metadata
did not request an exact scan.

`mesh.skin_alpha_scan.*` attributes each materialized pose to the first
exact bounds or centroid consumer. Cached reads don't count again, so
the sum of those counters matches `mesh.skin_alpha_sort_bounds_ns`
calls. Later consumers of the same bounds aren't attributed separately.

An isolated PAL5Q Mingzhou arrival A/B/A
(`4b9a482a` / `9c1ad544` / `78ef3902`) held the same follow-camera eye
and target across all three samples. With the combined proof trial on,
exact split-alpha scans fell from about 60.25 to 8.91 per frame and
processed vertices from about 129,855 to 13,620 per frame (89.5% fewer).
Scan time fell from 0.868–0.878 to 0.093 ms/frame, and about 5.69
main candidates per frame deferred their geometry metadata. The
final transparent draw count was 25 in each sample. These were live
samples, not matched-animation or pixel-parity captures, and predate
the scoped rollout.

In a follow-up live proof sample at the same Mingzhou camera
(`5755cb62`), the first-reader counters accounted for all 3,501 scans
over 390 frames: 2,022 in mirror admission (5.18/frame, 58%) and 1,479
in the main frustum test (3.79/frame, 42%). There were no first reads
for an unavailable sort point, other main metadata, or shadow caster
bounds in that interval. The control (`39fe3252`) attributed all
25,418 scans over 425 frames to eager bounds reads. Tighter conservative
visibility proofs now address the measured residual more directly than
expanding sort-point or shadow coverage at this camera.

With the bounds proof enabled, the experimental witness tried a
second admission test when the outer envelope straddles a view plane or
the reflection clip plane. An AABB from at most 16 actual posed vertices
is contained in the exact posed AABB. If the sampled box passes the view's
same frustum and clip tests, the full box must pass too; a rejected sample gives
no conclusion and still uses the full scan. This does not substitute
sampled bounds or a sampled centroid for exact draw metadata or shadow
bounds. Unsupported or nonfinite inputs also keep the exact path.

In matched-camera live Mingzhou runs, adding the witness (`c0e0835d`)
to the outer proof alone (`5450e88c`) cut full scans from 8.82 to 1.34
per frame (85% fewer). The remaining scans were 0.30 main and 1.03
mirror per frame. Full scans processed about 4,302 vertices per frame
versus 13,789 with the outer proof alone. Witness attempts processed at
most another 157 per frame. The measured scan plus witness timers
totaled about 0.045 ms/frame, versus 0.098 ms/frame for the full scans
with the outer proof alone. These are CPU timings for the named
operations, not whole-frame or FPS measurements.

All 12 held Mingzhou pairs (`3efeeca8`) matched final pixels and
ordered signatures with reflections active; 11 recorded successful
witness tests. Eight PAL5 Shenjiang pairs (`2f54c714`) also matched,
but none recorded a successful witness at the original camera.
A 38-angle Shenjiang sweep (`43538cdd`) kept reflections active in
every pair and exercised successful witnesses at 11 angles. All 11
matched the exact control in final pixels and ordered signatures.
The signatures also matched at the other angles. Two angles with no
successful witness had screen-pixel differences within a single mode,
so those images are not stable visual controls. A focused repeat
(`afbb0278`) matched all eight witness-active pairs; an exact-only
control (`c12a42ac`) reproduced intermittent screen-pixel changes at
three of 12 comparisons without either bounds proof. The Vulkan
screenshot helper reads the last swapchain image after presenting it,
without reacquiring it. This violates the
[Vulkan presentation lifetime rule](https://docs.vulkan.org/refpages/latest/refpages/source/vkQueuePresentKHR.html)
and makes screenshot readback a candidate source of the instability,
not an established cause. The witness was removed before rollout.

A follow-up diagnostic copied the rendered swapchain image before
presentation, while the application still owned it, and compared the
raw RGBA bytes. Four of 12 exact-only Shenjiang comparisons
(`13a7a447`) still differed in RGB near the top edge; alpha, camera,
and ordered signatures agreed. Invalid post-present readback therefore
isn't required to reproduce this Shenjiang fluctuation. The same
pre-present capture matched in all eight witness-active Shenjiang
comparisons (`c331e003`) and all 11 witness-active Mingzhou
comparisons (`a44cdc21`), with reflections active throughout. The
diagnostic did not change normal screenshot handling.

Disabling debug camera mode was not a HUD-only control: it restored the
gameplay camera and changed the draw signatures (`e48bb99e`, `98480b61`).
The gameplay view was stable in those captures, but this does not isolate
the overlay as the cause of the fluctuation.

The HUD-only control (`01a0db37`) left debug camera mode, the paused
simulation, and both disabled bounds proofs unchanged. With reflections
active, 24 comparisons across four held views retained identical
camera and ordered draw/instance signatures between HUD phases.
Repeated pre-present frames varied in 6 of 24 HUD-visible pairs and
5 of 24 HUD-hidden pairs. Both modes showed RGB-only changes in the
same top-edge region, at the same camera angle. The overlay is not
required to reproduce the drift. The next discriminator is to compare
the actual scene and reflection targets, tagging frames by in-flight
slot and acquired image rather than comparing final color alone.

The exact-only target replay `62328b46` at the reproducible Shenjiang
yaw captured 64 rendered frames before presentation. Across 48
held-pose comparisons, the planar reflection color matched every
time. Final RGB varied in 38 comparisons: the offscreen scene color
also changed in 28, while all 10 other differences appeared only in
final color. Both patterns occurred even with the same in-flight slot
and swapchain image. For example, frames 28 and 29 had identical
scene and reflection targets but 465 changed final pixels near the
top edge. The planar reflection raster is not the source of the
observed differences; neither scene-only nor final-only evidence is
sufficient to explain all of them. The diagnostic sampled scene color
after command execution, not immediately after each draw, and did not
capture bloom/light-scatter intermediates or depth.

The follow-up `fa4b02d5` read both bloom ping-pong targets from the
same exact-only Shenjiang frames as scene and final color. In 36
held comparisons, 25 pairs changed in all four targets, eight matched
in all four, and three changed only in final color. No comparison
with identical scene color differed in either stored bloom target.
The three final-only cases therefore are not explained by different
stored bloom pixels; bloom can still spread changes already present
in the scene. Light scatter, depth, and the inputs used at the moment
of fullscreen composition were not independently captured.

Two exact-only follow-ups (`7cedb00c`, `7fa4d69f`) captured light
scatter's source and radial output plus all three rendered shadow
layers and their matrices. Across 78 held comparisons the shadow
captures matched byte-for-byte. Of the 50 final-color differences,
30 also changed scene and scatter, 13 changed scene only among those
inputs, and seven changed both scatter targets while scene color
matched. In one of the seven, 12 changed pixels at the scatter-source
edge spread into 26 radial pixels and 418 final pixels along the
same top edge. This places the final-only drift upstream of the
final composite, in the scatter input in those cases. The scatter
source reuses the main scene depth and redraws sky/sun objects;
the current evidence does not distinguish depth variation from
source draw variation.

Replay `9c050b03` copied the actual main D32 depth attachment in the
render command buffer immediately before light scatter loaded it.
Of 39 held comparisons, 15 matched all captured targets; 10 changed
in depth and final color, nine changed in the scatter source and
final color despite identical depth, and five changed in all three.
In same-slot, same-image frames 16 and 17, depth matched byte-for-byte
but ten scatter-source pixels and 121 final pixels changed. Depth
variation is therefore not required for scatter-source drift. The
remaining scatter-specific check is to distinguish the sky and sun
draws and their inputs; depth variation is a separate observed
symptom that should be traced to the scene pass.

The scatter split `aa0f6e7c` found two sky draws and no sun draws at
the Shenjiang camera. Its sky-only source reproduced the same
top-edge change. A second split (`4797e3e9`) submitted each sky draw
alone or both together, without changing the main scene or its depth
settings. The first sky draw alone reproduced the drift in 10 of 24
repeat pairs; the second alone matched in all 24. Both together
drifted in 10 of 24, within the same two small pixel groups. The
scene loaded skybox asset 2018 (`_skybox_jiming.dff`). Runtime
submission order differs from authored batch order: the first scatter
draw is batch 1 (`skybox_mijing`, 324 indices), followed by batch 0
(`skybox_mijing_ding`, 48 indices).

Replay `603fa8e6` recorded draw inputs on the same frames as the
pre-present source capture. All 48 repeat pairs matched in camera and
projection bits, viewport, scatter constants, instance fingerprints,
material and UV parameters, texture selection, and vertex/index buffer
handles. Nevertheless 26 pairs drifted, including four using the same
swapchain image. Every changed pixel switched between black and a sky
color. In the earlier `9c050b03` replay, the stored D32 value at every
changing scatter-source pixel was identical across the pair (140 pixel
comparisons, all with non-clear depth), even when depth changed elsewhere.

Replacing `LESS_OR_EQUAL` with `ALWAYS` **only** in the scatter-source
pipeline (`f56acfa0`) eliminated repeat drift in all 48 pairs. Restoring
the ordinary comparison in the same binary (`fe94a957`) brought it back
in 10 of 24. The bypass also changed source output in all 96 captures
compared with their same-camera baseline captures; it is not a fix.
These controls implicate the scatter depth-test path without establishing
why its acceptance changes on equal stored depth. The depth test and
normal game rendering are unchanged, and the separate scene drift
remains open.

Replay `d53a94c6` kept `LESS_OR_EQUAL` and the loaded scene depth, but
substituted a scatter-only fragment shader that writes `gl_FragCoord.z`
to `gl_FragDepth`. The variant's SPIR-V declares `DepthReplacing` and
not `EarlyFragmentTests`. The source matched in all 40 held repeat
pairs, versus drift in 17 of 24 with the original shader in the same
binary (`25b6775e`). A separate control kept the original shader and
used a global all-commands memory barrier before the scatter render
pass; drift still occurred in 19 of 32 repeat pairs (`49fc7493`).
These results favor investigating the raster depth-test path over
simply widening the existing pre-pass barrier. They do not identify
the exact Vulkan or driver mechanism.

Neither diagnostic is suitable to ship as-is. Same-camera comparisons
across launches showed absolute source differences even between the
two original-shader controls, so they cannot establish whether the
explicit-depth variant preserves occlusion. The next comparison needs
both source paths against the same main-scene depth in one frame,
with a fragment-depth reference in the affected region. No shader,
barrier, or bounds-default change was retained.

With both proofs enabled, the Mingzhou arrival census `e43cc654`
accounted for 497 mirror-triggered exact scans over 452 frames. The
exact test rejected 461 at the reflected frustum, rejected none at the
water clip, and admitted 36. No mirror-triggered scans in this sample
were left over for metadata or packet staging. The priority at this
camera is a tighter conservative rejection bound, not a denser
admission sample or a different water clip.

The DFF loader gives every material group in an atomic the full vertex
array and the same skin weights, or compacts a group before constructing
its own single-geometry mesh. Exact weighted bounds cover the whole
array, not just vertices referenced by that draw's indices. Merely
moving the existing envelope builder to per-geometry scope therefore
would not tighten the DFF bound without changing exact admission
semantics.

A diagnostic replay (`52b6064b`) also excluded first-joint-only
shadow positions from the candidate color envelope while retaining the
same weighted positions. It covered all 485 mirror-triggered scans
over 463 frames, with no containment escapes, but resolved none of
them (468 frustum rejections, 17 admissions by the exact path).
Computing the extra envelopes cost about 0.052 ms/frame versus
0.027 ms/frame for all remaining exact scans. The diagnostic was
removed; a follow-up must tighten the weighted bound itself and
avoid paying for a second envelope on every pose.

For the rollout gate, a live PAL5Q Mingzhou arrival replay (`a519b360`)
compared decisive proof results with a full weighted vertex scan on the
same pose, without updating the production bounds cache or taking
screenshots during measurement. Over 445 frames, all 26,501 main-view
and 26,017 mirror decisions agreed with the exact tests. The run counted
3,575 witness admissions and 635 normal fallback scans. This qualifies
the sampled main and mirror bounds decisions, not retail pass membership
or a shadow proof: shadow still uses its existing bounds path. An earlier
held camera sweep matched the draw signatures but exercised no decisive
proofs in the sampled windows, so it is not counted as coverage.

A live camera sweep (`706d8233`) then covered 13 Mingzhou orientations
with reflection and shadow passes active throughout. The non-mutating
exact check agreed with 10,358 decisive main proofs and 10,046 decisive
mirror proofs (1,748 for main-visible candidates and 8,298 for the
mirror-only staging path). Thirty main draw identities and two in each
mirror route switched between stable exact admission and rejection
across the sampled orientations. All exercised a decisive proof.
The 221 exact fallbacks are not counted as decisive comparisons.

Original PAL5 yielded 4,057 matching main proofs in Shenjiang
(`f031ed2f`), 4,204 with the scoped planar mirror enabled (`4209f353`),
and 3,435 in Kuangfeng Mountain Road (`6029bcbf`). All three sampled
admissions, not both sides of a boundary. Shenjiang rendered reflections
in all 13 orientations in each run, but neither run exercised a
weighted mirror proof. The original scoped mirror still excludes
transparent skin replay; seeing a reflection does not qualify the
retail quality-4 path. Kuangfeng had no active mirror in this sweep.
These results do not change the PAL5 mirror qualification status.

With the audit off, six 10-second live arrival windows used the same
release executable and camera in exact/outer/witness/witness/outer/exact
order (`a27657ea`, `f4e423db`, `538ceac6`, `17e408a5`, `5e6947e6`,
`63df3698`). The paired ranges were:

| Bounds mode | Full scans/frame | Scan + witness ms/frame | Bucket CPU ms/frame | Wall ms/frame | GPU ms/sample |
|---|---:|---:|---:|---:|---:|
| Exact | 59.81–59.84 | 0.826–0.840 | 6.43–6.46 | 22.06–22.27 | 3.86–3.88 |
| Outer proof | 8.78–8.81 | 0.094–0.099 | 5.67–5.98 | 21.53–22.77 | 3.82–3.83 |
| Outer proof + witness | 1.42–1.43 | 0.037–0.039 | 5.67–5.68 | 21.49–21.72 | 3.82–3.86 |

Process CPU time per frame was 21.91–22.35 ms exact, 21.19–22.68 ms
outer, and 21.25–21.31 ms with both. This shows a repeatable reduction
in bucket work at that camera. Both witness windows improved wall time
over both exact windows, but the outer-mode wall results overlapped both
groups, and none of these short windows establishes a general FPS gain
or a separately measurable witness-only frame-time gain.

PAL5Q Shushan plaza supplied a second live exterior. At the fixed plaza
camera, the independent same-pose exact comparison agreed with all
113,092 decisive main and 113,092 decisive mirror proofs across 577
frames (`80a36b60`), including 1,731 witness admissions. The audit
did not resolve the production bounds cache; production made no full
scans in that window. Reflection and shadow passes ran, but the audit
did not check shadow admission or separate the two mirror staging
routes. The fixed camera does not substitute for Mingzhou's live
boundary sweep.

Six 10-second Shushan timing windows in exact/outer/witness/witness/
outer/exact order held the same camera and executable and disabled
the proof audit and readbacks. With normal presentation
(`e4c05910`, `4b8303c6`, `e5311764`, `766f5e4d`, `be963b6f`,
`9296c0ce`), all modes rendered near 60 FPS despite lower CPU work
with either proof. Repeating with confirmed immediate presentation
(`c69e3b6f`, `37847b20`, `5da08629`, `c5f26059`, `eaed6054`,
`e46751d1`) gave:

| Bounds mode | Full scans/frame | Scan + witness ms/frame | Bucket CPU ms/frame | Process CPU ms/frame | Wall ms/frame | GPU ms/sample |
|---|---:|---:|---:|---:|---:|---:|
| Exact | 193.76–193.78 | 1.394–1.448 | 4.01–4.16 | 14.64–15.43 | 14.72–15.36 | 4.96–5.03 |
| Outer proof | 3.00 | 0.018 | 2.70–2.74 | 13.57–13.74 | 13.86–13.89 | 4.93–5.03 |
| Outer proof + witness | 0 | 0.003 | 2.51–2.65 | 12.70–13.47 | 12.94–13.69 | 5.01–5.03 |

Both optimized modes reduced uncapped wall time relative to both
exact runs, with no corresponding GPU time reduction. The outer
proof accounts for almost all the directly measured scan savings;
the witness eliminates the last three scans, but the small number
of repeats and the spread of the witness runs do not establish its
incremental whole-frame benefit. Mingzhou and Shushan support a scoped
PAL5Q exterior rollout, not a title-wide or renderer-wide default.
No defaults changed in this measurement; retain explicit opt-outs and
exact fallbacks in any rollout. Original PAL5 transparent-skin mirror
replay remains a separate parity gap.

A held-pose proof/control harness kept the paused scene clock active
without requesting diagnostic bounds, then compared the presented RGB
pixels and ordered main, mirror, caster, and instance signatures in one
process. PAL5 Kuangfeng Mountain Road (`ab5f6771`) was pixel-identical
with nine verified main metadata deferrals per frame during the proof
samples; two repeat launches matched at the same camera. The separate
PAL5 Seven Palaces fixture loaded the map but did not settle its entry
script, so it did not qualify a PAL5 mirror view. PAL5Q Mingzhou and
Shushan plaza (`e5f4f8fe`) also matched
exactly, with active reflection rendering and two and 193 verified
deferrals per proof frame respectively. A second PAL5Q replay
(`6b4c5d1a`) also matched both views. The return to proof mode was
a drift control: the exact control had already populated the caches, so
the resumed proof samples did not exercise metadata deferral.

An earlier Mingzhou pose (`26dae5c1`) differed in 487 pixels confined to
a 28-by-29 region despite equal draw and instance signatures. Comparing
all four saved images shows that the two proof-on images differ from
each other, as do the two proof-off images; each image matches one
image in the other mode. The delta is not a repeatable difference
between modes at that pose. Its cause is still unknown, and the proof
stays opt-in pending further qualification.

Two follow-up Mingzhou launches held the same camera and advanced the
scene in fixed steps between 20 paused comparisons per launch. All 40
proof-on/off pairs matched in final pixels and ordered draw/instance
signatures; 38 pairs exercised main metadata deferral. In the first
launch (`6795be82`), all three 1024-square directional depth layers
and their matrices matched byte for byte within each pair, while the
captured atlases differed across poses. The second launch (`dac8cbb0`)
matched without the synchronous shadow readback, with the reflection
pass active on both sides of every pair. Neither reproduced the
screen-space fluctuation in `26dae5c1`.

The PAL5 Shenjiang fixture (`shenjiangmijing4`, `485c9a1f`) supplied
the missing active-reflection coverage. All 12 held comparisons matched
final pixels and ordered signatures with the reflection pass active;
11 exercised main metadata deferral. No reflection color attachment
was captured separately.

The removed bounds-bracket probe logged main-frustum verdicts when the
frustum changed. For deferred skin in an active mirror, it also logged
the mirrored frustum and clip-plane verdict alongside actual mirror
list membership. It derives the envelope from the render object's
already published weighted palette, so it can observe a new view
without requiring a new pose write. It does not substitute the
envelope for the exact box.

At PAL5Q Shushan plaza (`c411e055`), a paused sweep first warmed
pending pose publications. Six subsequent A/B/A brackets kept the
eye fixed and yawed by −15°, −12°, +12°, +27°, +33°, and +36°.
Across the brackets, 15 distinct objects changed from a decisive
main-frustum verdict to an ambiguous envelope verdict. Six were
outside the frustum according to the exact box. Each object retained
its palette and both world boxes, the original verdict returned on
restoring the camera, and the exact-scan call count did not increase
during any of the repeated brackets. This qualifies the same-pose
main-frustum case; it is not a mirror or cascade fixture and does
not demonstrate a scan bypass.

The separate Shushan mirror bracket (`cd3017d2`) kept the pose, eye,
water plane, and clip height 3251 unchanged and varied only the yaw
(−24°, +21°, −24° relative to the plaza view). Three deferred skin
objects went from a decisive verdict to an ambiguous envelope; the
exact box rejected one at +21°, and the renderer omitted it from
the deferred mirror list until the original view was restored. The
exact verdict matched actual membership for all 582 sampled rows.
The same palettes and boxes were used, with no additional exact scans
during the bracket. This qualifies a mirror-frustum fallback with a
fixed clip plane, not a clip-height transition or a shadow result.

Coarse admission proofs use the same plane arithmetic and inclusive
boundaries as the exact tests. Nonfinite or reversed boxes, invalid
clip or cascade parameters, and overflowing support evaluations leave
the proof undecided. An undecided production test that needs geometry
still resolves exact bounds.
The rotated-cascade regression also checks decisive proofs against
exact sub-boxes and requires fallback when those boxes disagree.
The former census and camera bracket expanded the current-palette envelope
with the same per-object wind padding as the exact color box before
comparing them. This is diagnostic only; it does not establish that
the sampled retail packets use wind.

Paused, same-process off/on/off captures now cover three exterior maps.
All captures matched pixel for pixel with unchanged actor-pose inventories.
The tree actually rejected producers while enabled: 355 in PAL5 Kuangfeng
(`46ab631c`), 570/875 in PAL5Q Mingzhou arrival/look-up (`42e563f9`),
and 460/91/418 in PAL5Q Shushan arrival/plaza/look-up (`3654bae8`).
The off/off control also matched in each view. These are final presented
images from the sampled views; they do not expose every individual pass's
live draw order or prove parity for all locations or animation phases.
Follow-up off/on/off captures in PAL5 Kuangfeng (`20050315`) and
PAL5Q Shushan (`20849c77`, arrival/plaza/look-up) also matched live
ordered main, reflection, and per-cascade shadow bucket signatures
and per-instance preparation inputs. The tree rejected 353, 460, 91,
and 418 producers respectively; the final images still matched exactly.

A current-default Mingzhou timing comparison (`93ed5514`, `5255a1ac`,
`6e944e34`, `72722400`; off/on/on/off) yielded lower bucketing ranges
at both cameras, but no repeatable throughput lift: arrival was
22.54/22.51/24.72/24.87 FPS and look-up 30.13/28.48/33.29/32.43 FPS.
These runs were slower than the earlier live samples with substantial
variation in scene update cost. The companion Shushan series stopped
after one baseline when a game-thread command timed out; it supplies
no paired performance result. Keep the tree opt-in.

The out-of-view fixture also checks staging itself with the separate
early shadow filter disabled: the tree must suppress the ordinary caster
before staging, while the deferred fallback must still stage it for the
final cascade tests. This prevents passing the draw comparison merely
by silently bypassing the tree.

The Shushan on/off pair (`970817a6`, `94c81461`) refreshed about 12
producers per frame and did not rebuild during sampling. The tree
rejected 460, 91, and 410 producers at arrival, plaza, and look-up,
respectively. Off/on bucketing was 2.24/1.96, 5.56/5.51, and 2.16/1.76
ms/frame. Arrival and look-up were near 60 FPS in both modes; plaza
ran at 55.89/55.28 FPS. This pair supports a CPU-side reduction in the
lighter views, not a throughput claim.

Yaobow's transparent key currently uses the posed AABB center of each
render object. Substituting a conservative bound or the actor origin
would change that ordering without implementing native packet admission,
grouping, and replay. A packet-based replacement must also preserve
pass-specific culling independently of the sort key.

The tagged single-pass state setup is also shared. Both parsers map
`*` to `0x04000000` (blend on, depth writes off) and `(` to `0x02000000`
(alpha test `>= trunc(200 * atomic opacity)`). Both callbacks load
`200.0` from the executable, not from a scene or material (PAL5
`0x55e17e`–`0x55e1ad`, `0x6b475d`–`0x6b4889`; Prequel
`0x55e8ce`–`0x55e8fd`, `0x6b615d`–`0x6b6289`). Yaobow shares
that tagged single-pass state for bump-mapped skin, including story
actors, at full opacity. Both titles choose the paired-alpha-capable plain
callbacks instead when the first-material bump test fails (PAL5 dispatch
around `0x6ace3e`–`0x6ad082`, Prequel `0x6ae3ce`–`0x6ae612`).

The supplied retail D3D9 capture confirms two-sided clothing in the
opening interior's main view. In frame ending at Present call `98450522`,
lead atomics 5, 2 and 1 draw at `98449766`, `98449780` and `98449793`
with alpha `>= 200` and depth writes. Atomic 0 (`98450064`) uses the same
test without depth writes. Atomics 3 and 4 (`98450077`–`98450095`) each
draw twice: alpha `>= 250` with writes, then alpha `<= 250` without
writes. All eight draws blend with source alpha and inverse source alpha,
and disable culling. Their indexed triangle-strip counts match the
respective DFF BinMesh counts. An earlier offscreen set of draws in that
frame uses back-face culling and does not establish main-view state.
The exterior bank shot (Present `136058591`) repeats the lead's
two-sided state and shows the three textured `247.dff` guard atomics
using the same two-pass `250` depth split as the lead's plain skin.
At full atomic opacity, the port uses the tagged single-pass state for
bump draws and the consecutive `>=250`/`<=250` pair for plain `x/X`
draws. `$` alone does not trigger a pair. The two draws share geometry and
material bindings, and stay adjacent in the transparent queue. Alpha is
the product of diffuse alpha and the port's material opacity, quantized
to eight bits for the comparisons. The captured shader at `4426978`
uses diffuse alpha times interpolated vertex alpha; in both titles,
`skin_attach_sm_1.vsh` passes color from uniform `c7`, and the no-atlas
`skin_attach_1.vsh` multiplies its alpha by uniform `c8.x`. Neither reads
alpha from a packed mesh vertex-color stream. Native whole-skin
packet ordering and index-strip parity are separate from implementing the
two draws. The strip counts alone do not verify submitted index bytes.

Prequel gameplay uses the map's `Ambient` and `DLit` gains: 0.9 and 1.0 for
`sn_mingzhou`, 0.8 and 1.1 for `mingzhou`. Retail copies those map fields into
render state (`0x8550d7`, `0x854fb2`), and multiplies ambient RGB and directional
light inputs in setup (`0x69e768`, `0x6c3dba`). This does not establish parity
for the gameplay shadow passes. The port still uses its existing blob and
directional shadow paths; the trace's atlas layout and scale are not settings
to copy into the port.

The opening script's `func_start` calls `global.BeginScene` before the first
map change. In Prequel, `BeginScene` (`0x807720`) enters world state 3 and
uses the active map's `SceneLit` as the material-ambient mix. The native
`ShadowQuality=0` option substitutes the parser default of `7.0` on entry;
loading or reloading a map in state 3 reads that map's `SceneLit` regardless
of this option (`0x85503e`, `0x855bab`). `EndScene` (`0x807869`) restores the
normal map/`[video] PreLit` calculation. PAL5 instead uses `1.0` for entry
and state-3 map loads (`0x7ddbcd`, `0x8204ec`). Neither state's mix changes
the world ambient RGB.

In the captured main views, the lead's first material has RGB `150/255`.
The authored `m/M` flag selects that RGB, so the bank's `SceneLit=1.7`
and the exterior's `SceneLit=1.8` produce the observed `1.0` and
`1.058824` in both the bump and plain passes. The native callback mixes
`weight * material RGB + max(1 - weight, 0) * scene ambient`; it does not
clamp the weight to one. The ordinary shadowed bump callback uploads full
directional RGB and zero ambient lift (Prequel `0x6b48c0`–`0x6b4e63`);
`skin_attach_n_sm_*` emits zero vertex RGB and material opacity, so the
DFF RGB is not a second diffuse tint on this path. The creation trace
identifies the clothing shader (`97557130`) as `normalmap_sm4p_b.psh` by
its `c10` specular mask and alpha offset, and the base shader (`97557309`)
as `normalmap_sm4p.psh` by its unmasked specular and texture-times-vertex
alpha. Both retail callbacks select A before B from the atomic's authored
`a/A` and `b/B` tags. A uses raw diffuse alpha as its specular mask and
outputs vertex opacity. B offsets coverage by `0.25` and masks specular
with `max(texture alpha - 0.78, 0) * 4.55`. Its shadowed path caps the
offset alpha before multiplying by vertex opacity; the ordinary unshadowed
path caps the product. PAL5 uploads these coefficients at
`0x6b347c`–`0x6b34bb` and `0x6b25df`–`0x6b261e`; Prequel uploads them
at `0x6b4c94`–`0x6b4cd3` and around `0x6b3b8a`. They are built-in callback
coefficients, not per-material or per-map tuning. The port retains straight
diffuse RGB for these skin shaders, tests final shader alpha, and
premultiplies the result for Vulkan blending.

The character receivers differ even with the same atlas. Ordinary plain
skin (`sm.psh`) uses a 3×3 PCF footprint with half-weighted interior axes
and no pixel depth bias. Ordinary bump skin (`normalmap_sm4p*`) uses a
4×4 footprint with one-third axis weights and subtracts and saturates
the normalized receiver depth by `0.0005` (`c6.w`). PAL5 and Prequel
upload the same bump weights and bias (`0x6b33b6`–`0x6b3409` and
`0x6b4bce`–`0x6b4c21`). Both filters blend at most two covering tiles.
Yaobow keeps this distinction on the projected skin path without changing
terrain, grass, or rigid receivers.

The ordinary plain and bump skin callbacks share the `c22.zw` setup in both
games. It reads the **last configured tile's far depth**, subtracts 200 and
uploads `1/200` (PAL5 `0x6b1f3e`–`0x6b1f78`, Prequel
`0x6b34ce`–`0x6b3508`). The skin vertex shaders evaluate the ramp against
clip W, i.e. forward view depth under perspective projection. This explains
the capture's `(1800, 0.005)` at quality 2. At quality 1 the fade is
1000–1200, not 1080–1200. Yaobow uses the fixed width for projected skin
without changing the existing fade on terrain or other rigid materials.

The bank lead's six matched atlas draws (`98448288`–`98448317`)
use `skinshadowmap_t.vsh` and `shadowmap_r32_t.psh`, not the visible skin
shaders. The pixel shader compares raw diffuse alpha against `0.4` and
outputs far depth below the cutoff. The same rule applies to the lead's
plain and B-tagged clothing atomics, independent of their main-pass
alpha test. Yaobow now gives textured skin casters this separate threshold.
PAL5 and Prequel ship matching `skinshadowmap.vsh`, `skinshadowmap_t.vsh`,
and `shadowmap_r32_t.psh` instructions. Both vertex programs transform
positions with only the first joint index, regardless of its skin weight.
Yaobow keeps the four-weight visible pose and submits the first-joint pose
and its bounds separately for PAL5-family skin shadow draws.

The bank and street skin draws sample a 3072×1024 atlas. A new fit uses the
active camera slice, advancing the next slice's near plane to at least 60%
of the preceding far plane. It centers on the slice's world AABB and uses
the larger of the two light-space corner spans divided by 1.3 as the
square half-width (Prequel `0x6aacdc`–`0x6aad2a`, `0x6ab54c`–`0x6ab9cf`).
Yaobow already uses that fit. Applying it to the bank draw's *current*
camera and lighting basis predicts a near-tile width of about 910 units,
close to the captured 911. In the street it predicts about 772 versus the
captured 747; the draw camera need not be the camera that fitted the tile.

Both retail managers reuse cached tile transforms and static depth. An
initialized tile refits when the 3D distance from its saved anchor is
**strictly greater** than 5% of its far depth, or when invalidated. For
quality 2 that yields thresholds of 20, 50 and 100 units. In cinematic
state the anchor is the camera's world position. Only region zero receives
the recurring dynamic caster pass, drawn with the saved fit when there is
no static refresh (PAL5 `0x6a91ac`–`0x6a9294`, Prequel
`0x863855`–`0x8638b2`, `0x6aa730`–`0x6aa82b`, `0x6aaa0f`–`0x6aab0c`).
Yaobow still refits and renders each tile every frame; the street capture
does not identify the earlier fit camera or prove a frame-count cadence.

The interior NOD's 50 placements resolve to 17 distinct DFFs, with no
embedded RenderWare light records or role effect attachments. The opening
script does not add a light. The bank wall/prop atomic in
`sn_mingzhou_qianzhuang.dff` has `PRELIT` set and `LIGHT` clear; its
5,146 baked colors average RGB `(123.8, 125.5, 131.1)` on the 0–255 scale.
Retail draw `90183112` (`sn_xh_qz_qiang01`) binds `gloss_sm4p.vsh` and
`gloss_sm4p.psh`, with the main-view shadow atlas. The pixel shader multiplies
textured, tinted baked color by the gloss term and by ambient plus visible
direct sun; each sun channel is capped by the remaining ambient headroom.
The port uses the same baked-gloss lighting rule with the scene's existing
shadow atlas; the gameplay cascades are not a match for the retail atlas fit.
Neither `PreLit` nor `SceneLit` is used as a wall brightness multiplier.
Both retail map loaders read `Reflection` into the shadow-atlas
baked-gloss specular gain (PAL5 `0x72f04f` → `0x820505` → `0x69d19f`;
Prequel `0x730a1f` → `0x85509e` → `0x69e3ef`). The port feeds that value
to its shared baked-gloss program. Missing `Reflection` defaults to zero.
The bank authors `0.5`, so this does not change its shadowed highlight
gain relative to the old fixed `0.5`. A different shadowed callback at
`0x69e7db` copies `Diffuse` to pixel constant `c2.w`; it selects other
shader IDs and uploads eight registers. The wall's `gloss_sm4p.psh`
uses the seven-register upload instead and does not use `c2.w` for RGB.
This draw does not establish a universal alpha cutoff or NPC lighting parity.

The opening close-up already shows the room lit in the retail main render
target before Glow (`103295335`). Comparing that image with the same frame
after compositing (`103295558`), the sampled carved wall gained only
`(0.11, 0, 0)` mean RGB levels out of 255, while the sampled gray floor
tiles gained `(4.96, 3.81, 2.43)`. Glow is additive in this frame
(`103295460`–`103295463`); the before/final difference also includes any
subsequent effects. The wall is visibly brighter than Yaobow even in the
pre-Glow replay, so the final composite is not the primary explanation
for that region.

The retail wall draw uploads white vertex tint (`90183111`) and
pixel ambient `(0.588235, 0.588235, 0.650980)` (`90183100`). The close-up
repeats that ambient in the baked-gloss pass (`103294643`, `103294657`),
while another world pass in the same frame uploads the `0.9`-scaled
`(0.529412, 0.529412, 0.585882)` (`103294795`). The shader table identifies
the wall's `gloss_sm4p.vsh` and `gloss_sm4p.psh` as vertex slot `0x0a`
and pixel slot `0x10`, selected at `0x69ffee` and `0x6a001b` in Prequel.
That callback copies vertex `c10` straight into pixel `c2` (Prequel
`0x6a028e`–`0x6a02b6`, PAL5 `0x69f03e`–`0x69f066`), then uploads seven
registers (Prequel `0x6a05c9`). The different eight-register callback
scales the staged ambient by `Ambient`; neither `UnderWater` nor
`SceneLit` explains the wall's unscaled color. Yaobow now uses the raw
environment ambient already supplied for baked vertex gloss in this
fragment path too, including when it computes the remaining direct-sun
headroom. Other materials keep their existing lighting inputs.
In two closely matched Yaobow bank captures, this raised the sampled
decorative wall inset by mean RGB `(4.0, 3.1, 2.8)` and the sampled floor
tiles by `(5.2, 3.5, 2.8)` on the 0–255 scale. This is a partial
correction, not a match for the entire retail interior.

A Yaobow diagnostic forced full sun visibility only in the shadowed
baked-gloss shader, leaving the atlas and other shaders unchanged. In a
near-matched close-up, this raised mean RGB by roughly `(8, 5, 4)` on the
carved wall, `(19, 15, 12)` on the inset, and `(35, 25, 16)` on the floor,
on the 0–255 scale. The override was removed. This measures the effect of
Yaobow's shadow term, not retail visibility at those pixels. The three
retail projection depth axes uploaded immediately before wall draw
`103294057` agree on a shadow-light elevation of 76 degrees, matching the
bank environment's authored shadow angle.

Prequel's rigid caster admission is not limited to mode bit `2`: mode bit
`1` has its own rigid branch (`0x506e5f`–`0x506f41`). It selects collection
`+0x44` if populated, otherwise `+0x28`, and filters the atomic flag word
and a separate per-atomic plugin pointer before submitting to `0x6beed0`.
This establishes a second route to the caster draw, not which bank
atomics reached the cached atlas. Compare atlas depth and receiver
visibility at the same wall and floor positions before changing caster
admission or the atlas refresh rules.

Opening dialogue wraps directly onto the next row instead of inserting a
blank row after every wrap. The retail multiline label checks against its
full width (`0x5d1f7e`–`0x5d1f97`) and recognizes both LF and escaped `\n`
(`0x5d27a4`–`0x5d27e3`). It positions rows relative to the label
(`0x5d2986`–`0x5d299c`); the left-aligned dialogue body has `Left=365` in
`DialogBox1280.xml` and `Left=445` in `DialogBox1440.xml`. Yaobow paints
the panel, portrait, speaker name, and prepared body rows in that order
through retained nodes in the dialogue window. Wrapped and explicit rows
start at the body node's left edge. The separate harbor History layout is
unchanged.

Prequel's bank entrance NPC (handle 490, model row 532) uses patrol type
10 in both the opening cutscene and the ordinary bank interior. Retail
advances through the authored route once, snaps to its last point, idles,
and clears the waypoint list (`0x7c5423`–`0x7c54aa`). Yaobow now stops at
the last waypoint instead of inventing a return leg to the door. Ordinary
patrol motion still uses the scene's collision data. Base PAL5's arrival
routine (`0x7bd920`–`0x7bdab1`) does not implement type 10.

`npc.AddPatrolPoint` stores the point and attempts patrol admission (PAL5
`0x873b5b`–`0x873b7b`, PAL5Q `0x8b0a98`–`0x8b0ab8`). Registration and
resume both use the same count gate: a route needs at least two points
regardless of patrol type (`0x7e5ef1`/`0x810a91`). A lone point is kept but
never starts movement.

Both games expose `npc.StopPatrol(handle)` and `npc.ContinuePatrol(handle)`.
Stop idles an active patrol task and latches the pause without discarding
the route or its next waypoint (PAL5 `0x7e5fb0`, PAL5Q `0x810b50`).
Continue clears the latch and reactivates a route of at least two
waypoints when the actor is available (`0x7e6000`/`0x810ba0`).
Task initialization clears any
interrupted dwell (`0x7bd74b`/`0x7c508b`), so the route resumes toward
its next waypoint instead of repeating the previous stop. Scripts such
as Prequel's `animalsound\n5038_touch.lua` use the pair to hold an NPC
in place while it turns. Completed Prequel type-10 patrols also latch
the pause; appending a new route alone does not resume them (`0x7c545a`).

`npc.Stop(handle)` is different: its deferred handler stops the current task
and enters idle without changing the route, cursor or pause latch (PAL5
`0x8749c7` → `0x7a9ea0`, PAL5Q `0x8b1a97` → `0x7ae130`). It does not
re-admit the patrol itself. The regular admission pass may restart an idle
NPC's unpaused route from the saved cursor with fresh dwell (`0x7e9ae4`/
`0x814bc4`), subject to the actor's queued work (`0x7db030`/`0x804840`).
Yaobow keeps the route pending for its normal patrol update and defers
it while a modeled move, turn, or follow owns the NPC; it does not recreate
the native command queue. An explicitly paused route stays paused.

`npc.SetMoveSpace(handle, radius)` configures autonomous wandering, not a
waypoint patrol. Both titles truncate the radius to a signed integer,
clear the waypoint count and attempt slot-7 admission from idle
(`0x873890`/`0x8b07a0`, `0x7e6040`/`0x810c00`). The minimum radius is
strictly greater than 0.1. The scenery update can retry admission after an
interrupt; `npc.Stop` releases the slot without clearing its radius. As
with patrols, Yaobow models move, turn and follow ownership, not the
retail scheduler queue. Clearing authored points retires the port's
waypoint route; it does not simulate retail's stale backing array after
the route count is cleared during a patrol leg.

The center is the NPC's stored creation position (`0x7e5392`/`0x80f758`),
not its position when the command runs or when it chooses a new target.
Slot 7 samples 36 directions in 10-degree increments from +Z at the full
radius (`0x7bdaf0`/`0x7c55b0`). The ground probe uses the existing BPD
admission and a segment from center Y + 100 down to −65,535
(`0x7331f0`/`0x734c20`). Only grounded directions survive. Yaobow logs and
rejects fewer than two directions until another `SetMoveSpace` call
instead of continuing past retail's diagnostic into invalid selection.

The next candidate is `draw % (count - 1)`; if it repeats the previous
index, retail uses the last candidate instead. A separate draw selects
60–99% of the current radius. The target gets a second ground probe and
keeps center Y on a miss (`0x7be040`/`0x7c5b00`). Changing the radius
does not restart an active slot or move its existing target.
`AddPatrolPoint` clears the configured radius but does not stop an active
slot; a later selection in that slot uses radius zero. Movement uses
grounded NPC collision at `30 × speed scale`. Arrival within one unit
in XZ, or the ordinary NPC stall timeout, starts 2.0–4.9 seconds of idle
without snapping the pose. The dwell-expiry frame picks the next target
without moving (`0x7bded0`/`0x7c5990`, `0x7be250`/`0x7c5d10`). Yaobow
preserves the draw order and ranges, not the retail RNG stream. Prequel's
`DLC\8f_loulangucheng\loulangucheng_dlc.lua` configures this for NPC 425.

Both titles also support ping-pong patrols: `npc.SetPatrolType` takes
mode 1 for ascending indices or 2 for descending indices without
resetting the next waypoint (PAL5 `0x873dcd`, PAL5Q `0x8b0d0d`).
For routes with at least two entries, each endpoint reverses direction
and targets the adjacent waypoint rather than repeating the endpoint
(PAL5 `0x7bd960`–`0x7bdaac`, PAL5Q `0x7c52cd`–`0x7c541e`).
These modes read the previously recorded waypoint's authored dwell
before recording the new arrival, and raise the dwell to at least one
second on reversal. A fresh route starts at index 0 even in mode 2, so
the first arrival reverses it immediately; the Prequel island patrol
for NPC 220 (`haidao\haidao.lua`) uses this configuration.

Prequel's `map.CreateNameSE(3785)` resolves to flash 205, whose mode-3
Mingzhou track uses sprite 10706 and `redOffset=30`. The atlas already
contains the full lettering, including the faint lower strokes. The
fixed alpha cutout dropped those strokes. Scene titles now use the same
clip-local threshold update and unmasked dissolve as the title menu:
`Shader\flash.psh` scales the alpha remaining above the threshold by six,
clamps it, and applies the authored keyframe opacity. Placement and
ordinary alpha and additive tracks are unchanged.

The opening dock pan exposed the blue/yellow missing-texture image on
the ships' collision atomics. Retail reads string zero of UserData array
zero on each material and the atomic's frame, not the geometry's name or
shape. A caret in the leading bracket sets `0x80000000`; the ordinary
draw traversal rejects the whole atomic when that bit is set (Prequel
`0x55e88f`, `0x55ef05`, `0x55f037`, `0x6ad949`; PAL5 `0x55e13f`,
`0x55e7b5`, `0x55e8e7`, `0x6ac3b9`). In `jz_mingzhou_chuan04.dff`
the first material array is named `name`, and in `jz_mingzhou_chuan05.dff`
it is named `prt`; both carry the caret in the same positionally read
string. The hull and sails do not carry the bit. Yaobow now rejects
caret-marked atomics before mesh creation without consulting either key
or the geometry's duplicate tag.

The Prequel environment loader reads the camera-relative sky height from the
footer after the versioned water records (`0x765d64`–`0x765d79`). Retail's
sky tick targets camera eye plus that signed height and replaces the clump
root translation (`0x76557f`–`0x7655c4`, `0x763a50`). For Mingzhou, the
height is −1500; adding the DFF's original −5188.18 root translation put
the top of the skydome below the eye. Yaobow now keeps the authored child
frames but replaces the root translation, retaining the non-depth-writing
sky pass across the opening's scripted view ranges.

**Sky lighting (deferred `dynamic_lighting` follow-up).** Both title sky DFFs,
PAL5 `_skybox_jiemian` and Prequel `_skybox_mingzhouhh`, set `LIGHT`, `NORMALS`,
and `PRELIT`, with white prelight at every vertex. The archived Prequel D3D9
trace matches the three strips to the DFF's vertex and index ranges (draw
calls `9001433`, `9001435`, `9001437`). Both shaders are null, fixed-function
lighting and the directional light are enabled, and vertex color (`COLOR1`)
feeds emissive. White emissive saturates the vertex RGB before texture
modulation, so scene lights do not change the sky color. The matching sky
wrappers (PAL5 `0x7618d0`, Prequel `0x7637f0`) handle fog and depth writes
separately; neither switches lighting off. PAL5's final device state was
not captured. The authored `[C]` tag is not an unlit flag.

Yaobow currently disables dynamic lighting on the fog-exempt sky path.
When revisiting `dynamic_lighting` more broadly, consider routing the PAL5
title sky and role-ID map skies through a shared `ModelUsage::Skybox`.
For plain textured geometry with `LIGHT`, `PRELIT`, and valid normals,
reuse `Pal5PrelitLit` for the clamped per-vertex prelight and lighting sum
instead of routing it through rigid gloss. Keep fog exclusion, sky depth,
and shadow exclusion independent of lighting, and leave sun, socket effects,
and ordinary scenery unchanged by the sky-specific route. Check that the
two shipped title skies retain their color as scene lights change and that
a non-white prelit control responds to those changes. No behavior changes
are made by this note.

At native resolution with Glow and the PAL3 screen effect off, Vulkan renders sunlight scatter onto the existing swapchain color rather than copying the full scene through a fullscreen pass. It still uses the stored scene depth for sky/sun occlusion and runs the same radial filter before UI. Devices that cannot use the swapchain as the harbor refraction blit source retain the offscreen path. The `vulkan.harbor_scatter_native_in_place` counter identifies frames that skip the copy; it does not measure GPU time.

**Matched retail performance preflight:** The installed retail Prequel's windowed quality-3 profile requests `MultiSample=8`. A read-only D3D9 `GetPresentParameters` call on the game's presentation thread confirmed a 1280×720 swap chain with 8× multisampling (quality index 0) and `D3DPRESENT_INTERVAL_IMMEDIATE`. The port's Vulkan scene attachments and pipelines use one sample, and its presentation policy selects `MAILBOX` when available or `FIFO` otherwise. Matching the title cast and camera alone would not match this render workload or pacing policy. The existing port profiler also reports `engine.update` wall time and visibility-list gauges, not present-to-present timing or whole-frame API draw counts. No matched timings or draw-count ratios were collected, and no renderer changes were made for this comparison.

Logical-resolution world draws use a scissor sized to the offscreen target, including when refraction is disabled or falls back to replay. Resampling and UI composition still use the window extent. The installed harbor check compares the sky pixel-for-pixel before and after switching water paths, so it also catches a clipped strip if the logical target is wider than the window.

The PAL5 title landscape's 90 normal-mapped draws use the shared rigid bump
path. Both retail engines select it from the first material's MatFX type 1
(PAL5 `0x53b290`, PAL5Q `0x53b9e0`); the shader samples the authored bump map.
Without a shadow atlas, the captured PAL5 `normalmap_fog` pair uses the full
scene sun, a light-aligned normal-map basis, and material specular multiplied by
10 with a floor of 0.1. The exponent is one minus material ambient (capped at
0.99), times 100, capped at 32. The landscape authors 0.03 for both fields,
which yields the captured strength and exponent of 0.3 and 32. The existing
shadowed response is unchanged.

Both engines gate custom clump setup on role-record word `+0x08` or `+0x18`
being exactly `1` (PAL5 `0x507b32`, PAL5Q `0x5080d2`). Within eligible rigid
atomics, the first material's MatFX and the aggregate `prt` overrides take
precedence over the default geometry `LIGHT` split (PAL5 `0x53b070`, PAL5Q
`0x53b7c0`). `LIGHT` selects lit gloss; otherwise the ordinary route uses baked
color. `U` explicitly selects lit gloss. Authored effect routes such as the
`C`-tagged wakes and `Y`-tagged circle keep their existing pipelines. A sibling
UVA does not select or veto gloss.

The other 41 landscape groups use the shared rigid vertex-gloss pass. In the
unshadowed callback, the sun contributes at full strength and `MapInfo.ini`
`Reflection` scales sun-colored gloss (`0.5` for PAL5 `jiemian`, zero if absent).
Six light-disabled pine-card groups use the separate baked-RGBA gloss pass:
authored vertex color supplies diffuse and alpha, while the sun contributes a
texture-modulated highlight. The pine alpha test accepts values that round to
50 or higher; the clouds and waterfall keep their MatFX prelight and UV
animation, and the circle keeps its two-layer additive pass.

The cranes use the shared attached-skin pass with full sun, ambient multiplied
by `0.8`, and no specular. Their authored render flags retain two-sided depth
writes and the skin alpha threshold of 200. Neither the PAL5 title nor the
Prequel harbor needs a title-only lighting shader.

For `npc.CreateSE`, `Actor::CreateSE` passes the actor as both source and target
into `SpecialEffectMgr::Create` (PAL5 `0x7a90a0` → `0x674550`, PAL5Q `0x675550`).
Both retail engines explicitly reject `SETable.tb` type 7 (`0x6745c7` / `0x6755c7`,
returning `-1`), so the three PAL5 script callsites referencing type-7 IDs (`222`,
`1091`) are no-ops in retail. PAL5Q scripts call zero type-1 records, whereas PAL5
scripts call 10 consecutive v114 type-1 projectile records (`581..=590`, 300-byte
`SETable.tb` entries, all referencing type-3 sub-effect `580`). Retail type-1
create (`0x66d310`), wave spawn (`0x66c5c0`), update (`0x66e120`, `0x66cca0`),
arrival check (`0x663a20`), orientation (`0x6642e0`), and destroy (`0x66fbf0`)
resolve `target` from `target_socket` + `target_offset` (`'i'` on `581..=590`),
derive `source = target + source_offset` when `source_use_socket == 0`, spawn
wave 0 immediately and subsequent waves every `spawn_interval` while
`elapsed <= duration`, step each free-flying unattached sub-SE along its normalized
direction with `speed` and `acceleration` oriented with `+Z` along velocity, and
retire on arrival or `npc.StopSE`. Yaobow parses v114 type-1 records in
`fileformats::pal5::special_effect::indexed_projectile_effect_record` and drives
them through `MountedModelEffect` alongside type-3 effects.

Auditing `kind == 2` children inside v114 type-3 `SETable.tb` records across both
retail installations and binaries (`Pal5` `0x66946b`–`0x669b43` / `0x66a2a0` /
`0x66a3e0`, `Pal5Q` `0x66a3ab`–`0x66aa80` / `0x66b1e0` / `0x66b3a0`) shows that
both games spawn `kind == 2` entries onto the type-3 instance's sub-SE list
(`this + 0x58`) and dispatch them through the central SE factory (`Pal5 0x6677e0`,
`Pal5Q 0x6686e0`) exclusively for sub-SE types `2` (procedural D3D9/Im3D
decal/billboard, `0x728c60` / `0x7294e0`), `4` (procedural D3D9 socket ribbon
trail, `0x6893a0` / `0x689820`), and `5` (procedural D3D9 beam/lightning strip,
`0x682fd0` / `0x6843d0`). Across the full shipped `SETable.tb`, every `kind == 2`
child in PAL5 (75 records, 117 children: 48 type-2, 56 type-4, 13 type-5; 5
`npc.CreateSE` IDs / 10 callsites plus `SE 580`) and PAL5Q (117 records, 175
children: 56 type-2, 106 type-4, 13 type-5; 2 `npc.CreateSE` IDs / 3 callsites,
2 `global.CreateSE` IDs) references only types `2`, `4`, or `5` — never type `1`
or type `3`, and all Lua-reachable type-4 records (`422`, `1774`, `1524`) set
model ID `-1`. Implementing `kind == 2` is therefore blocked on adding the
procedural dynamic-vertex SE renderers (types `2`/`4`/`5`) and their texture-ID
table lookup, not on recursive type-3 nesting.

Both binaries also share `npc.CreateScaledSE(handle, effect_id, scale_percent)`
(`Pal5` `0x878d20` -> `0x878ca0` -> `0x7a90a0`, 99 Lua callsites; `Pal5Q`
`0x8b7c30` -> `0x8b7bb0` -> `0x7ad110`, 81 Lua callsites) and
`npc.SetSEVisible(handle, visible)` (`Pal5` `0x873020` -> `0x884de0` /
`0x81481c`–`0x81486c`, 66 callsites; `Pal5Q` `0x8afd50` -> `0x8c74f0`, 65
callsites). `CreateScaledSE` uses the same creation path as `CreateSE` with
uniform scale `trunc(scale_percent) * 0.01`, and `SetSEVisible` sets a per-NPC
override flag (default `false`) so an NPC's SEs remain visible whenever
`npc.visible || npc.se_visible` (allowing hidden dummy NPCs to host visible
effects). Yaobow now wires both commands alongside `CreateSE`/`StopSE` and
removes the duplicate `STUBS` entries in `commands.rs` that previously clobbered
`global.Print`, `npc.CreateMonster`, and `npc.CreateObject`.

Auditing v114 type-3 `trailing_events` cues across both shipped `SETable.tb`
files (46 PAL5 / 59 PAL5Q records with `trailing_events > 0`, all single-entry
`(f0 in {0.0, 0.1521, 0.3516}, type=2, 0, 0, 0, 0)`, zero Lua script callsites)
and retail binaries (`Pal5` `0x669dce`–`0x66a1ed` / `0x6744c0`, `Pal5Q`
`0x6754c0`) confirms they are complete no-ops in both retail titles: the sole
`SEManager::SetEventCallback` callsite in each game (`Pal5 0x81d4ba`, `Pal5Q
0x85052a`) registers an empty callback (`Pal5 0x81eb50`, `Pal5Q 0x851c00`:
`push ebp; mov ebp, esp; pop ebp; ret`). Yaobow therefore no longer logs
`trailing_events` as skipped behavior.

Both binaries also share world and player SE Lua commands:
`global.CreateSE(effect_id, x, y, z)` (`Pal5 0x87b9f0` -> `0x87b920` ->
`0x7a93e0`, 161 callsites; `Pal5Q 0x8bb940` -> `0x8bb870` -> `0x7ad470`, 463
callsites), `global.CreateSERot(effect_id, x, y, z, rot)` (`Pal5 0x87bc80` ->
`0x87bb80`, 28 callsites; `Pal5Q 0x8bbbd0` -> `0x8bbad0`, 52 callsites),
`global.ClearSE()` (`Pal5 0x87c240` -> `0x87c1c0` / `0x803440`, 35 callsites;
`Pal5Q 0x8bc280` -> `0x8bc1f0` / `0x8344d0`, 88 callsites), and
`player.CreateSE(role_id, effect_id)` (opcode `0x21`, `Pal5 0x871190` /
`0x7ddd5f`, 11 callsites; `Pal5Q 0x8ad7c0` / `0x8079a4`, 76 callsites).
`global.CreateSE` and `global.CreateSERot` truncate all numeric arguments via
`cvttsd2si`, lift Y by `+2`, and rotate around `+Y` by `rot` degrees
(`RwMatrixRotate`, `Pal5 0x665620`); `global.ClearSE` destroys all active global
world SEs and stops player SEs; `player.CreateSE` attaches a 100%-scale SE to
the resolved player actor via the same `Actor::CreateSE` path (`Pal5 0x7a90a0`,
`Pal5Q 0x7ad110`). Yaobow now implements all four commands on the shared
`MountedModelEffect` pipeline with per-frame ticking and scene-change /
`player.Remove` cleanup.

Both binaries also share `npc.SetAnimSpeed(handle, speed)` (`Pal5 0x874490` ->
`0x874420` -> `0x884e00`, 436 Lua callsites; `Pal5Q 0x8b1560` -> `0x8b14f0` ->
`0x8c7510`, 1,724 Lua callsites): both truncate `handle` and `speed` via
`cvttsd2si`, store `(speed as i32 as f32) / 100.0` into `Npc + 0x388` (default
`1.0`, initialized at `Pal5 0x7356fc` / `Pal5Q 0x73712c`), forward it through
`Npc::SetAnim` (`Pal5 0x735b72` -> `0x739210`; `Pal5Q 0x7375c2` -> `0x73ac60`)
to `Actor + 0x324` (default `1.0`, initialized at `Pal5 0x502b7f` / `Pal5Q
0x5030ef`), and multiply animation `dt` by `Actor + 0x324` during `Actor::Update`
(`Pal5 0x502f65`, `Pal5Q 0x5034d5`). Yaobow now binds an `Rc<Cell<f32>>` rate
on each NPC's `ArmatureComponent` via `bind_playback_rate` and wires
`npc.SetAnimSpeed` directly in `commands.rs`.

Only Prequel exports `npc.SetRelaxAnim(handle, clip)` (`0x8af4f0`).
The scanned retail Lua contains no direct calls. The export truncates
both arguments and queues opcode `0x3e7`; callback `0x8af4b0` looks
up the NPC and replaces its stored relax clip if found (`0x8c74b0`).
It neither starts playback nor restarts the timer. Prequel initializes
normal idle to clip 200 and relax to 204 (`0x7aad40`); a nonzero
`npcdata.xml` `休闲动作` value overrides the relax default
(`0x815ac2`, `0x80f533`–`0x80f55d`).

The actor update accumulates time only while the live model's base
animation matches its normal idle clip and the game is in field
state 1 (`0x7ab339`–`0x7ab399`). At the threshold it zeroes elapsed
time, selects a new integer threshold from 5 through 10 seconds
(`0x7b3410`, `0x58c940`), and requests the stored relax clip through
the actor animation virtual call with second argument 0
(`0x7ab39b`–`0x7ab3ca`). Yaobow's NPC data loader does not read the
relax field, and its animation runtime lacks this timed idle/relax
lifecycle. Leave the binding unregistered until that path exists;
verify the playback argument and completion-to-idle behavior before
wiring it to the existing clip player.

Both binaries also share `npc.SetRot(handle, angle)` (`Pal5 0x875910` ->
`0x875760` -> `0x7a8de0`, 2 uncommented Lua callsites; `Pal5Q 0x8b3f20` ->
`0x8b3d70` -> `0x7ace50`, 27 uncommented Lua callsites): both truncate `handle`
and `angle` via `cvttsd2si` and apply a **relative** yaw rotation around
`(0, 1, 0)` about the actor's own world position (`T(-pos) -> R_y(angle) ->
T(pos)` with `rwCOMBINEPOSTCONCAT`, `RwMatrixRotate` at `Pal5 0x45a4f0` /
`RwFrameRotate` at `Pal5 0x45daf0`), rotating horizontal facing `(fx, 0, fz)` to
`(fx*cos + fz*sin, 0, -fx*sin + fz*cos)`. Yaobow now implements `npc.SetRot`
via `rotate_npc_yaw` / `set_npc_facing` (preserving position and `model_scale`
and updating `npc.facing` for `npc.GetAt`) and removes it from `STUBS`.

Both titles export **`npc.IsFly(handle)`** (PAL5 `0x875060`, PAL5Q `0x8b2200`).
The handle resolves to a field NPC, and the getter returns the raw signed
`飞行` value from its template, not its height, animation, or `FloatTo` task.
Both loaders zero-initialize the record and read the attribute from `npcdata.xml`
and then `msdata.xml` (PAL5 `0x7ea194`, `0x7ea974`; PAL5Q `0x815274`,
`0x815b33`). Yaobow preserves the signed value and table order and reads it
immediately during PAL5Q cutscene production. Retail dereferences a missing
handle without a guard; Yaobow logs the lookup failure and returns `0` instead.

Both binaries also share `npc.SetAppear` and `global.WaitForNpcDisappear` on the
same `Npc` alpha-fade state machine (`Npc + 0x31c` alpha, `Npc + 0x3cc = 1`s
fade duration, `Npc + 0x43c` / `Pal5Q +0x45c` appear state `1` = fade-in, `2` =
fade-out):
- **PAL5** (`0x875150` -> `0x874c40`, 364 uncommented callsites; `global.WaitForNpcDisappear`,
  25 callsites): `mode == 1` starts fade-in (`0x7a98b0`, `visible = 1`), `mode == 2`
  starts fade-out (`0x7a9880`), other modes no-op.
- **PAL5Q** (`0x8b3550` -> `0x8b1d10`, 457 uncommented callsites): `mode == 1`
  starts fade-in (`0x7ad950`, `visible = 1`), `mode == 0` starts fade-out
  (`0x7ad920`), and an optional 3rd argument `wait != 0` (81 callsites) queues
  the same disappear wait (`opcode 0x2c`, `wait_type = 4.0`, `handle`) as
  `global.WaitForNpcDisappear` (`Pal5Q 0x8bb780`).
- **Fade timing** (`Pal5 0x7a76a7..0x7a77b2`, `Pal5Q 0x7ab3d8..0x7ab4e8`):
  fade-in adds `dt / duration` and snaps to `1.0` at `>= 0.99`; fade-out subtracts
  `2.0 * dt / duration` (0.5s by default), snaps to `0.0` at `<= 0.01`, hides the actor
  body (keeping SE effects visible when `se_visible` is set), and unblocks
  `WaitForNpcDisappear`. Yaobow now implements `AppearFade`, `npc.SetAppear`, and
  `global.WaitForNpcDisappear`, removing both from `STUBS`.
- **`npc.SetAppearTime(handle, seconds)`** is exported by both PAL5 (`0x8752d0`)
  and PAL5Q (`0x8b3710`), though the audit found shipped calls only in PAL5Q
  (e.g. `mainline/m006_2.lua:647`). Both truncate the arguments and set the
  duration on the addressed NPC, including during a fade. Yaobow uses the
  duration for visibility and script waits; intermediate alpha is not yet
  rendered.
- **`npc.GetCurrentID()`** immediately returns the last NPC interaction
  handle, not its template or script ID. Both titles initialize the slot to
  `-1` (PAL5 `0x7fafa4`, PAL5Q `0x82a11a`) and write the selected actor's
  handle in the interaction dispatcher (PAL5 `0x803906`, PAL5Q `0x834a5a`).
  The getter reads that slot directly (PAL5 `0x877e70`, PAL5Q `0x8b6d10`).
  Yaobow records the handle when queuing a field interaction and retains it
  for later callbacks such as PAL5Q `chengzhenshijian/caoyao_choose.lua:4`;
  timer and map scripts do not replace it.
- **`global.GetMonsterPicID(handle)`** is immediate in both titles (PAL5
  `0x87add0`, PAL5Q `0x8ba110`). It looks up a spawned field actor by handle,
  then returns its template's signed `情报图示id` value—not the template ID
  itself or the `战斗头像id` battle portrait (PAL5 `0x7ea5e1`, PAL5Q
  `0x8156c1`). It shares the `npcdata.xml` then `msdata.xml` registry with
  `npc.IsFly`. Missing or blank fields read as zero; unlike the unchecked
  retail lookup, Yaobow logs a missing actor or template and returns zero.
- **`npc.GetMonsterPic(template_id)`** reads the same `情报图示id` column
  immediately, but indexes the template registry directly, with no
  spawned actor or battle required (PAL5 `0x8750e0` → `0x7eaa10`, PAL5Q
  `0x8b2280` → `0x815c20`). It truncates the Lua number to a signed
  integer and returns the raw picture ID. A known blank column returns
  zero; an unknown template warns and returns `nil` rather than
  dereferencing null. Prequel's difficulty tables replace existing rows,
  but their shared template IDs have the same portrait values as normal
  and the one normal-only ID is retained by the upsert (`0x815bb9`).
  PAL5 `shushan/shushan_bossnpc.lua:34–53` passes templates `5621`–`5626`
  into `ui.ShowPicDlg`; their shipped picture IDs are `8007`, `8013`,
  `8138`, `8082`, `8005`, and `8134`.
- **`global.GetItemName(id)`** is immediate in both titles (PAL5 `0x87af40`,
  PAL5Q `0x8ba280`). It truncates the numeric ID and returns the `名称`
  string from the first matching `编号` in `Config/Data/item.xml`, not
  from inventory or equipment (PAL5 `0x7c388a`, PAL5Q `0x7cb4da`). A blank
  `编号` converts to zero in both loaders (`0x722090`, `0x723a60`). Both
  exports pass the GBK bytes directly to Lua. Yaobow preserves that byte
  encoding and distinguishes an empty authored name from an unknown ID,
  which logs a warning and returns `nil` rather than dereferencing null.
- **`global.GetGameStat()`** reads the current game-space state immediately
  (PAL5 `0x87a440`, PAL5Q `0x8b94a0`), independently of difficulty and whether
  a script is running. Both titles use 1 for field, 2 for battle, and 3 for
  cutscene. `BeginScene` enters 3; `EndScene` and battle exit set 1 (PAL5
  `0x7ddb42`, `0x7ddbed`, `0x78fa9e`; PAL5Q `0x807741`, `0x807883`,
  `0x791c1d`). PAL5Q `xueshilu/xueliantong_touch.lua:5` tests for state 3.
  Yaobow reports these gameplay states, including 2 while the battle
  bridge is active; retail-only auxiliary states are not modeled.
- **`global.IsWaiting()`** is PAL5Q-only (`0x8b94f0`). It returns numeric
  `1`: the export checks the non-null address of the command manager's
  embedded wait structure (`0x57a230` returns `this + 0x24`), not its
  contents. Yaobow returns the same value immediately, including while
  producing a cutscene command queue.
- **`global.IsDLCActived(id)`** is exported by both PAL5 (`0x87afb0`) and
  PAL5Q (`0x8ba2f0`). Both convert the argument to an integer, but their
  activation helpers (`0x7d2dc0`, `0x7dc630`) ignore it and unconditionally
  return byte `1`, which the exports push as a Lua number. Yaobow returns
  the same number immediately, without consulting the DLC menu or file list.
- **`global.PushParam(value)`** is exported by both PAL5 (`0x879120`) and
  PAL5Q (`0x8b8030`); the scanned PAL5 board-game script `qipan/qiziClick.lua`
  calls it at lines 107 and 243. Opcode `0x3e7` truncates to signed integer,
  stores the value in a `float` command slot, and converts it back to signed
  integer on dispatch. Each push replaces a single pending value. A
  successfully loaded `global.CallScript` target consumes a positive value
  as its sole Lua argument and clears the slot (PAL5 `0x878f70`, PAL5Q
  `0x8b7e80`); a nonpositive value supplies no argument. Yaobow preserves the
  queue order and keeps map, timer, and other automatic entries independent.
- **`global.EnableSkipDialog(enabled)`** is exported by both PAL5
  (`0x87a240`) and PAL5Q (`0x8b91b0`). The queued callbacks enable the
  dialog-input gate only when the converted integer equals `1` (PAL5
  `0x87a210`, PAL5Q `0x8b9180`). Both titles start enabled (PAL5
  `0x81fd28`, PAL5Q `0x8547d5`) and route Space and pointer dialogue
  advancement through the gate (PAL5 `0x82c2d0`, PAL5Q `0x8639a0`).
  PAL5Q `hfz/hfz06_5.lua:360–366` disables dismissal around several
  `ui.Dialog_t` calls and enables it again once they finish. Yaobow gates
  input dismissal of its modal dialogue, not automatic timeout, movie
  controls, or PAL5Q Numpad 0 cutscene skip.
- **`ui.Dialog_t(..., seconds)`** reads argument seven as a float (PAL5
  `0x87e00b`, PAL5Q `0x8be4ab`). Opcode 3 opens the dialog and blocks
  the script queue. Retail enables the timeout only when the converted float
  exceeds the double-precision cutoff `0.1` (`0x88f602` / `0x8d4bc2`),
  then closes at elapsed time greater than or equal to the duration
  (`0x88fb5c` / `0x8d511c`). Yaobow uses the UI frame delta for this
  timeout, closes through the ordinary dialog and voice cleanup path, and
  omits queued timed dialogs during PAL5Q cutscene skip.
- **`ui.SetDialogHeadSize(width, height)`** is PAL5Q-only (`0x8bdf10`).
  Its queued callback (`0x8bdd50`) truncates to integer dimensions and
  updates both portrait controls (IDs 2 and 3), independently of the active
  line. One argument instead supplies a picture ID whose dimensions are
  read from its atlas region. Shipped DLC scripts use `400,500` and `450,500`
  before opening dialogue. Yaobow retains the override across lines and
  uses the selected dialogue layout's portrait origins and UI scale.
- **`ui.SetDialogTextLeft(value)`** is shared (PAL5 `0x87f2d0`, PAL5Q
  `0x8c00a0`). Both truncate one Lua number and queue opcode `0x31`.
  Dispatch writes the integer into dialog controller offset `+0x864`
  (`0x890434` / `0x8d5a54`); dialog initialization also seeds that
  field from the `LabelName` control's layout getter (`0x890724`–`0x890732` /
  `0x8d5d44`–`0x8d5d52`). No direct reader of the controller field was
  identified in either executable, and no direct calls were found in
  the scanned scripts. Unlike `SetDialogHeadSize`, the setter does
  not call a control geometry method. Leave it unregistered until a
  render consumer or observable effect is established; the binding's
  name alone does not justify changing text alignment or position.
- **`global.SetUpdateScript(scriptId)`** is exported by PAL5 (`0x87c2f0`)
  and PAL5Q (`0x8bc330`), although the scanned retail call sites were only
  in PAL5. It immediately replaces one signed integer field-update script
  slot (PAL5 controller `+0x248`, PAL5Q `+0x3e0`); `0` disables it. The
  field update loads and runs the selected script each tick (PAL5
  `0x829b56` → `0x8d0180` / `0x8d01c0`, PAL5Q `0x85fed6` →
  `0x91c730` / `0x91c770`). This uses a separate Lua runner, not the
  ordinary scene script runner (PAL5 `0x7d54e0` vs `0x7dfd80`, PAL5Q
  `0x91cd80` vs `0x8098d0`). Yaobow's timer and field-event queues feed
  the same resumable story coroutine, so reusing them would defer ticks
  behind foreground waits and change which Lua globals the update script
  sees. The binding needs an independent field-tick Lua runner before it
  can be registered.
- **`global.CreatePointLight(x, y, z, r, g, b, gain, radius, low, high,
  speed)`** and **`global.ClearPointLight()`** are PAL5Q-only (`0x8b8410`
  and `0x8b8500`). Create queues eleven floats as opcode `0x35`, builds
  a world-positioned RenderWare point light, and appends it to the script
  light list (`0x807ef2`–`0x8080ee`). Its update (`0x74258b`–`0x742879`)
  scales the base RGB by a gain ramp between the authored bounds, stepping
  by frame delta times speed and a random factor between 0.1 and 1.
  Clear (`0x36`, `0x8080f8`–`0x808152`) destroys the lights in that list
  without clearing unrelated lights. The two live creates in
  `mainline/m002_2.lua:244,522` change the gain envelope; the second
  follows a clear. Yaobow needs a scene-owned collection for independently
  animated script lights, submitted alongside map lights and the existing
  player socket light. Reusing the single socket-light slot or baking a
  static light into the map would lose the native lifetime and pulse.
- **`player.SetAppear(role, mode)`** is PAL5Q-only (`0x8a9910`). The queued
  callback (`0x8a98a0`) resolves the role through the same registry lookup as
  `player.AddRefItem` (`0x82c1c0`, flag `1`), then starts the shared actor fade
  for mode `0` (out) or `1` (in). Both arguments are truncated to integers;
  other modes do nothing. The audit found only two calls, both for role 64
  in `skill/skill322.lua:6,9`. Yaobow's battle bridge does not execute skill
  scripts or render combat actors, and the field renderer does not apply
  intermediate actor opacity. A field-only visibility toggle would not
  support these calls or reproduce the fade.
- **`battle.ChangePlayerWeapon(role, item)`** is exported by both
  titles (PAL5 `0x883170`, PAL5Q `0x8c4bf0`), with no direct calls
  found in the scanned Lua. Both truncate the two IDs and queue opcode
  `0x3e7`. The callback (`0x8830e0` / `0x8c4b60`) looks up the role
  in the active party and resolves the item record. It uses the
  role's separate combat actor (`+0x434` / `+0x454`), passing both
  weapon model IDs and the item record's `+0x0c` field to rebuild
  the combat attachments (`0x81b4c0` / `0x84e530`). It then enables
  weapon visibility on that actor (`0x81bb10` / `0x84eb80`).
  Yaobow already reads the two model IDs for field attachments, but
  lacks the live combat actor and its weapon attachment lifecycle.
  Leave this binding unregistered; using `player.SetWeapon` instead
  would change the saved field selection rather than the battle model.
- **`battle.GetTargetNpc()`** is shared (PAL5 `0x8839d0`, PAL5Q
  `0x8c5a80`). It synchronously reads the battle manager's current
  target (`0x7b63e0` / `0x7bd6c0`). If the actor exists and has NPC
  kind 1, the wrapper pushes the first ID field from that actor;
  otherwise it pushes `-1`. **`battle.GetNext()`** is Prequel-only
  (`0x8c4370`). It copies the battle manager's live ordering list
  (`0x7bd950`), returns the actor ID from its second entry only
  when it has more than two entries, and returns `0` otherwise.
  This is a read, not an advance of the live list. No direct calls
  to either binding were found in the scanned Lua. Yaobow's battle
  bridge retains the authored team and result scripts, not a current
  combat target or live actor ordering. Keep both unregistered;
  indexing the authored monster list or always returning the
  native fallback would not reproduce those queries.
- **`npc.SetTexture(handle, texture_id)`** is PAL5Q-only (`0x8b24a0`).
  It queues two truncated integers. The callback (`0x8b2430`) looks up the
  NPC by handle, stores the requested ID at `+0x50c`, and passes its low
  16 bits to the UV resource lookup (`0x7b4030` → `0x654e50`). The shipped
  `Config/uvlist.tb` maps card IDs such as 2969 and 2970 to the Baiyue
  Jiaozhu and Chonglou atlases. `kapaiqipan/kapaiqipan.lua:101,109` and its
  two variants use the binding to change card faces.
  Yaobow already decodes the atlas table, but still needs the native
  per-atomic material/layer selection (`0x50c8b0` → `0x698d20`) and a
  per-instance UV/material update for the live DFF actor. Replacing every
  texture on the actor or reloading the model would not establish parity.

Both titles support `global.MusicFadeIn(ms)` (PAL5 callback `0x87b180`,
PAL5Q `0x8ba640`). PAL5 ramps from mute to full music gain; PAL5Q also
accepts `MusicFadeIn(ms, from_percent, to_percent)`, defaulting to 0 and
100. Percentages and milliseconds are truncated. The ramp is linear
(`0x82b407` in PAL5, `0x861ac0` in PAL5Q) and leaves the track playing
even if the target is zero, as in PAL5Q `mainline/m003_5.lua:326`.
A nonpositive duration applies the start level without starting a ramp;
PAL5Q cutscene skip applies the target immediately. Percentages are
relative to Yaobow's existing BGM level; retail's separate music mix
scaling remains separate.

`global.MusicFadeOut(ms)` ramps from full track gain to mute in PAL5
(`0x87b020` → `0x82b3b0`). PAL5Q also accepts start and end percentages,
defaulting to 100 and 0 (`0x8ba3d0` → `0x8619a0`), and applies the end
level immediately during cutscene skip. Both use truncated numeric
arguments and leave the track playing and its ID unchanged at the end,
even at zero gain. A nonpositive duration cancels the ramp; PAL5 keeps its
current gain, while PAL5Q still applies the supplied start level outside
skip. PAL5Q `mainline/m001_6.lua:272` uses the three-argument form.

`global.PlayMusic(id, volume)` sets the new track's gain using a truncated
percent in PAL5 (`0x87aa50`) and PAL5Q (`0x8b9c90`). Music fades scale that
level rather than overwriting it, matching retail's per-track gain times its
music-bus gain (`PAL5Q 0x6cbb34`). Reissuing the current track ID does not
restart playback, and ID `-1` stops music. PAL5Q also accepts an optional
fade time in milliseconds: `hfz/hfz06_5.lua:27` starts track 117 at 60% with
a three-second fade. Omitting the time or passing zero skips the ramp;
cutscene skip applies the final gain without waiting.

Both binaries also share `npc.Disable(handle)` and `npc.Enable(handle)` (PAL5
`0x877470` / `0x877570` -> `0x877400` -> `0x7e5d30` / `0x7e5d10`, 584 Disable /
30 Enable callsites; PAL5Q `0x8b6310` / `0x8b6410` -> `0x8b62a0` -> `0x8108d0` /
`0x8108b0`, 1,677 Disable / 1,045 Enable callsites). Both truncate `handle` via
`cvttsd2si` and set `NpcInfo + 0x14` (`MapNpc::GetInfo()` at `Pal5 0x798bf0` ->
`this + 0x4f4`, `Pal5Q 0x79c670` -> `this + 0x53c`, initialized to `0` on
creation) to `1` (`Disable`) or `0` (`Enable`). Auditing every `GetInfo` caller
in both binaries (27 in PAL5, 28 in PAL5Q) confirms that this flag is strictly a
player interaction/picking gate — checked in mouse ray-picking (`Pal5 0x7e9107`,
`Pal5Q 0x8141b7`), proximity/keyboard interact target search (`Pal5 0x7e96a9`,
`Pal5Q 0x814789`), the `TalkToNpc` execution guard (`Pal5 0x8267bb`, `Pal5Q
0x85c5d1`), and save/load serialization (`Pal5 0x7eacc7` / `0x7eadf8`, `Pal5Q
0x81645e`) — and never affects visibility, alpha, `MapNpc::Update` (animations,
patrols, fades, effects), or collision. Yaobow now tracks `Npc::disabled`
independently of `visible`/`appear`, wires `npc.Disable` and `npc.Enable`
(removing both from `STUBS`), skips disabled NPCs during proximity interaction,
and removes stale interactables on `npc.Destroy`.

Auditing `npc.SetCollisionType(handle, type)` across both shipped script sets
(441 PAL5 callsites: 273×`0`, 35×`1`, 133×`2`; 387 PAL5Q callsites: 154×`0`,
82×`1`, 151×`2`; zero title-scene callsites) and both binaries (`Pal5 0x873fa0`
-> `0x873f20` -> `MapNpc::SetCollisionType` `0x7e5e30`; `Pal5Q 0x8b0ee0` ->
`0x8b0e60` -> `0x8109d0`) confirms identical collision-state semantics:
- `MapNpc + 0x538` (PAL5) / `+0x56c` (PAL5Q) stores `collision_type`, and
  `+0x534` / `+0x568` stores a registered DFF mesh-collision handle (`-1` when
  unregistered).
- `type == 0`: disables any registered mesh collision (`Pal5 0x7e7880(0)`,
  `Pal5Q 0x812840(0)`) and disables actor-capsule collision.
- `type == 1`: unregisters any registered mesh collision (`Pal5 0x7e77b0`,
  `Pal5Q 0x812770`) and enables actor-capsule collision (`GetCollisionType() & 1`
  checked at `Pal5 0x7e9a26`, `Pal5Q 0x814b06`, against `Actor + 0x2d0`).
- `type == 2`: registers (`Pal5 0x7e7670`, `Pal5Q 0x812630`) or re-enables
  (`0x7e7880(1)` / `0x812840(1)`) `0x80000000`-flagged clump atomics in the
  scene collision manager (`0x78a770` / `0x78a8e0` / `0x78aa60`) and enables
  mesh collision (`GetCollisionType() == 2` checked at `Pal5 0x7e9ce1`, `Pal5Q
  0x814dc1`).
Because OpenPAL5 currently has neither an actor-capsule collision solver nor a
DFF collision-mesh manager (`update_player_exploration` only queries
`scene.height_at`), `npc.SetCollisionType` remains in `STUBS` until the
collision runtime is implemented.

Both binaries also share `camera.Shake(duration, amplitude)` (PAL5 `0x881480` ->
opcode `0x25` at `0x7ddf7d` -> `0x581120` / `0x580cd4`, 56 Lua callsites; PAL5Q
`0x8c24e0` -> opcode `0x25` at `0x807bc2` -> `0x581e00` / `0x5819ba`, 155 Lua
callsites). Both pass float `duration` and `amplitude` (with `frame_interval =
0`) into the camera manager (`this + 0xd8` active, `+0xdc` remaining, `+0xe0`
amplitude, `+0xe4` interval). Each frame while `remaining > 0`, `Camera::Update`
decrements `remaining -= dt`, samples two uniform integers in
`[-trunc(amplitude), +trunc(amplitude)]`, multiplies each by `0.001` (`0x969668`
/ `0x9b7740`), and passes `(ox, oy)` to `RwCameraSetViewOffset` (`0x4577a0`);
once `remaining <= 0`, it deactivates shake and resets the view offset to
`(0, 0)`. Yaobow now implements `CameraShake` in `context/camera.rs`, applies
the view-plane offset along the camera's right/up axes without drifting logical
`cam_eye`/`cam_look`, wires `camera.Shake` (removing it from `STUBS`), and
resets active shake on expiry, fast-forward, pose override, and save load.

Both binaries also share `player.SetSpeed(role_id, speed)` (PAL5 `0x8710c0` ->
`0x7dfea0` writing `[actor + 0x408]`, 4 uncommented Lua callsites in
`xueshilu.lua`; PAL5Q `0x8ad6f0` -> `0x8099f0` writing `[actor + 0x3f8]`, 48
uncommented Lua callsites across DLC/minigame/mainline scripts). Both store a
dimensionless speed multiplier initialized to `1.0` (`Pal5 0x7a7140`, `Pal5Q
0x7aad40`): any `role_id >= 0` iterates all active party slots (`0..4` in PAL5
via `0x7fc9a0`, `0..8` in PAL5Q via `0x82c2c0`), while `role_id < 0` targets a
single actor by ID (`0x7fc8a0` / `0x82c1c0`). Every frame `MapPlayerManager::Update`
clamps the active leader's speed scale to `<= 3.0` (`Pal5 0x7fb175..0x7fb1a8`,
`Pal5Q 0x82a435..0x82a468`). Locomotion integrates `base_speed * speed_scale *
dt` in world units per second (`Pal5 0x7bab18..0x7bab28`), with walk base speed
`40.0` in both titles and run base speed `100.0` in PAL5 (`0x7ba85b`,
`0x7bb718`) vs `120.0` in PAL5Q (`0x7c1f1b`, `0x7c205b`); animation playback
rate is unaffected, and PAL5Q persists the speed scale in save data (`0x832139`,
`0x83225f`). Yaobow now wires `player.SetSpeed` (removing it from `STUBS`),
applies the clamped multiplier to both exploration and scripted player
locomotion using the retail base velocities, freezes movement cleanly when
`speed == 0`, and preserves `player_speed_scale` in `Pal5SaveData`.

Both binaries also share `player.SetMoveMode(mode)` (PAL5 `0x86eea0` ->
`0x86ee60` -> `Actor::SetMoveMode` `0x7a9f70` writing `[actor + 0x430]` and
notifying `0x7becb0`, 106 uncommented Lua callsites; PAL5Q `0x8aa600` ->
`0x8aa5c0` -> `Actor::SetMoveMode` `0x7ae200` writing `[actor + 0x450]` and
notifying `0x7c67a0`, 28 uncommented Lua callsites). `MapPlayer` defaults to
`1` (Run, set at `Pal5 0x7f3889` / `Pal5Q 0x8216d9`, overriding the base
`Actor` ctor `0` at `0x7a7102` / `0x7aad02`). Both scripted `player.MoveTo`
(`Pal5 0x7a9d35`, `Pal5Q 0x7adfa5`) and exploration movement (`Pal5 0x7f451c`,
`Pal5Q 0x82237d`) treat `mode == 0` as Walk (`40.0 * speed_scale`, `WALK` clip)
and any non-zero value as Run (`100.0` PAL5 / `120.0` PAL5Q `* speed_scale`,
`RUN` clip), and `OnMoveModeChanged` switches active walk/run states
immediately when changed mid-move. Yaobow now tracks `player_move_mode`
(default `1`, reset on load), wires `player.SetMoveMode` (removing it from
`STUBS`), and uses it for both `update_player_script_move` and
`update_player_exploration`.

Both binaries also share `global.SetMotionSpeed(speed)` (PAL5 `0x87a4b0` ->
`0x87a490` -> `0x82a390` writing `[mgr + 0x90]`, 69 uncommented Lua callsites;
PAL5Q `0x8b9580` -> `0x8b9560` -> `0x860720` writing `[mgr + 0x210]`, 85
uncommented Lua callsites; all retail callsites pass positive percentages
ranging `8..=100` in PAL5 and `7..=150` in PAL5Q). Both truncate `speed` via
`cvttsd2si` and store `(speed as i32) as f32 / 100.0` (initialized to `1.0` in
the manager ctor at `Pal5 0x81fc1f` / `Pal5Q 0x8546cc`, not reset by map change
or `EndScene`). Each frame, `Update(dt)` multiplies `dt` by `motion_speed`
(`Pal5 0x82161e`, `Pal5Q 0x85640a`) before updating all world/scene/actor/
effect/camera subsystems, and divides by `motion_speed` (`Pal5 0x821890`,
`Pal5Q 0x8566e4`) exclusively when updating `ScriptManager::Update` (`0x7daec0`
/ `0x8046d0`), keeping `global.Wait` and script timers on real-time unscaled
`dt`. Yaobow now exposes `CoreScene::set_time_scale`, scales both scene entity
updates and `Pal5ScriptContext` world updates by `motion_speed` while keeping
`advance_script_wait` and `script_schedule` on unscaled `delta_sec`, wires
`global.SetMotionSpeed` (removing it from `STUBS`), and resets `motion_speed`
to `1.0` on save load.

Both binaries also share `npc.Follow(follower_id, target_id)` (PAL5 `0x872bf0`
-> `0x872b90` -> `Actor::Follow` `0x7a9ef0`, 16 uncommented Lua callsites;
PAL5Q `0x8af920` -> `0x8af8c0` -> `Actor::Follow` `0x7ae180`, 59 uncommented
Lua callsites), and PAL5Q adds `npc.SetFollowDist(npc_id, dist)` (`0x8b3040` ->
`0x8b3000`, 40 uncommented Lua callsites, truncating `dist` via `cvttsd2si`
into `[npc + 0x3e8]`; not registered in PAL5). Both `follower_id` and
`target_id` resolve via `NpcManager::GetNpcById` (`Pal5 0x7e8ff0`, `Pal5Q
0x8140a0`). `Actor` initializes `follow_dist` (`Pal5 +0x3d4`, `Pal5Q +0x3e8`)
to `40.0` (`Pal5 0x7a719b`, `Pal5Q 0x7aadae`). `Actor::Follow` transitions the
actor FSM to state `9` (`FollowState::Enter`, `Pal5 0x7bb8d0`, `Pal5Q
0x7c3190`: sets `waiting = 1` and plays `IDLE`), with same-state re-entry as a
no-op (`Pal5 0x7be91f`, `Pal5Q 0x7c63df`). Each frame, `FollowState::Update`
(`Pal5 0x7bb5a0`, `Pal5Q 0x7c2e80`) computes 3D distance to `target->pos`:
- While waiting: if `dist > follow_dist + 10.0`, clears `waiting` (PAL5Q also
  mirrors `target->GetMoveMode()` at `0x7c2f69`) and chases; otherwise faces
  the target in place.
- While chasing: if `dist < follow_dist`, sets `waiting = 1` and returns to
  `IDLE`; otherwise selects Walk (`40.0 * speed_scale`, `WALK` clip) when
  `target->move_mode == 0` or Run (`100.0` PAL5 / `120.0` PAL5Q `*
  speed_scale`, `RUN` clip) when non-zero, and advances directly toward
  `target->pos` via `MoveState::Update` (`Pal5 0x7ba9e0`, `Pal5Q 0x7c20a0`).
Yaobow now implements `NpcFollow` / `update_follows` with ground-collision step
resolution, `npc.Follow`, and `npc.SetFollowDist`, clears follow state on
`npc.Stop`, scripted movement/patrol overrides, and target `npc.Destroy`, and
removes both commands from `STUBS`.

`npc.FollowPlayer(npc_id)` uses the same follow task in both games. Its
executor resolves the NPC and the current leader before calling `Actor::Follow`
(PAL5 `0x872d10`, PAL5Q `0x8afa40`); neither actor is optional. The
leader lookup happens when the command executes, not each frame. Yaobow
keeps player roles separate from NPC handles and reads the bound actor's
live position and move mode. On `SetMainPlayer`, both retail games stop
and restart followers whose last binding points to the old leader
(PAL5 `0x7fcb80`–`0x7fcbbe`, PAL5Q `0x82c50b`–`0x82c567`). This is an
explicit retarget, not a live lookup of the leader every frame. The old
binding survives `Stop`; the active follow task keeps its own target
(`FollowState +0x2c`). The selection path also runs when removing the
current leader (`0x7fc87b`/`0x82c19b`); hiding the actor alone does not
change its binding. Prequel exempts NPCs marked by `MapMonster::Respawn`
(`0x80c5e9`, `0x80c6de`), a manager Yaobow does not yet instantiate.

`player.Follow(npc_id)` is exported by both titles, with no direct
calls in the scanned Lua (PAL5 `0x86fbb0`, PAL5Q `0x8ab6b0`).
It truncates its one argument and queues opcode `0x3e7`. The callback
(`0x86fb50` / `0x8ab650`) looks up the selected party actor at dispatch
time and resolves the supplied NPC handle. If either is missing,
it leaves the current task alone. Otherwise the *player* enters the
shared actor follow state 9 with that NPC as its target; it does not
make the NPC follow the player or select a new leader.

Yaobow's follow update applies to NPC actors only. The binding needs
a player-owned follow task that participates in the same movement
arbitration as direct input and scripted player movement, including
task replacement and leader switches. Those transitions for a
player following an NPC still need tracing. Leave the binding
unregistered rather than running an NPC update alongside player
movement or treating the target as a live leader lookup.

Both binaries also share `map.ChangeFog(start_pct, end_pct, r, g, b, duration_ms)`
(PAL5 `0x87d1b0` -> opcode `0x1a` at `0x7dd908` -> `FogController::ChangeFog`
`0x7624d0` / `Update` `0x7625a0`, 33 uncommented Lua callsites; PAL5Q `0x8bd330`
-> opcode `0x1a` at `0x8074b2` -> `0x7643f0` / `0x7644c0`, 5 uncommented Lua
callsites; zero title-scene callsites, though PAL5Q title scenes share the same
`Pal5Scene`). Both truncate all 6 Lua numbers via `cvttsd2si`, divide `start`
and `end` by `100.0` (producing `[0, 1]` fractions of camera far distance, same
units as `envinfo.env` `fog_param_a/b`), pack `(r, g, b, 255)`, and divide
`duration_ms` by `1000.0` (in PAL5Q, cutscene skip flag `[0x25a9449]` zeroes
duration). `ChangeFog` snapshots current start/end/color as the transition
origin and immediately ticks `Update(0.001)` so `duration_ms <= 0` snaps at
once; each subsequent frame linearly interpolates `start_frac`, `end_frac`, and
byte-accumulated RGB channels over `duration` seconds and snaps to the exact
target once `elapsed >= duration`. Map reloads construct a fresh `Pal5Scene`
from `envinfo.env`, resetting any active fog transition. Yaobow now implements
`FogController` on `Pal5Scene` (updating both general `SceneLighting::fog` and
PAL5Q `pal5_shadowed_world_fog` in `update_atmosphere`), wires `map.ChangeFog`,
and removes it from `STUBS`.

Both binaries also share `map.SetAmbColor(r, g, b)` and `map.SetDirColor(r, g, b)`
(PAL5 `0x87c840`/`0x87ca90` -> opcode `0x3e7` at `0x7dda04` -> callbacks
`0x87c740`/`0x87c990` -> `LightMgr::SetAmbColor` `0x7423b0` / `SetDirColor`
`0x742410`; PAL5Q `0x8bc880`/`0x8bcad0` -> opcode `0x3e7` at `0x8075c4` ->
callbacks `0x8bc780`/`0x8bc9d0` -> `0x7444c0`/`0x744520`; 18 uncommented Lua
callsites in PAL5 and 18 in PAL5Q, 0 in title scenes). Both wrappers truncate
the three Lua numbers via `cvttsd2si`, and the callbacks divide each integer by
`255.0` without clamping and immediately call `RpLightSetColor` (`0x43bba0`) on
the global `LightMgr` singleton's (`Pal5 0xa6a9a8`, `Pal5Q 0xac05e0`) single
ambient (`+0x0c`) or directional (`+0x20`) `RpLight` attached to the main
`RpWorld` (zero duration, no interpolation). On map/title load, `envinfo.env`
(`Pal5 0x7638e3..0x763971`, `Pal5Q 0x765813..0x7658a1`) overwrites both lights
from the new map's `env.ambient` and `env.sun_color`. Yaobow now implements
`Pal5Scene::set_ambient_color` and `Pal5Scene::set_directional_color` (preserving
PAL5Q `ambient_scale`/`sun_scale`, `pal5_prelit_colors`, and
`pal5_static_gloss_lift`), wires `map.SetAmbColor` and `map.SetDirColor`, and
removes both from `STUBS`.

Both binaries also share `map.EnablePreLight(enable)` (PAL5 `0x87d0c0` ->
opcode `0x3e7` -> callback `0x87cfe0`; PAL5Q `0x8bd240` -> opcode `0x3e7` ->
callback `0x8bd170`; 5 uncommented Lua callsites in PAL5, 0 in PAL5Q, 0 in
title scenes). Both truncate `enable` via `cvttsd2si` and update the
process-global float (`Pal5 0x9dfae4`, `Pal5Q 0xa31ae4`, statically `1.0`)
read exclusively by the four `'M'`-tag (atomic flag bit `0x04`) shader
callbacks (`Pal5 0x6a02e0`/`0x6a1760`/`0x6a55d0`/`0x6b1c50`, `Pal5Q
0x6a1530`/`0x6a2af0`/`0x6a6aa0`/`0x6b31e0`) to blend `mat0->color` with scene
ambient (`g * mat0_rgb + (1 - g) * ambient` in PAL5; `g * mat0_rgb +
max(1 - g, 0) * ambient` in PAL5Q), without affecting authored vertex prelight,
fog, or shadow maps. When `enable == 0`, the callback writes `0.0`; when
`enable != 0`, it recomputes the map's mix from `MapInfo.ini` `PreLit`
(`MapInfo + 0x394`, default `1.0` in `MapInfo::Reset` `Pal5 0x7318e0`) and
`[video] PreLit * 0.01`: PAL5 computes `map_pre_lit + (1.0 - map_pre_lit) *
cfg_scale`, whereas PAL5Q computes `map_pre_lit * cfg_scale`. Map loads and
option apply recompute the same formula; title loads overwrite `map_pre_lit`
with `1.0` in PAL5 (`0x820aa7`) and `7.0` in PAL5Q (`0x85569f`). Yaobow now
parses `MapInfo.ini` `PreLit` into `MapSun::pre_lit`, initializes
`SceneLighting::pal5_skin_ambient_mix` for both PAL5 and PAL5Q in
`Pal5Scene::load_impl`, implements `Pal5Scene::enable_prelight`, wires
`map.EnablePreLight`, and removes it from `STUBS`. Auditing the four retail
reader callbacks against the rigid pipeline dispatcher (`Pal5 0x53b070`, `Pal5Q
0x53b7c0`) confirms that `StaticVertexGloss` (case 7, `0x69dc80`) and
`Pal5PrelitGloss` (case 8, `0x69eb40`) never read `0x9dfae4`/`0xa31ae4`; the
rigid readers are MatFX type 1 bump (`Pal5 0x6a02e0`, `Pal5Q 0x6a1530` ->
`Pal5RigidNormalLit`, blending `mat0->color` into `c0` before the `0.62`/`0.38`
shadow split in both shadowed and unshadowed paths), MatFX type 3 bump+env
(`0x6a1760`/`0x6a2af0`), and flag `0x1000`/`0x2000` (`0x6a55d0`/`0x6a6aa0`).
Yaobow now passes `pal5_skin_ambient` in `MaterialParamsGpu::emissive` (leaving
`mat.reflectance` intact for `Pal5RigidNormalLit`'s four specular/shininess
lanes) and wires both `Pal5SkinLit` and `Pal5RigidNormalLit` `'M'`-tagged
atomics to `pal5SkinLighting`. Auditing the remaining three rigid `'M'`-tag
reader paths across both PAL5 and PAL5Q binaries and their byte-identical
retail shaders confirms none map to an existing Yaobow shader program with
equivalent semantics, so all three remain unsupported until dedicated
environment-reflection shaders are added:
- **MatFX type 3 bump+env** (`Pal5 0x6a1760`, `Pal5Q 0x6a2af0`; `normalmap.vsh`
  / `normalmap_sm4p.vsh` + `normalmap_env*.psh`, with `'A'`/`'B'` sub-modes
  `normalmap_env_*_a/b.psh`): binds three material textures (`s0` diffuse, `s1`
  `RpMatFXMaterialGetBumpMapTexture`, `s2` `RpMatFXMaterialGetEnvMapTexture`)
  plus the shadow map, projects perturbed-normal reflection UVs through camera
  matrix `c6`, samples `s2` scaled by `RpMatFXMaterialGetEnvMapCoefficient`,
  and adds the environment reflection instead of `Pal5RigidNormalLit`'s
  Blinn-Phong specular. Missing capability: 3-texture diffuse+normal+env
  material binding in `dff.rs` and a reflection-sampling normal-map shader
  program in `radiance`.
- **Rigid flag `0x2000` (tag `'A'`)** (`Pal5 0x69cf70 -> 0x6a55d0(0xa)`,
  `Pal5Q 0x6a6aa0(0xa)`; `env*.vsh` + `enva.psh`/`enva_sm.psh`): requires a
  MatFX type-2 `env_map` texture on `s1` (`s0` diffuse, `s2` shadow map),
  vertex-projected view-space reflection UVs (`oT1` with `t1.z` attenuation),
  diffuse-alpha reflection masking `max(s0.a - 0.08, 0.0)`, and `v0.w` alpha
  output (repurposing `s0.a` as the reflection mask rather than translucency).
  Missing capability: MatFX `env_map` binding and a diffuse+env reflection
  shader program.
- **Rigid flag `0x1000` (tag `'B'`)** (`Pal5 0x69cfb0 -> 0x6a55d0(0xb)`,
  `Pal5Q 0x6a6aa0(0xb)`; `env*.vsh` + `envb.psh`/`envb_sm.psh`): same missing
  MatFX type-2 `env_map` reflection pipeline as `0x2000`, plus its `0.06`
  diffuse-alpha cutout (`s0.a >= 0.06 ? v0.w : 0.0`) paired with
  `max(s0.a - 0.08, 0.0)` reflection masking.

Auditing `map.SceneEffect(type, a1, a2, a3, a4, a5, a6, a7)` across both retail
installations and binaries (`Pal5 0x87d8d0 -> 0x829fc0`, `Pal5Q 0x8bda50 ->
0x860350`) confirms identical synchronous 8-integer semantics (no script-queue
opcode; arguments truncated via `cvttsd2si`, saved via `Pal5 0x8859e0 ->
0x884870` / `Pal5Q 0x8c81d0`). Across all shipped scripts, PAL5 has only 2
uncommented callsites (`script/dianchi/dianchi.lua:3` and
`script/battleevent/battle_dianchi.lua:6`, both `map.SceneEffect(4, 0, 10343,
10120, 0101, 0, 0, 0)`) and PAL5Q has 0. Every call first runs
`SceneMgr::ClearSceneEffect` (`Pal5 0x82a2d0`, `Pal5Q 0x860660`, also called on
scene teardown/map transitions at `Pal5 0x81ff8b`/`0x8208b3`/`0x82122f`) to
destroy any active `SceneMgr`-owned effect (`[this+0x94]`/`[this+0x98]` in PAL5,
`+0x214`/`+0x218` in PAL5Q) and end `RwGlow` type-4 distortion (`+0x5c = 0.001`),
then switches on `type` (`0..=4` via jump table `Pal5 0x82a2bc`, `Pal5Q
0x86064c`; any other `type` only clears):
- **Type `0` (`CCameraShake`, `Pal5 0x67c970`/`0x67cab0`, `Pal5Q 0x67da40`)**:
  `RwCameraSetViewOffset` (`0x4577a0`) 2D camera shake for `a1 * 0.001` s with
  amplitude `a2 * 0.001 * [0x9695bc]`, resampling `(rand()%100 - 50)` every
  `0.1` s and ramping by sub-timer (distinct from `camera.Shake`). 0 retail
  callsites.
- **Type `1` (`CCameraTex`, `Pal5 0x67cc40`/`0x67ce50`, `Pal5Q 0x67dd10`)**:
  camera-space 2D texture overlay (`[0xa78518]` -> `0x654070`/`0x654590`) with
  a 4-state fade-in/hold/fade-out/random-repeat machine (`tex_id = a2`, hold
  `a1*0.001`, fade-in `max(a3*0.001, 0.001)`, fade-out `max(a7*0.001, 0.001)`,
  flags `a4`, delay `a5*0.001 + rand * a6*0.001`). 0 retail callsites; no
  camera-space 2D overlay pipeline in OpenPAL5.
- **Type `2` (Flash overlay, `Pal5 0x7a3600` on `0x682280()`, `Pal5Q 0x7a7200`
  on `0x6834d0()`)**: resolves `a1` via `%s\data\flash.ini` (`"FLA"`), plays
  once centered on the viewport (`w*0.5, h*0.5`) via the Flash player
  (`0x687470() -> 0x63e070`). 0 retail callsites; no gameplay Flash player in
  OpenPAL5.
- **Type `3` (`RwGlow` radial blur, `Pal5 0x69a200` on `0x517660()`, `Pal5Q
  0x69b450` on `0x517d50()`)**: backbuffer post-process pass (`RwGlow +0x3c =
  1`) centered at `(w*0.5, h*0.5)` using `b1.psh`..`b8.psh` (`shader[0x49..0x50]`).
  0 retail callsites; requires backbuffer capture + post-process quad pipeline.
- **Type `4` (`RwGlow` screen refraction distortion, `Pal5 0x69acd0` on
  `0x517660()`, `Pal5Q 0x69bf20` on `0x517d50()`)**: the **only** type called by
  retail scripts (`dianchi.lua`, `battle_dianchi.lua`). Runs a full-screen
  backbuffer post-process pass (`RwGlow +0x58 = 1`) with `swater.psh` (`0x51`)
  or `swater2.psh` (`0x52`), scrolling 4 UV distortion speeds from 9 presets
  (`a4 / 10000` in `0..=8`), `duration = a1 * 0.001` (`0` = hold until
  `ClearSceneEffect`), `intensity = (a4 % 100) * 0.02`, `speed = ((a4 % 10000) /
  100) * 0.1`, and bump/mask texture IDs `a2`/`a3` (fallback `WaterBump` +
  `EXS_nq_heibaijianbian`). Requires a full-screen backbuffer-to-texture copy and
  post-process refraction shader pipeline not yet exposed in `radiance`.
Because types `1`–`4` (including the only retail-used type `4`) require missing
post-process/overlay/Flash pipelines and type `0` has zero retail callsites,
`map.SceneEffect` remains in `STUBS`.

Auditing `npc.SetViewSpace(handle, dist, angle_deg)` across both retail
installations and binaries (`Pal5 0x877b60 -> 0x877b00`, 429 uncommented Lua
callsites; `Pal5Q 0x8b6a00 -> 0x8b69a0`, 646 uncommented Lua callsites; 0 in
title scenes) confirms identical queued `0x3e7` semantics targeting the
field-monster AI manager (`MapMonsterMgr`, `Pal5 0x7e3da0 -> 0x7e3b50`, `Pal5Q
0x80de00 -> 0x80da80`; no-op for non-monster handles):
- **Stored fields & units**: truncates `handle`, `dist`, and `angle_deg` to
  integers and writes `[monster + 0x1c] = dist as f32` (world units, ctor
  default `200.0` at `Pal5 0x9f5380`) and `[monster + 0x20] = (angle_deg as
  f32) * 0.5` (half-FOV angle in degrees, ctor default `60.0` at `Pal5
  0x9f5384`, i.e., 120° full cone).
- **Affected systems**: read exclusively by field-monster AI detection/chase
  (`Pal5 0x7e24e0`, `Pal5Q 0x80c0f0`) and its 22-vertex translucent red Im3D
  vision-cone overlay (`Pal5 0x7e1d30`, `Pal5Q 0x80b930`). Both multiply
  `[monster + 0x1c]` by `MapMonsterMgr::GetViewScale()` (`[mgr + 0x1c]`,
  `Pal5 0x7e3e50`, timed stealth/item multiplier): idle/patrol aggros when
  player distance `< [monster + 0x18]` (360° inner radius, default `100.0`) or
  within `(effective_view_dist, half_angle)`; chase disengages beyond
  `effective_view_dist + 100.0` or leash distance `max([monster + 0x24],
  300.0)`. Does not affect mesh rendering/culling, animation updates, ordinary
  NPC interaction, or collision.
- **Lifecycle**: persisted in the `0x2c`-byte `MapMonster` save record (`Pal5
  0x7e35b0`) and reset when monsters are recreated on map change.
Because OpenPAL5 currently has no `MapMonsterMgr` / field-monster AI aggro,
chase, or encounter-trigger subsystem (`npc_create_monster` delegates directly
to `create_npc`), `npc.SetViewSpace` remains in `STUBS`.

`npc.SetViewQuotiety` applies to the whole field-monster manager, not
to a named NPC. Both retail bindings read Lua argument 2 twice as `f32`
and immediately set both the cone-distance multiplier and its remaining
time to that value (PAL5 `0x877ca0` → `0x7e3be0`, PAL5Q `0x8b6b40` →
`0x80dbd0`). Argument 1 is unused. The manager starts with multiplier
`1.0` and timer `0.0` (`0x7e2ebe` / `0x80cb3e`). The timer update only
subtracts frame delta when the previous value is greater than `0.0001`;
when the result is strictly below `0.001`, it resets both fields to
their initial values (`0x7e3213`–`0x7e3260` / `0x80cebe`–`0x80cf0b`).
The multiplier feeds the vision and chase comparisons, not ordinary
NPC visibility. Neither title had a direct call in the shipped-script
audit. The port leaves the export unregistered until field-monster
perception and its manager tick exist; a standalone timer or a per-NPC
visibility flag would not implement it.

Auditing `npc.SetRefreshTime(handle, seconds)` across both retail installations
and binaries (`Pal5 0x877d50 -> 0x877d10`, 4 uncommented Lua callsites; `Pal5Q
0x8b6bf0 -> 0x8b6bb0`, 15 uncommented Lua callsites; 0 in title scenes)
confirms it targets the same `MapMonsterMgr` singleton (`Pal5 0x7e3da0 ->
0x7e3b50`, `Pal5Q 0x80de00 -> 0x80da80`; no-op for non-monster NPCs):
- **Stored field & units**: queues opcode `0x3e7`, integer-truncates `handle`
  and `seconds`, and writes `seconds as f32` to `[monster + 0x28]` (seconds,
  ctor default `300.0` at `Pal5 0x9f538c`).
- **Timing & respawn semantics**: when a monster is defeated/despawned
  (`MapMonster::Despawn`, `Pal5 0x7e2ba0`, `Pal5Q 0x80c7d0`), it destroys the
  active NPC (`[+0x50] = 0`) and follower NPCs (`+0x54..+0x58`), resets state
  `[+0x34] = 0`, and copies `[+0x28]` into the live countdown `[+0x2c]` (`Pal5
  0x7e2c39`, `Pal5Q 0x80c8b6`). `MapMonster::Update` decrements `[+0x2c]` by
  frame `dt` while `> 0.001` (`Pal5 0x7e13d8..0x7e1421`); once expired and
  despawned, it calls `MapMonster::Respawn` (`Pal5 0x7e2960`, `Pal5Q 0x80c570`)
  only if `[+0x28] > 0.001` (`Pal5 0x7e1754..0x7e1765`, `Pal5Q
  0x80b2ec..0x80b2fd`), so `<= 0` disables respawning.
- **Lifecycle**: `[+0x28]` is persisted in the `0x2c`-byte `MapMonster` save
  record (`Pal5 0x7e35b0`) and reset when monsters are recreated on map change.
Because it depends solely on the absent `MapMonsterMgr` defeat/respawn
lifecycle rather than a shared NPC update path, `npc.SetRefreshTime` remains in
`STUBS`.

Auditing `npc.SetFightSpace(handle, fight_radius, warn_radius, move_radius)`
across both retail installations and binaries (`Pal5 0x877990 -> 0x8778e0`, 525
uncommented Lua callsites; `Pal5Q 0x8b6830 -> 0x8b6780`, 699 uncommented Lua
callsites; 0 in title scenes) confirms it targets the same `MapMonsterMgr`
singleton (`Pal5 0x7e3da0 -> 0x7e3b50`, `Pal5Q 0x80de00 -> 0x80da80`; no-op for
non-monster NPCs):
- **Stored fields & units**: queues opcode `0x3e7`, integer-truncates all 4
  arguments, and writes world-unit floats to `[monster + 0x14] = fight_radius`
  (battle-encounter trigger radius, ctor default `50.0` at `Pal5 0x9f5378`),
  `[monster + 0x18] = warn_radius` (360° proximity aggro radius, ctor default
  `100.0` at `Pal5 0x9f537c`), and `[monster + 0x24] = move_radius`
  (wander/patrol and chase-leash radius, ctor default `400.0` at `Pal5
  0x9f5388`).
- **Consumers & NPC side effects**: `MapMonster::CheckPlayer` (`Pal5 0x7e24e0`,
  `Pal5Q 0x80c0f0`) triggers combat when player distance `< +0x14` (`0x7e2610`),
  aggros when `< +0x18` (`0x7e2784`; `<= 0` disables detection at `0x7e263b`),
  and disengages chase beyond `max(+0x24, 300.0)` from spawn (`0x7e2718`). The
  callback also updates the active monster NPC (`[monster + 0x50]`): sets
  `[npc + 0x3d4]` (`Pal5Q: +0x3e0`) to `fight_radius * 0.7`, writes
  `move_radius` to the NPC wander radius `[npc + 0x52c]` (`0x7c04b0` /
  `0x7c7fb0` `+ 0xc`, read during patrol state `2` at `0x7e16eb`), and clears
  `[npc + 0x548] = 0` when `move_radius > 0.1`.
- **Lifecycle**: all three fields sit inside the `0x2c`-byte serialized
  `MapMonster` save record (`Pal5 0x7e35b0`) and reset on map change.
Because OpenPAL5 lacks `MapMonsterMgr`, autonomous monster patrol/aggro/chase,
and field battle-encounter triggering, `npc.SetFightSpace` remains in `STUBS`.



### Player movement and camera track assets

Direct input uses authored CTR collision when available. It first sweeps the
raised candidate segment against mask-6 faces, then checks bit 5 of the
destination's loaded byte-grid cell and casts a separate mask-7 floor ray from
current Y + 20. The grid check does not supply height. A missing grid or
out-of-range cell lets the floor query proceed; a drop of 50 units or more
stops the step without retrying. The directional action can retry blocked
steps while armed. After a step succeeds, a second floor ray starts at the
accepted Y + 10 to check for movement into a steep slope. Its hit height does
not replace the first ray's accepted Y, even when it hits an upper surface
(PAL5 `0x7ba3a3`–`0x7ba54f`, PAL5Q `0x7c1a23`–`0x7c1bcf`).
A destination-cell rejection or a floor ray miss uses the
current cell's 3-by-3 blocked-neighbor mask, with the four two-cell cardinal
probes folded into it, to select an octant-specific recovery direction.
Retail uses an empty mask within two cells of the grid edge or when the grid
is missing. NPC patrols retain their existing policy; legacy packed grids
are not used by the port's player controller.

For BPD admission and retry-cell indexing, both titles truncate
`(world_coord / 20) * field_0c`. The divisor is the runtime terrain object's
integer at `+0x204`, initialized to 20 (PAL5 `0x707b61`/`0x733a50`;
PAL5Q `0x709581`/`0x735480`), not the world span of a rendered terrain block.

Grounded Lua placement (`player.Create`, `player.SetPos`, `npc.SetPos`)
truncates X/Z toward zero before querying the highest authored floor below
Y=10,000, with Y=0 on an authored miss (PAL5 `0x86d770`, `0x86ef90`,
`0x874af0`; PAL5Q `0x8a78c0`, `0x8aa6f0`, `0x8b1bc0`). Explicit-height
NPC placement, `player.Add`, agent teleport, and save restore keep their
separate placement rules.

Every `servermap.bpd` in the audited installs uses byte layout `0x1e241`:
58 entries in PAL5 `Map.pkg`
(10 codec 1, 48 codec 2), 73 in PAL5Q `Map.pkg` (1 codec 1, 72 codec 2),
and 75 in the loose PAL5Q Steam `Map` tree (1 codec 1, 74 codec 2). None
uses the legacy `0x1e240` packed layout.

Grounded Lua movement (`player.MoveTo`, `npc.MoveTo`/`RunTo`/`MoveBackTo`)
uses the same initial endpoint query (PAL5 `0x86f690`, `0x876310`,
`0x8765b0`, `0x871c90`; PAL5Q `0x8ab020`, `0x8b4c80`, `0x8b5040`,
`0x8ae2c0`). This does not change NPC patrols.

The ordinary `CMoveTo` arrival snaps to the exact target X/Z and starts with
the actor's current Y, not the height captured at command issue. PAL5 rays
from current Y + 20 (`0x7bb300`); PAL5Q uses current Y + 10,000 and rejects
the hit if the absolute difference between the two truncated heights exceeds
10 (`0x7c2ba0`). A miss retains current Y. When authored collision is present,
the port applies this height rule to both player and grounded NPC arrivals.
Ordinary NPC `MoveTo`/`RunTo`/`MoveBackTo` now measure horizontal distance,
finish within one unit, and reuse the patrol CTR step and off-axis recovery
between endpoints. When a step and all retries fail, an ordinary NPC waits
until its blocked updates total at least three seconds, then runs the
arrival handler in both PAL5 (`0x7bb124`–`0x7bb1f4`) and PAL5Q
(`0x7c28ca`–`0x7c2a56`). The branches discriminate by actor kind, not
by title: both NPC constructors set kind 1 (`0x7e51f2`/`0x80f592`),
whereas the leader is kind 0. Native formation-controlled NPCs have
separate recovery branches; the port does not model those here.

Accepted grounded steps also count toward the same timer when the new
position is less than one unit from the saved XYZ progress anchor (PAL5
`0x7baf54`–`0x7bb0d2`; PAL5Q `0x7c263e`–`0x7c2878`). At one unit or
more, the step replaces the anchor and clears the timer. At three seconds
of low progress, an ordinary NPC first keeps the accepted position, then
runs grounded arrival from that height; a leader keeps moving without
calling either timeout callback. The ordinary NPC's pooled walk/backward
task (slot 4) and run/dash task (slot 5) each own a separate anchor initialized
to zero when the NPC is created. Starting or retargeting the task clears its
timer, not its anchor (PAL5 `0x7be981`, `0x7be995`, `0x7bb430`, `0x7bb4e0`,
`0x7c04d0`; PAL5Q `0x7c6441`, `0x7c6455`, `0x7c2d10`, `0x7c2dc0`,
`0x7c7fd0`). The port retains those anchors on the NPC across stops and
task changes. PAL5Q actor-linked recovery remains separate.

`FloatTo` truncates all three coordinates and moves without a floor ray. Its
intermediate Y stays fixed when within one unit of the target Y; the final snap uses the
explicit height. It captures the actor's speed scale at command entry against
a base rate of 100 in PAL5 (`0x7ba810`) or 120 in PAL5Q (`0x7c1ed0`).
The ordinary command enters task 15 without turning toward its target
(`0x877031`/`0x8b5db2`, `0x7a9da0`/`0x7ae010`). Entry requests movement
mode 3, which plays looping clip 202 when available on the model
(`0x7a7e1d`/`0x7abb8d`). On arrival PAL5 sets the exact XYZ and clears the
task without requesting idle (`0x7ba772`); Prequel calls `Actor::Stop`
before clearing the task (`0x7c1e2c`). Its idle request uses the NPC
definition's nonzero default action, otherwise clip 200
(`0x7abaff`, `0x80f4bd`–`0x80f525`). The port keeps this distinction
without implementing the native skip branch.

`player.AttachNpc` resolves the NPC handle, captures the leader's world-space
XYZ offset from that NPC, and stops the leader, not the NPC (PAL5 `0x8030c0`,
PAL5Q `0x8340c0`). A missing NPC leaves any existing attachment in place.
The leader update adds that fixed offset to the carrier's current position
without inheriting yaw or probing the floor (`0x7fb317` / `0x82a97c`).
`player.DetachNpc` clears the link without changing the last carried pose
(`0x803200` / `0x834200`). Prequel's `chiyouyiji3` bridge scripts disable
player control separately, then attach, start `npc.FloatTo`, wait for the
NPC's XYZ arrival, detach, and restore the free camera. The port publishes
the rider position after NPC motion and before camera and effect updates.
It clears the link on carrier removal or replacement and on scene reload;
attachment itself does not change player control or collision settings.

Prequel also registers `npc.AttachNpc(rider, carrier, x, y, z)` (`0x9ca880`);
PAL5 does not register that NPC command. The deferred callback resolves
both handles and converts the three truncated offset arguments to floats
(`0x8af63d`–`0x8af6aa`). It stores the carrier and the supplied offset
without moving the rider immediately or stopping its tasks (`0x8125f0`).
The NPC update adds the offset directly to the carrier's current XYZ and
sets position only (`0x810170`–`0x810208`). In Prequel `mainline/m037_7.lua`,
four NPCs use distinct offsets to ride the ship as it runs `FloatTo`.
The port applies those offsets after NPC motion, before updating the player
carrier and camera. It clears links when their carrier is removed or
replaced. Native attachment serialization and exact per-actor tick timing
for chained attachments are outside this route.

Carried field actors still publish skin-packet translation through
the ordinary actor setter: PAL5 player `0x7fb399` → `0x7a8670`,
PAL5Q player `0x82aa1a` and NPC `0x810208` → `0x7ac6e0`.
When a skin lead exists, these setters update the packet matrix;
the carry link does not replace their placement matrix with the
carrier's clump or socket matrix. This is separate from a mounted
model or effect's own placement. The paused source capture records
`container_is_actor` by transform identity to distinguish such a
separate model container even when its matrix matches the actor.

Outside cutscene skip, `npc.RunTo` and `npc.DashTo` both truncate X/Z, ground
the target, and select the same run task (PAL5 `0x8765b0`/`0x876850`;
PAL5Q `0x8b5040`/`0x8b5460`). The task captures the actor speed scale against
a base of 100 or 120, respectively (`0x7bb4e0`/`0x7c2dc0`); there is no
extra dash boost. The port shares this ordinary path, not the native skip
or replay branches.

PAL5Q's retail speed-scale helper (`0x7b32d0`) also checks the equipped
title ID (`0x826730`) when actor kind is 0 and world mode is 1. In
`Config/Data/title.xml`, titles 6057 and 6058 advertise movement bonuses of
10% and 5%; the helper multiplies by those factors in double precision
before returning a float. Directional walk/run and grounded script task
initializers use the adjusted scale before multiplying by their base rates
(`0x7c1fbe`/`0x7c204e`, `0x7c2d72`/`0x7c2e22`). The port reads the
current field leader's equipped title for directional movement and captures
the adjusted scale at issue for scripted `MoveTo`/`MoveBackTo`. The stored
base scale remains clamped to 3; the bonus is not clamped a second time.
Discovery alone, NPCs, battles, and PAL5 do not receive the bonus.

Ordinary scripted player steps use the
raised CTR sweep, BPD admission, and the post-step slope veto, but do not
consume direct-input's short retry window (`0x7ba9e0`, `0x7bee10`;
`0x7c20a0`, `0x7c6900`). If a step and all retries fail, the leader
cancels in place in both titles (`0x7bb1be` → `0x7bb2c0` in PAL5,
`0x7c2a20` → `0x7c2b60` in PAL5Q), without snapping to its target.
The separate cutscene-skip path is not modeled by these collision rules.

Prequel's `player.AddTitleList(id, state)` tracks party title progression;
it does not equip a title. The deferred award updates the entry by ID,
except that an earned title (state 1) cannot revert to discovered (state 0)
through this command (`0x8a9a30`, `0x830ed0`). `player.GetTitleStat(id)`
returns 0 for an unlisted or unrecognized state, 2 for discovered, and 1
for earned (`0x8aa360`). For example, `xuanguangdianhuanjing.lua` discovers
6057 and 6058, then `fengyin.lua` awards them based on the trial result.
The port preserves discovery and awards in its save data. Prequel's pause
menu lets each party role equip an earned title allowed by `title.xml`'s
role mask, or clear its title. Retail selection sets the role's type-6
equipment slot and ORs the role into the title's wearer mask (`0x82f80c`–
`0x82f857`); clearing removes just that role (`0x8d86f4`–`0x8d8742`).
Accordingly, two eligible roles may equip the same title independently.
`player.GetTitle(role)` queries that role's equipped ID, or 0 if none
(`0x8aa220`). Selections persist in port saves; combat equipment effects
remain separate from the field movement bonuses above.

`player.GetAtk(role)` and `player.GetMagicAtk(role)` are Prequel-only
exports (`0x8a92b0` and `0x8aa530`); neither has a direct call in the
scanned retail Lua. Both truncate the role ID, look it up in the active
party pool only (`0x82c1c0`, flag `1`), and synchronously push one Lua
number from the actor's virtual getter. The lookup can return null;
the native wrappers dereference the result without a fallback.

The Prequel player getters (`0x8233e0`, `0x823830`) sum bonuses from
the six equipped records at actor offsets `0x4d8` through `0x4ec`,
using item-record offset `0x44c` for physical attack and `0x450` for
magic attack. Physical attack adds 25 and five times the live role-data
field at `+0x58`; magic attack adds 14 and three times `+0x64`.
If any of the four modifier entries at `+0x0c` in the first equipped
record is `0x1b0`, physical attack alone is scaled by `0.7` and
truncated (`0x826e20`, `0x8235b2`–`0x8235e6`). Yaobow tracks
field weapon visuals and title selection, not the live role attributes,
six equipped item instances, or modifier slots these getters read.
Leave both unregistered rather than returning base-table or visual
equipment values as if they were current stats.

`player.SetPosID` is Prequel-only (`0x8aaab0`), with no direct calls
in the scanned retail Lua. It truncates and queues only two numeric
arguments on opcode `0x3e7`. The generic dispatcher converts the
third payload slot to an integer too (`0x80760a`), but this wrapper
leaves that slot at its `0xcccccccc` stack-fill value. The callback
(`0x8aa970`) uses the first slot as an active-party role ID, the
second as X, and the unwritten third as Z. It ground-samples Y,
moves the looked-up actor if present, then runs the party-manager
and scene refresh calls (`0x8aaa33`–`0x8aaa54`).

The port can place named actors, but there is no verified Lua
contract for a valid Z coordinate here. Leave the binding
unregistered: a three-argument setter or a default Z would invent
behavior absent from the retail wrapper.

`player.ToggleBaoziMode()` queues a callback with no Lua arguments in
both titles (PAL5 `0x8705e0` → `0x8705a0` → `0x8034e0`, PAL5Q
`0x8ac420` → `0x8ac3e0` → `0x834570`). It flips the party manager's
mode at dispatch and visits four active slots. On entry, the in-place
model setter receives IDs 155–158 for roles 1, 2, 4, and 8 respectively,
with a `0.25` parameter. On exit, each occupied slot restores the
actor's configured model ID with `-1.0` and requests animation 5.
The party reactivation path also consults the mode (`0x7fc469` /
`0x82bd84`), so a one-off change to the visible leader is not equivalent.

Only PAL5Q exports `player.ChangeModel(role, model_id)` (`0x8aa100` →
`0x8aa0a0`). Its queued callback resolves the named field actor and uses
the same virtual model setter at slot `+0x114` with a `1.0` parameter.
No direct shipped calls were found for either export. Yaobow can load a
model when spawning a role but cannot yet replace the model of an
existing party actor while retaining its identity and task state.
Both bindings remain unregistered pending that lifecycle support;
Baozi mode also needs the party-wide override applied on reactivation.

Ordinary `player.MoveBackTo` takes `(role, x, z)` in PAL5 (`0x871da0`)
and `(x, z[, wait])` in PAL5Q (`0x8ae480`), where it addresses the active
leader. Both queue the grounded movement task and set the backward flag
(`0x7a9e60`/`0x7ae0f0`). They capture the usual task base rate of 100 or 120
times the actor scale, select clip 251 (`0x7a7dc5`/`0x7abb35`), and negate
the facing vector without reversing the displacement
(`0x7baaab`/`0x7c2195`). Neither command requests the forward command's
camera release.

PAL5's Lua wrapper queues the truncated role and coordinates
(`0x871da0`–`0x871e9b`). At dispatch, `0x871c90` looks up that role with
the active-only argument (`0x871cb1`–`0x871cca`): lookup `0x7fc8a0` scans
the field actor list at manager `+0xdc` and skips the secondary list at
`+0xec`. It does not substitute the current leader or create a missing
actor. The backward initializer uses the resolved actor's own task
controller (`actor + 0x424`) and sets its backward byte (`+0x3e0`).
`player.Create` can add another actor to the active list (`0x86d813` ->
`0x7fbb80`, append at `0x7fbeb7`); the ordinary field update dispatches
the actor tick for every entry in that list (`0x7fb3a0`–`0x7fb40a`).
The created actor's vtable (`0x979638`, slot `+0x24`) calls the common
actor update (`0x7f3c60` -> `0x7a75b0`). At `0x7a7888` it advances the
actor's task even past the null-model check at `0x7a75da`; the task
dispatcher checks the actor's own active task pointer (`0x7bec40`), not
the manager's selected leader.
The party-actor initializer assigns class 0 (`0x7f35c3`), and the
blocked-step path reads that class (`0x799420`, `0x7bb0da`–`0x7bb1d8`),
not whether the actor equals the selected leader. Yaobow cancels a fully
blocked named backward move rather than applying the NPC stall timeout.
`player.Remove` moves the actor from the active list to the secondary list
(`0x86dcae` → `0x7fc700`, transfer at `0x7fc801`–`0x7fc82c`).
`player.Add(role, x, z)` reads all three arguments (`0x86db90`) and
repositions a secondary actor before reactivating it (`0x7fc330`).
`Create` rejects an active duplicate and also takes this reactivation
path if the role is secondary (`0x7fbbd8`–`0x7fbc7a`).
`Destroy` deletes the addressed actor from either list
(`0x86d98e` → `0x7fc170`). `SetVisible` looks up both lists and writes
actor visibility, without unlinking the actor (`0x7de147`–`0x7de1c0`,
`0x7adba0`). An invisible active role is still eligible for updates.
`SetMainPlayer` selects an active actor and applies the manager's saved
pose to that actor (`0x86ddc7` → `0x7fcb10`, `0x7fccb8`–`0x7fcd40`);
it is not an actor deletion or a movement command for the other actors.

Prequel also exports `player.Destroy(role)` (`0x8a7af0` → `0x8a7ad0`).
Like PAL5, it truncates the role ID and queues a callback with no skip
gate. The Prequel manager (`0x82ba40`) searches active actors at `+0xf0`
and then inactive actors at `+0x100`, destroys the matching instance,
and clears the selected actor pointer at `+0x110` if it matched. It does
not select a replacement. By contrast, Prequel `player.Remove` transfers
the actor from active to inactive (`0x82c125`–`0x82c14c`) and has a
separate leader-selection path (`0x82c155`–`0x82c19b`).
Yaobow already registers Destroy for PAL5, but Prequel lacks the inactive
actor registry and represents the selected role via party order. Do not
alias Prequel Destroy to Remove: that cannot delete an inactive actor or
leave selection empty while other actors remain active. No direct calls
were found in the audited retail Lua corpus for either title.

The 2,266 Lua members in the retail PAL5 `script.pkg` yielded one direct
`player.MoveBackTo` call (`mainline/m022_3.lua:208`), which passes
`player.GetMainPlayer()`. It verifies the authored leader path, not
non-leader motion. The offline fixture creates two active roles and
advances the named role without a render model or a change to the
leader's pose. It also distinguishes absent, removed, and reactivated
roles. PAL5's `GetPos(role)` reads the active role's pose and returns zero
components for a missing or secondary role (`0x86e260`–`0x86e362`).
PAL5Q still addresses only the leader for `MoveBackTo`.

Prequel's `player.MoveTo(x, z[, wait])` and `player.MoveBackTo(x, z[, wait])`
truncate the optional argument to an integer, defaulting to zero
(`0x8ab30c`/`0x8ae52c`). A nonzero result inserts command 44, subtype 6,
at the head of the queue after dispatching the move
(`0x8ab155`/`0x8ae388` -> `0x804680` -> `0x80ab00`). This is the same
leader XZ check as `global.WaitForPlayerPos`, not a replay flag. The port
suspends the caller on that check before the next Lua command. PAL5's
forward call and role-based backward call are unchanged.

Ordinary `npc.MoveBackTo(handle, x, z)` uses the same backward task 4 as
the leader (PAL5 `0x876460` -> `0x876310` -> `0x7a9e60`; PAL5Q
`0x8b4eb0` -> `0x8b4c80` -> `0x7ae0f0`). The port selects clip 251,
captures the scaled 100/120 rate, and faces away from the destination
while retaining the original target and ordinary NPC terrain and
blocking rules. Prequel truncates the optional fourth argument to an
integer (default zero); if nonzero and the NPC exists, it inserts a 2D
NPC position wait at the front of the command queue. `MoveTo`, `RunTo`,
`MoveBackTo`, and `DashTo` use the same insertion path (`0x8b499d`,
`0x8b517d`, `0x8b4d65`, and `0x8b559d` -> `0x804680` -> `0x80ab00`).
`FloatTo` uses the optional fifth argument to insert a 3D wait with the
requested Y (`0x8b5dcf`); it is not a replay or duration argument. The
port suspends the calling Lua coroutine on the corresponding check before
the next command. PAL5 ignores these optional arguments. The cutscene-skip
path remains separate.

`global.WaitForPlayerPos`, `WaitForNpcPos`, and `WaitForNpcPos3D` queue
command 44 in both titles (PAL5 `0x87b460`/`0x879700`/`0x879860`, PAL5Q
`0x8bad70`/`0x8b8740`/`0x8b88a0`). The scheduler truncates its float
arguments to integers before the wait check (PAL5 `0x7de23a`, PAL5Q
`0x807e7f`). Its pollers (`0x7db1e0`/`0x804a30`) require the leader to be
strictly within one unit in XZ and in movement state 0. An NPC must exist
and be strictly within five units; Y is ignored for the 2D wait or when
the truncated Y is at most -99,998. Zero is an explicit 3D height. PAL5
requires NPC movement state 0; PAL5Q also permits state 1. For the port's
modeled position tasks, the wait checks distance and requires no active
move target. Native per-tick scheduling and additional actor states are
not replicated by the Lua polling harness.

`npc.IsArrive(handle, x, z)` is a separate, immediate query (PAL5
`0x877220`, PAL5Q `0x8b60c0`). It preserves fractional X/Z and returns
numeric 1 only when an existing NPC is strictly within five units in
XYZ, even while the NPC is moving. Both titles probe the destination
from Y=100,000 to Y=-65,535 with the existing BPD admission test and
ground mask 7 (`0x7331f0`/`0x734c20`). A rejected or missed probe leaves
the destination Y at zero. Prequel's `haidao\xia_guidui.lua` uses this
query to advance rendezvous events.

`player.IsArrive(x, z)` uses the same immediate, strict five-unit XYZ
test for the current leader only, returning zero if no leader exists
(PAL5 `0x86f9b0`, PAL5Q `0x8ab4b0`). Its admitted ground probe starts
at Y=10,000, not Y=100,000, so a higher floor cannot satisfy the leader
query. This leaves `WaitForPlayerPos` and its one-unit XZ threshold
unchanged.

For dynamic actor contact, both retail titles read the integer
`碰撞面积长` (length) and `碰撞面积宽` (width) from `npcdata.xml`
(PAL5 `0x7ea938`/`0x7ea94f`; PAL5Q `0x815af7`/`0x815b0d`). NPC shape
setup uses those values on the model frame's Z and X axes, respectively,
with a fixed vertical dimension of 20 (`0x7e5d50`/`0x8108f0`).
`npc.SetCollisionType` writes the mask whose bit 0 the actor manager tests
before considering a modeled actor. Direct input and scripted player movement
both reach that manager through the shared step resolver after the floor and
wall checks (PAL5 `0x7ba1cd`/`0x7babcf` → `0x7bee10` → `0x7e99c0`;
PAL5Q `0x7c184d` → `0x7c6900` → `0x814aa0`). A contact leaves the
resolver's result at 2 rather than changing it to success (1). Direct input
therefore treats contact as retryable when its retry window is armed, not as
a terminal drop rejection (0).

The shared contact predicate (PAL5 `0x734150`, PAL5Q `0x735b80`) tests
oriented rectangles, not circles. It checks the four corners of each shape
against the other's local X/Z half-extents; only strict separation rejects,
so edge contact counts. Before projecting the corners it rejects retreat
when the candidate's squared horizontal center distance exceeds the old
distance, and rejects when NPC center Y minus candidate center Y exceeds
the sum of the vertical half-extents. That height test is signed, not
absolute. The contact normal used for retries is the normalized vector
from the NPC center to the old player center: the alternate side/corner
branches mask with zero in both inspected binaries. Both field setup paths
pass 10 as the player's X/Z half-extents (PAL5 `0x7fc6b0`, PAL5Q `0x82bfcb`);
other callers pass 5, so that value is not a universal actor radius. The
step resolver passes the candidate position to the contact check separately
from the floor-hit Y (PAL5 `0x7bef3b`–`0x7bef96`, `0x7bf0a7`–`0x7bf0ba`).
The port uses the active model's normalized X/Z axes and authored
half-extents, in NPC creation order. Modeled NPCs with a collision
definition start with mask 1; `npc.SetCollisionType` updates the mask.
Both direct and scripted candidate checks use this policy, including their
retries. NPC patrols still use their separate terrain resolver.

The scene loads named camera tracks from `Map/<map>/PathFile.pth`, preferring
the loose file before the mounted package. `ChangeCameraPath(eye, guide)`
binds both names for mode 3. It projects the live leader's XZ onto the bounded
line between the sampled guide endpoints, inverts the guide's distance
remap, then applies the eye track's remap to sample the eye by 3D distance.
Both titles generate 30 uniform cubic B-spline samples per four-point span;
the distance sampler interpolates from the leading sample using a signed
fraction measured from the segment end (PAL5 `0x7a24f0`, `0x7a2b90`; PAL5Q
`0x7a60f0`, `0x7a6790`). The look target is the live leader position plus the
retail base Y offset of 30.

`ChangeCameraAutoPath(look, eye, seconds)` instead selects mode 6. Both
tracks sample the same elapsed fraction using their own remaps, without
the leader position, live `ResetLerp`, or field eye pull. The duration is
truncated to whole seconds and measured by a monotonic wall clock. The
Lua command keeps the mode at the final pose until another camera command
takes over (PAL5 `0x7dc9a9`, `0x576706`; PAL5Q `0x8064f3`, `0x5770c3`).

`ChangeCameraFixDegree(x, y, z)` selects mode 7. Its arguments are a
world-space eye offset from the same live leader look point, not orbit
distance or angles. The setter changes the stored vector only when the
requested offset differs by more than one unit (PAL5 `0x577d20`, PAL5Q
`0x5788b0`). Both path and fixed-degree entry evaluate the pose immediately
without advancing blend time. `ChangeCameraFree` selects mode 1; it does not
publish the fixed/path blend or use the fixed-degree command's offset
(PAL5 `0x7dc1d3`, PAL5Q `0x805d1d`). The native opcode updates the existing
eye/look pair at zero delta, rather than immediately rebuilding the orbit
around the leader. The port retains the published pose until the next free
update and keeps the free obstruction history independent of script cameras.

`SetTargetYOffset` queues a truncated signed Y offset in both titles (PAL5
export `0x881110`, callback `0x8810f0`; PAL5Q `0x8c2170`, `0x8c2150`).
It shifts only the look point in live path mode 3 and shifts both eye and
look in fixed-degree mode 7 (PAL5 `0x576252`, `0x57590a`; PAL5Q
`0x576c0f`, `0x5762c7`). A new `ChangeCameraFixDegree` clears the Y offset
even when its Cartesian offset is unchanged (PAL5 `0x577dd7`, PAL5Q
`0x578967`). The static script audit found no calls in either title.

On mode-3 or mode-7 `ResetLerp`, the port blends from the captured pose toward each
frame's newly sampled target. It samples elapsed time before advancing it
and stops blending the look target once it comes within two units of the
captured look position (PAL5 `0x576431`–`0x576689`, PAL5Q
`0x576df0`–`0x577046` for mode 3; PAL5 `0x575abf`–`0x575d17`, PAL5Q
`0x57648a`–`0x5766a3` for mode 7). Blend time advances only in field and
cutscene world states (native modes 1 and 3; `BeginScene`/`EndScene` toggle
them). Shipped Prequel scripts can call `BeginScene()` without arguments.
A reset duration truncated to zero or below cancels the blend, 1–10
gives one second, and larger values are milliseconds.

With `freeCamera` disabled, the wheel changes the field zoom factor by 0.05
in the sign of the truncated `6 * delta / 120`, capped at 0.8. Raw deltas
below 20 in magnitude do nothing. Retail processes wheel events separately;
the port applies this rule to the engine's frame-accumulated delta (PAL5
`0x824d4f`, `0x577ed0`; PAL5Q `0x85a825`, `0x578a60`).
Path and fixed-degree cameras apply it before
blending, pulling the eye toward the look point without changing the look
point itself. The field applies the correction even with a hidden leader;
cutscenes require a visible leader and skip it while the camera is saved
(PAL5 `0x57593d`, `0x5762af`, `0x577483`; PAL5Q `0x5762fa`).

The field updates an automatic envelope in that same zoom factor. Stopping
the player grows it to 0.25 over 2.4 seconds; directional movement and
`player.MoveTo` release it at 0.25 per second. Growth removes any overshoot.
On the last release frame the retail routine adds the negative envelope
remainder again, before clamping the shared zoom factor. Cutscenes use the
stored factor without advancing the envelope (PAL5 `0x574a83`–`0x574cab`,
`0x7a9d8a`, `0x7f4554`, `0x827cc2`; PAL5Q `0x5752cd`–`0x5754f5`,
`0x7adffa`, `0x8223b5`, `0x85dd82`).

In controllable field scenes, holding the right mouse button rotates the
free camera. Both retail handlers use 0.15 degrees per pixel, negate the
horizontal delta, and reject each proposed rotation whose normalized
look direction has an absolute vertical component above 0.9. The port
uses frame-accumulated deltas and keeps the existing Q/E controls (PAL5
`0x82367c`, `0x574910`, `0x57cb10`; PAL5Q `0x8588d0`, `0x575090`,
`0x57d720`).

For free orbit, both titles query authored collision with mask `0x13`, not
the player wall mask `6`. The port uses that mask to shorten the look-to-eye
segment, then checks clearance with a sphere of radius 1.5 times the near
plane, down to a minimum eye distance of 10 (PAL5 `0x57bb20`–`0x57c6d4`,
PAL5Q `0x57c730` onward). This replaces the eye-height clamp where authored
collision is loaded. When clearance opens, recovery starts at 200 units per
second, accelerates by 1000 per second, and caps at 1000 units per second;
look motion along the orbit direction selects a separate distance rule
(PAL5 `0x57bd34`–`0x57bf35`, PAL5Q `0x57c944`–`0x57cb45`). A new
obstruction still pulls the eye in immediately. A sphere hit resets recovery
speed even when penetration is within the 0.1-unit tolerance. When the face
normal is nearly perpendicular to the orbit, the solver retracts to the
midpoint toward the distance floor, then probes outward up to the recovery
limit. Both retail builds project two identical candidate points in the
apparent side-plane crossing branch, so it cannot produce opposite signs
(PAL5 `0x57c1d2`–`0x57c3b8`, PAL5Q `0x57cde2`–`0x57cfc8`).

Both retail actor-creation paths initialize the ordinary field camera
with its look at the first player's position and its eye offset by
`(0, 200, 200)` (PAL5 `0x7fbebc`–`0x7fbf5c`; PAL5Q `0x82b7d4`–`0x82b838`).
The interactive camera starts in mode 1. In a live retail Prequel
New Game sample, the first leader anchored the camera at `(0, -500, 0)`
with the eye at `(0, -300, 200)`, before the first scripted static pose.
Yaobow likewise initializes follow framing at first party creation, not
on scene reload or when returning from another camera mode.
The live anchor also uses the actor position without an added height
(PAL5 `0x823721`–`0x823760`; PAL5Q `0x8589ba`–`0x8589f9`).
In ordinary follow, `player.SetAt` recenters the orbit only with optional
`freeCamera` enabled: 201 units behind the facing and 100 above the player, or in
PAL5Q on a nonzero `indoor` map, 101 behind and 30 above (`0x82bf10`,
`0x8626f0`). `player.SetAtPos` does not recenter in either title.
The Lua `SetAt` signature is `(role, dx, dz)` in PAL5 and `(dx, dz)` in PAL5Q.

PAL5's optional mode-5 wheel writes the native wrapper's eye, not the
independently stored debug frame (`0x824d48` → `0x57f2e0`). The frame
update then republishes eye and look from that debug frame
(`0x7e4caa`–`0x7e4da5`), so the port does not store a debug-mode dolly.

To enable retail `freeCamera` wheel behavior in Yaobow, set
`free_camera = true` under `[game.pal5]` or `[game.pal5q]` in `yaobow.toml`
and restart the game. With it enabled, PAL5 moves the free-camera eye along
its view direction by truncated `12 * delta / 120`, keeping the look point
fixed and clamping orbit distance to 5–600 before the usual clearance pass
(`0x824cfb`, `0x57f475`, `0x57d07b`). PAL5 map entry suppresses the
optional wheel behavior when the destination's `MapInfo.ini` has
`indoor=1` (`0x8201d3`–`0x820218`), so the wheel uses the standard
field pull there. The native settings-reload path separately checks for
any nonzero value (`0x7684a9`); Yaobow reads its setting at startup.
PAL5Q has no indoor override at map entry (`0x854d57`) and does not
dolly the eye: it subtracts `0.05 * trunc(delta / 120)` from a lens factor
clamped to 0.3–1.3, then sets the vertical RenderWare view-window half span
to `0.375 * factor` and derives the horizontal span from the viewport aspect
ratio (`0x85a7f6`, `0x578b10`, `0x57fda0`).
PAL5Q's `LockWheel` disables both wheel paths when its integer argument
is nonzero and re-enables them on zero (`0x8c1ba0`, `0x85a7e8`).

Both games gate debug mode 5 separately on field state and `debugCamera`
(`0x8261dd`, `0x85bfa3`). Their DirectInput tables map F9 (scan code `0x43`)
to action `0x89` (`0x974e40`, `0x9c2fd8`). To enable the port's handoff, set
`debug_camera = true` under the title's `[game.*]` section and restart.
F9 in controllable field gameplay copies the current camera frame into a
separate debug view; F9 again restores the previous camera. Retail
temporarily selects the ordinary camera to fetch its existing frame; the
mode setter does not run a fresh follow update (PAL5 `0x826282`,
`0x577140`; PAL5Q `0x85c048`, `0x577bc0`). Right
drag in that view pitches about the camera's right axis, then yaws about
world up, at 0.4 degrees per pixel without moving the eye (PAL5 `0x823699`,
`0x7e4630`, `0x7e4840`; PAL5Q `0x8588ed`, `0x80e7f0`, `0x80ea00`).
In mode 5, WASD translates the debug frame instead of the player. Both
titles use the pitched forward basis at 320 units/sec and the frame's
strafe basis at 240 units/sec, with no diagonal normalization (PAL5
`0x826339`–`0x8263cd`, `0x7e4a40`; PAL5Q `0x85c0c4`–`0x85c158`,
`0x80ec00`). Pressing a direction replaces that axis's previous velocity;
releasing either key on the axis clears it. Yaobow sees frame-level edges,
so simultaneous opposing presses use a fixed tie-break.
The debug frame is kept separately from the rendered camera and publishes
a look point 100 units ahead, as both native mode-5 updates do.
These rules have not been compared against matched live retail.

### Field Lua queries and looping sound

The retail Lua registration tables are installed at PAL5 `0x86d461`–`0x86d511`
and PAL5Q `0x8a75b1`–`0x8a7661`, covering nine game namespaces per title.
In both games `npc.GetPos(handle)` returns three numbers in X/Y/Z order,
truncating each world coordinate toward zero (PAL5 `0x8753f0`, PAL5Q
`0x8b3a00`). `npc.GetVisible` returns a numeric visibility flag, and
`player.GetMoney` reads the party balance, not an individual role's state.
PAL5Q `player.GetAt()` returns the leader's floating-point X/Z facing
(`0x8a9340`). These getters read current state immediately even while
PAL5Q is producing a cutscene command queue.

`global.PlaySoundLoop(id, volume)` uses integer percent gain and a looping
voice (PAL5 `0x87a760`, PAL5Q `0x8b9870`). PAL5Q adds a loop to both its
last-sound and last-loop histories; `StopLastLoopSound` (`0x8b9b90`) can
stop the latest loop without interrupting a newer one-shot. In PAL5,
`StopLastSound` also addresses loop voices.

`global.SetSoundVolume(percent)` truncates its argument, divides by 100,
and multiplies by 0.8 in both retail builds (PAL5 `0x879e80`, PAL5Q
`0x8b8ec0`). The native setter stores the result only if it falls in
0–1, and voice startup multiplies the stored gain by the per-play gain
(PAL5 `0x6c2429`, PAL5Q `0x6c3eb9`). Yaobow applies this to newly started
`PlaySound` and `PlaySoundLoop` voices, without changing active voices
or saved audio settings. PAL5 `mainline/m036_5.lua` calls the setter at
lines 5 and 71.

PAL5Q-only `global.GetMusicVolume()` (`0x8ba360`) returns the live
BGM bus gain multiplied by 100 and truncated to an integer. It reads
the audio manager's `+0x1f8` field, not a track's gain or the saved
profile setting. Only PAL5Q exports `global.SetMusicVolume(percent)`
(`0x8bb310` → `0x8bb2c0`). It queues one truncated integer, divides
by 100 at dispatch, and directly sets the bus. This replaces the
current bus value rather than multiplying the saved gain. The mixer
setter (`0x6cbab0`) clamps it and applies it to the active tracks;
the Lua callback does not alter the scene's fade timers.

Both titles restore the saved music slider (`setting 20 × 0.1`) to
the bus after starting a different track (`0x82a446`–`0x82a4e2` /
`0x8607d6`–`0x860872`); the same-track check bypasses that reset.
The native fade updates instead multiply the slider by the fade
level and by `0.6` before writing the bus (`0x82b48f`, `0x82b564` /
`0x861b60`, `0x861c85`). PAL5Q's skipped nonzero-duration `PlayMusic`
also writes the slider times `0.6`, not an unscaled slider
(`0x8b9d0e`–`0x8b9d3d`). The per-track percentage remains a
separate gain.

Yaobow currently fades the individual BGM source and leaves the
channel at the saved settings gain. Neither is the authoritative
retail bus: a setter implemented as another source multiplier
would double-apply the profile gain, and a getter of either
existing value would disagree during fades and overrides. Implement
the pair together with a live bus shared by playback, fades and
settings, without persisting script overrides. Neither PAL5Q
export had direct shipped calls in the audit.

Both titles export `camera.SetFOV(x, y)` (PAL5 `0x880b60`, PAL5Q
`0x8c1940`). The queued callbacks truncate both arguments and divide
each by 1000 before writing RenderWare's independent horizontal and
vertical view-window half-spans (`0x457b00` in both titles). These are
half-angle tangents, not degrees or aspect-derived values. Yaobow
preserves both spans on aspect changes and rejects nonpositive spans.

PAL5Q `camera.SetFOVRate` (`0x8c1a60`) truncates its percentage argument
and writes the same vertical view-window scale used by the wheel
(`0x57fda0`). The command works independently of the free-camera setting
and does not modify the wheel's accumulated lens factor.
