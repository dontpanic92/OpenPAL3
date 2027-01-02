# PAL3 / PAL4 / PAL5 / SWD5 Agent Interface

OpenPAL3's PAL4, PAL3, PAL5 and SWD5 binaries can run with an **embedded
HTTP+JSON server** that
exposes observability and control endpoints for an external automation
agent (an AI test driver, a Python script, a shell loop, your future MCP
adapter, etc.). The server is opt-in via the `--agent-port` flag and
loopback-bound by default — turn it off and the game runs exactly as
before.

The same flag is also supported on the PAL3 binary (`yaobow --pal3
--agent-port 8765`) and on the PAL5 / SWD5 binaries (`yaobow --pal5`,
`yaobow --pal5q`, `yaobow --swd5`, `yaobow --swdhc`, `yaobow --swdcf`).
The wire protocol and transport are
shared; the [PAL3 support matrix](#pal3-support) and
[PAL5 / SWD5 support matrix](#pal5--swd5-support) below list which
endpoints are fully implemented, partially supported, or
`not_implemented` against each binary.

Throughout this document **"SWD5"** means the whole SWD5 family —
`--swd5`, `--swdhc` and `--swdcf`. All three share one Lua game layer
and one agent dispatcher, so every SWD5 row applies to each of them
identically.

## Boot

```bash
# Default: bind 127.0.0.1:8765 with no token.
yaobow --pal4 --agent-port 8765
yaobow --pal3 --agent-port 8765   # PAL3 — same flag set, same protocol.
yaobow --pal5 --agent-port 8765   # PAL5 (and --pal5q for PAL5Q).
yaobow --swd5 --agent-port 8765   # SWD5 family (also --swdhc, --swdcf).

# Explicit bind + bearer token (required for any non-loopback bind).
yaobow --pal4 --agent-port 8765 --agent-bind 127.0.0.1 --agent-token hunter2
```

The listener logs `agent_server: listening on http://127.0.0.1:8765 (PAL4)`
(or `(PAL3)` / `(PAL5)` / `(SWD5)`) once it's ready to accept requests.

For automation that may run in parallel, use an ephemeral port and a
session-unique discovery file instead of assuming port 8765:

```bash
yaobow --pal4 --agent-port 0 \
  --agent-info-file /tmp/session-42/agent.json
```

Yaobow atomically writes the discovery file after binding succeeds:

```json
{
  "protocol_version": 1,
  "instance_id": "generated-per-process-identity",
  "pid": 12345,
  "game": "PAL4",
  "base_url": "http://127.0.0.1:49173",
  "token": "generated-per-process-secret"
}
```

Treat the discovery file as a secret and make its directory accessible
only to the owning session. Read the URL and token from it; do not guess
the port. Discovery-enabled servers reject requests unless they include
both `Authorization: Bearer <token>` and
`X-Yaobow-Instance-ID: <instance_id>`. Clients should verify these values
against authenticated `GET /v1/info` before issuing control commands.
The file is removed during normal shutdown; PID and identity verification
also makes stale files fail safely. Explicit nonzero ports remain
supported, but a bind failure is fatal in agent mode.


## Endpoints

All payloads are `application/json`. Responses with shape
`{"type": "error", "data": { "kind": …, "message": … }}` carry the
appropriate HTTP status:

| HTTP status | `kind`            | Meaning                                              |
| ----------- | ----------------- | ---------------------------------------------------- |
| 400         | `bad_request`     | malformed payload / unknown key name                 |
| 401         | `unauthorized`    | missing or wrong `Authorization: Bearer …`           |
| 409         | `conflict`        | valid but rejected by game state (e.g. step while running) |
| 501         | `not_implemented` | feature gated on follow-up work (e.g. screenshot)    |
| 500         | `internal`        | anything else                                        |

### Observe

| Method | Path                                | Description |
| ------ | ----------------------------------- | ----------- |
| `GET`  | `/v1/info`                          | Listener metadata for discovery verification: protocol version, instance ID, PID, game, and base URL. |
| `GET`  | `/v1/state`                         | Full snapshot: scene/block, leader pos, party HP/MP, money, dialog (text + open + avatar + `choices[]`), `inventory[]`, fps, pause flag, `script_running`, `movie_playing`, current script function, `debug_camera` flag, and `camera_eye` / `camera_target` (world-space camera pose). In PAL4, if a saved camera transform has no explicit aim point, `camera_target` is one unit forward on the live view axis. |
| `GET`  | `/v1/log/tail?after_seq=N&n=M`      | Ring-buffered log records since `after_seq`. The `dropped` flag warns when records were evicted before the caller polled. |
| `GET`  | `/v1/screenshot`                    | **Binary `image/png`** of the most recently presented swapchain frame (includes UI). Response carries `X-Screenshot-Width` / `X-Screenshot-Height` headers. Returns **501** when no frame has been presented yet, when the swapchain format is unsupported, or in headless builds without a presentable surface. |
| `GET`  | `/v1/ui/inspect`                    | **PAL4**: latest rendered field HUD, menu, Trade, or standalone save snapshot. |
| `POST` | `/v1/ui/highlight`                  | **PAL4**: set or clear a visual outline by inspector layer and node ID. |
| `GET`  | `/v1/scene/triggers`                | EVF event records for the currently loaded block: `{name, function, center, half_size, shape}`. `shape` is `"box"` (8 vertices), `"plane"` (4 vertices), or `"other"`; this describes the vertex list, not whether the engine registers the record's collision mesh. |
| `GET`  | `/v1/scene/objects`                 | GOB objects + NPCs for the current block. Each object carries `{name, kind, position, visible, active, research_function}`; each NPC carries `{name, position, visible}`. `position` reflects live world-space (post script teleports), not load-time values. `active` is native activation (what `giGetVisibleObject` reads), independent of rendering visibility; a hidden flag can be active. |
| `GET`  | `/v1/script/globals?start=N&limit=M`| Window over the AngelScript shared-globals array (story-plot flags). Response is `{len, start, globals}`. `len` is the full underlying array size; clients diff `globals[]` between actions to detect plot progression. |
| `GET`  | `/v1/script/trace/drain?after_seq=N&n=M` | Drain buffered VM execution-trace events with `seq > after_seq`. Capped at `n` per call (default 1024). Response is `{next_seq, dropped, capturing, events}`; see the **Trace** section below for the event reference. Streamed via repeated drains using the returned `next_seq` cursor. |

PAL4 also exposes `menu_tab`: `null` when the gameplay menu is closed,
`0` for status, `1` for inventory, `2` for equipment, and `6` for System. Open/close with an
`Escape` key tap, then use `Num1`/`Num2`/`Num3` to select a tab. While open,
movement and world-trigger dispatch are blocked; close the menu before
interacting with scene objects. `script_running` can remain false while a
player-opened menu is active.

The native System toolbar entry opens save/load, music/sound settings, and
return-to-title/quit controls. Save/load browsers have 100 slots on ten pages;
the title load screen uses the same slot range. Each page has four visible native
rows with arrows/wheel scrolling. Populated rows show saved location, leader
level, elapsed time, chapter/story text and an optional 98x75 gameplay thumbnail.
Click a different row to select it; activate the selected row to save/load.
Missing or damaged previews do not invalidate otherwise readable progress.
Overwrite, load, title, and
quit confirmations require an explicit mouse click on the native checkmark;
Space/Enter never accepts a destructive default. Escape dismisses a modal
before closing the menu. Empty/corrupt loads and filesystem/scene-loading
errors produce visible feedback. These UI confirmations do not change the
existing direct automation save/load routes.

### Control

| Method | Path                                | Body                                                  |
| ------ | ----------------------------------- | ----------------------------------------------------- |
| `POST` | `/v1/input/key`                     | `{"key":"F","action":"tap"\|"down"\|"up"}`            |
| `POST` | `/v1/input/axis`                    | `{"axis":"LeftStickX","value":-1.0}`                  |
| `POST` | `/v1/input/mouse`                   | App-local UI mouse: `{"action":"click","x":400,"y":300}`; see below. Shared by PAL3/3A, PAL4, PAL5 and the SWD5-family agent adapters, including title menus. |
| `POST` | `/v1/player/teleport`               | `{"player":0,"pos":[x,y,z]}`                          |
| `POST` | `/v1/dialog/advance`                | _(empty body)_ — synthesises a `Space` tap. In PAL4, an unfinished narration page is revealed first; the next tap advances the page or dismisses the finished line. |
| `POST` | `/v1/dialog/choose`                 | `{"index":N}` — choose a 1-based on-screen item (`1` = first). PAL4 selection dialogs wait for a decision, exposing their items through `/v1/state.dialog.choices`. A choice can also be pre-buffered before firing the trigger. Out-of-range choices do not dismiss the prompt. The input index differs from script results: `giSelectDialogGetLastSelect` is zero-based, while `giCommonDialogGetLastSelect` returns `1` for Yes and `0` otherwise. |
| `POST` | `/v1/world_map/choose`              | `{"scene":"M02","block":"1"}` — buffer a destination for the next `giShowWorldMap` continuation tick. While the world map is open `/v1/state.world_map_open` is `true` and the surrounding script is suspended in a `Yield`. The buffered choice is one-shot and only consumed when the map prompt actually fires, so it's safe to pre-buffer the catalog-predicted destination before posting `/v1/scene/fire_trigger`. |
| `POST` | `/v1/scene/fire_trigger`            | `{"name":"ev01"}` (legacy) **or** `{"name":"ev01", "wait_until_idle":true, "collect_trace":true, "timeout_ms":5000}`. With `wait_until_idle` set the dispatcher defers the response until the VM becomes idle for two consecutive frames (or `timeout_ms` elapses); the reply then carries `{settled, waited_frames, trace_seq_start, trace_seq_end, current_script_fn}` so the caller can drain just this fire's trace events without races. **409** while a script is already running; **400** when the name is unknown or has no bound function. |
| `POST` | `/v1/object/interact`               | `{"name":"npc_lingsha"}` — fires a GOB/NPC callback or starts a supported native metadata pickup/chest/linked switch/standalone camera controller. **409** for hidden, disabled, exhausted, busy or ineligible native objects; **400** when no supported handler exists. Named interaction bypasses distance, but uses the same eligibility and settlement as physical input. |

`action: "tap"` emits one frame of `pressed + released + is_down` and
naturally goes back to `up` next frame. `down` / `up` are sticky.
Another explicit `down` while already held supplies a one-frame repeat
pulse without another legacy `pressed` edge. PAL4 Settings arrows opt
into those pulses; ordinary Save/Load arrow navigation does not.
Holding a synthetic key alone does not run an automatic repeat timer:
send further `down` events to model host repeats, then `up` to release.

PAL4 `script_running` also remains true during a native chest's opening/reward
sequence or a standalone object-camera task, even when `current_script_fn` is
null. Wait for it to become false
before issuing another gameplay interaction. Stored chest progress can be saved
mid-opening and resumes without repeating earlier grants after load.

### PAL4 UI inspection

Start PAL4 with the agent server, then enter the field or a battle, open a
main-menu tab or standalone save browser, or enter a merchant's Trade selector. The API
does not require `YAOBOW_UI_INSPECT=1`; that flag only shows the full local
debug overlay. Use the same bearer and instance headers as for other agent
requests.

With the `agent` build feature, `YAOBOW_UI_INSPECTOR=1 yaobow --pal4` also
shows the retained snapshot locally without starting the HTTP server. The
read-only overlay follows the displayed HUD, menu, Trade, or combat snapshot;
it shows details for hovered widgets and does not capture input. Help and
other active menu dialogs block inspection of inventory widgets beneath them.

1. `GET /v1/ui/inspect` returns `{"type":"ui_inspection","data":{…}}`.
   The snapshot contains node names, IDs, layers, logical UI bounds
   `[x, y, width, height]`, binding keys, row indices, visibility, enabled
   state, hover, capture, focus, selection, and paint order within each tree.
   `custom_paint` identifies retained nodes whose content is supplied by a
   paint callback rather than an authored visual alone.
   The field HUD uses `tab: -1` and reports `hud_portrait`, `hud_minimap`,
   and, while painted, `hud_minimap_hint` and `hud_leap` layers. `hud_leap`
   reports the projected jump hint and the charge bar's visible pieces.
   `hud.portrait` gives the
   leader, gauge steps, locomotion mode, and displayed timer. `hud.minimap`
   gives the surface gate, drawn texture bounds, scene caption, and marker
   counts. `projection_bounds` is `null` whenever no map texture was painted,
   even if the projection region itself is visible. Hiding the projection
   leaves the compass and caption independently inspectable. `hud.hint` is
   the painted label or `null`. Use `tab >= 0` when waiting for a menu tab.
   The battle director uses `tab: -2`. Combat `nodes` are grouped in layer
   submission order, with `paint_order` local to each layer. The wire
   `tree_index` and `paint_order` are compatibility fields; the retained
   snapshot identifies trees by logical owner and keeps tree-local paint
   order. The endpoint reports retained
   layers from the frame actually submitted, including outgoing selectors and
   overlays, not a reconstruction from the current battle state. `active_modal`
   identifies the top painted modal when present. The separate scripted entry
   prompt and 3D world rendering are not part of this snapshot.
   `selector_list` rows report their index in the filtered list before
   scrolling, a binding key scoped to the acting combatant, and the painted
   selection. A disabled row can still be the selector's hover cursor and
   provide its description, but cannot activate. Native scroll arrows report
   capture from the controls that paint them. On an arrow press, the thumb
   moves on the outgoing frame; new rows appear on the next frame.
   `selector_tabs` reports enabled, hovered, and selected states on the
   authored category buttons. A category click reports the outgoing tab art.
   `target_labels` and fallback `enemy_strip` cards are bound to their
   combatants. A projected label can describe the selected target without
   being clickable itself.
   Use `binding_key_text` (a decimal string or `null`) to compare bindings
   losslessly. The legacy numeric `binding_key` remains available, but
   JavaScript numbers can round large keys.
   Status reports the party cards and their visual regions in `status`.
   `selected` marks the leader painted in that frame; a successful card
   release appears as a selection change in the next frame. The `toolbar`
   layer includes its retained info, frame, tab, and sidebar label groups.
   The inventory screens also report scroll state and recent events. Magic
   reports its category buttons, role arrows, spell/learn/stunt rows in the
   `magic` layer and the shared toolbar in `toolbar`. `selected` marks both
   the active category and the spell-name or stunt row whose details are
   displayed. Magic row binding keys change with the active role or skill.
   `PanelMagic` and `PanelStunt` contain the row groups; the same traversal
   reports row artwork, captions, and controls. The layer also exposes point
   labels and the `MagicDescription` and `MagicProperties` regions in `MagicDetails`.
   Forging (tab 4) reports mode buttons, recipe and equipment rows,
   scrollbars, and the action button in `forging`. Recipe rows are clipped
   to `ForgingRecipeList` and their bindings change as they scroll.
   `ForgingEquipmentList` contains the equipment rows. `ForgingRecipeTable`
   and `ForgingEquipmentTable` group each table's header, list, and scrollbar.
   The layer also exposes descriptions, properties, and the action caption.
   `ForgingModalShade` is in `forging`; a visible confirmation or feedback
   dialog, including its `DialogMessage` region, appears in `forging_dialog` and blocks
   body input. Selection changes and dialog opening appear on the next
   painted frame; a dialog remains in the snapshot on its dismissal frame.
   Mission (tab 5) reports the Mission/Scenario tabs, scrollbar, and visible
   mission or story rows in `mission`. Row bounds are clipped to the list;
   the selected row and tab describe the details painted in that frame.
   `MissionList` owns the list artwork, clipped `MissionListContent`, and
   scrollbar. `MissionDetails` owns the detail artwork, `MissionPicture`,
   `MissionDescription`, and `MissionStory`. When Help overlays
   the menu, the `help` layer includes its category and tip list regions and
   `HelpDescription`, including on the mouse release that closes Help.
   System (tab 6) reports its controls in `system` and visible confirmation
   or feedback controls in `system_dialog`. `SystemSaveList` contains the
   save row controls, and `SystemModalShade` and `DialogMessage` describe
   the visible modal overlay and text. `system.mode` is `save`, `load`,
   `settings`, or `exit`; `system.operation` is `browsing`, `confirm`,
   `waiting`, or `feedback`. Confirmation and waiting expose `action` and,
   for save/load, `target_slot`. `page` and `first_row` are zero-based;
   `selected_slot` and `target_slot` are one-based absolute slots. Compare
   row bindings for identity within a mode using `binding_key_text`.
   In Settings, `audio` gives the painted gains as `[music, sound]` on a
   0–1 scale without integer-percent rounding. Feedback exposes its text in
   `system.feedback`. These fields describe the painted frame, so a
   confirmation is still present on the frame that submits it.
   `portable_save` identifies a save browser painted over Items;
   `field_save` identifies a standalone save browser without a toolbar.
   Snapshots and highlights do not carry across these modes.
   Inventory uses `rows`, `list`, `controls`,
   `toolbar`, `popup`, `targets`, `confirmation`, and `feedback`.
   The item popup groups its panel and buttons under `ItemActionPopup`, the
   target picker groups portraits, meters, and hit targets under
   `ItemTargetRoleN`, and confirmation/feedback use `MenuDialog`.
   The `list` layer exposes the retained header, scrollbar art, and
   `InventoryListContent` clip. Inventory row parent IDs refer to that
   content region; the row activation bounds can extend below its paint
   clip, as in retail.
   `inventory_category` exposes the retained Inventory category title;
   `details` exposes retained Inventory description and effect text.
   Equipment also reports the role-name artwork or text in `equipment_role`
   and the prepared stat labels in `equipment_stats`. The `preview` layer
   reports the preview bounds and capture state only when a texture was drawn.
   Trade uses `tab: -1` and a `trade` object, independent of the main menu.
   `trade.mode` is `selector`, `buy_equipment`, `sell_equipment`, `buy_property`,
   `sell_property`, `buy_recipe`, or `smith`. `category` is the current authored
   category ID, or `null`. Visible list `rows` report the zero-based list
   `index`, `item` ID, exact decimal-string `equipment_handle` (or `null`),
   painted `selected` state, `bounds` in logical screen coordinates, and
   `quantity` for property rows. Comparison `cards` report the `role`, packed
   `slot`, `eligible` state (`null` without a selection), and signed `deltas`
   for physical attack, defense, speed, luck, and will, in that order.
   Shop Smith reports the Found product ID in `preview_item` when a preview
   is requested. `ShopSmithPreview` describes the painted viewport and its
   drag capture when the model texture is available.
   Layers are `trade_selector`, `trade_list`, `trade_dialog`, `shop_smith`,
   `shop_smith_dialog`, and `shop_smith_toolbar`. Trade confirmation and result
   dialogs describe the frame actually painted, including their dismissal
   frame. Returning from a list or Smith to the selector stays in Trade and
   does not resume the merchant script. Exiting Trade removes its snapshot;
   the routes then return to normal menu inspection behavior.
   Node IDs are scoped to their layers and source `tree_index`; `parent`
   refers to the source tree. `paint_order` follows the visible node traversal
   within a layer (not draw calls), and is null for hidden nodes or input-only
   controls. `menu_shade` and the shade node in `help` use full viewport
   bounds rather than the fitted menu canvas. Disabled but visible nodes
   can still be highlighted.
   Multiply x and width by `framebuffer_scale[0]`, and y and height by
   `framebuffer_scale[1]`, to compare any bounds against `/v1/screenshot`
   or send positions to `/v1/input/mouse`. The bounds already include
   letterboxing. `framebuffer_scale` is `null` if there is no framebuffer
   backing the UI host.
2. `POST /v1/ui/highlight` with `{"action":"set","layer":"controls","tree_index":0,"id":0}`
   selects an outline. Use all three identity fields from the latest snapshot.
   `tree_index` may be omitted only if the layer and ID identify a single
   highlightable node. Wait for another rendered frame before reading
   `GET /v1/screenshot`; the
   acknowledgement means the outline was requested, not yet presented.
3. Use `{"action":"clear"}` on the same endpoint to remove the outline.
   The game clears it when its control disappears, the row is rebound, or
   the inspected screen closes.

Inspection and setting a highlight return **409** before a supported UI
frame is available, and setting an unknown, hidden, or ambiguous node returns **400**.
These routes neither send input nor change focus. Bounds describe the
latest rendered UI, not a guarantee that a control can receive input
through a modal. Category and role changes, spell learning, and equipment
removal show the previous state on release and the new state on the next
frame. `active_modal` describes the topmost blocker presented in the inspected
frame, including on the frame that dismisses it. Covered layers may still
appear in the snapshot; for example, `painted_modal` still names an item popup
visible beneath Help, but only Help receives pointer input.

For native menu acceptance, use the original PAL4 assets:

```sh
PAL4_ASSET_ROOT=/path/to/PAL4 YAOBOW_UI_INSPECT=1 \
  cargo test -p shared --features pal4,agent --lib -- --include-ignored \
  openpal4::game_menu:: openpal4::magic_menu:: openpal4::forging_menu:: \
  openpal4::mission_menu:: openpal4::system_menu:: openpal4::agent_ui_inspection::
```

The suite replays the native menu at 800×600, at a letterboxed 1440×900,
and with a 1280×891 logical viewport whose agent snapshot reports a 2×
framebuffer. It checks gameplay and inspector state separately from recorded
draw calls. For a live presentation check, set a highlight on a visible
node and compare its outline in `/v1/screenshot` to the inspected bounds
multiplied by `framebuffer_scale`.

### UI mouse

`POST /v1/input/mouse` injects app-local UI pointer events through the
shared engine UI, not a PAL3-specific menu shim. It works with the
agent-enabled PAL3/3A, PAL4, PAL5/5Q and SWD5-family adapters, including
their title menus. It does not move the OS cursor, require accessibility
permissions, or drive raw gameplay mouse-look.

| Action | Example body |
| ------ | ------------ |
| Move | `{"action":"move","x":400,"y":300}` |
| Click | `{"action":"click","button":"left","x":400,"y":300}` |
| Start drag | `{"action":"down","x":400,"y":300}` |
| Continue drag | `{"action":"move","x":520,"y":300}` |
| End drag | `{"action":"up","x":520,"y":300}` |
| Scroll | `{"action":"scroll","delta_y":-2,"delta_x":0,"x":400,"y":300}` |
| Release control | `{"action":"reset"}` |

Coordinates are **physical pixels in `/v1/screenshot`**, with the origin
at the top left, including any letterboxing. Use the screenshot dimensions;
do not multiply by desktop DPI or assume the native menu's 800x600 canvas.
`x` and `y` must be supplied together, and are required for `move`; other
actions may omit them to retain the current pointer. `button` defaults
to `left`; `right`, `middle`, `extra1` and `extra2` are also accepted.
Wheel deltas are in detents: positive `delta_y` scrolls up and positive
`delta_x` scrolls right. Invalid payloads return **400**; an unwired UI
controller returns **501**.

**200 means queued, not drawn.** Actions are processed in order, at most
one per rendered UI frame. A click presses and releases on separate
frames; ImGui event processing can add another frame of latency. Wait
for rendered feedback before asserting results. Dragging uses
`down` / `move` / `up`, with the button held between commands. Synthetic
pointer/button state remains active until `reset`, which discards
unprocessed actions, releases synthetic buttons and hands control back
to physical input. Avoid simultaneous physical and synthetic mouse use.
Paused gameplay may need stepping or resuming for its UI to update.

### Camera

Generic camera / debug-inspection control. Currently dispatched by
**PAL5 only** (other games return **501** `not_implemented`).

| Method | Path                                | Body                                                  |
| ------ | ----------------------------------- | ----------------------------------------------------- |
| `POST` | `/v1/camera/debug`                  | `{"enabled":true}` — enable/disable the free-fly debug camera. While enabled the plot is **frozen** (the script VM and scripted camera stop advancing) so the scene can be inspected and the camera posed without the story overwriting it. Equivalent to the in-game `` ` ``/tilde toggle. |
| `POST` | `/v1/camera/pose`                   | `{"eye":[x,y,z],"target":[x,y,z]}` — place the camera at an absolute world-space eye position looking at an absolute target point. **Stable only while `/v1/camera/debug` is enabled** (plot frozen); otherwise the next scripted camera command overwrites it on the following frame. Returns **400** when no scene/camera exists yet. |

The resulting pose is reflected in `/v1/state.camera_eye` /
`camera_target`, and `/v1/screenshot` captures the new viewpoint.

### Time

| Method | Path                                | Body                                                  |
| ------ | ----------------------------------- | ----------------------------------------------------- |
| `POST` | `/v1/time/pause`                    | _(empty body)_ — freeze the simulation                |
| `POST` | `/v1/time/resume`                   | _(empty body)_ — drop pending step budget, resume     |
| `POST` | `/v1/time/step`                     | `{"frames":60,"dt":0.0167}` (`dt` optional)           |
| `POST` | `/v1/time/fast_forward`             | `{"on":true}` — skips scripted `giWait`, narration/message waits, and movie playback. PAL4 choices still require an explicit decision; fast-forward never silently selects a plot branch. While enabled, scripted movement/rotation tweens are also accelerated so wait-for-motion continuations (`player_end_move`, `npc_end_move`, `player_set_dir { sync = 1 }`, `giGOBMovment(..., wait = true)`, …) complete quickly. |

`step` is only honoured when the simulation is paused. The director
runs one fixed-step frame per real frame of pending budget; long-
running scripted waits (`giWait`) still consume their own simulated
time, so issue `fast_forward` if you want a hard skip.

For PAL5 and PAL5Q, pause also holds scene/entity updates and the
Vulkan scene clock. Entering a new pause interval starts the capture
shader clock at zero; each queued step advances it by `dt`. Resume
restores ordinary frame timing. With the debug camera enabled, camera
input still works and steps advance scene effects and animation, but
the story remains frozen. `step` queues work rather than waiting for a
presented frame: poll `/v1/state` until `paused` is true and
`pending_steps` is zero before requesting a screenshot. The `frame`
counter can advance while paused, and the drained queue is not a
guarantee that the renderer presented a new image.

After `/v1/load` in PAL5 or PAL5Q, `script_running` includes queued
map initialization, not just a script already executing. To let it
finish under pause, turn off debug camera and advance fixed steps
before placing the comparison camera.

`GET /v1/capture/actor_poses` (PAL5/PAL5Q) reads the current published
actor transforms on the game thread. It requires a paused, initialized
scene with no queued steps, running scripts, or fast-forward. Players
are keyed by role ID and NPCs by script handle; bones are listed in
armature order with mounted descendants nested under their parent.
Compare the scene and actor data across runs, not the process-local
`frame` value. This inventory does not include all scene effects,
render options, or draw submissions.

When available, an actor also includes `skin_clumps` (one entry per
loaded source-clump instance). A draw node's `skin_source.clump_instance`
indexes that array, and `atomic_index` indexes its serialized `atomics`
array. Material splits share the same source indices. The clump records
include separate `authored_flags` and `authored_secondary_flags`,
geometry-skin presence, and material zero's
authored MatFX type when present; they do not expose
retail's live flags, packet placement, or replay membership.

Each clump may also include `placement_inputs`: the model container's
current local matrix and, if there is exactly one streamed root, its
frame index, authored local matrix, and current local matrix. These
are Yaobow inputs for placement comparisons, not retail packet
matrices. Expired transform sources are reported as `null`.
`container_is_actor` distinguishes the captured actor's own transform
from a different model container even when both matrices match.

For static meshes with a finite authored model sphere, a node also
reports `rigid_sort_sphere.local_center` and `.world_center`. The world
center uses the node's published transform and PAL5 rigid-sort arithmetic,
independently of the last draw buckets. A sphere identifies a possible
sort input, not a native producer, its arrival order, or replay admission.
Set `YAOBOW_PAL5_RIGID_SOURCE_CAPTURE=1` before loading a scene to also
record `rigid_sort_sphere.source` for non-billboard rigid DFF frames
with one serialized source atomic. It reports the file's clump, atomic,
frame, and geometry indices and both authored flag words
(`authored_flags` and `authored_secondary_flags`), not the live flags
assigned by the native effect manager. An omitted secondary word in an
older capture is unknown, not zero. Separate instances can share these
file indices.

On original PAL5 `sn_shushan`, the same flag can also add
`shushan_recovery_replay` to a paused snapshot. It lists the seven
attributed live mounted-effect arrivals, their reconstructed replay
order, and its projection onto the last main transparent bucket.
Both order lists index `arrivals`. An unrecognized or inactive block
is omitted. This is diagnostic only and does not change rendering.

The same flag adds `shushan_map_rigids` for the seven authored roots
attributed to the leading Shushan rigid lane. Roots are listed in
serialized map order, not queue arrival order. A root that could not
be loaded remains in the list with `loaded: false`. Loaded roots report
static meshes, their current frame origins, available sort spheres and
candidate distances, and matching last main transparent bucket draws.
The list includes meshes that are not native replay producers; missing
metadata or an empty bucket list does not establish native admission.

For the same fixture, `shushan_skin_packets` reports candidate keys
for NPC handle 201 and player role 2 in native arrival order. It uses
their live container transforms and checks for the two known actor
clumps and identity modelling roots; it does not use posed bounds.
The immediate and replay lists are reference callback candidates for
the qualified ordinary stock-clone layout, not actual Vulkan draws.
The field is omitted if either source or placement is unsupported.

With `YAOBOW_PAL5_SHUSHAN_RECOVERY_PARTICLE_PROBE=1`, the paused snapshot
also includes `shushan_recovery_particles` while that probe has active or
draining groups. Each emitter reports its world origin, visibility, live
particle count, and whether it is still emitting. `main_draws` lists its
entries in the last paused Vulkan main buckets, including the selected
material's blend, depth and cull modes and the active index count. On
Vulkan the mounted probe draws six indices per live particle. An empty
list on an active, visible emitter means no main-bucket admission at
that camera; it does not mean the emitter has stopped. When supported,
`cull_sample` reports the backend object's transformed vertex AABB and
whether it intersects the current main frustum. The bound can include
unused vertex slots; it is not an authored emitter envelope or a
retail particle bound. This is
main-bucket evidence, not proof of device execution, pixel parity or
retail replay membership.

With `YAOBOW_PAL5_SHUSHAN_MAP_SPRITE_CAPTURE=1`, original PAL5
`sn_shushan` also reports `shushan_map_sprites` in authored record
and attachment order, before Vulkan frustum filtering. `appends`
reports the authored queue selector (`null` if unrecognized);
`emitter: null` identifies a source that did not create an emitter.
An instantiated emitter reports its frame origin, live count,
visibility, candidate retail distance for live sorted submissions,
and matching indices in the last Vulkan main transparent bucket.
It also reports `main_draws` and `cull_sample` as for mounted
emitters, including admitted blend, depth, cull and index count.
An empty bucket list alone does not disqualify a replay producer.
The diagnostic does not change rendering or qualify particle timing.
In the same original PAL5 fixture, the separate
`YAOBOW_PAL5_SHUSHAN_SPRITE_TIMING_PROBE=1` opts node 64 / particle 2182
into the retail once-per-update burst schedule so its live sort key can
be audited. It does not enable production sorting.

`YAOBOW_PAL5_SHUSHAN_APPEND_PTANK_PROBE=1` opts the 12 attributed
original-PAL5 Shushan map appends into the same raster control as the
mounted PTanks: six indices per live particle, `LESS_OR_EQUAL` without
depth writes, and the retail-facing triangle winding and back cull.
The source must still be authored as a direct additive append.
This changes probe raster and index count, not timing or queue order;
it has no effect on PAL5Q or when disabled.

The agent returns the captured inputs, not an assembled mixed replay.
The `yaobow` integration test `shushan_replay` reconstructs the scoped
70-entry queue offline from saved original PAL5 Shushan snapshots. Its
expected output includes the arrival order, the projection onto Vulkan
transparent bucket indices, and holes between the first and last
claimed indices. This projection does not qualify those commands for
movement or establish material parity.

On windowed Vulkan, `main_opaque_draws`, `main_cutout_draws`, and
`main_transparent_draws` link an actor node to the corresponding bucket
in the last paused main view. `bucket_index` is the zero-based
position across that entire bucket (including non-actor draws), and
`object_index` is local to the node. This is sorted bucket input,
not final GPU submission order, mirror order, or a presentation fence.
Main rows also expose `world_bounds` (the candidate AABB, when
available) and `camera_distance_sq` (the candidate's view-distance
input). Ordinary non-depth-writing transparency can sort by this
centroid distance after other pass priorities; depth-writing and
explicitly ordered draws can use different rules. Neither value is
the retail packet point.

`mirror_deferred_skin_draws` uses the same index format for the last
paused Vulkan deferred mirror-skin bucket, including mirror-only
members. Rows expose `world_bounds` when available: the candidate AABB
carried from a main bucket or from the separate mirror admission test.
`mirror_only` distinguishes the latter path. Mirror rows omit
`camera_distance_sq`; the bucket does not independently distance-sort.
If a render object has multiple possible owners, its row
is left unattributed and later bucket indices are not renumbered.
This is not a complete reflection draw list.

`planar_mirror_draws` instead attributes indexed commands in the last
submitted paused Vulkan planar reflection pass (not the PAL5Q harbor
pass). `draw_index` is zero-based across the pass, so commands with no
unique captured actor owner leave gaps. One object can appear multiple
times. `list` identifies the compiled bucket, `index_count` is the
recorded command's index count, and `split_tail` identifies its alpha
split tail. The material blend and depth fields describe the material
rather than final Vulkan pipeline state or fragment coverage.

`in_other_mirror_bucket` and `in_shadow_bucket` indicate that a uniquely
attributed render object for this node appears in another mirror bucket
or a shadow cascade bucket in the same paused view. These are bucket
memberships, not proof of device submission or of a pose read. A missing
field is not evidence that the node has no consumers.

`pose_structure` describes the captured actor's root armature: whether it
is frame-driven, which compact paths are currently valid, and how many
detached bones publish to scene-graph mirror frames. The dependent count
includes mirror frames with a rendering component or a direct child
outside the mirror set. It is structural, not a trace of socket or effect
reads, and does not cover nested armatures independently.

Set `RADIANCE_POSE_WORK_CENSUS=1` before launch to include `pose_work`:
cumulative detached bone tick and publication calls and nanoseconds for
the root armature, with a process-local `capture_id`. Publication includes
scene-graph frame mirror updates. Compare counter deltas only for the same
capture ID in one process. The counters time work performed, not pose reads
or time that can safely be skipped.
The `palette_*` counters cover the eager skin-palette refresh loop:
calls, nanoseconds, joint visits (including revision hits), and
matrix rebuilds. They exclude posed bounds and vertex deformation.
`palette_all_hit_*` is the subset for nonempty scans where every joint
revision was already current. This includes shared-palette hits and
unchanged poses, without distinguishing the two.
With perf metrics enabled, the pose census also reports
`mesh.skin_authored_bounds_samples` and `mesh.skin_authored_bounds_escapes`:
exact weighted alpha AABBs compared with the local AABB of the authored
DFF sphere. `mesh.skin_authored_bounds_escape_milli` tracks the largest
face excess in thousandths of a local unit. The diagnostic only samples
already computed exact bounds and does not change culling.
`mesh.skin_coarse_bounds_samples`, `mesh.skin_coarse_bounds_escapes`, and
`mesh.skin_coarse_bounds_invalid` compare those exact bounds against the
live per-joint envelope already computed for coarse admission.
`mesh.skin_coarse_bounds_slack_milli` records the largest outward face
slack per comparison. Containment is not evidence that substituting
the envelope preserves per-pass admission decisions.
`mesh.skin_bound_proof_*` checks newly scanned weighted-alpha objects
against the current main view, the selected mirror when its bounds
test applies, and any shadow cascades still using the color AABB.
`decisive` counts objects for which the enclosing box proves
acceptance or rejection for every such test and agrees with the exact
box. `ambiguous_*` counts boundary cases; `invalid` and
`disagreements` are separate from those. A separate caster bound needs
no color-bound proof. These counters do not bypass the scan,
predict final draw order, or validate other uses of the exact bounds.
`vertices` and `decisive_vertices` weight those samples by the original
weighted vertex count, before optional deduplication. They count
potential work, not vertex visits avoided or elapsed time saved.

`YAOBOW_PAL5_SHENJIANG_REPLAY_PROBE=1` enables the fixed original PAL5
Shenjiang role-2 main-view packet experiment during paused capture.
`vulkan.probe.transparent_packet_candidates` counts matched transparent
draws; `transparent_packet_draws` reports how many were reordered (zero
on fallback). `transparent_packet_distance_mm` is the rounded packet
distance in thousandths of a world unit, not a posed bound or a
replacement for `camera_distance_sq` in the capture.
The probe also disables alpha testing on the first split draw for
the three traced role-2 members whose native heads write depth without
an alpha test. It leaves their split tails and the mirror untouched.

`YAOBOW_PAL5_SHUSHAN_MIXED_PROBE=packet` (or `centroid`) enables a
paused original-PAL5 indoor Shushan control. It replays the nine admitted
role-2 members as a block against authored marker 43. The packet mode
uses the player's placement point; the centroid control uses the
legacy posed key from source atomic 16. The marker's key uses the
authored rigid sphere center transformed by its current world matrix.
The probe preserves admission, material state,
and the relative order of unrelated draws. It is not a full mixed
queue reconstruction. `transparent_packet_distance_mm` reports the
selected key and `transparent_packet_neighbor_distance_mm` reports the
marker key; `transparent_packet_draws` is zero if validation falls back.

`YAOBOW_PAL5_SHENJIANG_MIRROR_PROBE=1` is a separate paused-capture
gate for the same fixture's original-PAL5 planar mirror. It requires the
scoped full reflection and the traced water plane. It stages the identified
packet before main-view rejection and tests the existing posed bounds
against the mirrored frustum and clip plane. `vulkan.probe.mirror_packet_*`
reports candidate count, admitted atomic count, and the distance in
thousandths of a world unit computed from the mirrored eye. The main probe
does not have to be enabled.

`YAOBOW_PAL5_SHENJIANG_IMMEDIATE_PROBE=1` independently stages the
traced role-2 immediate block in the same paused original-PAL5 mirror.
It replaces the packet's legacy mirror cutouts only after validating the
full ten-member set, then uses the existing mirrored bounds tests.
The mirror world cutout slot submits the admitted block in callback order
before deferred replay, using `LESS_EQUAL` depth writes and either no
alpha test or the traced `>=200` test. This does not change the main view
or reconstruct the native mixed replay queue.

`YAOBOW_PAL5_SHENJIANG_MAIN_IMMEDIATE_PROBE=1` stages the role-2 main
immediate block independently at the traced camera and actor position.
It moves only a complete, uniquely ranked set of ten already-admitted
draws into the main cutout slot before transparent replay. Matching
draws retain their posed bounds and per-instance data, but use the
traced order and immediate depth, alpha-test, and blend state. Incomplete
or unsupported sets keep the legacy buckets. The
`vulkan.probe.main_immediate_draws` gauge reports the staged count.

`YAOBOW_PAL5_SHUSHAN_MAIN_IMMEDIATE_PROBE=1` applies the same
complete-block control at the original PAL5 `sn_shushan` role-2
fixture. It is independent of sprite and queue probes and does not
reorder or qualify NPC callbacks.

`YAOBOW_PAL5_SHUSHAN_COMBINED_IMMEDIATE_PROBE=1` selects the larger
fixture instead: two attributed NPC 201 draws followed by the same
ten player draws. It is opt-in and stages nothing unless the entire
block is admitted with the expected source materials.

`projectile_socket_reads` and `light_anchor_reads` count two explicitly
instrumented world-transform reads on registered mirrored frames.
They exclude scene-graph propagation, fallback actor origins, and
other consumers. Light reads can occur during paused rendering.

`POST /v1/capture/producer_index` with `{"enabled":true}` or
`{"enabled":false}` selects the experimental producer tree for a paused
PAL5/PAL5Q scene under the same readiness requirements. It affects
windowed Vulkan only and requires the render roster. Resuming clears
the override. The reply is not a presentation fence: allow the renderer
to present again before reading `/v1/screenshot`. With `RADIANCE_PERF=1`,
the `vulkan.bucket.producer_rejections_last` gauge can confirm that the
comparison view actually rejected producers with the tree enabled.
The `vulkan.capture.main_draws`, `mirror_draws`, `shadow_draws`, and
`instances` gauges provide signatures of the ordered draw buckets
and their preparation inputs. Compare their `last` values within
one paused process only; draw identities are process-local.

For cross-process Vulkan main-view comparisons, launch with
`RADIANCE_MAIN_DRAW_TRACE=120..123` to log prepared views 120 through 122
(zero-based), or `RADIANCE_MAIN_DRAW_TRACE=3` for the first three. Look for
`radiance::main_draw_trace` at info level. Compare the same scene, camera,
extent, and entity traversal: the trace uses scene traversal and subdraw indices,
not native addresses. It records planned main-color draw ranges and material
state, not secondary passes, backend-injected draws, or GPU submissions.
Leave tracing disabled during `RADIANCE_PERF` timing runs. For those runs,
`vulkan.bucket_record.indexed_draws` and `vulkan.bucket_record.pipeline_binds`
count Vulkan bucket commands recorded, including split and follow-up
draws. They do not count commands from separate UI, shadow, or fullscreen
recorders or indicate whether a command buffer was submitted.

### Persistence

| Method | Path                                | Body                          |
| ------ | ----------------------------------- | ----------------------------- |
| `POST` | `/v1/save`                          | `{"slot":1}` — slot file under `<save_dir>/OpenPAL4/Save/<slot>.json` |
| `POST` | `/v1/load`                          | `{"slot":1}` — **single** load endpoint; auto-routes by mode |

`/v1/load` is mode-aware: when a playthrough is active it restores the
slot **in-place**; when issued at the start menu it **boots a fresh
director** from the slot. There is intentionally no separate
`/v1/menu/load` route (see [Changes](#changes)).

### Lifecycle

| Method | Path                                | Body                          |
| ------ | ----------------------------------- | ----------------------------- |
| `POST` | `/v1/menu/new_game`                 | _(empty body)_ — start a fresh playthrough (works at the menu or as a restart from story) |
| `POST` | `/v1/menu/exit`                     | _(empty body)_ — quit the application |

### Trace

| Method | Path                                | Body                                                  |
| ------ | ----------------------------------- | ----------------------------------------------------- |
| `POST` | `/v1/script/trace/start`            | `{}` (use defaults) or `{"reset":true, "capacity":65536}`. Arms the VM-side `TraceSink`; subsequent VM activity is recorded into a bounded ring buffer for [`/v1/script/trace/drain`](#observe) to read. |
| `POST` | `/v1/script/trace/stop`             | _(empty body)_ — stop recording. Buffered events remain drainable until evicted by the next `start { reset }`. |

The drain endpoint returns events in the following shape (one item
per `events[]`):

```jsonc
{ "seq": 123,
  "kind": {
    "type": "branch" | "call_sys" | "global_read" | "global_write"
          | "fn_enter" | "fn_exit" | "suspend",
    // type-specific fields...
  }
}
```

Notable variants for plot-progression analysis:

- `branch` — `{fn_name, pc, branch ("jz" | "jnz" | "js_jgez" | ...), operand, offset, taken}`. The `taken` outcome paired with the predicate that fed it (the preceding `global_read` / `call_sys`) is how the planner identifies "which gate failed" on an unproductive fire.
- `call_sys` — `{fn_name, pc, sysfn_index, sysfn_name, sp_before, sp_after, r1_after}`. `r1_after` carries the legacy `gi*` ABI's return value, so `giHasItem` etc. are observable here.
- `global_read` / `global_write` — `{fn_name, pc, scope ("shared" | "module"), slot, value}`. Shared-globals match the array exposed via `/v1/script/globals`.

### Script eval

| Method | Path                                | Notes                                                 |
| ------ | ----------------------------------- | ----------------------------------------------------- |
| `POST` | `/v1/script/eval`                   | **501 — intentional.** Plot advancement is trigger-driven; see [`docs/pal4_plot_catalog.md`](pal4_plot_catalog.md#plot-advancement-not-set-the-flag). The stub stays for future read-only inspector use cases. |

## Changes

* **`/v1/menu/load` removed (breaking).** Loading is now a single,
  mode-aware `POST /v1/load`: it restores **in-place** when a playthrough
  is active and **boots a fresh director from the slot** at the start
  menu. Callers that previously posted `/v1/menu/load {slot}` should post
  `/v1/load {slot}` instead. `/v1/menu/new_game` and `/v1/menu/exit` are
  unchanged.

## Examples

### `curl`

```bash
$ curl -s http://127.0.0.1:8765/v1/state | jq
{
  "type": "state",
  "data": {
    "frame": 4823,
    "scene": "q01",
    "block": "q01_01",
    "leader": 0,
    "leader_pos": [12.34, 0.0, -45.6],
    "leap_zone_contact": false,
    "party": [
      { "slot": 0, "level": 1, "hp": 0, "max_hp": 0, "mp": 0, "max_mp": 0, "in_team": true },
      …
    ],
    "money": 0,
    "quest_percentage": 0,
    "dialog": { "open": false, "text": "", "avatar": "left", "choices": [] },
    "inventory": [],
    "fast_forward": false,
    "paused": false,
    "current_script_fn": "q01_01_main",
    "script_running": true,
    "movie_playing": false,
    "world_map_open": false,
    "fps": 59.7,
    "dt": 0.01672
  }
}

$ curl -s -X POST http://127.0.0.1:8765/v1/input/key \
       -d '{"key":"F","action":"tap"}'
{"type":"ok"}

$ curl -s -X POST http://127.0.0.1:8765/v1/time/pause -d '{}'
{"type":"ok"}

$ curl -s -X POST http://127.0.0.1:8765/v1/time/step \
       -d '{"frames":30,"dt":0.01667}'
{"type":"ok"}

# Binary screenshot — pipe directly to disk, no JSON decoding needed.
$ curl -s http://127.0.0.1:8765/v1/screenshot -o screen.png \
       -D - | grep -i 'x-screenshot\|content-type'
content-type: image/png
x-screenshot-width: 1920
x-screenshot-height: 1080
$ file screen.png
screen.png: PNG image data, 1920 x 1080, 8-bit/color RGBA, non-interlaced
```

### Python driver

```python
import json
import time
import urllib.request

BASE = "http://127.0.0.1:8765"

def post(path, body=None):
    req = urllib.request.Request(
        f"{BASE}{path}", method="POST",
        data=json.dumps(body or {}).encode(),
        headers={"Content-Type": "application/json"},
    )
    with urllib.request.urlopen(req, timeout=5) as r:
        return json.loads(r.read())

def get(path):
    with urllib.request.urlopen(f"{BASE}{path}", timeout=5) as r:
        return json.loads(r.read())

# Pause, advance 60 fixed-step frames, snapshot.
post("/v1/time/pause")
post("/v1/time/step", {"frames": 60, "dt": 1/60})
print(get("/v1/state"))
post("/v1/time/resume")

# Tail the log since the last cursor we saw.
cursor = 0
while True:
    log = get(f"/v1/log/tail?after_seq={cursor}&n=100")["data"]
    cursor = log["next_seq"]
    for rec in log["records"]:
        print(rec["level"], rec["target"], rec["msg"])
    time.sleep(0.5)
```

### Pushing the plot from a Python driver

The observability + direct-fire endpoints are designed so an automation
driver can advance the game without solving navigation. The recipe is:

1. Read `/v1/state` to learn the current `scene` / `block`.
2. Pair that with the **static plot catalog** (see
   `docs/pal4_plot_catalog.md`) to pick the next trigger to fire.
3. `POST /v1/scene/fire_trigger` (or `/v1/object/interact`) to invoke
   the handler directly — no teleport / pathfinding needed.
4. Diff `/v1/script/globals` before vs after the call. If nothing
   moved, the catalog's `fns[..].reads` for the fired function tells
   you which globals gate it — that's the prerequisite plot flag the
   agent needs to satisfy elsewhere.

```python
def fire_next_trigger():
    state = get("/v1/state")["data"]
    scene, block = state["scene"], state["block"]
    triggers = get("/v1/scene/triggers")["data"]["triggers"]
    if not triggers:
        return False
    pre = get("/v1/script/globals")["data"]["globals"]
    name = triggers[0]["name"]  # in practice: pick from the catalog
    post("/v1/scene/fire_trigger", {"name": name})
    # Let the engine run a few frames so the handler can settle.
    time.sleep(0.5)
    post_globals = get("/v1/script/globals")["data"]["globals"]
    moved = [(i, a, b) for i, (a, b) in enumerate(zip(pre, post_globals)) if a != b]
    print(f"fired {name}; globals changed: {moved}")
    return bool(moved)
```

> **Reachability is *out of scope* for the agent surface.** We assume
> "if the catalog lists a trigger in the current block, the agent may
> fire it directly". Real prerequisites (closed bridges, story flags)
> show up as "fired but no globals moved" — the agent's job is to
> consult the static catalog to discover the gating handler, not to
> solve navigation. A future patch may add path-following on top of
> `/v1/player/teleport` + synthetic input for cases that genuinely
> need it.

## Known limitations / RE signals

OpenPAL3 is an active **reverse-engineering** project. Many file
formats, AngelScript opcodes, and per-game scripted side-effects are
still being mapped out from the original binaries. To keep that
mapping honest, the agent surface treats **process death as a
discovery signal, not a bug to suppress**:

* Script / asset *load* failures (`.csb`, `.gob`, `.npc`, `.dff`, …)
  intentionally panic. Canonical examples:
  `yaobow/shared/src/openpal4/asset_loader.rs::load_script_module`
  (`ScriptModule::read_from_buffer(...).unwrap()`) and
  `yaobow/shared/src/openpal4/app_context.rs::load_scene`
  (`Pal4Scene::load(...).unwrap()`).
* Script *parse* and *VM execute* failures (unknown opcodes,
  unimplemented `gi*` sysfns, stack underflow) likewise panic via
  `unimplemented!()` / `.unwrap()` rather than logging-and-continuing.

When an agent run trips one of these, that's a successful discovery
of unknown content. Do **not** swallow the error behind a logged
`anyhow::Result` — file a bug with the panicking input so the format
or sysfn can be added properly. The agent server itself is robust to
the game thread dying (the OS reaps the listener with it); restart
yaobow and resume the run from a save slot.

## Security

* The default bind is `127.0.0.1`; non-loopback binds **require** a
  bearer token (`AgentServerConfig::with_token`).
* No filesystem endpoints, no arbitrary code eval. `/v1/script/eval`
  is intentionally 501 — plot advancement is trigger-driven (see
  [`docs/pal4_plot_catalog.md`](pal4_plot_catalog.md#plot-advancement-not-set-the-flag)),
  and there is no `/v1/script/globals/set` endpoint either.
* The server does not respond to non-`/v1/...` URLs; unknown routes
  return `400 bad_request`.

## Implementation map

```
yaobow/agent_server/          # transport-agnostic crate (no engine deps)
├── src/protocol.rs           # AgentCommand / AgentResponse + JSON layout
├── src/queue.rs              # producer (Sync) + consumer (game-thread)
├── src/log_sink.rs           # bounded ring-buffer log::Log adapter
├── src/transport.rs          # tiny_http listener + routing
├── src/session.rs            # AgentSession trait + NullAgentSession stub
└── tests/                    # round-trip + e2e tests

radiance/radiance/src/input/synthetic.rs
                              # SyntheticInputBridge: OR-merge synthetic
                              # key / axis state with the real engine

yaobow/shared/src/openpal4/
├── agent.rs                  # Pal4AgentBridge (queue + bridge + cells)
└── director.rs               # drain loop + pause/step + dispatcher

yaobow/yaobow/src/openpal4/application.rs
                              # boot wiring (--agent-port → AgentServer::start)

yaobow/yaobow/src/main.rs     # CLI parsing of --agent-port / --bind / --token
```

The `agent_server` crate has no dependency on radiance or the game
crates — it's reusable across games. PAL3, PAL4, PAL5 and SWD5 each
provide a small per-game adapter that drains the same queue; the
game-agnostic bridge, boot helpers and generic command handlers live in
`shared::agent_common` (`bridge.rs`, `launch.rs`, `handlers.rs`).

## Roadmap

* `headless-toggle`: still gated behind a Vulkan init refactor. Plain
  windowed mode covers every other endpoint today, **including
  `/v1/screenshot`** which transparently returns 501 in headless
  builds (no presentable surface to capture).
* MCP wrapper: trivial follow-up — it's just a client of these HTTP
  endpoints.

## PAL3 support

The PAL3 binary (`yaobow --pal3 --agent-port N`) speaks the same wire
protocol, but PAL3 has a smaller modeled gameplay surface than PAL4
(no combat-command endpoints, no GOB
`Examine` callback, and SCE bytecode instead of AngelScript). The
unsupported endpoints return `{"type":"error","data":{"kind":
"not_implemented","message":…}}` so external drivers can probe and
fall back gracefully.

### PAL3 / PAL3A shared runtime

PAL3A uses PAL3's shared runtime behavior by default. This includes native
mechanisms and platform carrying, switch playback, authored role presence,
actor-owned actions/back-steps, source-ordinal encounter ownership, navigation
adapters, scalar locals/comparisons/FOP/run mode, waits, shared fades and sound
ownership, staged loading, nested input, and controlled-role/navigation/play-time
persistence. Money, party, favor, skills and inventory script commands use real
state instead of PAL3A placeholders. Original PAL3A asset checks cover its own
501-item/159-spell catalog and synchronous/deferred m12/1 and m12/2 loading.

This is an explicit shared-logic assumption, not independent PAL3A binary proof:
native addresses and oracle results below refer to PAL3 unless stated otherwise.
Title-specific SCN layouts/archive paths, UI assets, movies, and ghost/mouse story
helpers are not ported automatically. PAL3A character initialization/growth and
inventory/equipment menu actions are implemented separately. PAL3A inventory
uses `PAL3A_Softstar.gdb`, not the PAL3 database also present in its archive;
PAL3's special sword grants do not apply; PAL3A has its own linked story items
(`6119..=6124` → `8152..=8157`, `6123` also grants `6427`, `6646` → `8158`).
PAL3A enables Status, Inventory, Equipment, Magic, Formation, RWTS and System.

On PAL3/PAL3A field scene replacement, held movement keys and D-pad directions
must be released individually before they can move the party again. A held left
stick re-arms when both axes return to the existing movement dead zone. Releases
and neutral stick samples during staged loading count. This does not gate the
camera, menus, or script-driven movement.

PAL3 and PAL3A field monsters with a nonzero authored free-range class start
roaming before they acquire the player. Both shipped `scene.txt` tables use
`FreeRangeS/M/L` (40/60/100) and `FreeSpeedS/M/L` (30/50/100). Free roam uses
half the selected speed and steers toward home when the projected position
exceeds the free radius, separately from the chase leash. A class-zero monster
does not roam but still uses `FreeRangeS * AttackRange` as its chase leash,
just like class one (PAL3 `0x417368`–`0x4173d1`, PAL3A `0x414c04`–`0x414cc3`).
The spawn and boundary paths are PAL3 `0x417334` / `0x41ad40` and PAL3A `0x414bd7` /
`0x418464`. Yaobow uses its existing walkable navigation grid and per-role
random stream; exact retail obstacle avoidance and random sequences are not
reproduced. The NPC patrol change in `f217e8df` stopped initializing fallback
waypoint patrols for standing-mode monsters (`dw58 == 0`) with waypoints, such
as PAL3 `M15/2` and PAL3A `m11/4`. Free roam restores their movement without
reintroducing the waypoint fallback, and also covers monsters that lack NPC
waypoints.

Retail position installation checks the destination's live navigation cell
(PAL3 `0x414350` / PAL3A `0x412150`). Yaobow applies the same destination check
to direct monster chase, repel, and return movement when a verified live grid
is available. During patrol, a rejected destination clears movement work
and stops the monster (PAL3 `0x4148aa`,
PAL3A `0x412614`). It does not bounce off the cell or retry patrol every frame.
It can still acquire the player, and completing a return home reinitializes
patrol work.

A checkpoint from an older build can still contain a roaming
monster on a blocked cell, as in PAL3 `M01/1`. On load, Yaobow uses the authored
spawn position and layer only if that spawn is walkable, retaining the saved
presence, facing, and procedure. This is Yaobow save recovery, not a retail
checkpoint rule.

The in-game PAL3/PAL3A debug window (tilde) has two session-only toggles, both
off by default. **Skip Combat** suppresses field encounters; scripted battles
resolve immediately with normal victory rewards, or as defeats if marked
must-fail. **Fast Forward** applies the existing SCE fast-forward behavior
to dialogue, movies, waits, and supported cutscene transitions.

Both retail games use `Prop/List_Grid.tga` for inventory rows (PAL3 `0x49f1ef`,
PAL3A `0x498e9b`) and `Equip/List_Grid.tga` for equipment rows (PAL3
`0x4960a2`, PAL3A `0x4909a3`). Both textures are present in each title's atlas.
The grids are independent of selection. Both panels use
`UI/Assistant/Communal/ListBoxSelPic.tga` for a single retained selection, not
for an additional hover row (PAL3 setup `0x49ec22`/`0x495f5d` and list draw
`0x43ea74`; PAL3A setup `0x498996`/`0x49085a` and list draw `0x44682b`).
The selected row draws with `gfxscript/ui_par_tex_color.gbf`
(`SRCALPHA`/`ONE` in both titles), so black texels leave the grid and text
underneath unchanged rather than painting an opaque rectangle.
In both retail equipment lists, the first click selects the bag row and the
second press runs the selected character's equipment swap. PAL3's `0x3f0`
event reaches `0x498614` and calls the eligibility check and swap at
`0x4947e0`/`0x494880`; PAL3A's `0x3f1` event reaches `0x493386` and calls
`0x48f336`/`0x48f3cf`. Left-clicking a worn slot previews it in both retail
games. Yaobow provides a right-click shortcut on occupied worn slots; it is not
a verified retail control. The original executables and language tables do not
contain Yaobow's former equipment-success message or click-to-unequip hint.
Inventory category and sort buttons and equipment category, worn-slot, and
sort buttons request `wa001` once on a completed click, not on hover or
canceled release (PAL3 inventory `0x4a0669`/`0x4a088c`, equipment
`0x497686`–`0x497969`; PAL3A inventory `0x49ae96`/`0x49afbc`, equipment
`0x4929ad`/`0x492c14`). Sorting while an inventory item is armed for a target
leaves the list unchanged and requests `wa004` (PAL3 `0x4a0821`, PAL3A
`0x49afec`). A successful equipment change requests `wa002` on
activation. A rejected bag item requests `wa004` in PAL3 (`0x498653`) or
`wa003` in PAL3A (`0x48f3b5`); merely selecting a row does not play either.
Neither title draws a category count or an empty-category message in the
inventory or equipment list. The native refresh clears the item rows and
skips row creation at zero entries, leaving the grid unselected (PAL3
`0x49b3e5` / `0x49590d`, PAL3A `0x495bd7` / `0x4900d0`).
PAL3-only map exceptions (M09 group2 and M22/3 footprints) remain
title-specific; M15/2 gate footprints are shared, and PAL3A M09/2 platforms
have their own sizing.
PAL3A stat formulas, `AverageLv`, `FullRoleAtt`, `FullTeamAtt` and new-game
resource filling now use its native role model. Hazard damage uses the shared
path (the shipped PAL3A SCN archive contains no kind-28 hazards). PAL3A chests
use native role/color outcomes and percentage EXP rewards. PAL3A loot IDs
are stored as floats in SCN records, and ground pickups and small chests use
the low byte of their packed NAV layer. Older saves with packed loot layers
are normalized when the scene is restored. Colored chests use the shipped
role-specific opening, failure, destruction, and EXP-follow-up speech
(`*_TBOX*` and `*_OPEN_OBJ*`) in a bubble above the controlled character.
These are separate from framed failure notices and the plain reward toasts.
Its in-game tabs
are Status, Inventory, Equipment, Magic (read-only), Formation, RWTS
(read-only), and System; PAL3's Sword/Handbook toolbar entries are not
PAL3A tabs. Inventory and System paint through retained layers, including
the screen backdrop, toolbar, and Inventory's additive selection highlight.
The retained UI inspector can inspect those layers; System dialogs block
picking the toolbar behind them. Toolbar navigation and Escape dismissal
present the outgoing Inventory or System screen before leaving it.
Formation now lets both titles select a leader and assign
adventure formation slots 1–6, swapping occupied slots with another present
member. The live adventure control follows the selected leader. Experimental battle
presentation includes ordinary world encounters in both titles and title-specific
PAL3A combat artwork. Shipped CPU round trips verify encounter polling, battle
completion and adventure scene/BGM restoration; full role pose and playback
are preserved across those round trips. Unsupported effects still stop or skip
explicitly according to their existing contracts, rather than being fabricated;
unknown kinds now log the effect ID. All authored PAL3/PAL3A effect kinds
prepare successfully, including particles and models. The native combat frame
still disables fog; explicit inherited fog now uses the scene's linear color
and range for quads, particles and SParticle.

Both titles now use the registered SCE scheduler; the legacy procedure-stack
path has been removed. Native opcode decoding, local defaults, condition state,
and role-input counting are the default for both titles; there is no opt-in
flag or legacy decoder fallback. PAL3A's separate title flag still selects its
additional operand and camera behavior. PAL3A's original Call16 (`0x43f186`)
creates a child
through `0x43addc`, and its outer scheduler (`0x43b0cb`) snapshots the registry
count before visiting instances in order; the per-instance tick is `0x43af1b`.
PAL3's corresponding scheduler/tick are `0x4323c0`/`0x4322c0`. Children first
tick next frame, and each instance owns its tasks, locals, condition state and
run mode. PAL3A camera waits remain instance-owned: blocking tweens tick from
the next frame; detached tweens can tick on their issue frame only if their
issuing instance survives that frame. The registered decoder uses PAL3A's
extra camera operand and its one-operand `AverageLv` (`145`, `0x440c3a`);
PAL3 keeps the two-operand form. Historical milestone notes below that say the
stack had not yet been replaced describe earlier implementation states.
`TeamOpen` / `TeamClose` (SCE 25/26) now use shared party movement in both
titles: open activates party members and moves them from behind the leader
into the native title-specific formation offsets; close moves active members
back to the leader and clears their field presence on arrival without changing
party membership. `TeamOpenA` / `TeamCloseA` (211/212) use the same native
offsets at `-3×` and `2×`: open starts behind the leader and moves to the
spread positions; close starts at the spread positions and moves back to the
leader and then hides them. The A variants set camera distance to 600 until
movement completes.
All four wait for the issued role movements.
`RoleScale` (206) now eases a role's uniform model scale over two seconds in
both titles. `RoleOverlap` (205) stores the native collision flag; an explicit
zero enables separation for that role, while a nonzero value suppresses it.
`RoleCtrl` (204) now stops the incoming role's scripted work and selects native
control mode 2 in both titles. PAL3A's special operand 5 selects role 2.
Controlled field movement uses one continuous footstep loop, not a series
of animation events. PAL3 (`0x41eb50`, `0x41eb80`, `0x41ed00`) walks with
`we021[a-d]` and runs with `we022[a-d]`; NAV terrain bytes 7, 5, and 11
select `b`, `c`, and `d`, and the default is `a`. PAL3A (`0x41c804`,
`0x41c952`) walks with `we007` and runs with `we008`, except controlled role
2 runs with `we045`. The same cue is not restarted each frame; a cue change
replaces the loop, and idle or leaving the active field stops it. PAL3 keeps
sampling the controlled role's gait during scripted field movement, even
after `RoleInput 0`. In PAL3A, `RoleInput 0` stops the loop and disables
automatic footsteps; `RoleInput 1` enables them again.
`RoleActAutoStand` (207) treats any nonzero operand as enabled in both titles,
not just 1 (native PAL3 `0x4350f0` / PAL3A `0x43dd34`).
`GiveCloth` (149) checks items 6308/6309/6310 in that order, removes the
entire first matching stack, and writes its zero-based index to a variable
operand. Both titles use the native `loseitem` notice and `wa007` sound.
`GetFavor` (50) and `GetFavorite` (52) now read the native favor slots.
Favorite selection skips role 4 in PAL3 and role 2 in PAL3A, preserves the
first tied candidate, and includes the extra index 5.
`CameraYaw` (155) now sets the adventure camera yaw directly in radians in
both titles, preserving its target, pitch and distance.
`CEft_Pos` (142), `CEft_Role` (144), `CEft` (143) and `CEft_Load` (148)
now share the native effect position and preload/spawn through the scene
effect runtime in both titles. Role anchors add the native two-unit height
offset; loading does not spawn a group.

The animated `EffectScn` field flame quads put V=0 at the lower edge in both
retail titles (PAL3 `0x4b776c`–`0x4b7839`, PAL3A `0x4a9509`–`0x4a95b6`).
PAL3's shipped DDS flame frames store the base first, so Yaobow flips each
frame before packing its top-down atlas. The decoded PAL3A TGA frames already
put the tip first and need no flip. Holders, anchors, and the separate glow
texture are unchanged.

`SetRoleTexture` (116) now resolves `role/<model>/<name>.tga` and applies the
texture to cached and subsequently played role animations in both titles.
`Rotate` (117) and `RotateInv` (128) now rotate the adventure scene-graph
view about the world origin in degrees. PAL3 `Rotate` decays the supplied
vector to zero over five seconds; PAL3A additionally reads duration and easing
operands (0 decays, 1 grows, other values retain the vector). Both titles'
`RotateInv` grow from zero to the supplied vector over five seconds and retain
the endpoint. The forward task clears its vector when retired; the inverse
task does not. The native PAL3/PAL3A render stack applies X, Y and Z in that
order; the camera's inverse transform preserves the authored gameplay pose.
GBENGINE's `gbMatrixStack::Rotate` converts degrees to radians internally
and left-multiplies each axis, so the inverse camera applies Z, Y and X.
`Dist` (130) now writes the absolute 32-bit signed difference of two
scalar operands to the destination variable in both titles. Operand flags
select variables or 32-bit literals independently; a literal destination
does not write state. Subtraction and negation wrap like the native x86
instructions (including `i32::MIN` remaining negative).
`Switch2Menu` (147) now opens the in-game status menu in both titles without
waiting or resetting an already-open menu. Native PAL3 selects UI mode 4
(`0x438a20`); PAL3A selects mode 3 with argument `-1` (`0x440dd6`).
`OpenDoor` (87) now restarts CVD scene-object playback once at 2× speed,
waits for all animated parts to finish, and plays the native authored or
node-type sound. PAL3 and PAL3A share the door lifecycle; PAL3A's node-12
sound variants and node-22 sound retain their native title-specific mapping.
`Note` (68) now displays scripted text through the same native notice UI used
by mechanisms. It replaces the current notice, restarts its four-second timer,
and remains visible while an SCE procedure is running in both titles.
`ObjNotLoad` (158) now records scene-object IDs to exclude from the next
scripted scene restore in both titles. The exclusion applies to saved
mechanism state, visibility, position and carry-platform layer; it is cleared
after that restore, including when no saved scene exists. IDs can be literals
or SCE variables.
`InitFlower` (159) now toggles M16/4 object 22 once when the shared flower
switch is disabled. PAL3 marks it done even when the saved object is absent;
PAL3A leaves it retryable. The shipped PAL3A M16/4 has no object 22.
`LoadAct` (150) now prepares a role action without switching playback in both
titles. It uses the native word-sized role ID (`0xffff` resolves the controlled
role) and the existing model-scoped animation cache.
`Caption` (86) now consumes PAL3A's extra wait operand and renders the native
caption texture as 42-pixel columns: two seconds per column, five seconds held,
then a three-second fade. PAL3 waits for completion; PAL3A waits only when its
extra operand is nonpositive.
`XJ_Pic` (156) now runs the native four-second 256×256 overlay in both titles,
with sine alpha peaking at 160/255. Both executables request `EffectScn/104s.tga`;
the engine tries the same stem as DDS first. PAL3 ships `EffectScn/104s.dds`.
The audited PAL3A installation has neither file, so OpenPAL3 completes the
wait there without drawing a sprite.
`Snow` (140) and `Rain` (151) now decode literals and SCE variables in both
titles; a nonzero operand enables only that weather flag, and the two flags
can coexist. They persist across scene transitions and save/load. Both native
titles keep independent 500-slot pools. They spawn 200 snowflakes or 500
raindrops per second at camera-space Z −100 to −50, with a 0.2-second maximum
step; disabling an effect preserves its pool until it resumes. Vulkan applies
the scene projection once and submits depth-tested, non-depth-writing
`p_add` quads (ONE/ONE). Rain streaks connect the previous and current positions
and use the white texture; snow uses PAL3's shipped `effect\snow.tga` or a white
quad fallback when missing, as in the surveyed PAL3A assets. The screen-space
approximation remains for backends without scene-camera quad submission.
An empty native-style frame is not replaced with screen-space drops.
`WaterMagic` (152) now enables or disables the shared `slht.par` particle
effect in both titles. It persists across save/load, follows the controlled
role 40 units above its position, and removes the effect when disabled. Native
PAL3 and PAL3A request `effect/gbParticle/slht.par` and use the same height
offset. PAL3 ships the particle definition; the audited PAL3A installation does
not, so its flag still persists and clears without drawing.
Both titles draw a field minimap in the bottom-left HUD using their shipped map
shutter, compass and player arrow. Click the compass to expand the nine-piece
map frame from its bottom corner or hide it immediately. The map is drawn from
scene NAV layers and pans around the controlled role. Outdoor town blocks
start fully revealed. On each scene entry, retail hides the entire field
minimap, including the compass, for SCN category 1 (indoors), and shows it
again in other categories without resetting the shutter (PAL3
`0x422cb7`–`0x422cd3`, PAL3A `0x4228a0`–`0x4228b9`). In exploration maps,
cells continue revealing with the shutter closed and progress persists per scene and block across visits
and save/load. Older saves start without any
recorded exploration. **M** also toggles the shutter in both titles: native to
PAL3A and added to PAL3 as a control modernization. The PAL3A Ghost
Hunt arena (`Y01/1`) starts fully revealed, uses its own shutter artwork, centers
on the setup camera when placing traps, and shows the ghost boss when its
marker fits inside the map.

PAL3 and PAL3A use the shipped 16-pixel bitmap font for save-list rows and
play the original selection, scrolling, and dialog cues. On confirmed
System-menu saves, PAL3 (`0x4b3217`–`0x4b322c`) and PAL3A
(`0x4a3005`–`0x4a3019`) play `wa029` once after the write attempt, whether
or not it succeeded. Quick saves and agent saves do not use this cue.
PAL3 keeps its in-game Save/Load modes; PAL3A has separate Save, Load, and
Delete buttons in System and only Load and Delete at the title screen.
PAL3A's last slot (99) is reserved and cannot be changed through the browser.

For local PAL3 or PAL3A UI debugging, launch with `YAOBOW_UI_INSPECTOR=1` and open
title-screen **Load** or in-game **System → Save/Load**. The inspector shows
the browser artwork, visible slots, and active confirmation or notice. In
System it also shows the volume controls and Return to Title button and
confirmation. **Pick widget** consumes the left-button gesture through
release. A prompt blocks picks on the controls behind it, including the
shared adventure toolbar. This does not require the agent server.
The in-game **Inventory** tab also exposes its categories, scrollbar,
sort controls, visible item rows, item action, and party controls in the
inspector. Rows and portraits are bound to their current item or member.
If the binding changes while a press is held, release does not act on
the replacement.

`HY_Mode` (88) now retains the raw mode across save/load and applies native
role-5 side effects in both titles: mode 0 clears presence and movement, mode 1
sets presence 1 and movement 10 with texture `109` (PAL3) or `106` (PAL3A),
and mode 2 sets presence 1, movement 0 and the work flag. Modes outside 0–2
change only the raw value. `HY_FLY` (89) now starts role-5 movement mode 11
and waits for the native 144-unit/second cosine-eased flight to its target in
both titles (native PAL3 `0x419790` / PAL3A `0x41763e`). Mode 10 now follows
role 1 in PAL3 and role 3 in PAL3A only while that role is present, with the
same native right/forward offsets 20/−10 and 60-unit height; speed is capped
at 300 and acceleration at 470. Hiding an unattended follower does not
clear her saved mode or presence. PAL3 excludes Hua Ying from field shadows.

PAL3's field shadow pass (`0x41828c`) also skips scene roles with authored
work mode `3` (SCN role offset `0x58`). In `Q01/xa`, the separately activated
Magic Sword (role 14) has no shadow; role 13 uses the same model `110` but
work mode `0`, so it retains its ground blob when active. The equipped
Magic Sword adds no shadow to Jing Tian's ground blob.

In PAL3, `Trigger` starts paused type-17 CVD props at twice their authored
animation rate, including the wall painting in Q05/n02.
`ScrEft` (141) now clears both native screen-effect flags, then selects effect
0 or frame 1; other values leave both off. The flags persist independently
across save/load. The frame uses the native fullscreen `EffectScn/Frame.Tga`
resource (shipped as `frame.dds` in PAL3); the audited PAL3A installation lacks it, so its
flag persists without drawing. Both originals capture the scene into a D3D9
offscreen target and composite it back at display size later in the same frame.
Their normal path samples a display-sized source; the legacy capture fallback
uses the top 384 rows of a 512×512 surface. Vulkan renders directly into a
sampleable scene image and composites it before ImGui. In Logical mode the
composite also upscales the scene to the swapchain size. VitaGL does not render
this postprocess or emulate the retail non-bump hardware fallback. Both originals
seed the 256×256 signed bump map once at graphics
initialization (`timeGetTime` → `srand`, PAL3 `0x4bf87a`, PAL3A `0x4af6a0`);
each texel consumes two `rand()` calls and stores the truncated average in
the low byte (U) and the truncated difference in the high byte (V).
The Vulkan implementation retains the process seed across effect toggles and
swapchain recreation; its fullscreen shader consumes the native random sequence
and applies `du` to U and `dv` to V with the native `0.01` matrix.
`Enable_Sword` (109) and opcode 110 (Handbook) now decode literals and SCE
variables in both titles. PAL3 starts both menu tabs disabled and persists their
independent flags; nonzero enables a tab and zero disables it. PAL3A retains
its RWTS tab and does not gate it: the corresponding native flags have no save
or menu consumers. PAL3 uses the native `NoSword` / `NoJusticeBook` artwork
for disabled tabs.

PAL3A's RWTS is the **task journal**, separate from the JusticeBook. The
journal loads the retail task titles and descriptions from `datascript/task.txt`.
PAL3A SCE opcodes 169 and 170 append/update and finish tasks respectively.
Only script-revealed groups are shown: the current main task is first and side
tasks appear newest group first. Updating a stage preserves the group's position
and completion state; finishing requires a final-stage definition and an
already revealed group. Save files persist the live entries; old OpenPAL3 saves
start with an empty journal rather than guessing task history.

The read-only menu has nine list rows; select with the pointer or Up/Down.
Scroll the list with the wheel or the arrow buttons, and scroll longer
descriptions with the wheel over the detail pane. The app does not import the
original Windows registry selection, and optional per-stage JPEGs, exact fonts,
sound and transitions are not reproduced here.
`Enable_SwordSkill` (138) decodes literals and variables in both titles.
PAL3 persists the button-enable flag without opening a screen or waiting;
PAL3A consumes the operand but its native helper is a no-op. A successful
PAL3 Sword-menu click plays `wa001` and opens the world map through the same
route as `SwitchRS(13)`. Rejection plays `wa002` and shows `Lang373`
(`迷宫中不可使用`) in scene mode 2 or `Lang108` (`不可使用`) in Q14.
`SetBigMapElement` (125) stores the world-map option; native saves retain
its low byte. PAL3 has 38 element IDs and PAL3A has 16.
`SwitchRS` mode 13 opens a destination list from shipped `ui/bigmap/bigmap.sce`.
Option `1` shows a view-only marker and, if its route is listed, a view-only list entry; only option `2` can dispatch
the element's native `100 + id` procedure. Option `0` hides the marker from
drawing and hit-testing and omits the list entry. Missing or empty routes cannot
dispatch travel, even with option `2`, and are omitted from the list.
In PAL3A, opening the map in Shengzhou (`Q05/Q05`) at `g_story == 60100`
rewrites the saved options. Only routes 102, 104, 105, 107 and 108 allow
travel; clicking the visible Inner Shushan marker shows an unavailable notice.
The list uses native procedure labels and a host UI over the shipped artwork:
PAL3 stitches its 6×4 native 256-pixel tiles and shows the retail 800×600 crop
beside the list. Hover an outer edge of the artwork to scroll; its outer thirds
scroll diagonally when both axes can move. Scrolling pauses during marker dialogs
and Spirit flight, and the part of the artwork covered by the destination list
doesn't pan. PAL3A uses a fixed map (`dadituditu-d.tga` with `dadituditu-x.tga`
as fallback).
Artwork hit targets use each title's native element rectangles. Press and release
on the same marker to select it; releasing elsewhere or dragging onto a marker
from the background doesn't select it. In both titles, selecting a marker or a
destination in the host list asks
`要去“<地点>”吗？` for a travelable marker and shows `不能去“<地点>”` for a view-only
marker. The dialogs ignore input through 600 ms. Yes or Enter starts travel;
PAL3A also accepts Space for Yes. No or Escape leaves the map open. Both
confirmation answers play `wa001`.
On Yes, the directional Spirit sprite flies from the current scene's marker
to the selected marker. The map stays in place, and the route procedure runs
only after the sprite arrives and the destination is still travelable.
While waiting, the same Spirit animates in place, including behind marker dialogs.
The view-only notice has no buttons and dismisses silently on a left click,
Enter, Escape, Space, Tab, or an arrow key. PAL3A also accepts a right click and
additional keys from its default bindings. Manual map controls are disabled while
a dialog or Spirit flight is active. The agent endpoint bypasses the dialog and
flight, rechecks the travel gate, and accepts a zero-based element ID, native procedure ID, label,
or `cancel` in `scene`; `block` is ignored for PAL3/PAL3A.
`SwitchRS` (102) now decodes literals and variables in both titles. Mode 0
returns to adventure by closing the status menu; mode 4 opens that menu in
PAL3, while mode 3 opens it in PAL3A. PAL3 mode 5 selects the Sword tab when
its native menu feature is enabled. Mode 15 shows the native Game Over artwork
in both titles with a five-second, byte-quantized fade. A fresh click returns
to the title menu only if 4.5 seconds had already elapsed before that frame.
The first background draw is white; subsequent draws and the artwork use
RGB `[243,245,253]`. PAL3 stretches the artwork vertically; PAL3A centers its
native 600-pixel height. PAL3A mode 17 opens the standalone JusticeBook without the
status toolbar. It pauses field music and loops `P58`. Click the cover to open
the first category and record, or select a category tab directly. Page turns use
the shipped CVD animations. Its `UI/Menu/Sub_Exit` button returns to adventure
and resumes the paused field track without restarting it. PAL3 modes 8 and 11 route to
the existing Appraisal and Skiing minigames (without queuing a script wait). Mode 13 opens
the world map in both titles. PAL3 mode 10 opens Encampment without adding an
opcode 106 script wait. PAL3 mode 12 is the Row minigame; PAL3A mode 12
is a native null screen. PAL3A mode 2 is Deal, 4 returns to the menu root,
5 is the combat-system screen, 6 requests Ghost Hunt, and 14 is the shipped
loading screen. PAL3A modes 1, 7–12 and 16 return null in the native factory.
Native PAL3/PAL3A mode 2 uses `UI/Assistant/Deal`; PAL3 mode 3 uses
`UI/GameMainUI/Communal/Smelt_word.tga`; mode 7 owns the HockShop/Invest
and Appraisal screens; mode 9 uses `SubGame/KillFlyer`. Their dedicated Rust
entry paths are wired below. Native opcode 100 (`0x436c00`)
loads Deal data from operand through `0x457490`/`0x457f00`, switches to mode 2
and waits. Opcode 146 (`0x436a10`) stores the smelting operand at `0xdba240`,
switches to mode 3 and waits. Opcode 103 (`0x436c60`) stores the HockShop
operand at `0xdba244`, switches to parent mode 7 and waits; standalone
Appraisal remains opcode 104/mode 8.
PAL3 `SwitchRS` mode 7 enters the investment child directly if no principal
has been funded, even if the wallet is empty. A funded shop opens the parent
dialog shell at `[250,200,550,300]` using `DlgBackground.tga` when available, with the shipped
`ui/flex/dlg0..8.tga` fallback; it does not enter Appraisal.
The parent now loads native `HockShopLevel.hsl`, including per-level feature
flags, purchase discounts, inventory counts, category weights and dividend
modifiers; grade E offers Sale and Invest. Invest on the operating screen uses
a captured release. With positive cash it opens the investment panel and
requests `wa001`. With no cash it instead shows the current balance in a
Yes-only warning and requests `wa003`; acknowledging the warning requests
`wa001` and returns to the operating screen without changing money or principal.
Grade A disables Invest. With settings open, an enabled Invest button requests
only `wa004`, without opening either panel. Dragging the
thumb previews the amount, remaining cash, and projected principal without
settling. Yes is disabled at zero and, on release inside the button, deducts
cash and persists principal up to 500000 before opening the operational shop.
No (or OpenPAL3's Escape shortcut) returns there if already funded, or
closes the shop without invoking the script continuation if unfunded.
The native E/D/C/B/A grade thresholds and dividend formula are
also implemented. Opening Sale requests `wa001` once. Sale stages counts
independently across the six item lists, bounded by owned stock. The selected
visible row shows the retail subtract and add sprites with their enabled and
disabled states. A captured
release inside the button changes the draft by one unit. After strictly more
than 500 ms over a held button, it also changes by one unit per UI update;
there is no catch-up burst. Moving outside both buttons resets the hold
timer, and scrolling the selected row cancels capture. An admitted mouse
quantity step requests `wa004` when it reaches the limit or repeats there,
otherwise `wa005`. Only a press on an enabled button starts capture. Pressing
an already-disabled button, dragging in without capture, or releasing at
the limit does not request a cue. Clicking a
different category switches on a captured release inside the tab and requests
`wa001`. A press on the active tab requests `wa004` without resetting the list.
Fresh PageUp/PageDown presses change the selected row by one unit. They
request `wa004` at the approached limit, even if the quantity was already
there, and `wa005` between limits. With no selected row they are silent.
Left/Right select among all six categories without wrapping. Even at an
endpoint, the press resets the scroll and selection, requests `wa001`, and
preserves staged counts. Fresh keys are handled in this order: Enter,
PageUp, PageDown, Space, Left, Right, then Escape. In standard retail Sale,
Space clears the transient message and page indicator. HockShop opens a
different Sale variant that does not show either widget, so Space is silent,
does not change the draft, and does not block pointer input.
The projection uses `truncate(base price / 2)`
per unit; adding or removing units from the draft never touches saved stock
or money. No clears the draft and row selection without leaving Sale.
Yes or a fresh Enter press credits the projected total and removes the staged
units, then returns to the operating shop and requests `wa001` (also on an
empty checkout). Exit or the host Escape
shortcut discards the draft and returns without settlement. Both returns
keep opcode 103 waiting; neither invokes its continuation. The host rejects
stale inventory or out-of-range totals before making any change.
Buy unlocks at D and above, samples stock using HSL level/strategy weights,
and opens its own screen. The displayed count includes `DisMinNum` but
excludes `DisMaxNum`: with enough eligible stock, grade D offers 2–3 rows
and grade A offers 6–9. The stock sampler excludes nonpositive-price
supplies and equipment, as well as retail's fixed equipment and curio
exclusions. When a strategy's stock is generated, any curio already
recorded in the party bag is excluded, even if its stack count is zero.
This does not remove a curio from stock that was already generated.
Each stock slot checks supplies, equipment, then curios, stopping at the
first successful chance. A complete miss retries the slot; a chance that
truncates to zero or less does not draw from the RNG. If a category runs
short of eligible items, its unfilled slots do not become offers from
another category. The host does not reproduce the retail global RNG state.
All three passes draw from the full item table in database order and can run
out of attempts before filling their quotas. Retail checks the cap after
accepting a row, so a zero quota can still yield one item. The curio pass
checks bag ownership when drawing candidates. Its host cap counts catalog
curios after fixed exclusions, without depending on the retail read past
the copied bag IDs. Negative-priced curios can be stocked but are not
offered for purchase by the host.
Buy keeps sold slots in the selected strategy's stock until a restock.
If all unsold offers fit, they appear in stock order; otherwise it draws
from the original slots, retrying sold or already selected slots.
Leaving HockShop snapshots all four strategy lists, including sold slots,
and the selected strategy, period, interest, and redemption settings.
Reloading a save restores that snapshot; older saves without one use the
existing defaults and generate stock as needed. Offer selection and pending
carts are not saved.
Players can stage one unit per offer. Yes on a
nonempty affordable cart deducts the sum of the discounted row prices,
adds the items through the standard 99-unit stack merge, and returns to the
operating shop. A nonempty Yes records the attempted rows before checking
funds. With insufficient funds, Yes stays in Buy without charging or
granting items. The merchant's inline warning and animated page indicator
do not block the cart controls or require acknowledgement. Selecting a row,
an admitted quantity action, or clearing the cart hides the warning. No and Space clear
the draft without leaving Buy; Space is silent. Enter runs checkout before
any same-frame cart shortcut. If Buy stays open, PageUp takes priority over
PageDown, then Space. PageUp and PageDown add or subtract on the selected row
and request `wa004` even at the one/zero limits. A later nonempty retry
replaces the sold marks, while an empty Yes does not. On return via
checkout, Exit, or the host Escape shortcut, the last marked rows become
unavailable, even after an unaffordable attempt. Exit never charges or
grants items. Returning to the shop does not invoke opcode 103's continuation.
Buy entry and Exit request `wa001` once. Yes and No request it when the offer
list is nonempty, even if the cart is empty. Insufficient funds uses the same
Yes cue after setting the notice, not a second error cue. A captured quantity
release or a held update after more than half a second requests `wa004`.
An already-captured hold keeps repeating at the limit without changing the
count. A disabled press, a release at the limit, an uncaptured drag-in, and
the host's Escape shortcut remain silent. PAL3A's HockShop opcode is a no-op.
DealIn (`经营`) toggles the inline operating settings at grades C, B, and A.
Press `经营重点` to open the strategy list in retail order: `灵丹妙药`,
`南北杂货`, `奇珍异宝`, `来者不拒`. Opening it hides the modifier choices.
Picking a strategy closes settings and keeps opcode 103 waiting; pressing
the current choice restores the default `来者不拒`. Each strategy keeps its own
Buy stock and sold rows when switching away and back. Raising the investment grade regenerates all
four stock lists immediately; an investment that stays in the same grade
leaves the lists and sold rows alone.
Admitted toggle, strategy, and modifier actions each request `wa001` once.
Press a modifier group (`当 期`, `利 率`, or `拆当率`) to show its three
choices, or press it again to hide them. Pressing a choice writes its value
and closes settings; pressing the already-selected choice restores that
modifier's middle value. Neither action leaves the operating shop or
changes its stock. A modifier or strategy choice opens a Yes-only acknowledgment
naming the option pressed, even when reselecting it restores the default. The
shop remains visible but its controls are inactive. The dialog arms after
600 ms, then accepts Enter or a press and release inside Yes. Escape is ignored.
Dismissing it requests `wa001` once more and does not resume opcode 103.
The operating Exit (`退 出`) button accepts a press and release
inside its bounds, even with settings open. It saves the shop snapshot,
closes without invoking opcode 103's continuation, and requests `wa001`
once. The separate Escape shortcut remains silent.
The retail operating controls share X 172–262 on the 800×600 canvas. Sale,
Buy, DealIn, Invest, Chat, and Exit occupy consecutive 26-pixel rows starting
at Y 110. Host-only preview and Rest controls sit below Exit.
The separate Chat (`聊 天`) button is available at every operating grade
when the settings are closed. Sale, Buy, and Chat activate only after a press
and release inside the same enabled button; pressing alone does not open a
screen or resume the script. Chat exits the shop and invokes the
positive opcode 103 continuation, then requests `wa001` once. Without a
positive continuation, it still closes and requests the cue. With settings
open, pressing and releasing inside an available Sale, Buy, Invest, or Chat
button requests `wa004` once without opening a screen, closing settings, or
invoking a continuation. A grade-disabled button stays silent.
The host's MelonCutting panel is a dividend preview, not a retail action.
Retail checks `HockShop_Gut` (SCS global 49) on shop activation and pays
automatically when the check yields a positive dividend. Opening that
dividend notice requests the shipped `wa003` cue once; an activation
without a payout does not request it. The dividend notice blocks shop
controls until acknowledged. After its 600 ms input guard, press Enter
or press and release the Yes button inside its bounds. Acknowledgment
plays `wa001` and returns to the shop. Escape does not dismiss the notice.
The payout (`0x51f130`, shop activation `0x523b90`) truncates
`principal * BaseDividend` before applying `(1 + modifiers)`, clears
the cadence global only on positive payout, and adds that total to money.
The host's Exhibit panel is also a preview: retail chooses the displayed
stock subset inside Buy, not through an Exhibit control. The shipped HSL
contains both `MelonCutting` and `Exhibit`, but the inspected PAL3 executable
exposes neither as an inline control or a child mode. The host's Rest button
exits without invoking the continuation; `0x51fc83` belongs to the retail
button labeled Exit (`退出`), not to a proven Rest handler.
PAL3 dedicated opcodes 100 (Deal), 103 (HockShop), and 146 (smelting) now
preserve their native operand and wait while the corresponding screen is open.
PAL3A opcode 100 also uses the native string path and waits on
mode 2. Deal opcode 100 uses a native string path (parameter type 3);
its `sec1` ST/DK/M_ID/M_Name/MC/Patience and text fields are parsed from
GBK. Deal now presents configured Begin/EntryBuy/EntrySale/Leave/NormalCnsl
dialogue and HarshTalkbuy after harsh refusal, and can return from sale to the
shop. HockShop investment uses shipped
`Invest_Frame.tga`, `DragBar_bk.tga`, scrollbar thumb and Yes/No
atlas sprites at native rectangles, with parent controls inactive. A changed
investment draft requests `wa005` once; accepted Yes and No buttons request
`wa001` once. The host's Escape shortcut remains silent. Sale uses
the shipped flag, frame, row art, and native Yes/No/Exit rectangles. Accepted
Yes, No, and Exit buttons request `wa001` once; quantity changes and the host's
Escape shortcut do not request it. Quantity controls and scroll behavior are
not exact retail replicas. The shipped
`Control/rawbtn0/1/2.tga` and `unrawbtn.tga` now render normal/hover/pressed/
disabled parent controls at native `[173,111]` with 86×24 and 26-pixel stride.
Ordinary Deal shops in both titles use shipped atlas art for shop headers,
list frames, grids, and quantity controls, with a retail tiled footer. The
full merchant stock and eligible sale inventory are scrollable using the
wheel, scrollbar, or keyboard. Select an item to see its description and
preview; use the quantity controls and confirm to buy at list price or sell
at half price. Each title uses the communal `Sub`/`Add` art with two
24×40 buttons and a 20-pixel gap. The buttons follow the selected visible row;
the vertical positions in the constructors are only initial placeholders.
The runtime offsets from the row origin are `(200,-4)` for PAL3 buy,
`(162,-4)` for PAL3 sale, `(162,-5)` for PAL3A buy, and `(160,-5)` for PAL3A
sale (PAL3 `0x470669`, `0x46c693`, `0x478515`; PAL3A `0x471948`, `0x46c7f7`,
`0x47a000`). `Communal\Info.tga` backs the item details; the standalone
buy/sell child panes do not use the parent `Deal\FlagT.tga` stamp.
The Shop model uses its own orthographic camera and keeps spinning when
switching directly between rows. Shopping in PAL3A loads weapon previews
from `Weapon`; `WHC` uses a model from `Item` and a texture from `Weapon`.
When a merchant enables it, single-item bargaining uses the
50–90% price offers and separate RNG and accept/refuse/harsh tiers. The sell
screen uses six tabs in PAL3 and five in PAL3A, in their original order with
title-specific art and captions. Changing
tabs resets the selection, quantity and scroll position. The property-buy
screen does not show the sell tabs. Selecting equipment
on the buy side shows the active party and each eligible member's attack,
speed, defense, and luck changes versus the gear they have equipped. This
preview does not equip the item. Accessories are compared against each slot
independently. Empty slots count as zero, but PAL3 hides penalties when
previewing a weapon for an empty slot. The original equipment
shops offer Equip/Don't Equip while items are still staged in the cart.
PAL3 stages single-slot equipment directly when exactly one present party
member is compatible. PAL3A follows the same rule. Otherwise, choosing Equip
opens eligible role and slot targets, including both accessory slots. The
equipment change is provisional: dismissing the Equip choice does
not settle the cart, and canceling the cart restores the backed-up equipment.
In Yaobow, use the selected Buy row's Add button to stage one copy, then choose Equip (and a target
if required) or Don't Equip, using the original buttons and hit areas for each title.
The Buy pane and its model remain visible during the Equip/Don't Equip choice
and role selection. Click the slot icon beside a compatible party portrait
to stage equipment; accessories have a separate icon on each side.
Slot icons pulse without changing their clickable areas. PAL3 uses a fixed
step per update; PAL3A uses elapsed time. PAL3A comparison icons stay visible
outside target mode and finish their current pulse at full opacity without
accepting equipment clicks.
In both games, attempting Equip with no compatible party member opens a
notice without removing the item from the draft.
Use the row's Sub button to remove one copy, or the Buy footer's Yes/No
buttons to pay or clear the draft. For the selected equipment row, PAL3 uses
PageUp/PageDown for Add/Sub, while PAL3A uses Right/Left and Space for checkout.
In PAL3, bag space limits the draft and funds are checked at checkout.
The footer shows the wallet (`持有`)
and draft subtotal (`累计`). There is no separate cart screen. Removing one copy keeps provisional
equipment if a spare copy exists; otherwise it restores the first matching
role and slot. Bag contents, equipment, and gold are
updated together only on successful checkout. An unaffordable checkout
shows the merchant's warning without charging the party or clearing the draft.
On the 800×600 Buy canvas, a fifth present role still counts for equipment
eligibility. Its portrait falls off-screen in PAL3 and is clipped to its top
edge in PAL3A. Its manual equip targets are off-screen in both titles.
In PAL3, the footer's bargaining button opens a separate offer
panel that uses the original 50–90% buttons and applies the discount once to the
equipment subtotal without changing the selected Buy row. The two opening
pages and merchant replies must be acknowledged in the dialogue area or
with Enter or Space. A refusal reopens the offers at the same or a higher
price. An unaffordable offer shows the no-money reply without rolling an
outcome; an unaffordable forced list price leaves the cart intact and
returns to the offers after the reply. Accepted and affordable forced
prices settle immediately; the forced reply has two pages, not an extra
payment confirmation. Property buys and sales still use single-stack controls.
When a mixed-stock merchant has a pending equipment draft and a property row
is selected, Yaobow keeps the equipment footer available and moves the
property's Yes/No buttons to the left so each purchase stays independent.
Retail PAL3A retains bargaining fields in its merchant data, but all 58
merchant scripts in the checked release disable them (`DK=0`). Its equipment
and property confirmation paths charge the undiscounted cart total, and its
UI assets do not include PAL3's offer buttons. Yaobow keeps its generic
single-item fallback for custom PAL3A shops that explicitly set `DK`, rather
than presenting it as retail UI. The separate HockShop interface is unchanged.
PAL3 `SwitchRS` mode 3 uses the original smelting flag, word, list frame,
selection art and ten 29-pixel rows (`0x479a13`, `0x479d9e`, `0x47a08f`).
The list has separate corpse-part and ore names with their owned quantities
(`0x47a9ad..0x47aa63`); the product name is not a list column. Native recipe
category 12 and item fields `0x308`/`0x30c` supply the owned pairs. Scroll with
the wheel or scrollbar. The list retains depleted rows until it is reopened.
Yes reserves one of each input; No refunds both. Acknowledge the prompt to
start heating. The result is granted once, after more than five seconds, and
displays the product preview and the items gained and spent. The prompts are
loaded from the installed `AssisLang.lang`. Heating cannot be interrupted by
the controls; if the host switches modes externally, it refunds the inputs.
Exit (or Escape) in the list shows the leave prompt, then returns to the parent
screen on acknowledgement or a second Exit. Parent Exit closes smelting;
only parent Chat invokes a positive opcode 146 operand. PAL3A remains
unchanged.
Escape or the Exit control closes the ordinary Deal screen in both titles.
PAL3 mode 9 and opcode 105 enter the KillFlyer UI: shipped `Kill`, `Kill_pa`,
and `Flyer_gold` artwork are wired, with the native start control and three
initial fly positions. Opcode 105 waits for screen exit; Escape is a host exit
fallback. Initial fly speed, gold/normal score ranges, hit artwork, and
fall-to-score behavior and target reselection when either axis arrives are
wired. Exit settles the score as money and deducts native one-percent Jingtian
HP cost, clamped to at least 1; zero starting HP costs zero but still exits at 1.
PAL3 mode 14 is the native loading screen: it now keeps the shipped loading
artwork visible at zero progress, alternates its fairy every 0.3 seconds, and
clears when another `SwitchRS` mode is requested. PAL3 mode 1 is the native
null screen: it clears a prior loading screen without opening another UI.
PAL3 mode 6 selects the existing combat-system screen (`0x44fa5c` returns
`0xbfda74+4`); it does not create a battle without a prior combat request.
PAL3 SwordSkill selects status selector 8; the native status update then
requests world-map mode 13. The Tab handler at `0x4a5a80` cycles ordinary
status pages and does not advance through SwordSkill subpages.
`GetCombat` (132) now copies the native last-result byte directly: it defaults
to `0` before a battle, writes local or global variable destinations, and leaves
literal destinations untouched. PAL3 and PAL3A share this behavior.
PAL3A's native 101, HockShop 103, Appraisal 104/108, KillFlyer 105,
`ENCAMP_Entry` 106, Skiing 107/129, `Specify_Compos` 111, `EntryRow` 127 and
smelting 146 handlers are stubs. Their operands are consumed for alignment,
but they do not warn, block, load a scene, or call a procedure. PAL3 is different:
`EntryRow` selects native Row stage 1 or 3, stores its continuation procedure,
and switches to mode 12 without blocking the script. The Rust path now enters
the shipped Q17 Row model and invokes the continuation on explicit exit.
PAL3's `ENCAMP_Entry` stores its operand at `0xdba248`, requests native
screen 10, and queues a mode-10 wait task. It is reached by interacting
with the shipped field tents, not by opening a minigame gallery:

| Scene/block | SCE procedure | Flag operand |
|---|---:|---|
| `M06/1` | 119 | 0 (East, `WZ07`) |
| `Q08/Q08`, `Q08/Q08F`, `Q08/Q08P` | 185 | 1 (West, `WZ08`) |
| `M15/2` | 122 | 2 (South, `WZ09`) |
| `Q14/Q14` | 107 | 3 (North, `WZ10`) |

Each tent script issues `ScriptRunMode(2)`, `ENCAMP_Entry(flag)`, and
`ScriptRunMode(1)`. The screen is the 3D `SubGame/Encampment` scene
(`Encamp_scene.lgt`, `Encamp.rmk` and flag POLs). Opcode 106 now loads the
scene, five native role models and selected flag, and freezes adventure until
the arena returns to the previous scene. Shipped Remark/TurnTable/Pointer and
role-head artwork render, with rotated pointer visuals and present-party role sampling. The
pointer has its own angle: the parent changes speed using elapsed time
(`0x52c480`), and the child adds that speed once per update and wraps to zero
at 359° (`0x442ff0`). Clicking brakes the pointer; when speed reaches zero
the angle freezes. The result uses `360 - pointer angle` (`0x52c5ff`): 0%
through 180°, 30% through 270°, 50% through 318.6°, 75% through 354.2°, and
100% through 359°, with 0% above 359°. Settlement and the display use that
same frozen pointer. Four matching portraits (`0x52d200`) give Jingtian or
Changqing full HP/Qi/MP, or
give Xuejian, Long Kui, or Zixuan +10 persistent affection and an extra HP
recovery before the party-wide recovery (`0x52d230..0x52d492`). Mixed portraits
give only the party recovery. Native UI setup `0x52beb0` gives
Remark `[125,172,675,428]`, TurnTable `[200,160,618,578]`, Pointer
`[383,272,431,464]` (pivot `407,368`), and four 78×78 role heads at
`[370,160]`, `[202,336]`, `[370,496]`, `[538,336]`. The separate initial
confirmation prompt is `[250,200,550,328]` (`0x2d38`), with native
`UI/Flex/Note0.tga` through `Note8.tga` and `AssisLang.lang` `Lang380`.
Clicking Remark opens it; after the native 600 ms guard, mouse-left, Enter,
Space, Tab or Escape dismisses it and starts the wheel. Rust now uses the
shipped prompt artwork and text (text rect `[256,228,544,290]`).
The payout is already saved in the live party state when the result notice appears.
Style 0 of the retail result dialog expands its initial rectangle to
`[246,245,554,354]` and enables only the affirmative control (`0x4a193a`,
`0x4a1bf2`). In OpenPAL3, click the shipped Yes button or press Enter.
The notice uses `Lang014/064..068/154..156/185` and is drawn without the
unavailable `DlgBackground.tga`. Acknowledgement reads, but never changes,
the settled HP (精) and MP (神) of present party members in role order; Qi
is not displayed. The shipped status panels and meters fill from zero at
36 native pixels per second (`0x52d0f0`, `0x440560`).
A fresh click on the turntable can exit once any present HP meter reports
ready (`0x52c7a8`, `0x52ca90`). Escape and R do not bypass the result.
Returning restores the previous adventure scene and releases opcode 106's
existing wait; the flag operand is not a continuation procedure.
`Specify_Compos` calls `0x47e030` with its operand, queues the UI wait object
at `0xdc0de8+0x48`, and on selection sets a skill bit and displays the localized
`AddSkill` notice with the role and item names. The Rust PAL3 handlers now
preserve native composition selection bits and can expose the native item-name
prompt, picker and SCE wait. A successful role selection sets its bit and emits
the native `AddSkill` reward; Escape/right-click cancel resumes without setting
one as a host input convenience. The picker uses the retail Note and HockShop
button art, with absent roles omitted from its rows. Selecting a role who
already knows six lessons opens a blocking notice instead of returning to
selection. After the notice's 600 ms input guard, acknowledgment closes the
lesson and resumes the script without granting anything. PAL3A's opcode 111
consumes the operand but opens no picker and does not wait.

PAL3's eighth Magic tab (`Combo`) is **item synthesis**, not a battle
Combined Actions catalog. The menu reads the selected role's eight lesson bits
in recipe order (`0x48c2fc`, `0x48cee0`). `Specify_Compos` maps the eight
product operands to those bits (`0x47e190`); existing saves keep their valid
lessons when converted to native order. OpenPAL3 shows only that role's learned
products, with retail item descriptions, required quantities and current
role-specific success percentages (`0x487480`, `0x40931c`, `0x48c3dc`).
Viewing a recipe does not spend ingredients or alter rates. Activate its
selected row and confirm Yes to attempt synthesis; No leaves the bag and rate
untouched. Missing ingredients or a full output stack opens a silent,
buttonless notice instead of starting synthesis. It arms after more than
600 ms, then accepts a fresh left click, Enter, Escape, Space, an arrow key,
or Tab. Each admitted attempt raises the saved rate before rolling and
consumes ingredients on either outcome; only success grants the product.
An admitted attempt starts the PAL3 spark effect and `wa025` processing cue.
After the five-second processing delay, a dismissible notice lists the product
gained on success and the ingredients lost on either outcome.
PAL3A's retail Magic menu registers seven spell lists, ending at `0xa00223`
(`0x48a02b`, dispatch `0x48ba34`); it does not expose PAL3's synthesis category.
`ShowChatRest` (119) loads the shared inn configuration and presents chat,
rest and leave choices. The original vertical `FlagT/M/B` panel uses each
title's `rawbtn` artwork, rectangles, and `AssisLang.lang` labels
(`Lang348`–`Lang350`). Choose with a left press and release on the same
row. PAL3A also supports Up/Down and Tab to focus a row, and Enter to
activate the focused row; PAL3's choice panel is pointer-only.
Yaobow represents the flag pieces, buttons, and captions in a retained tree.
Choice captions are vertically centered in a rectangle whose top moves down
when pressed (`0x43af53` and `0x44359b`). The resulting visible caption
moves down three design pixels in PAL3 and two in PAL3A.
Retail layout and dispatch are at PAL3 `0x44b470` / `0x44b710` and PAL3A
`0x450095` / `0x450c43`; PAL3A's focus handler is `0x44c608`.
Chat plays `wa001`, closes the panel, and dispatches
the configured `M_ID` scene procedure if nonzero. The script owns story
checks, dialogue and any state changes; the inn does not charge for Chat.
Ordinary Rest opens the authored innkeeper dialogue in both titles. Advance it
with Space or a left click; closing it opens the separate localized price
prompt with the original `MUIDialog/Normal` artwork and title-specific
bounds. In Yaobow the price panel, text and buttons are retained controls.
The inn captions use the shipped `gbdata/unicode16.tft` bitmap at 16 design
pixels, with 8-pixel ASCII and 16-pixel full-width glyph advances. The Yes/No
labels are part of the button artwork.
Both retail price text children use an eight-pixel inset. PAL3 adds a leading
line break and ten half-width spaces (`0x44b143`–`0x44b16f`, template
`0x59daec`); PAL3A centers the unpadded message in the inner rectangle
(`0x4505b1`–`0x4505e5`, `0x44ad11`). At 800×600, the first visible glyph
cell for a 112-pixel-wide message starts at `(388,224)` in PAL3 and
`(372,256)` in PAL3A. These coordinates refer to the top-left of the
bitmap quad, not the glyph submission baseline.
PAL3A plays `wa003` when that prompt opens. After an update has passed
the 600 ms guard, the prompt shows Yes and No and accepts a fresh Enter
(Yes), Escape (No), or button click. PAL3A also accepts Space for Yes.
Both play `wa001` for either answer.
On the Chat/Rest/Leave panel in both titles, Up/Down moves keyboard focus
without wrapping, Tab cycles through the choices, and Enter activates the
focused choice.
Yaobow also supports the controller in both titles' inns. Use D-pad or left
stick Up/Down to select Chat, Rest, or Leave; the south button activates the
selection and advances the innkeeper's dialogue, and east leaves. After the
price prompt arms, Left/Right selects Yes or No, south confirms, and east
declines. A stationary mouse cursor does not take focus back from the pad.
The inn samples input in its game-thread frame adapter. Radiance routes each
frame to either the choice panel or the price prompt, never both. A pointer
gesture cannot carry over between panels. Both use the same split retained
update and paint passes, device router, and ordered button focus. Shortcut
mappings, price readiness, and script events remain specific to the inn.
The same retained confirmation controls are used for save/load/delete,
return-to-title (including the PAL3A journal), PAL3A New Game+ carryover,
synthesis, Magic Sword purification, and PAL3A Ghost Hunt retry/next round.
Each prompt supplies its own message, bounds, and input guard. Where the
shipped PAL3-family bitmap font is available, the prompt uses it rather than
the host fallback. NPC dialogue and one-button notices are separate.
Cancel closes without spending, restoring resources, or running a continuation.
Confirm runs the configured enough/not-enough script. The
paid transition waits for the enough-money script to finish, then fades to
black over 2.5 seconds. PAL3 borrows the shared blackout (`0x44b242`); PAL3A
uses an inn-local curtain (`0x4506e7`–`0x450842`). PAL3A checks the fade it
has already displayed for Compose/Donate eligibility, pauses without
resetting the fade, and resumes it after the interlude. Once black for
**more than** 1000 ms, both restore party HP/MP (not Qi), deduct the price,
and update `g_story` from `11101` to `11200` or `120301` to `120302`. Both
then borrow the shared black-in effect (`0x44b34f` / `0x4508d4`), which holds
the first update and runs until its 2.5-second duration is exceeded. Only
after it finishes does the after-rest script start. In PAL3A `Q10/N02` at
`g_story == 140300`, choosing Rest
instead immediately starts scene procedure 2007, without a confirmation,
charge, or ordinary rest settlement.
Live Windows visual comparison remains unverified.

### Current PAL3 / PAL3A parity disposition

The current Rust paths cover ordinary encounters and full-pose restoration,
PAL3A combat artwork and shipped action/effect catalogs, PAL3/PAL3A Deal,
PAL3 Row entry/exit and continuation, and the title-specific `SwitchRS`
factory modes above. Row now also advances its native ship velocity and
left/right steering with the Q17 model and follow camera, loads the native
M04/M05 stage scenes and NAV grids, advances on grid flag 3, and exits on flag
5. Its native NAV clearance and four ship corners gate collision, with signed
recovery. Row now applies native 83–116 collision damage, 2-second cooldown,
1000 HP, and retry at the entry stage; the host HUD shows the native `hp/1000`
format. Row obstacle roles now trigger native ordinary encounters from their
shipped palettes and captured role ownership. Encampment's wheel and role-head
geometry and confirmation control bounds now follow native setup; its reward
notice now uses native text; the native reward-dialog `DlgBackground.tga` path
is absent from the shipped PAL3 CPK, so its full artwork remains unimplemented. Its initial prompt
now uses the shipped Note artwork and `Lang380`. Both titles' handbook
records now use shipped GDB role names/descriptions and native category mapping;
defeated enemy roles in slots 5–10 unlock records persistently (PAL3 `0x4ed7bc`,
PAL3A `0x4df75d`). Native record
fields (`0x482140` / `0x47daf0`) also expose HP/MP, five elements, attack/defense/speed/luck,
experience and four spell names. GDB role models now preview with native `z1`
(`0x4825c3` / `0x47df3e` action 50), anchor `228,368` and PAL3A role-specific
scale (`0x47fd22`; PAL3 uses 220);
rendered comparison remains separate. PAL3's `pgup.CVD` / `pgdw.CVD` now play
once when record paging changes (`0x4808e2` / `0x480a6d`), separately from the
`close.CVD` book preview. The combat
ledger also retains unsupported synthetic resource/status profiles; those
profiles are controlled rejection gates, while the shipped action audit has no
failures.
Original Windows GPU/audio and extended story playthrough checks are separate
in `pal3_windows_verification.md`. PAL3A's `XJ_Pic`, `WaterMagic`, and screen
frame handlers exist, but the inspected retail installation lacks their resources.
OpenPAL3 does not substitute other artwork for them. In both titles, the menu
Formation panel supports maze-only leader changes and two-click moves or swaps
on the 3D stage. Outside a maze, a leader change opens the retail-style notice
without altering the party. Click a role, then another role or an empty marker.
In both titles, wait for the stage to finish turning after selecting an outer role.
PAL3A also accepts an empty marker before a role. Moving Nangong Huang to the
center slot reveals the favorability panel for the heroines currently in the party.
Click a portrait to select it, or click it again to clear it; this Formation
choice is separate from the combat Protect command. The right-side tactics panels edit
per-role battle AI settings, independently of formation slots. These settings
persist in saves and carry into and out of battle. Magic supports field healing, 洒金笺,
poison cures, and revive spells.
PAL3 object interaction (F or Space) checks the native 435-unit outer range, facing
cone beyond 96 units, and radius-adjusted 100-unit cutoff before starting an
approach. Colored chests, switches and transports retain live mutable NAV
route checks. Ordinary pickups and small loot containers instead use the
native direct approach: a blocked step ends walking but continues the pickup
or opening action. Requiring a walkable endpoint rejected M01/1 objects 15
(`XA`) and 83 (`wz01.cvd`) beside blocked terrain. The shipped 璧山 `XA`
pickup near the jump zone remains outside eligibility from that jump-zone
position, so neither key walks toward it or consumes it there.
PAL3A Earth Pearl now permits M02 unless shipped `init.scs` global `g_story`
(index 0 / SCE `-32768`) equals native `0x29b94`; M08/M10/M11/M18 remain
excluded. Native lookups `0x496763`, `0x4969f3`, and `0x4972b9` all use that
named global and exact equality.
PAL3 Sword purification/Five-Spirit cultivation now renders the native
`EquipFlag`/`PurgeFlag` artwork and positive/lunar mode toggle. Its native
five-element perfect/positive/lunar flags and success/confirmation/failure
transitions are persisted and tested. Side actions now gate on Jingtian's
weapon `6603`, item `6408` stock and matching mode; the native `0x4ad540`
outcome consumes one `6408` only on success and leaves failure stock unchanged.
The clothes, weapon, headgear, ornament, and shoe tabs use the native
equipment categories and GDB `0x270` costs with a 300 cap; cancellation
restores stock. Selecting a valid side sets the equipped Sword's element.
Successful purification saves the material-derived attack bonus and charge
per attack marker, and selects the release spell by matching completed
elements to the shipped Sword spell records. If no record matches, 残影剑
remains selected; its damage scales with cultivation count. The Yes/No
confirmation previews the selected element, projected charge gain, attack
bonus, and release spell, and requests `wa003` on opening. Only Yes applies
the projected combat values. The shipped J131 source
`512×256` and destination `128×256` now drive the native five-element/two-side
pixel transition on the Sword POL texture, with native five-step channel
updates and flare/star particles. This is separate
from PAL3 SwordSkill's world-map entry and from PAL3A's intentional absence
of that button.

Saves from before these battle updates keep their cultivation flags and
count. They retain the previously saved Sword combat values until the next
successful purification; old saves did not record the spent materials.

#### Field Magic

In both titles, select a learned heal or poison cure and press Enter or click
Cast. For a single-target spell, select an eligible party member with
Page Up/Page Down or the mouse. Press Space or click Confirm Cast; Escape
or right-click cancels without spending resources. Party heals affect all
eligible allies and charge the caster once. The confirmation controls are
OpenPAL3's; original Windows visuals, sound, and timing remain unverified.
Ordinary party heals stay armed for another explicit confirmation while an
eligible ally still needs healing and the caster can pay. A proficiency
rank-up ends targeting even if another cast would be possible
(PAL3 `0x489a3d..0x489b59`, PAL3A `0x48679e..0x4868b9`).

Native PAL3 dispatches list
activation (`0x3f0`) to `0x4901aa`, separate from browsing (`0x3ef`). Its
eligibility checks (`0x48c520`, `0x48c610`) admit single/all-ally spells with
a relevant resource deficit or one of the five poison counters; simply
targeting allies is not enough. They also check the caster's Qi/MP and
handle prerequisite `10` separately. PAL3A has corresponding checks at
`0x488c79`, `0x488f36` and `0x4891e4`; do not infer availability from
battle casting or use the battle effect formula for field recovery.

PAL3's field settlement applies resource changes and clamps them
(`0x489430..0x4894da`), then subtracts the caster's costs and updates spell
use (`0x489656..0x4896fe`). PAL3A uses its own settlement (`0x485f87`),
with group target filtering at `0x486521..0x48653a` and cost/proficiency
updates at `0x486752..0x486793`. Both scale the signed GDB resource
amount by effective caster level, `0.05f` and `1.5f`, then truncate before applying
the field variance routine (`0x489030` / `0x485f35`). The variance
routine rounds the 10% spread to nearest-even, returns zero without
random draws when spread is zero, and otherwise uses separate magnitude
and sign draws. Bounded execution of each native routine confirms zero
and tie-spread cases and both sides of the sign boundary (`511`/`512`).
The retail databases share single-target healing spell `302` and group
heals `320` and `324`. PAL3A's single-target field loop adds one to the
caster level (`0x4862c3`); PAL3's single-target loop and both party
loops use the unadjusted level.

The standalone revive spells are 烟水还魂 (`318`, 36 MP in PAL3 or
24 MP in PAL3A), 赎魂光 (`328`, 40 MP), PAL3 回生照 (`4202`, 12 Qi),
and PAL3A 招魂幡 (`4503`, 30 Qi). The field menu checks missing HP and
any MP the spell restores (`0x48c520`, `0x488c79`), not a dead-only
flag. It can therefore recommend a living ally with a larger deficit.
Revival in the field comes from restoring HP above zero; the native
code copies the revive condition byte but does not run battle revival
or clear poison. The resource loop ignores percentage modes, applies HP
before MP, clamps each to its maximum, then charges Qi/MP and records
one use. Bounded replay of both binaries verified the different
single-target scaling, caps, HP/MP RNG draws, and untouched poison.
Status-only cleanses such as 净衣咒, 雨润, 灵血咒, and 百无禁忌
request neither positive resource recovery nor any of the five poison
counters read by the field check. They cannot be armed even if the
party is injured or poisoned. PAL3's category-seven activation
(`0x4905ba`) handles synthesis, not Field Magic. The recovery data on
the PAL3 Magic Sword tricks `2207`, `2218`, and `2221` does not make them field
spells; the field Magic menu does not list those battle-only tricks.

洒金笺 (`4102` in PAL3, `4106` in PAL3A) uses prerequisite `10`, mode
`0`. It restores up to `2 × caster level + 40` HP per active ally,
including zero-HP allies, and spends one money per HP restored across
the party. Menu admission requires a positive recovery total and enough
money to cover it (`0x48c863..0x48c8ac`, `0x488f6b..0x488fb4`).
Confirmation additionally requires the GDB minimum of 80 money on hand
(`0x4891dd..0x4891f9`, `0x48609b..0x4860b3`); 80 is not a flat fee.
Only a successful cast charges Qi (4 in PAL3, 15 in PAL3A) and records a
use. It spends no MP and draws no RNG. Other prerequisite modes and
profiles remain gated.

The shipped 五毒归元 cures wind, thunder, water, fire, and earth on one
ally. PAL3 uses spell `4203` (15 Qi); PAL3A uses `4105` (12 Qi). Neither
spends MP. A cure requires a matching nonzero poison counter, not an HP
deficit; the menu recommends an ally with the highest sum of matching
counters. Settlement zeros cured counters (PAL3 `0x489511..0x489656`,
PAL3A `0x486367..0x48649f`). The leader's native callback also cancels
terrain poison; curing another member leaves the leader's effect active.
The spell has no resource effects, so no recovery RNG is drawn. A confirmed
cure records one use; cancellation or rejection leaves costs, counters,
proficiency, and RNG unchanged.

### PAL3 / PAL3A field action weapons

`RoleShowAction` uses a field-specific weapon rule (`0x41506a` → `0x41b420`):
`z04` uses `tag_weapon1`, `z17` uses `tag_weapon2`, model `101` also shows
`tag_weapon1` in `z01`, and model `104` uses both tags in `z04` and `z17`.
The field renderer (`0x4124dc`–`0x412583`) draws the equipped weapon POL
with its selected texture at those tags. In `Q01/xa` procedure 1009,
Jing Tian's `101/z17` draws the Magic Sword while he kneels during the
dialogue; scene role 14 is still activated afterward by the script.

PAL3A has its own field selector (`0x4186d1`) and draw (`0x410758`–`0x410803`).
Its shipped `action.txt` maps action 32 to `z03` and action 49 to `z15`;
both default to `tag_weapon1`. Only the Ghost Hunt minigame (native mode 4)
admits `z15` in the field selector, and only its victory path issues that
one-shot action (`0x517b55`–`0x517b6a`). Weapon subtype 3 enables both tags
after the action gate, and Nangong Huang's alternate form hides them.
Ordinary battle weapon rules are separate.

### PAL3 / PAL3A ordinary movement and camera

Both originals use camera-relative arrows, Right/Up priority on opposing
pairs, and vertical input to choose the diagonal's walk/run mode. Fresh
input walks, held input runs, and an already-running character stays in run
mode on a fresh direction. Both shipped `datascript/scene.txt` files specify
100/200 for player walk/run. PAL3 `0x41e421` and PAL3A `0x41c052` dispatch
the same policy; their wall handlers (`0x414350` / `0x412150`) share the
four ordered probes and full-length retry. Yaobow only uses that collision
path with a verified live NAV grid. Both originals cap a movement step at
18 units and reject a sampled logical-height change greater than 45 units.
Before the wall handler, PAL3A `0x412623` also rejects out-of-grid destinations
and unoccupied cells with live clearance of at least 2 whose raw floor differs
from the current logical Y by more than 28 units. Exactly 28 is accepted.
This extra check does not apply to PAL3 or replace the later height guard.

Actor overlap is a separate pass in both titles (PAL3 `0x422f10` /
`0x416220`, PAL3A `0x422ed1` / `0x413c85`). It compares physical positions
and layer, respects the `RoleOverlap` flag, and attempts to move the chosen
actor to 110% of the combined radii. Both titles cache the separation radius
when initializing the role (`0x4125d0` / `0x41081d`): they load the model's
named INI or its numbered `00`–`09` definitions, select logical action zero,
and measure `0.4 × hypot(width, depth)` at unit scale before any SCN-authored
pose is applied. MV3 uses the selected action's aggregate model box (the
first definition's first action if none was selected); MSH uses the fixed
box enclosing the mesh's authored vertices. Action zero is not always the
same clip: `1…` models use `c01`; PAL3 otherwise tries `z0` then `z1` except
for `2…`, which uses `z1`. PAL3A tries `z0` then `z1` for `3…`, `4…`, `6…`,
and `B…`/`b…`, uses named actions for `DXA`/`DXD`, and otherwise uses `z1`.
A radius below 6 initially disables separation. The cached radius and
PAL3A clearance survive later clip changes, scaling, and `LK_Ghost` body
replacement (PAL3 `0x436b40`; PAL3A `0x43f290` loads the wrapper and
refreshes action state without rerunning the radius initializer).
PAL3 checks generic NAV/object passability for the push; PAL3A checks the
displaced actor's clearance and published Y, including kind-51 blockers,
when live navigation is available. Running into an NPC does not
hit an NPC-shaped wall or invoke wall sliding: the run step is NAV-limited,
and the separate actor pass moves the party actor away if the sampled
positions overlap and the push destination passes NAV/object checks.
There is no swept actor test or second push attempt when that cell is blocked.
Native party roles start with a physical Y of zero, separate from the
sampled ground and published render height. For example, PAL3's accepted
push stores the physical candidate at `0x416386..0x41638f` and then publishes
the sampled height through `0x412230` without overwriting physical Y.
OpenPAL initializes the same split when loading party roles. Without it,
a loaded or newly spawned party actor could use rendered height for its
first contact, and subsequent successful pushes could amplify that false
height difference until the 3D overlap test stopped admitting the pair.
Beside the Q01/b fisherman (role 32), the former running-clip radius sent a
controlled contact into empty clearance-1 cell `(101, 362)`; the cached
radius sends the same contact into walkable cell `(100, 363)`. The retail
pair routine preserves the already-advanced position if the candidate is
rejected. This is a checked contact frame, not an end-to-end retail replay.
In a windowed OpenPAL replay of PAL3 slot 7, starting the run from the nearby
walkable contact position, the uninitialized physical Y rose from the
published 26.995 to 43.763 while the fisherman's stayed at zero. That exceeded
the combined radius of 42.171 before Jing Tian crossed. With the party pose
initialized, the same held input stayed on the approach side for 135
simulation steps at 60 Hz. The direct input from the exact save spawn was
blocked by terrain and did not reach the fisherman.

Tracked plot scripts or node waits suppress the entire overlap pass (PAL3
`0x422f03..0x422f11`, PAL3A `0x422e47..0x422e5a`). This is the same wait
registry used for encounter contact. Both titles also check the field input
state controlled by `RoleInput` before reading the wait registry (PAL3
`0x422ef2`, PAL3A `0x422e39`). Neither check depends on whether an actor has
active movement work. The gates let Jing Tian's scripted walk inside the Q01
pawnshop pass the clerk without being pushed back each frame.
PAL3's bamboo-grove Taoist sequence (`Q01/X`, SCE
procedure 1005) sends roles 11–13 running in parallel and later runs Jing Tian
to NAV `(118, 47)` beside role 12, without issuing `RoleOverlap`. A windowed
OpenPAL replay entered the native trigger from a staged save, reached that
exact XZ position, and returned player control with fast-forward off.

When the pass is enabled, it adjusts position without cancelling either
actor's work. For two source NPCs it pushes the earlier slot away from the
later one, regardless of which is moving. A nonzero `RoleOverlap` still
suppresses separation for that role. Each eligible party slot visits later
party slots descending before visiting source slots ascending. Both titles
require an active source's cached render-attachment result (`role+0x90`) in
both source-vs-source and party-vs-source pairs. The role draw helpers
(`0x412400` / `0x4105d8`) store the result of `gbActor::Attach`: a source
outside the six-plane camera frustum is ineligible, while a bounding box
that touches or straddles a plane is not rejected by that plane. This is
independent of presence and does not gate party-vs-party pairs or encounter
contact. Roles start with the result set; scripted action start also sets it
(`0x414fa8` / `0x412be2`). Inactive roles do not refresh it. OpenPAL updates
the cached result from the field camera and transformed model bounds after
the pair pass, including during plot waits, for the next scan. Ghost Hunt
uses the arena camera for the equivalent regular-ghost check.

Both titles read the scene category from SCN offset `0x72`. In type 2, PAL3 (`0x422f94`)
skips the party scan entirely; map-cell handling remains independent.
PAL3A (`0x423061..0x423110`) keeps party pairs and skips `b1 == 2` monsters
only in party-vs-source comparisons. Neither rule changes source-vs-source
pairs, terrain collision, or encounter admission. Independently, PAL3A's
manual movement commit (`0x4121b3` → `0x4210a0`) applies the same
height-dependent kind-51 admission used for separation. A step into such a
footprint can pass above or below the blocker even when its terrain
clearance fails; this does not remove the other movement height guards.
In a windowed OpenPAL3A replay of shipped `M10/2`, held stick input at
60 Hz with fast-forward off crossed node 6's footprint from higher ground
(`(223, 46)` through `(225, 46)` to `(226, 46)`). The lower approach
from `(237, 52)` slid along the edge in `(236, 52)` without entering
the blocked `(235, 52)` cell. Both approaches used temporary saves at
authored floor heights; neither used teleportation to cross the footprint.
Type 1 selects a separate retail scene bank but uses ordinary pair rules.
The map/block cache hit skips resource reconstruction, not the role and node
initializers (PAL3 `0x422a0c` → `0x41fa90`, PAL3A `0x42261d` →
`0x41e8a6`). Normal departure captures scene-keyed object records, which are
applied after reinitialization (PAL3 `0x569278` → `0x422c78`, PAL3A's
departure hook `0x10006d8b` → `0x42280f`). Ordinary NPC presence and position
reset to their authored values before entry scripts; claimed kind-24 pickups
stay claimed. A CPU-scene regression checks both directions on the shipped
PAL3 `Q01/B`–`BN01A` and PAL3A `Q05/Q05`–`N01` door routes, including a
second visit to the room. It exercises deferred loading and scene snapshots,
not live door input or entry-script execution.

On ordinary departure, both retail titles also record `(authored role ID,
low presence byte)` for kind-2 monsters whose SCN byte `+0x81` is zero.
The role initializers copy that byte into runtime `+0x12d` (PAL3 `0x417103`,
PAL3A `0x414d97`), and the departure loops filter on it (PAL3 `0x539219`,
PAL3A `0x523a53`). Reentry applies the matching map/block record after the
object records, using the first authored source slot with that ID (PAL3
`0x538ee5` → `0x422050`, PAL3A `0x523863` → `0x421da2`). This keeps eligible
defeated monsters absent without retaining their position, patrol state, or
animation. Flagged monsters and ordinary NPCs are not captured by this path.
OpenPAL saves these records separately from the current-scene checkpoint,
whose source-ordinal actor state still takes precedence on file load.
A CPU-scene regression follows the shipped PAL3 `M01/1`–`M01/2` and PAL3A
`M10/2`–`Q08/Q08` routes after encounter-owner retirement. It checks that
the defeated monster stays absent, its pose reloads from SCN, and an untouched
monster remains present.

In PAL3A Ghost Hunt, runtime state 4 skips boss slot 0 in the source scan
(`0x422e6d`). After scene actors
advance (`0x5180f2`), the pass compares regular ghosts in spawn order against
later slots in reverse order. Hidden ghosts leave the scan until respawn
(`0x5182ad`, `0x518239`); clamped ghosts and ghosts fading in or out remain
eligible. The arena's type-2 rule still excludes party-vs-ghost pushes.

Authored patrols advance independently of the player's input lock. A role
with active script-owned movement or animation still yields to that work,
but a retired movement slot does not suppress patrol. PAL3 `0x417d60` and
PAL3A `0x416171` change legs after a strict four-second pause, then move on
subsequent ticks through their non-wall-checked movement branch. Both games
flatten authored waypoint heights and traverse the same ordered polyline
in both directions. The patrol steering routines (PAL3 `0x413420`, PAL3A
`0x4117d2`) predict 36 units along the actor's current heading. They keep
that heading only when the prediction is less than six units off the route
and its segment tangent has a signed dot product greater than 0.5. Otherwise
they aim 36 units ahead of the physical position's projection along the
route, or test the terminal segment when that look-ahead leaves the route.
Arrival does not snap to the endpoint, so a role can pause past it. Movement
caps each 3D displacement at 18 units, bypasses wall checks, and updates
facing from velocity even on a zero-delta walking tick.

Patrol yaw updates must advance the existing entity transform's version.
Replacing it with a fresh transform can reuse the cached version, leaving
the walking animation visible at a stale position while the patrol advances.

Live frame-stepped runs in PAL3 M01/1 and PAL3A M18/2 matched the expected
planar displacement at 1/120, 1/60, and 1/30 seconds. Opposing arrows
resolved to Right and Up, a fresh diagonal kept run speed, and a 125 ms
step traveled 18 units rather than 25. On release the actor stayed put
while the camera followed. Both original keyboard replay fixtures also
passed against the shared input policy.

PAL3A also has a kind-49 occupied-cell branch. If the raw floor is
above the actor, it checks that upward difference; otherwise it checks the
absolute distance to the object's floor (`0x42a9fa`). Exactly 25 is accepted
if the cell also meets the actor's required clearance. Exceeding 25 rejects
the step and calls the placement routine on the current transform. The
object floor is the live object Y in positive odd phases with its floor flag
set; with that flag set in other phases it falls back to raw ground only at
clearance 2 or higher. Otherwise it returns zero. A bounded replay of 4,800
native cases verifies admission and the placement call, not downstream
placement.

PAL3A kind-49 moving floors seed passability from SCN `+0x60`. In mode 2,
odd and even activations use opposite signed velocities. Each motion callback
steps by `velocity * dt` before scaling velocity by the authored factor;
settlement clamps travel, consumes finite uses, and republishes occupancy if
the pass bit flips. Nonnegative link delays run from motion start, not
settlement (`0x42710b`, `0x43093c`). Shipped-asset tests verify live height,
the 25-unit limit and save restoration in M21/1, and overlapping linked motion
with a final pass flip in M17/4. The PAL3A ground sampler (`0x4213d7`) uses
raw terrain rather than an inactive object's floor; the destination-height
guard above still reads the occupied slot.
M05/3 and M17/2 use the full model bounds instead of shrinking the floor
by 1.5 cells. M17/2 fills the inclusive bounding rectangle instead of
rasterizing the rotated polygon (`0x42d3a3`, `0x42d5f8`); a shipped fixture
checks the four corners of the 45-degree floor at node 7.
PAL3A M09/2 kind-22 platforms shrink both axes by 1.6 cells (`0x42d348`).
Other PAL3A kind-22 platforms expand X and shrink Z by 1.5 cells, regardless
of model aspect. PAL3A M15/2 kind-23 gates use the inclusive rectangle
(`0x42d6d9`), as PAL3 does, although the shipped PAL3A M15/2 contains no
kind-23 nodes. PAL3A now retains its real scene key for live script navigation
and saved-record matching outside the moving-floor exceptions.
On scene restore, PAL3A keeps the saved floor position but republishes
clearance from the authored initial-pass bit rather than the last runtime
toggle (`0x52384e` → `0x42f813`). This was replayed with both combinations
of opposing saved and authored bits. The M17/4 node-8 fixture verifies
that the lowered floor stays lowered while its clearance closes again.
The native scene snapshot also preserves the phase and busy flag, but it
does not save the movement or delayed-link tasks (`0x5239d6`, `0x4346cc`,
`0x4346ea`). Reloading a mid-motion snapshot leaves the floor at its saved
height with its remaining uses unchanged. The retained busy flag rejects
another mode-2 activation (`0x427019`), even though there is no task to
finish the move. Native replay checked both busy and idle snapshots; the
shipped M21/1 test exercises a mid-motion save and reload.
Ordinary PAL3A idle actors do not ride kind-49 floors automatically: zero
velocity skips the ground movement pass (`0x410278` → `0x41040f`).
M05/3 live verification staged the actor on the moving floor after the
switch cutaway. The floor settled below the stationary actor; the next
arrow step sampled the new ground height. This differs from PAL3's kind-40
carry platforms, which explicitly move the rider.

PAL3A kind-0 ground triggers that link to kind-49 floors dispatch both their
bound procedure and a separate mode-2 link (`0x420955` → `0x42541e` →
`0x42fc1b`). An unchanged contact or a still-running instance of that
procedure suppresses redispatch; a successful contact consumes a finite use.
M06/2 node 11 runs procedure 1309 for the quake and sound, but the
procedure itself does not move the floors. The native link starts floor 1,
which starts the rest of the seven-floor chain through authored delays.
Each floor drops 1,000 units; the negative settlement parameter leaves its
clearance bit unchanged.
Yaobow handles these triggers through live NAV occupancy and persists their
spent uses instead of also calling the procedure through the legacy
rectangle trigger. Ordinary unlinked rectangle triggers are unchanged.
Live M18/2 verification covered node 19 → floors 18 and 33. Both moved
245 units and flipped clearance; a disposable reload retained their lowered
positions and the spent trigger while restoring authored clearance.
Live M18/1 also verified this on layer 1: Right contacted node 10 and
dispatched procedure 1304. Floor 2 dropped 145 units and closed. Reload
kept the layer, lowered floor, and spent trigger while restoring authored
clearance. Arrows and camera follow resumed without movement after release.
PAL3 kind-23 special mode 2 now starts the shared 8-second, amplitude-12
camera quake and eases the world rotation from its current value to the
authored integer X/Y/Z over five seconds (`0x4293e1..0x429495`). The rotation
retains its endpoint; the transient cue is not saved. The shipped PAL3 scene
packs contain special mode 1 (global switch) but no mode-2 fixture; this path
is covered by a native-backed synthetic test. PAL3A does not implement it.

The PAL3A kind-27 manual switch cutaway is scoped to the authored kind-49
links in M05/3 and M21/1 (`0x428bc8`, `0x42905a`, `0x42922f`). The switch uses
the low NAV-layer byte, plays the player action, and toggles and consumes a
finite use before focusing on the floor. After 1.5 seconds it dispatches the
link, then returns the camera and input to the leader after another 1.5
seconds; the floor can still be moving at release. The shipped M21/1 scene
test starts with manual interaction. Live M05/3 verified F, the cutaway's
input lock, arrow movement and camera follow after release, and restoration
of the switch and floor in a disposable save. A second F after reload reversed
the restored floor. A staged M05/3 idle actor did not ride the moving floor,
as described above. M21/1's switch and floor are covered by scene-level
tests; the shipped PAL3A archives contain its scene data but no `m21.sce`,
so a staged M21/1 adventure save cannot load through the normal script path.

Ordinary layer switches pair NAV rectangles by slot, project to the closest
destination cell, and test the actor's facing, not the requested arrow
direction (`0x41b6c0` / `0x41892e`). Releasing the arrows clears velocity
but keeps ground-control mode 3. The actor update checks that mode, not
velocity (`0x4121f3` / `0x410423`), so an idle, previously controlled
actor can finish the handoff. A control lock or a different controlled
actor clears Yaobow's ground-control state. Follow uses the new floor
in the same frame.

Live PAL3A M10/1 crossed paired rectangle slot 5 in both directions:
Left+Up transferred from layer 0 to layer 1, and Right+Down returned
after a fresh upper-layer reload. Both crossings landed at the projected
NAV cell centers, with camera follow and no release drift or layer bounce.

PAL3 and PAL3A share the preset orbit and 20-unit follow radius with gain 4.6.
In both games' fields, holding A/D rotates continuously in Yaobow instead
of using the originals' eased steps.
The original camera updates are `0x41c280` and `0x419a40`, respectively;
town follow raises the anchor and clamps XZ inside the
scene bounds. Scripted camera commands in both games update the same
orbit state as ordinary follow. `CameraFree` controls whether follow
runs, and `CameraDefault` reselects the leader and enables follow.
PAL3A's map-load preset (`0x4235ca`) leaves the follow flag unchanged,
so a cutscene that disables follow before loading a map keeps it disabled.
Adventure loads initialize the camera before the entry procedure runs.
The preset comes from the authored SCN scene type: type 1 uses the town
orbit and other types ordinarily use the field orbit. In PAL3A only,
type-2 M19 blocks `5a`–`5h`, `6a`–`6n`, `7`, and `8` select the close
mirrored preset 2 (`0x423603`). The preset first computes the entry eye,
then the loader stores the resulting forward XZ as an override for later
updates. Other PAL3A blocks clear the override after computing the entry eye.

PAL3 Q01/yn09a procedure 1002 uses `CameraSet` followed by a three-second
cosine `CameraPush` from radius 688 to 498. It continues to Q01/yn09 after
the tween. PAL3A camera opcodes 32–35 are not byte-compatible with PAL3:
they have one additional script operand, ahead of easing in bytecode order.
On the original PAL3A command path this operand selects the blocking task
list when positive (`0x43d721`) or the non-blocking list otherwise
(`0x43d754`). Both branches issue the same task at `0xf72c40`. PAL3A opcode
360 has no extra flag and always registers on the blocking path. The native
PAL3A scheduler (`0x43af1b`) can tick a non-blocking tween on its issue frame
after bytecode runs, but doesn't tick it if the procedure returns that frame.
A blocking tween first ticks on the next frame. Yaobow keeps PAL3A tween
registrations on the issuing procedure and drops them when it ends or its
scene is replaced. `CameraSet` and `CameraDefault` clear the issuing
procedure's detached camera registrations (`0x43d787`). PAL3A quake
(118) always blocks and, like PAL3, encodes amplitude before duration.
The original PAL3A handler (`0x440609` → `0x41a868`) registers M06/2's
authored amplitude 30 and duration two seconds.
The PAL3A M14/3 and M14/2 NAV triggers bind procedures 1006 and 2002
at SCN node offset `0x88`; PAL3 uses offset `0x80`.
In the live M14/3 → M14/4 transition, procedure 1006 keeps follow disabled
and its blocking two-second `CameraMove` takes 20 updates at 0.1 seconds
each, starting on the frame after issue. M14/2 procedure 2002's detached
1.5-second `CameraMove` takes 15 such updates while actor path commands
run. Its later opcode 173 displays the same actor emotion mark as opcode 72
but does not register a wait (`0x43f4d4` versus `0x43f47d`). The two operands
are mark ID then role ID in both forms.
PAL3A adventure role slots 0–5 load models `101`–`106`, not the PAL3
mapping (`0x40a1f3`–`0x40a253`, `0x40a39c`). In M14/2, role 1 needs
model `102`'s held `j26` animation to release the cutscene's action wait.
The later detached `CameraPush` reaches the authored radius of 424
in 150 updates of 0.1 seconds, with dialogue still pending. Its endpoint
matches the preceding `CameraMove` eye and `CameraWag` angles. Live arrows
again move the controlled role with camera follow after the procedure ends.

### PAL3 / PAL3A deployed bridges

Kind-19 activation (`PAL3 0x42594a`, `PAL3A 0x42815f`) queues a pass-state
write after the deployment animation. The live grid uses the same footprint
before and after the write: raw-blocked cells under the bridge become
walkable only at deployment. Yaobow reapplies this state when restoring a
settled bridge. PAL3 M01/1 was crossed with arrows after activating plate 10,
then crossed back after reloading an opposite-bank save. No kind-19 records
were found in PAL3A's shipped scene archive.

### PAL3 / PAL3A linked switches

Kind 23 has an object-local navigation pass bit, separate from the type-37
global switch. If the first authored parameter equals 1, mode-2 activation
copies the new switch state to the pass bit immediately (`PAL3 0x425c63`,
`PAL3A 0x428654`); a manual switch does so at CVD completion
(`PAL3 0x429414`, `PAL3A 0x42bee7`). Yaobow restores the published bit,
not the in-progress manual switch's requested state. The original PAL3
M15/2 links 7→6 and 11→10 exercise the change. On macOS, F opened both
gates and arrows entered their previously blocked footprints before and
after a disposable save/reload. The shipped PAL3A scene archive contains
no kind-23 records.

PAL3A M07/1 uses a different path. In the shipped SCN, kind-33 nodes
4/11/13/17 link to kind-8 nodes 3/8/12/16 via offset `0x150`
(`0x42fc1b` reads runtime `+0x57c`); PAL3 stores the equivalent field at
SCN offset `0x148`. Yaobow decodes each title's field. The kind-33 dispatcher
(`0x429887`) accepts new grounded contact in mode 0, walks the role to
the plate and lowers it five units over two seconds with cosine easing
(`0x4318d4`). The plate supplies a floor 24 units above its live position
(`0x42ab3a`). The link activates kind 8 in mode 2 (`0x4263ce`), which
removes the selector footprint, translates the model at the authored
rate, and republishes the footprint before the bound procedure runs
(`0x437134`, `0x434848`). These four selectors travel seven units
along Z at 15 units per second; they are not F targets. PAL3A's
initial registration (`0x4206ba` → `0x42e934`, unpacked handler
`PAL3Aunpack.dll:0x10005d71`) writes pass state 1 for kind 8, unlike
PAL3. The selector still owns its footprint: ordinary admission
(`0x4210a0`) requires raw terrain clearance as well as that pass bit.
Shipped-asset tests cover walking onto plate 4, each contact-to-procedure
sequence, restored one-use plates, and the platform's separate scripted
`ObjectMove` and restoration.
PAL3A SCE 188 focuses a point (`0x44159e`); 189 refocuses the controlled
role (`0x441606`). Both set adventure input only for operand 1
(`0x41c283`), independently of the camera's follow flag. M07 procedures
1301–1304 use these two commands around the platform move. In live macOS
play, arrows walked onto plate 4 without F, procedure 1301 moved platform
6 by `(625, 0, 8.3)`, and arrows and camera follow resumed afterward.
A disposable save/reload preserved the moved platform and spent plate.
Live arrows also activated plates 11, 13, and 17 on one disposable save
lineage. Platforms 10, 15, and 19 reached the endpoints encoded by
procedures 1302–1304, and arrows and camera follow resumed after each
procedure. After staging that save at the M18/1 upper approach, the
collapse and reload preserved all three M07 platform poses, the spent
plates, and inventory.

PAL3 kind 42 is not the kind-28 timed hazard. A successful manual approach
reaches object work state 1 (`0x42995f`), clears the current dialog, and
opens overlay mode 7 (`0x4a4fc0`). Its selection callback leads through
`0x4b2750` to PAL3 save-slot lookup. All 94 shipped PAL3 kind-42 records
use `+2`, including M01/1 nodes 23/24; all 156 PAL3A records use `+`.
These are save points, not poison or dispel targets.

PAL3A mode-1 dispatch (`0x42a053`) first checks readiness, current layer,
distance strictly below 600, and a path predicate (`0x42e593`). It queues
an approach stopping 48 units short, task 19, then work state 1. Task 19
(`0x4314bd`) rejects when the native transform distance to the flattened
target, minus half the larger horizontal box extent, exceeds 108. A rejection
clears queued work and displays `outdist`. Acceptance publishes work state 1;
the object update (`0x42c840`) clears it and opens window 4, overlay mode 6.
The load callback reaches the slot reader (`0x49fad5` → `0x4a24f4` →
`0x522a3f`). Bounded native replay verified the inclusive completion cutoff,
queue disposal, and overlay state with model bounds and UI calls supplied.
This identifies the original behavior; it does not add an in-game save
overlay to Yaobow.

**Terrain poison.** PAL3
`0x41ec01` and PAL3A `0x41c880` read byte 5 of the controlled actor's
current-layer NAV cell using a fixed 12-unit grid. They arm a new effect
only if its mode differs from the current mode. Ordinary terrain does not
clear an active effect.

| NAV tag | Mode | First hit | Subsequent damage |
| --- | --- | --- | --- |
| 10 | 0 | Leaves half current HP, rounded down | 1 HP |
| 6 | 2 | Deals 50% of maximum HP | 50% of maximum HP |
| 13 | 3 | Deals truncated 5% of maximum HP | Truncated 5% of maximum HP |

Both originals target only the controlled party member and clamp HP to
at least 1. Mode 2 truncates *after* subtracting the percentage. The first
hit permits a voice cue; subsequent hits do not. Native tick replay
(`0x40c30b` PAL3, `0x40bdef` PAL3A) confirms that repeat damage is due
at four seconds even while stationary. The timer resets to zero on a
repeat, and the effect expires at 1,200 units of accumulated XYZ travel,
not displacement from the starting point. Both originals serialize the
active mode, previous position, accumulated distance, and damage timing
(PAL3 `0x53802e` / `0x538730`; PAL3A `0x522d17` / `0x523391`).
Yaobow implements the shared NAV sampling, damage, distance expiry,
active-state persistence, and elemental remedies. A remedy targets the
character carrying its matching field condition; curing a nonleader does
not stop the leader's effect. On a leader change, the originals switch to
the incoming character's field condition without replaying the first hit
(PAL3 `0x40e80d`; PAL3A `0x40d655`). The PAL3 battle setup reads a separate
poison record (`0x4ed3d8`), so terrain exposure does not seed battle poison.
Both originals tint all three field HUD portrait variants, not the HP
gauge or a poison badge (PAL3 `0x45224c`; PAL3A `0x45855b`). Modes 0, 2,
and 3 use RGB `52b66b`, `399aad`, and `de7531`. Below 25% HP, PAL3 divides
red by four and green and blue by five; PAL3A multiplies each channel by
0.6 and truncates. Yaobow matches both rules and uses the native pickup
text presentation for the localized `p0`/`p2`/`p3` notices from
`lang.txt`. Reentering the active mode does not repeat the notice.

Native replay of `0x410470` (PAL3) and `0x40f0c2` (PAL3A) confirms that
a nonzero field byte 25 suppresses the character's poison mark and
notice, but the active terrain damage still starts. The original single-
and party-target adventure item paths copy the low byte of item condition
25 into that field (`PAL3 0x49e222`/`0x49e360`, `PAL3A 0x498022`/`0x49813b`).
Of 408 PAL3 and 501 PAL3A shipped item records, only PAL3 ornament 8152
and PAL3A ornaments 8147/8158 have a nonzero condition 25; none are
usable through those item paths. Menu equipment installation instead
recalculates stats (`0x46a845` → `0x40be80`, `0x46c41f` → `0x40b99c`).
Native replay with those ornaments in either accessory slot left the
field record unchanged, so Yaobow does not grant field immunity from
equipping them. PAL3A battle entry (`0x4df2ff`)
and settlement (`0x4df791`) both use a separate combat flag record;
native replay confirmed that neither depends on nor alters the terrain mark.

Shipped PAL3 fixtures include M06/3 `(74,139)` for tag 10, M18/1
`(149,286)` for tag 6, and M20/1 `(153,211)` for tag 13 (layer 0,
NAV coordinates). The installed PAL3A archives contain none of those
three tags in their 273 NAV files, even though its executable contains
the same activation and tick logic.
In live PAL3 M06/3, a Right-arrow approach reduced the leader from 88
to 44 HP; staying still then cost 1 HP. Reloading the earlier active
save restored 44 HP without firing the first hit again. Frame readback
also confirmed the green mode-0 portrait tint and localized pickup-style
poison notice on that route.

### PAL3 / PAL3A adventure jump reference

**F** and **Space** are aliases for one field interaction in PAL3 and PAL3A.
A simultaneous press dispatches once; OS key repeat is not a fresh press.
An edge used while dialogue or a menu owns input is not reused when the
field regains control. These checks were verified offline; real keyboard
and mouse input across those transitions has not been captured.
A fresh press checks NPCs first; when no NPC qualifies or the selected NPC
is in control mode 7, it falls back to objects. A selected kind-2 NPC or
an NPC with no script procedure normally consumes the press. PAL3A kind 5
can start its NPC approach without an SCE procedure. The port clears the
interaction at contact without switching screens. Retail's kind-5
[selector 16 branch](pal3_windows_verification.md#switchrs-factory-audit)
creates no screen, and the surveyed PAL3A scene archive has no kind-5 roles.

The keyboard NPC selector ranks eligible targets by 3D center distance,
keeping the first on a tie. It accepts the nearest only if center distance
minus the target's initial role radius is at most 54 units. Scene NPCs must
be on the same NAV layer. Outside the close exemption (strictly below 24
units in PAL3 or 72 in PAL3A), the selector requires a facing dot above
`0.87` and an unobstructed line on the live NAV grid. At PAL3's Q01
`xn01a` inn, the counter blocks the tested customer-side approach even
inside the former 100-unit cutoff. Behind the counter, the same innkeeper
can be selected; farther away on that side, facing him matters.
In offline retail replay, PAL3 (`0x4230d0` / `0x419ef0`) and PAL3A
(`0x423209` / `0x41794d`) both admitted equality at the final 54-unit
cutoff, but not equality at the close exemption or facing threshold.
The party-slot checks (`0x41a070` / `0x417a91`) use a 96-unit close
exemption and do not run the scene-NPC NAV line test.

The normal retail object selectors (PAL3 `0x420cd0`, PAL3A `0x420d00`)
check a 435-unit outer range and require a facing dot above `0.87` at
96 units or farther. They compare the role frame with each object's XZ
origin at Y=0. Only the nearest eligible candidate is tested against
`distance² - model_radius² < 10000`; a model-less target at exactly
100 units is rejected. A failed cutoff or approach does not retry a
farther object on the same press. PAL3A's alternate selector mode has a
separate cutoff and is not used for normal field interaction.

The keyboard bit (`0x02`) is computed at object initialization from the
authored kind byte (SCN `+0x48`), not read as a separate authored flag.
PAL3 computes it at `0x422430`; PAL3A's `0x4221cb` calls the installed
`PAL3Aunpack.dll` classifier at `0x10006e40`. The selectors require that bit,
nonzero live active and remaining-trigger bytes, and a matching NAV layer.
The separate contact bit (`0x01`) is not keyboard admission.

| Title | Keyboard kinds in the installed build | Shipped SCN census |
| --- | --- | --- |
| PAL3 | 11, 12, 14, 15, 16, 19, 20, 23, 24, 26, 27, 41, 42 | 533 scenes, 4,958 objects; all listed kinds present |
| PAL3A | Same set plus 2, 45, 50, 55, 57, 58, 59 | 367 scenes, 5,106 objects; kinds 11, 12, 19, 23 and 50 absent at load |

Both titles route a selected kind 14 through a special NAV-cell branch
instead of the generic object action (`0x417ac0` / `0x415e05`). The port's
explicit ladder candidate is kind 15; some kind-14 content already has
separate contact behavior, which is not proof of manual parity. Kind 42
uses the save-point flow described above and is not in host keyboard
ranking. PAL3A kinds 2, 45 and 55 have distinct manual branches
(`0x425565`, `0x4269da`, `0x427266`). Kinds 57 and 58 go to generic
procedure lookup and all eight shipped records have procedure zero.
Kind 59 can enter ranking, but its handler at `0x426863` rejects
keyboard action mode 1 and requires mode 2. A selectable target need not
perform a manual action; it can still occupy the one selection slot.

PAL3 kind 12 is a field barrier. The keyboard action compares the
controlled party slot against the SCN integer at `+0x4c`; merely having
the required member in the party is not enough. Wrong roles get the
shipped `cantopen` notice. With the correct role, the handler requires
physical distance below 600 and a clear live NAV ray (ignoring the
barrier's own footprint, not terrain or other objects); failures get
`outdist`. At horizontal distance below 37 it starts role action `c07`
immediately; otherwise it approaches first. The target offset is 12
units, except slot 2 uses the cached model radius (`0x425581`–`0x425759`).

After the strike, PAL3 plays the authored role's break cue and runs the
CVD at double speed or stops the `+0` poison-fog emitter from looping.
The object still blocks the path until the CVD finishes or particle
group 0 empties, then the native footprint write clears collision and
the object becomes inactive (`0x42837f`–`0x42844e`, `0x4bd900`,
`0x4bd990`). The saved inactive flag also removes the footprint on
reload (`0x42ba4c`). The shipped `M01/2` wood barrier uses slot 0;
`M16/5` object 20 is poison fog and uses slot 1. PAL3 has 166
kind-12 records, including 30 `+0` fog records. PAL3A has a dormant
kind-12 handler (`0x427c06`) but no shipped kind-12 records. Its kinds
2 and 45 check a linked object, and kind 55 uses an action/approach
check; none inherit PAL3's party-slot gate.

PAL3A kind-20 script triggers now compete with other field objects on a
keyboard press instead of using the early 50-unit sphere/AABB test.
Using the shipped `Q07/n04` records at controlled layer-0 poses facing +Z,
retail and the port select node 3 at `(1.5, 1, 0)` and select nothing at
`(1.5, 1, 145)`. The old AABB predicate admitted both poses and returned
procedure `5031`. This change preserves the port's existing procedure
handoff and does not change PAL3's AABB path. The comparison is offline;
physical-input reachability of the test poses was not established.
The port also admits legacy item triggers before ranking, including kind
33, which has the native contact bit but not the keyboard bit. Port
keyboard candidates still list kinds 5 and 29, which have no native
keyboard bit; individual host/contact gates can suppress those routes.

PAL3 kind-24 pickups and kind-41 loot
containers queue a direct walk toward the authored object position
(`0x425f33`, `0x426ba0`, `0x42ee39`). A blocked step retires the walk and
continues the action queue (`0x42f6de` through `0x42f793`), rather than
cancelling the reward or requiring a path to the endpoint. The host checks
the live NAV predicate (`0x421020`) before committing the position instead
of relying on legacy floor-filtered clearance alone. In 璧山 (`M01/1`), the approach to 草鞋
(`XA`, object 15) can otherwise enter cell `(213,123)`, whose live clearance
is zero, and strand the actor after granting the item. The reward settles
once, after any container animation. Colored chests, switches and transports
still use their route checks. The jump control is separate from interaction selection.

Right-click a landing point from an authored jump zone to jump in PAL3 or
PAL3A. Yaobow also accepts a fresh **J** press in an authored zone as a
keyboard convenience: it jumps in the controlled character's facing direction
up to the native 168-unit cap. Physical right-click and ImGui clicks are
admitted when the field owns the pointer.
Yaobow implements the normal same-layer field route, not the originals'
separate runtime override. The jump owns movement until landing recovery;
agent saves return 409 during traversal.

- **Admission:** The pointer dispatchers (`PAL3 0x41e2d7`, `PAL3A 0x41bec7`)
  require an initial press in the secondary mouse input slot and a world pick
  on the controlled actor's current navigation layer. In normal mode 2, the
  live occupancy slot under the actor must be kind 44 in either game; PAL3
  also accepts kind 38 (`0x41ee60` versus PAL3A `0x41cae9`). A separate runtime
  override bypasses the zone gate and the landing ray, but not the pointer or
  layer checks. Both override bytes start at zero. PAL3 has two direct
  readers and no direct writer; PAL3A's only direct writes are a subgame
  clear (`0x515f70`) and two restores (`0x5160e9`, `0x516219`). With no
  verified gameplay path that sets the flag, Yaobow leaves it unwired.
  PAL3 M01/1 and PAL3A M16/3 both contain authored kind-44 zones. The PAL3
  slot-5 save position `(497.05197,121.000046,-934.40186)` is in M01/1 but
  about 553 units from the nearest authored kind-44 cell `(213,110)`.
  Near that cell, active kind-24 pickup `XA` (object 15, item 83001) is about
  178 units away, outside the native interaction range for its model. Neither
  F nor Space selects it or starts walking. Use J or right-click to jump
  when the character is in the zone.
- **Walk versus jump at gaps:** Retail PAL3 sends left clicks to the pathfinder
  (`0x413010` → `0x412d90` → `0x408460` on the same layer). Keyboard input
  sets directional velocity (`0x414980`); the wall handler (`0x414350`)
  filters candidate steps through the live walk predicate (`0x421020`).
  Isolated execution on the shipped Bishan (`M01/1`) terrain admits the
  approach `(241,160)` and landing `(239,170)`, but rejects the intervening
  band: at `(240,164)`, walk clearance is zero even though the second NAV
  byte is 1. An active kind-44 jump zone with its pass bit set still cannot
  make that cell walkable. Yaobow picks the landing but cannot route a mouse
  run across the gap; right-click lands there. PAL3A `M16/3`
  has the same distinction from `(12,174)` to `(13,181)`. The separate
  Bishan pressure-plate bridge at `(183,49)` does admit a mouse route
  across it once deployed. That does not guarantee a click on the deck
  itself: in Yaobow, aiming from an oblique east-bank view at the live floor
  of `(183,49)` (`Y=130`) selects the static ground mesh below it (`Y≈0`),
  and the route ends off the deck. Retail's ordinary picker calls its NAV
  mesh ray routine (`0x41ea96` → `0x4031d0`) before the actor-height fallback;
  a matched retail deck click has not been verified.
- **Bishan lotus pads:** The reproduced approach is layer 0 cell `(239,211)`,
  not the jump gap or pressure-plate bridge above. A mouse ray aimed at the
  walkable pad cell `(238,215)` at `Y≈116` instead hits the static NAV mesh
  at `Y≈0`, past the pad. Directional movement and route admission already
  allow the pad. Yaobow now checks for a closer live walkable floor near
  the actor's height when the ordinary mouse pick lands outside walkable
  NAV or far below its live floor. Valid mesh picks, NPC/object clicks, and
  the jump ray are unchanged.
- **Landing:** Setup (`PAL3 0x414a30`, `PAL3A 0x412832`) caps the requested
  **3D displacement** to 168 units before sampling the landing surface.
  Picking uphill or downhill therefore shortens horizontal reach even when
  the horizontal distance alone is below the cap. The landing ray (`0x4218b0`
  / `0x421820`) is not an ordinary movement visibility test. Its ordered
  Bresenham scan includes the source, excludes the intended endpoint, and
  stops at the first cell that fails the jump-fence predicate. A kind-44
  occupant satisfies that predicate even when terrain alone would fail it.
  Each scanned cell that also passes the ordinary walkability predicate
  replaces the fallback. The two endpoints are checked separately; failure
  uses the fallback cell center and its floor height. Local replay exercised
  605 native rays per game with stubbed cell predicates, covering all octants,
  same-cell targets, blocked endpoints, and intermediate fences.
- **Actor work:** The original requests action 4 (`c04` in PAL3, `c05` in
  PAL3A, where `datascript/action.txt` maps `ACT_JUMP` to `c05`). It plays
  takeoff at 4x and waits for `holds` or a timeout before integrating the arc.
  Airborne work can
  pause the clip at `hold` without pausing motion. Both games use gravity 490
  and a 50-unit launch-height constant. The integrator advances position
  before subtracting gravity, and after the apex it snaps to the landing
  point only once Y falls strictly below the target floor. It then plays out
  the landing animation at 2x before returning control (`PAL3 0x415a55`,
  `PAL3A 0x4135f4`). This is separate from opcode 74 scripted climbing.

  PAL3A registers opcode 74, but no installed script uses it. The original
  descriptor initializer (`0x43b569`) and operand reader (`0x43ce3b`),
  with command dispatch disabled, checked instruction boundaries in all
  316 candidate procedures across 34 SCE files (1,960 procedures total).
  Apparent opcode matches in raw bytes were operands, not climbs.

### PAL3 M15 carry platforms

Walk onto a kind-40 platform to board; `F` is not needed. The original
controlled-role update (`0x423085` -> `0x420b40`) dispatches the active object
from live NAV occupancy. The kind-40 handler (`0x4269cb`) queues a boarding
walk, an eight-second cosine ride, a footprint transfer and a dismount walk
to the opposite layer's authored exit. The rider follows the exact platform
pose during the ride. The original keeps source-layer occupancy until the
ride finishes, and occupied kind-40 cells sample the live deck height.
The ride callback (`0x42f542`) reads the controlled actor on every tick.
If control changes mid-ride, the next pose write goes to the new leader;
the old one stops following. Both boarding and dismount issue straight work
to the leader at task start (`0x42ee39`). Their update callback (`0x42f5b5`)
polls the current leader and retires the walk if an incoming idle actor
has no work4. A staged change during boarding advances to the ride without
moving either actor that tick; during dismount it releases input and leaves
the settled platform in place. Native replay and shipped M15/C1 fixtures
cover staged idle replacements in all three phases.

The original queues input disable before boarding and enable after dismount.
Task 8 (`0x42ec7e` → `0x41e720`) changes the adventure input counter, which
the keyboard dispatcher checks before its leader-cycle branch (`0x41d9ae`
before `0x41dc06`). Native replay reached the switch branch with input
enabled, but not during the carry lock. The ordinary leader setter
(`0x40e5f0` → `0x4181e0` → `0x4142e0`) clears the incoming actor's work4
and velocity before assigning control. Both setter branches did so with
work4 preseeded; preserving that work across a normal leader change is
not expected. These checks do not imply a shipped scripted interruption.

Both kind-40 walks pass `(0, 0)` to `0x42cb70`: per-step walkability and ground
updates in the type-2 task are disabled, but work4 still validates and samples
the final snap. On M15/A, the upper dismount starts outside the destination NAV
grid and crosses onto it at deck height. Applying ordinary player collision
to those steps strands the rider on the platform.

Native CPU replay checks activation and queue arguments in both directions
with queue insertion and ground lookup stubbed, plus the actual ride task
and rider-pose publication. Shipped-asset regressions cover both directions
on all four M15 platforms, including the M15/A grid boundary. Live arrow input
verified both M15/C1 object 37 directions and the M15/A ascent into its
authored story scene.
The camera follows and agent saves return 409 during traversal.

The original snapshot admits kind 40 (`0x42c3a0`) and copies its live layer
into the saved SCN record (`0x5392c0`); both routines were replayed for each
layer. All four shipped platforms leave the trailing saved-pose override
clear. Yaobow stores settled layer changes separately from `ObjectMove`
positions, and rebuilds the deck height and destination footprint when a
fresh scene is restored. A shipped M15/C1 save round-trip verifies both
layer states. A live M15/C1 run saved after the ascent, loaded a separate
lower-layer save, then reloaded the upper save and rode back down.
No kind-40 nodes were found in the shipped PAL3A scene data.

A disposable PAL3 save lineage also linked M11/1, M15/C1, and M06/3.
Frame-stepped arrows crossed the M11/1 layer boundary with camera follow
and no drift or layer bounce after reload. The M15/C1 ascent rejected
saving in motion and restored the upper deck after loading a lower save.
Entering poison with Right in M06/3 showed the notice and portrait tint,
dealt the first hit and a stationary repeat, and restored the active
effect without a second first hit. The final save retained the upper
deck state, prior M01 mechanisms, and inventory. Scene approaches were
staged in disposable save copies.

### PAL3 pressure plates and linked bridges

PAL3 kind-29 pressure plates use the same mode-0 live NAV contact dispatch
as carry platforms (`0x420b40` -> `0x424c20` -> `0x426273`). The original
checks the authored party minimum, then admits a grounded actor up to
36 units from the center. The accepted work queues approach, animation,
a seven-unit descent over 2.5 seconds, and linked activation. On verified
live grids, Yaobow no longer treats these plates as `F` targets. Maps
without a verified live grid retain the previous interaction fallback.
No kind-29 records were found in the shipped PAL3A scene data.

The shipped M01/1 regression checks weight rejection, contact activation,
and deployment of bridge 11; the M01/M10 geometry fixtures check the
deployed bridge connects to the bank. In a single isolated M01/1 adventure,
`F` opened chest 14 and granted its five items exactly once, then arrow
contact on plate 10 deployed bridge 11. Stick input crossed the deck and
stopped on release; after saving and reloading on the west bank, it crossed
back with the camera following. A right-click jump in the same adventure
rejected an airborne save and restored arrow control after landing. The
harness staged the approaches with teleports, not a continuous walkthrough.

### Experimental PAL3 story combat

`YAOBOW_PAL3_COMBAT_TRIAL=0` opts out of PAL3/PAL3A combat (`CombatBoss`
handoff and world encounters). Combat is enabled by default. A **limited windowed story round trip**
has been validated using an isolated, overleveled checkpoint, not a natural
walkthrough or balanced-playability test. B06 retains its native offensive AI
and spells 207/215:
actual casting poses, authored effect clocks, MP costs, wind/fire poison
and accepted-turn poison damage are integrated. Unsupported profiles still
stop explicitly rather than becoming physical-only enemies.
Finite-round caster encounters capture settlement without waiting for enemy
casting to drain, as the original terminal selector does. The basic trial
freezes the arena at that boundary, so pending spells cannot mutate the staged
result; it does not claim native cast-to-ending rendering or cancellation parity.
Must-fail encounters now enter the trial with finite round limits. At the
limit, new turns stop and the terminal stays `Fighting` while living enemies
remain; pending effects can still drain. Enemy defeat still selects victory,
and party defeat still selects defeat. The shipped PAL3 M25 proc 1004 now
verifies the exact scripted phase-4 handoff: `CombatNotGameOver` at 1618,
`CombatBoss(738)` at 1645, `GetCombat(local 0)` at 1673; victory and defeat
both release the script, with defeat returning false without Game Over.
Party members entering combat
at zero HP now retain a disabled, revivable actor and display the native dead
pose instead of blocking battle preparation; revival restores their live idle.
Ordinary surprise openings spawn the caught side facing away. This changes
only the initial pose: melee returns, guard, casting, and formation or ending
restoration use the actor's normal battle facing.

Player HP-spell arithmetic now matches 756 original-dispatcher actions using
nine shipped single/dual-element records, all five party source slots, three
levels, four RNG seeds and seven source formation values. The native case-2
party branch uses `1 + 0.05f32 * level`, not the enemy branch's
`0.1f32 + 0.05f32 * level`. Signed formation bonuses and counter-element
reductions follow variance, with integer truncation at each step.
The owned party HP-effect path now runs this arithmetic, with battle-entry
formation and a battle-local copy of learned spells rather than exploration-state
mutation. Admission rejects unowned/unusable spells, insufficient raw MP,
unsupported effects/equipment/bosses and wrong-side targets before mutation.
Another 240 original-dispatcher actions verify that use credit increments once,
saturates at 255 and does not immediately promote proficiency. Cost is paid
once even with disabled or invulnerable targets; disabled targets still consume
damage-variance RNG. Original catalog initializers supply pointer-free spell
IDs; actor stats, owned/rank/use bytes and presentation leaves are controlled.
The complete Rust effect path matches all 996 actions for HP/Qi/MP, RNG and
rank/use credit. These traces use controlled x87 `037f`, not natural
Windows/device acceptance.
The dispatcher maps `0x105` to `0x4f1070`, including party use credit, and
`0x104` to `0x4f1420`. Earlier direct `0x4f1420` effect controls do not establish
`0x105` dispatch or party proficiency.

Owned party commands now use the shared preparation and authored presentation
queue. Party proficiency bytes are zero-based; original `0x4f76c0` returns
rank plus one, making raw rank three immediately ready. Party casts select
`z06`, not the enemy `x1`/`x2`/`x3` poses. Another 1,000 original preparation
controls and 960 single-update timed-callback controls match queued commands.
Only the effect timestamp pays cost and credits a use; interrupted preparation
does neither. These callback controls count/stub the effect dispatcher, which
is independently covered by the complete HP-effect traces above. A disabled
flag alone does not reset preparation; actual death's HP transition resets its
meters, while preparation observes the native interruption/terminal gates.

Forty original settlement controls verify that victory publishes spell uses
even for KO'd casters and without a reward group. Rank promotion requires a live
caster and a reward group; defeat retains exploration magic unchanged.
Settlement stages and atomically commits the battle-local book, preserving
save round trips. The controlled saved-record elemental arrays store uses at
`+0x518` and ranks at `+0x548`; battle-local arrays instead use `+0x3d8` and
`+0x408`. The player spell menu is enabled only in the opt-in experimental
combat trial. Player status/skill execution is wired; kind-3 revival spells
`318`/`328` select dead allies in both titles. Unsupported player spell
resource modes and fully rendered player casting acceptance remain gated.

Spell-selection UI research has also exercised the original panel initializer,
13 panel/list/tab widgets and six tab-selection states with controlled widget
leaves. Forty catalog controls cover 446 owned rows across all five roles:
groups are water, fire, thunder, wind, earth and mixed; ownership holes are
compacted when mapping a visible row back to its spell. The columns display
the name, raw MP cost (`%2d`) and one-based rank/use count (`%d/%02d`), not
proficiency percentage or discounted cost. Original affordability/enabled
checks run in these neutral-actor controls.

The original root caller `0x517b30` places the 249x206 magic panel at
`[2,278,251,484]` in the 800x600 canvas. Another 65 original list/selector
events and 30 target-task handoffs exercise `0x51a930`, `0x4dcf80`,
`0x4f7500` and `0x4dee80`: event 1006 updates the hover description, while
1007 activates a row and hands opcode `0x105` plus the owned spell ID to
target selection. Hover descriptions use the text after the first `$`.
Forty-eight original target configurations verify single-target mode
`0x11`, group mode `3`, default selection and the final eligibility mask.
Single spells use initiative priority before the HP fallback; group spells
skip priority. Group masks are independent of their default anchor's
eligibility and exclude disabled, removed and invulnerable targets under
the controlled ordinary-actor flags.
The trial now carries the whole selection mask into initiative markers,
scene labels and enemy-status rows instead of displaying only the group's
anchor. Original `0x4fd657..0x4fd6c3` writes controller flags `0x112` and
`0x118` for every masked actor; 48 target configurations and their zero-mask
clearing controls verify these writes with controlled controller storage.
Four-viewport real-art tests check both group markers, changed eligibility
independently of the anchor, and confirmation/back cleanup. The real-asset
CPU host also renders both group targets' labels at four viewport sizes
before the existing owned-cast/effect/settlement/save round trip.
This fixes label/initiative routing, not the `0x112` model-material pulse:
its native lighting-replacement and two-pass transparency backend remains
unimplemented, as do full native modal/widget ownership and GPU acceptance.

Another 84 original `0x50a0ca..0x50a15d` controls execute the pulse,
effect selection, `gbRenderEffect::SetVariant` and `0x536fc0` model wrapper.
They verify equal RGB components, ordinary/two-pass effect dispatch and a
null effect when selection is clear. The wrapper forwards the effect to
virtual slot `0x10`, which the original actor vtable identifies as
`gbActor::Attach` (`0x10003200`), not its later `Render` callback.
This is not evidence of a delayed persistent material assignment.
The caller writes only three floats and leaves the
adjacent fourth stack DWORD unchanged. Both packed effects declare
`VECTOR specular`; the setter passes byte count `-1`.
The original effect runtime is embedded in `gbengine.dll`, not an
unavailable external D3DX DLL. Another 36 controls execute its
`0x100722a3` setter, handle resolution, typed copy and dirty bookkeeping:
controlled float4 reflection copies the adjacent stack DWORD as alpha,
while float3 copies only RGB.

Subsequent research executes the embedded original compiler, serializer,
reflection and effect runtime on both shipped effects and `default.gbf`.
Ten original shader-state CRT initializers must run first: omitting them
misdispatches the shader assignment. Both specular parameters reflect as
one float4, 16 bytes. Another 36 coupled controls run the original pulse
and setter against these compiled effects, then verify the exact RGBA
uploaded to vertex constant `c4`. All three compiled vertex shaders move
all four components from `c4` to diffuse output `oD0`. The adjacent stack
canary therefore reaches shader alpha; the probe does not establish its
natural caller-stack value. Assuming alpha one remains a deliberate
replacement policy, not recovered native behavior.
These controls also execute the actual actor `Attach`: visible controls
forward the actor and selected/null effect to the definition's submission
method; a culled control returns before submission. Bounds, visibility
and definition submission are controlled leaves, with shadow attachment
disabled. Effect passes execute separately against the submitted effect;
this does not yet reproduce the native render queue and mesh drawing.

Follow-up probes execute concrete MV3/MSH definition submission, original
render-record allocation and empty-light-list population in 36 controls.
MV3 `0x10009b20`/`0x10009ea0` forwards the selected effect to every material
group, retaining each group's texture-array pointer and packed
frame/mesh/group key. Clearing selection returns to ordinary effect lookup.
MSH `0x10008df0` ignores the supplied effect: applying the same highlight
override indiscriminately to both formats would not reproduce this path.
Another 48 selected MV3 render setups execute the actual actor/definition
callbacks and per-material parameter preparation. Actor opacity is read
at draw time, but does not scale the selected shader's specular RGBA.
These controls use synthetic definition/material/motion records and
controlled visibility, not native asset loading or vertex generation.

Six original dynamic-buffer draw controls and 12 complete
`gbSceneGraph::End` (`0x10014f40`) traversals recover pass ownership.
The draw wrapper uses `Begin` flags **zero**, unlike the isolated
flags-three controls above. Original effect-runtime calls construct,
capture and apply saved D3D state blocks; the recording-device model
verifies restoration of alpha reference/comparison, depth/blend state,
samplers, shader binding and constants. Both controlled render-record
partitions are covered. The scene graph sets effect-manager `+0x824`,
owns one Begin/End per effect batch and loops **passes outside records**:
three groups using the two-pass effect draw in order `0,0,0,1,1,1`,
not `0,1,0,1,0,1`. The dynamic-buffer driver suppresses its own pass loop
while that batch is active. Each recorded draw retains the pulse RGBA
despite controlled actor opacity; the fourth component remains a canary.
Two further group controls queue two actors with different transforms and
opacities into one effect batch. Their six groups retain distinct
per-actor matrix uploads and unchanged pulse RGBA, with the same
pass-outside-records order across both actors.
Queue traversal includes sorting, actor/definition callbacks, material
setup, the original draw driver and empty blade/shadow cleanup. Buffer
lookup/lock and D3D state blocks/draws are controlled, and vertex
decompression is bypassed with a supplied stream. This establishes native
CPU dispatch and batch/state ownership, not original geometry or pixels.

Original `0x1001d23d` installs `default.gbf` at effect-manager `+0x18`;
`BeginScene` invokes it through `0x1001d100`. Executing this original
wrapper confirms `SRCALPHA/INVSRCALPHA`, additive blend operation, enabled
depth testing/writes with `LESS`, clockwise culling and disabled fog.
It does not reset alpha reference or comparison. Six inherited-state
controls verify that the ordinary selection effect preserves both,
whereas the two-pass effect explicitly uses `>=245` without depth writes,
then `>0` with depth writes. Both passes use `LESS`. There is no evidence
for substituting the renderer's generic 0.5 cutoff.
Allocation, OS synchronization and D3D calls are controlled recording
leaves; the optional external shader validator is absent. This is native
compiler/runtime evidence, including saved-state dispatch against the
owned device model, not original GPU acceptance. The model backend remains
disabled pending format-aware batch integration, explicit alpha policy
and instance/frame lifetime checks.

Subsequent controls execute the complete native device-create routine
`1001a790` through return: 20 mode/vertex-processing/cursor combinations
make no render-state writes with controlled OS/COM leaves. Another 18
controls compose full `BeginScene` (`10018cd0`, including parent
`1001db10` and the compiled default effect) with selected scene-graph
batches. Supplied alpha-reference/function pairs survive frame setup and
ordinary selection; the two-pass effect replaces them during drawing
and restores them afterward. Clear and wireframe branches are exercised.
This narrows ownership but does not establish natural D3D/driver defaults:
the ordinary effect's inherited alpha-test policy remains unresolved.

The Vulkan actor-texture prerequisite is now implemented: actor images
use the separate straight-alpha cache entry, with premultiplication only
after fragment sampling. This retains the existing shared PMA blend/fog
and model-opacity behavior while preserving straight RGB during filtering.
Non-Vulkan actor uploads retain their previous handling. The actual
Vulkan actor-alpha regression now loads an encoded two-texel image through
`Pal3ActorMaterialDef` with an existing same-name PMA cache entry. Readback
checks the opaque texel, transparent texel, their linear midpoint and
half model opacity; the prior dynamic/static instance-isolation,
queued-frame and material-restoration checks also pass. These are owned
renderer reference pixels, not original-game GPU parity or enabled
selected-model rendering.

The trial now loads the original panel and six two-state tab images,
displays compact owned rows (including explicitly disabled unsupported
spells), and defers supported single/group selections to the game thread.
Costs, ownership, readiness and target masks are revalidated before queueing.
Back returns from targets to the spell list, then to the command wheel,
without spending the turn. Real-art mouse/layout tests cover four viewport
sizes. A real-asset CPU-host test exercises player selection, preparation,
`z06`, one group HP effect/cost/use, genuine enemy defeat and victory
selection, atomic settlement and a serialized save round trip.
Another 36 original list draws and seven description controls execute the
widget constructors and text paths (`0x43e8a0`, `0x442890`, `0x540fd0`,
`0x541160`, `0x541210`). Rows use 16px text, 19px spacing and a first-column
offset of `[10,4]` from the list rectangle, followed by 96px and 37px column
steps. Description text uses font slot 1 (16px), not the scrollbar's 16px
dimensions: its native local content rectangle is `[48,178,241,198]`,
with fixed 8px ASCII/16px GBK advances, escape handling and wrapping.
The trial now uses these row/text coordinates and the panel footer instead
of a tooltip for supported spells. Six sequential original hover controls
confirm that unavailable rows and leaving the list retain the last successful
description; tab/menu re-entry clears it. Unsupported-row explanations remain
an explicit non-native tooltip extension.

The spell list now uses the original scrollbar art and integer-row input
instead of ImGui scrolling: five complete rows, whole-list wheel ownership,
arrow press/repeat, track clicks and bounded thumb dragging. Original
`0x441730` takes frame delta first and input-enabled second; held arrows
repeat every frame strictly after 0.5 seconds, until release or pointer leave.
The fixed 26x30 thumb has authored offsets `[-5,-2]`, extends beyond the
16px hit strip, and preserves the native difference between wheel placement
and incremental arrow/track movement. Drawing clamps the thumb separately
from its raw input position; it is not a proportional scrollbar.
Differential checks cover 63 layouts, 1,512 input controls, 16 held-arrow
steps and five additional sequential repeat/drag/track/range controls,
including child-consumption returns and every scroll notification.
Notifications can fire even at a clamped boundary. Consumed scrollbar input
preserves the relative selected row and refreshes its description after
scrolling; unavailable rows retain the last successful description without
an enabled selection overlay. The visible list origin is separate from the
scrollbar value: original `0x43e480` rejects an origin change when no row is
selected, without restoring the thumb. The trial preserves that distinction.
Original coupled list dispatch (`0x43ebe0`, `0x43e480`, `0x43f080`) executes
for 240 controls and ten sequential steps; another 21 pointer-sequence
steps compare the actual owned UI's list origin, scrollbar value, relative
selection and footer against original mailbox callbacks. Bounds-checked
owned click admission intentionally excludes native out-of-list quirks.
Three original `0x43e8a0`/`0x540c60` selection-image packets establish the
row rectangle and full-width texture sampling; the original `selpic.tga`
overlay uses its native gray/alpha tint. Both retail list controls submit
row text, then the selection overlay, then the scrollbar child (PAL3
`0x43e910`–`0x43eb66`, PAL3A `0x446818`–`0x44692c`). The spell, skill,
and item panels follow that order, using each panel's own list rectangle
for the scrollbar. Four-viewport real-art tests
check selection/scrollbar vertex UVs, wheel scope, arrow clicks, per-tab
position retention, scrolled spell activation, and deferred MP costs.
OS cursor/rectangle and renderer leaves are controlled in these probes.
Separate physical-key probes execute the original scan map, default action
bindings, main-frame key-processing prefix and list dispatch for seven
seven-frame sequences. Up/Down/Return use DirectInput scans `0xc8`/`0xd0`/`0x1c`;
logical edges arrive one frame after the physical press, and a stationary
pointer can overwrite keyboard selection on the following frame.
Four modal controls execute original show/close (`0x4a1530`/`0x4a1620`):
`0xde5ce4` is a modal-dialog count that blocks list keys, not a pointer/key
mode selector. The trial now bridges default Up/Down/Return with this
one-frame edge delay, no held-key repetition, mouse-before-key ordering
and native keyboard scroll handoff (`0x441d50`/`0x441dc0`). Space is not list
confirmation. Original logical edges, list origin, relative selection,
description callbacks, scrollbar image packets, disabled-row rejection
and supported target-selection handoff match the owned menu.
Consumed scrollbar input or an unfocused owned menu suppresses key edges
without replaying them later. Complete native modal/widget ownership is
still open; these controlled DirectInput bytes, synthetic ImGui input and
partial main-loop calls are not natural OS or windowed/GPU acceptance.
Executing the global disabled-color initializer `0x445a60`, widget defaults
and font color path in both native renderer formats also replaces provisional
white/gray row text with native RGBA `[5,5,0,255]` for available rows and
`[64,64,60,200]` for disabled rows. Original font submissions match the owned
UI's glyph-vertex colors; font-raster fidelity, group highlight fidelity, VFX/tint/spell
audio and natural windowed/GPU acceptance remain open; the experimental UI
is not a claim of full native presentation parity.

Rechecking 3,196 enemy HP cases through the real dispatcher changed 768
results from the direct-handler controls. Runtime magic now skips moving
targets in group attacks too, honors magic immunity before status/damage RNG,
and cancels unfinished preparation using the spell's GDB byte `0x2c4`:
readiness becomes `11500 - 11500 * byte / 8`, action progress becomes zero,
and preparation ends. Already-complete preparation is preserved. Another 28
explicit metadata-byte controls verify the interruption arithmetic. Rust
comparisons now pass 3,224 HP actions and 192 poison/immunity actions through
the proper dispatcher, in addition to the 756 player scalar comparisons.

The windowed trial now loads the original standalone `ui/combat` command
artwork and five party portraits, retaining their sprite handles through the
live host. The nine command-child rectangles and disabled `*3.tga` mappings
come from the original executable's `0x5196c0` constructor, exercised with
controlled widget/graphics leaves. Click a ready portrait, Attack, then a scene
actor (or left-click to confirm the current target); Escape or right-click backs
out one selection stage without spending a turn. Canceling target selection
returns to the same actor's command wheel. Drawing only queues the existing
deferred command and the host revalidates it. Defend and other unsupported trial
actions remain disabled. This is a **partial native
UI**, not complete native UI: remaining condition icons, actor selection effects, submenus and full
presentation remain open.
No native GPU/layout-parity acceptance is implied. CPU fixtures without texture
services retain the basic controls; a configured artwork-load failure explicitly
stops combat instead of silently substituting graphics.

The live command wheel now uses the authored root `[10,225,266,481]` on that
centered 800x600 canvas, rather than the provisional right-viewport anchor.
Original `517a50`/`519400`/`5196c0` initialization and five `5184c0` show/hide
controls preserve this rectangle. Widget allocation/constructors, rectangle/
image/visibility installation and SEH leaves are controlled; this establishes
caller geometry, not original widget raster or complete modal ownership.
The host window is256x256 and does not scroll, so it cannot cover the upper
party portrait row. The non-native Cancel convenience button remains available
inside unused upper-right space instead of extending over the HUD; native
right-click/Escape behavior and unsupported command gates are unchanged.
Two original-art UI tests cover the root draw packet, portrait/cancel input,
Attack/spell handoff and deferred costs at four viewport/aspect sizes. Thirteen
portable UI regressions and normal shared/app/PAL3A-only checks pass.
PAL3A combat artwork loading remains gated pending its title-specific resource
mapping; shared logic compilation is not PAL3A artwork or windowed/GPU acceptance.

The PAL3/PAL3A command wheel replays its artwork from a prepared retained
frame without rerunning input. With `YAOBOW_UI_INSPECTOR=1`, a read-only
snapshot shows the wheel buttons and the PAL3-only Magic Sword button
when visible. Native pointer dispatch still decides which button wins
where they overlap. The PAL3/PAL3A Protect selector also replays from a
retained frame and exposes its favorability bars, party buttons, and
confirmation button. Party buttons still toggle on the native click,
while confirmation settles on release after the outgoing window paints.
The Lineup selector exposes formation slots, party portraits, and the
dragged portrait. The enlarged drag artwork is visual only: drops still
choose the formation with the greatest overlap with the unscaled portrait.
The AI tactics selector exposes its title-specific nameplate, six toggles,
and confirmation button. Toggle coupling, sounds, and the decision to
enable auto-battle still belong to the native combat logic.
The spell selector's panel, six element tabs, visible rows, and scrollbar
pieces are also inspectable. Row bindings follow the caster and spell
when the list scrolls. The selection highlight draws over the row text
but under the scrollbar. Tab changes still update the artwork and rows
together, including PAL3A's disabled-tab artwork. The skill selector reuses
the same retained list presentation, with its own Qi column and list bounds.
Its selection highlight can remain visible on a skill that cannot execute.
The item selector uses the same presentation for its three category tabs,
item names and counts, selection, and scrollbar. Visible rows bind to the
caster and item ID, so a category change or scroll cannot transfer an
inspector selection to a different item. Native code still handles scrolling,
descriptions, tooltips, and immediate use or target picking. When no selector
is being inspected, the passive inspector shows the party resource HUD and
initiative timeline together. Party cards, portraits, gauges, and status
icons follow the actor in each packed party slot. Markers retain their actor
slot identity as they move or rise above another marker. The HUD snapshot
also includes visible actor labels and enemy status strips. Labels still use
native world projection and text scaling, and enemy icons retain their
unscaled viewport spacing and tint. Native combat code still owns gauge
updates, marker timing, and portrait clicks, including PAL3A's shorter hit
region than its portrait art. PAL3A's Five-Spirit Wheel and arena-element
badge are also inspectable. The initiative track, command wheel, party
resources, combat lists, modal artwork, and Five-Spirit HUD paint through
their retained nodes. List selection art draws over the row text and below
the scrollbar. Overlapping enabled wheel controls still draw their own
hover artwork, but only the last eligible control in native order handles
the click. Flying absorption orbs appear in the foreground layer
and retain their identity until they reach the wheel; repainting does not
advance their flight. Spell and skill banners are inspectable too. Each
side still shares one banner: an active banner can have no text, and a
newer caption is not replaced by an older one when its writer finishes.
Combat speech bubbles, floating feedback, and actor labels paint in the
background HUD layer through their retained nodes. Bubbles retain native
projection, jitter, wrapping, and fade; repeating the same line starts a new
inspectable bubble. Feedback follows native
group scan order and keeps its identity while it moves and fades; repainting
does not advance it. The ending screen exposes victory and defeat banners in
the background and the full-viewport fade in the foreground. Victory experience
cards are inspectable by party role as they slide into view. Their gauge fills
and counters still advance only on the native ending updates. Gain and reward
notices appear above the cards and below the fade. Repeating the same caption
starts a new inspectable notice; dismissal, sound, and settlement remain native.

Accepted native command-wheel clicks now queue `wa001` once. The live trial
drains those cues through `GlobalState`'s shared sound bank immediately after
UI drawing, before the deferred gameplay command can be admitted on a later
tick. Disabled buttons, portrait/back input and the convenience Cancel button
do not emit this wheel cue. Original `5195e0`/`53df70` controls verify sound
notification before controller dispatch for message1001/IDs103..10c, including
boundary IDs and non-click messages in72 cases. Sound playback `53e2e0`,
controller/base-widget dispatch leaves remain controlled; its inspected native
body passes the authored count1 to the backend.
Original-art mouse tests verify Attack/Magic cues and once-only draining at four
viewports. A silent real-OpenAL test loads and replays the actual `wa001` WAV
through the shared bank for both PAL3 and PAL3A. Twenty-one UI/audio/trial
portable regressions and normal shared/app/PAL3A-only checks pass.
This is live trial command-click audio, not spell VFX/audio, complete menu
notification ownership or natural windowed/auditory acceptance.

The live native-skinned spell menu now emits `wa001` for tab clicks, including
clicking the selected tab, and `wa002` for accepted mouse/Return activation.
Hover/description updates, navigation, back input and unsupported rows remain
silent. Activation still only opens target selection; no spell cost or effect
is applied during UI drawing. Both cues use the existing once-drained UI queue
and live trial sound-bank playback; programmatic `begin_spell` remains silent.

Ninety-six original `51a930` notification controls establish resource/count1
and sound-before-selection/controller ordering. Another24 actual `440dd0`
tab-input controls dispatch to that handler, including already-selected tabs.
Six composed actual `43ebe0`/`43f080` list-input controls reach the same parent
handler: mouse/keyboard activation emits `wa002`, while hover, navigation and
modal-blocked confirmation are silent. Raw input/row fixtures, cursor/rect,
single-child dispatch, tab selection/row lookup, sound/controller/base-widget
and renderer leaves remain supplied or controlled; this is not full native
widget-tree or OS input acceptance.

The four-viewport original-art spell test now covers repeated tab clicks,
unsupported-row silence, mouse activation, delayed Return activation,
hover/back silence and once-only cue draining while preserving deferred
resource costs. Three original-art UI tests,21 portable UI/audio/trial
regressions and normal shared/app/PAL3A-only all-target checks pass. The real
silent OpenAL family-bank test now loads/replays both `wa001` and `wa002` from
PAL3 and PAL3A assets without reloading stopped voices. PAL3A artwork and
natural windowed/auditory/GPU acceptance remain unverified; no encounter,
full-pose or unsupported-action gate was opened.

Spell-tab input is now resolved before its state images are painted, so the
activation frame shows the newly selected tab together with its new list.
Previously the list changed immediately but the tab artwork lagged one frame.
Original `51ab60` selection controls update all six tab states synchronously;
the inspected `440f30` painter reads that state at`+50`. A new original-art
draw-packet test checks all six texture IDs on the activation frame and following
frame at four viewports, alongside the existing spell input/audio regression.
This fixes host paint ordering, not whole widget-tree ownership or natural
windowed/GPU acceptance.

Spell tabs now activate on the original delayed logical mouse edge, rather
than ImGui's release event. A held press activates on the following input
frame; a one-frame press activates on its release frame, once per hold.
Hit-testing uses the cursor on that logical frame, including an outside press
entering the tab before the edge. Shared PAL3/PAL3A menu state advances the
edge even while hidden, so opening a menu during a held press does not replay
it. Existing modal/capture guards, same-frame tab paint and queued click audio
remain in place; PAL3A artwork loading remains gated.

The local-original physical mouse probe executes `402400`/`4024f0`,
`406a10` bindings, the `4055d0` input prefix and `4022c0`/`402a90` logical
translation into actual `440dd0` tabs:31 frames cover held/quick clicks,
selected-tab re-clicks, leaving/entering, hidden tabs and blocked input followed
by enabling during a hold. DirectInput bytes, OS cursor/time, tab rectangle,
visibility/input-enabled argument, child/parent dispatch and renderer leaves
are controlled. All31 tab frames replay against actual original artwork at
four viewports, checking notifications and same-frame texture selection.
A portable live shared-UI regression verifies hidden/modal edge consumption,
held activation and unchanged resource costs. The existing original-art
spell-menu audio/activation test,71 portable UI/scene-script tests and normal
shared/app/PAL3A-only checks pass.

The live shared spell list and scrollbar now use the full native logical mouse
record, rather than ImGui release/current raw hold. Hover-mode rows require
first-click flag1; rapid subsequent clicks carry flag2 and do not activate a
spell. Tabs and scrollbar arrows accept either click class. Thumb/track/repeat
holds require flag1, which survives the first logical-idle frame after release.
Classification resets only after an idle poll observes an unsigned elapsed
time **strictly greater than100ms**, not at100ms. Mouse activation now runs
before keyboard handling, matching the inspected native list ordering, while
costs/effects remain deferred and unsupported rows remain silent.

The physical input oracle now contains53 list/scroll frames,31 tab frames and
72 clock-boundary frames (99/100/101ms,32-bit wrap and zero-time sentinel).
All156 logical records replay exactly through the owned classifier. Composed
classifier/scroll tests verify all53 states, notifications' resulting origins,
pressed-image selection and before/after-paint geometry. The actual-art live UI
replays43 in-window list/scroll frames at four viewports, checking deferred
activation, once-drained `wa002`, retained selections/origins and scroll draw
rectangles. Cursor samples use interiors of the corresponding authored integer
cells when scaled; this is not an OS coordinate/pixel-parity claim.
The two outside-list native fixtures retain their supplied input-enabled
argument and do not establish whole-window routing; host window/capture gates
remain in place. Existing logical list/scroll and physical keyboard replays,
both spell-art tests and74 portable UI/scene/key regressions pass, alongside
normal shared/app/PAL3A-only checks.

The classifier's host clock adapter uses ImGui's monotonic time in milliseconds;
exact integer-clock behavior is checked separately against the original
controls, not claimed as original OS polling acceptance. Native whole-widget/
modal dispatch, font rasterization and natural OS/windowed/GPU acceptance remain
unverified. PAL3A artwork and encounter/full-pose/unsupported-action gates remain
closed; live follow/planner binding is still a separate unfinished dependency.

Spell-list mouse and keyboard input now share a final per-frame activation
decision. Original `43ebe0` processes the mouse before `43f080` processes keys;
`51a930` forwards notifications into the single `4dc5c0` controller mailbox.
Later enabled navigation overwrites an earlier mouse activation with a
description-only notification, leaving the spell menu open. Disabled navigation
does not notify and must not cancel an earlier accepted click. Up has priority
over Down, but Return is processed after navigation and can overwrite it with
activation of the new row. Accepted activation notifications each emit `wa002`,
even when a later description supersedes them or both mouse and Return activate
in one frame. Target selection opens only after this arbitration; resource
costs and spell-use counts remain deferred.

The clean-room probe executes128 combined logical mouse/key controls through
actual `43ebe0`/`43f080`, child scrollbar processing, `51a930`, the sound-manager
getter and `4dc5c0`/`4dc760`. It supplies valid group3 list IDs, retained rows,
enabled flags, cursor, logical edges, keyboard-block count and controller
storage; base/child dispatch and audio/backend/renderer leaves are controlled.
Every notification is recorded while the actual mailbox writer executes;
the final packet matches the last notification and can be consumed only once.
Thirty-two final row0/1 packets also execute actual `4dcf80` in a separately
prepared original-GDB selector context, checking description versus activation,
panel visibility and task creation; initial panel visibility and widget/task/
presentation leaves are supplied or controlled.

The actual-art UI test replays all128 controls at four viewports, checking the
final spell/menu/target state, description, retained row/origin, every queued
audio cue and unchanged resources/use counts. A portable regression covers
superseded clicks, navigation-then-Return, Up/Down priority and disabled-row
retention. All six focused native/UI/art tests and75 portable UI/scene/key
regressions pass, as do normal shared/app and PAL3A-only all-target checks.
This establishes the bounded list notification order, not whole-widget/modal
dispatch or natural OS/windowed/GPU acceptance. Shared PAL3A logic receives the
fix; its native artwork and encounter/full-pose/unsupported-action gates remain
closed.

Selecting a spell tab now restores the description of its retained row, using
that tab's saved scroll origin, rather than always leaving the description
blank. Original `51ab60` clears the description; `51a930` then looks up the
newly selected list's retained row and queues a description-only controller
notification (flags1) when it is not`-1`. The96 original notification controls
now also check that row value/flag forwarding; all24 actual tab-input controls
still pass. The shared host path preserves unsupported/stale-row admission
gates and never charges resources or opens targeting during this restoration.
A portable regression covers scrolled, unsupported, stale and empty rows;
the original-art spell test covers restoration on a hidden-tab click and
clearing on a selected-tab re-click at four viewports. Both original-art spell
tests,70 portable UI/scene-script regressions and normal shared/app/PAL3A-only
checks pass. This does not establish full native widget-tree timing/ownership
or PAL3A artwork parity.

Disabled command buttons now retain their idle image and paint suffix3 as a
second layer, matching original `43a870` resource setup and `43ad40` paint
ordering. Previously the host replaced the idle image with suffix3 alone.
Twenty-four original controls execute the disabled `43ab20` update and complete
`43ad40` paint across visibility, enabled state, prior idle/hover/pressed state
and overlay presence. Image lookup, reference/color construction, cursor/rect,
child update/paint and bitmap/fallback paint leaves are controlled; enabled
paint states are supplied, not proof of native input dispatch.
Actual original-art draw packets verify texture order for all nine buttons at
four viewports, including hover, press, held drag-out/reentry, release and
disabled clicks. The existing live wheel/spell input tests and21 portable
UI/audio/trial tests pass, with normal shared/app/PAL3A-only all-target checks.
This fixes live trial artwork composition; native widget ownership, PAL3A
artwork mapping and natural windowed/GPU acceptance remain open.

The modeled command buttons now use **owned native physical-input state** rather
than ImGui activation/pressed state. Original `43ab20` arms on a delayed left
edge, retains pressed artwork while the logical flag is1 (including the first
idle frame after release), and activates only when that flag changes and the
pointer is inside. Leaving before the delayed edge does not arm the button;
leaving an armed button cancels its eventual activation unless the pointer
returns before release. Rapid flag2 and zero-sentinel flag0 edges can activate
in their edge frame. Disabled visible buttons never submit a command, but play
`wa004` on every delayed edge, irrespective of inherited input permission.

Actual `445c60` visits children in reverse creation order and removes permission
after an enabled child consumes a hit. This matters at the authored overlapping
button corners: later enabled buttons win, while a disabled overlapping button
can emit `wa004` without preventing the enabled button's later `wa001`/command.
Input updates run in that order; artwork still paints in forward order with the
disabled overlay. State belongs to each `BattleUi`, not its shared artwork.
Attack/Magic/Defend use the new timing in the live trial; convenience back,
portrait controls and unsupported-action gates retain their existing scope.

The clean-room probe executes72 individual controls/486 frames and31 complete
nine-child controls/240 frames through actual polling, translation/classification,
`519660` root update, button update, reverse child dispatch, wheel notification, mailbox writing and
button paint. Native call traces assert the actual reverse dispatch, not only
expected output. Device/cursor/clock, rectangle predicate, empty button-child,
image/reference, base-notification and final bitmap/sound leaves are controlled;
button fields, visibility, permissions and enabled masks are supplied. The
unmodeled magic-sword child is omitted, not implicitly enabled.

All726 frames replay against the owned state;960 original-art wheel frames and
420 actual `BattleUi` frames at four viewports verify state/paint/audio,
supported stage transitions and deferred readiness/MP/spell-use costs.
The latter explicitly reopens the wheel after accepted commands to compare
successive inputs, not original task scheduling. Boundary pixels are rounded
outwards where scaled coordinates fall between representable ImGui pixels.
Silent OpenAL loads/replays/caches `wa001`, `wa002` and `wa004` for both titles.
Two portable input regressions and the dependent live wheel/spell/target checks
pass. Full parent/modal/source-slot ownership, the extra magic-sword control,
font raster and natural windowed/GPU acceptance remain open. The live wheel
still supplies input permission; controlled permission tests are not a new
modal binding. PAL3A artwork remains gated, with shared input logic assumed.

The root-ownership investigation separately executes80 cancellation frames.
Original `519660` requires root visibility exactly1, accepts default-bound right
record16 only with flag1/edge1 or Escape record17's delayed edge, and writes
command `0x80`/value-1/flags0 **before** child dispatch. A later accepted child
notification can overwrite that cancel packet; this differs from target-stage
cancel priority. Both inherited-permission states and simultaneous enabled or
disabled child input execute with real polling/records/dispatch/mailbox code.
Root fields and device/clock/renderer/audio leaves remain supplied/controlled.
Follow-up executes the actual spell root `51ab00` (vtable `570500`) through
100 physical-input frames. Vtable `5704e4` is the item root, not the spell root.
Spell cancellation queues `0x90`/value-1/flags0 before children; actual
`445c60` dispatches the selected list, including `43ebe0`, `43f080`, `441730`,
`43e480`, `51a930` and `4dc5c0`. Valid activation, navigation or scroll
notifications replace cancellation; disabled rows do not. A separately prepared
original `4dcf80` selector hides the spell root, queues its return callback and
retires the current task. The original command-wheel consumer prefix at
`4dc927` instead consumes `0x80` without entering a command branch.

The live **native-skinned** UI now uses that delayed, pre-child spell
cancellation and keeps the selected source when returning to the wheel.
Escape/right mouse no longer dismiss the native wheel, matching its ignored
packet. The extra convenience cancel button is also removed from the native
wheel; programmatic cancellation and no-skin fallback behavior remain.
Eighteen further physical-input histories execute the original constructor
geometry, polling, `519660`/`445c60` reverse child dispatch and `43ab20` buttons.
The tested arrows, Enter, Space, Tab, Backspace and A/D/S/W/F/R do not select
commands or cycle targets. Escape produces only the already-ignored `0x80`.
Clicking the empty local `[208,30]` area likewise produces no command; the old
extra button incorrectly cancelled selection there.
Five separate original `4dc650`/`4dc610` selector histories consume `0x80` while
retaining the wheel, source hold and task. `PAL3_WHEEL_INERT_INPUT_ORACLE`
replays all114 physical frames at four artwork viewports. Live-host sources0/4
also retain their selection/hold through64 blank-click frames, with no pending
action, cost or repeated entry audio. Raw device/time/widget/resource/audio and
selector-context leaves remain controlled, and physical input versus selector
consumption are separate controls, not one fully composed global/modal frame.
Further composed controls now execute original `445b90`/`445bf0` registration,
`432770`/`4326a0` vector count changes, global `44f4c0`, the active combat root
`518e30`, wheel `519660` and all nine real button updates in one VM.
Original `5160a0` constructs the battle root and captures its separate context;
the original caller at `5126cd` installs it at context`+4`. The context's `+8`
selection controller remains separate. Original `44f8d0` mode6 retrieves the
context at `BFDA74` and its `+4` UI root. The global manager's `+38c4` is that
active root, **not a cursor**; it receives permission only after registered
global children consume input.
An actual `4a1530`/`4a1aa0`/`43bbc0`/`4a1620` modal lifecycle precedes it.
Fifty-six histories cover modal kinds0/3, enabled/disabled roots, inherited
permission0/1, an interrupted armed click, explicit and keyboard closure,
the600/601ms acceptance boundary and cursor positions outside the modal.
The modal's `+44` flag makes generic `43bbc0` pass permission1 to its children
and consume input even when its inherited permission is0. Its dialog count
alone is not the wheel's permission: a disabled modal can retain that count
without consuming input. Opening an enabled modal clears an armed wheel
button; closing it while held does not restore that arm. Closure can release
permission in the **same** global frame. For kind3, a delayed mouse edge can
both close the now-accepting modal and arm the wheel below it; its later release
then writes the normal `0x103` wheel packet. The elapsed time must be strictly
greater than600ms to enable acceptance; reaching that time does not itself close it.
`PAL3_WHEEL_GLOBAL_MODAL_ORACLE` replays all512 frames through the button
kernel and at four original-art viewports (2048 artwork frames), checking
button states, commands, sound and layered textures. No production button
change was needed for these effective-permission histories.
These controls supply reserved vector capacity, cached widget/resource data,
button eligibility, device/time/cursor and audio/render leaves; the modal has
one registered child rather than its complete original construction.
Actual `519180`/`519200` execute with an empty combat-UI callback queue;
`518e60` color updates are controlled. Source selectors are still separate
controls, not bound into that global frame. Live global/modal ownership remains
unbound: the live wheel still receives permission from its controlled caller,
not a completed native compositor. ImGui focus or a nonzero modal count must
not substitute for the missing registration, callback and source lifetimes.
Two hundred actual-art spell-root frames replay the original accepted input,
audio and deferred spell transitions at four viewports. Eighty additional owned
stage frames check held-key reopening/return and rapid-right rejection without
charging costs. These are controlled caller tests, not native whole-frame
scheduling: one selected native list, supplied root/controller storage,
device/time/cursor/rectangle/audio/render leaves, and controlled selector
task/presentation/visibility leaves remain explicit. Full registration,
source-slot/task scheduling, registration-manager/modal ownership, PAL3A artwork and
natural windowed/GPU acceptance remain open; shared PAL3A input semantics apply.

The complete spell-root input fixture now exercises all13 constructor-ordered
children: description, six lists and six tabs, with reverse update dispatch.
Thirty-six physical timelines/144 original frames execute `440dd0`, registered
`445e70` visibility changes, the no-op `445d10` base notification, `51ab60`
selection and `43f560` retained-row lookup. Hidden lists retain their rows and
origins; pointing at the current tab clears its visible list's row before the
delayed click. A newly selected tab's retained row supersedes simultaneous root
cancellation even when that row is disabled; same-tab clicks or tabs with no
retained row still play `wa001` but do not replace cancellation.
The existing native-skinned UI agrees in576 actual-art replay frames at four
viewports on selected tab, all six retained rows/origins, audio, cancellation
and deferred action/cost behavior; no production behavior change was needed.
Eight-row catalogs, cached widget fields/registration and controller storage
are supplied, and description write/update plus device/time/cursor/rectangle/
audio/render leaves are controlled. This does not establish original catalog
population, registration-manager ownership, selector-task/footer scheduling,
source-slot/modal lifetime, PAL3A artwork or natural OS/GPU parity.

Spell entry audio now follows the original `4dcf80` first-update branch:
the accepted native wheel click plays `wa001`, then opening the spell selector
plays `wa003` once. Thirty original entries/90 selector updates cover five
sources and six remembered tabs. Thirty canceled-target `4dee80` controls queue
the original `4dcf80` return callback; directly dispatching the fresh callback
also plays `wa003`. The native-skinned live wheel and spell-target back path
now emit those cues, with120 actual-art wheel entries and840 held-return frames
at four viewports. A cancellation edge previously reached the reopened spell
menu in the same draw and canceled it a second time; that draw now leaves the
new spell root for the next frame, without replaying cancellation or simultaneous
confirmation. Source readiness, pending-action cleanup and deferred costs remain
unchanged. A portable Escape/right-plus-confirmation regression and original
physical-target replays check this boundary; both titles' original `wa003` WAVs
play/reuse the shared voice cache under silent OpenAL.
Native source/current-tab/task flags and controller storage are supplied.
Widget/list/text/visibility/enqueue/resource/audio playback leaves are controlled,
as are canceled-target completion and presentation lookup/destruction; the
fresh callback is dispatched directly, not by the full native scheduler.
Programmatic menu setup and the no-skin fallback retain their existing entry
behavior. Full source-slot/task/modal scheduling and natural OS/GPU acceptance
remain open.

The native wheel's `4dc7a0` fresh-entry branch also plays `wa003` once.
Five source controls cover15 original wheel updates; ten canceled attack-target
and spell-menu controls queue the wheel callback, whose directly dispatched
fresh entry plays the same cue. The native-skinned UI tracks the currently
drawn wheel source, clears that ownership when hidden or closed, and queues
the entry cue only when the wheel is shown again. Target cancellation now
defers the returning wheel as well as the spell root: simultaneous Left over
an enabled command cannot arm the wheel and trigger a later unintended action.
Actual-art replays cover240 entry/update frames and480 return-input frames
across five sources, both return paths, Escape/right cancellation and four
viewports. Combined button, spell-root/tab, mailbox and physical-target/mouse
replays compose the separately verified wheel-entry cue with their input-only
oracles; readiness and costs remain deferred. Portable UI tests, normal
shared/application checks and PAL3A-only shared checks pass.
Ready-source/controller/task fields and cached widgets are supplied; visibility,
escape availability, target completion/presentation cleanup, enqueue/resource/
audio leaves are controlled. These entry controls do not recover source
scheduling, full scheduler/modal ownership, native PAL3A artwork
or natural OS/GPU behavior, and do not enable ordinary encounters.

The subsequent original `513840` manager scan identifies the actual manual
source producer: it visits eligible slots in ascending order, calls `4dc3f0`
for the first ordinary ready party actor, queues `4dc7a0`, holds the source
meter and sets controller `118`. It is not a portrait-bitmap notification.
The native-skinned live host now automatically selects the first ready idle
supported party actor after its existing entry/battle/scene gates. It does
not replace an open source/target/spell selection or enqueue an action.
The no-skin fallback and explicit source-selection convenience remain unchanged.
There are222 original presence/idle/ready/meter-eligibility/mode/source-order
controls and1200 actual-art admission/steady frames at four viewports.
The100 mapped controls use neutral party records and an enabled meter;
two supplied five-character-party controls stay native-only because the
owned HUD admits at most four present party actors.
raw native meter-disabled controls are not equated to the host's hold flag.
The raw removed byte does not suppress the native party scan in these supplied
states; the host deliberately retains its stricter removed-actor safety gate,
and unsupported turn effects remain excluded. The real casting-host test
checks turns-disabled admission, once-only wheel entry, deferred spell cost
and the existing effect/settlement/save round trip. The scene-click host replay
now includes the original delayed first-click frame rather than assuming an
immediate mouse edge. Controller/timeline/selector/SEH storage and neutral
party records are supplied, with one non-idle enemy preventing defeat;
task enqueue and notice leaves are controlled. Full manager/task/update ordering,
automatic/confused actions, full source-task lifecycle, modal/windowed/GPU
behavior and PAL3A artwork remain unbound. Ordinary encounters remain gated.

Thirty original spell-selector controls additionally verify that `4dcf80`
stores the current tab at manager `160c4 + source*52` every update, including
cancellation, and fresh entry reads it back. Other sources' remembered cells
are unchanged. The owned UI already matches this policy;480 actual-art
cancel/reentry frames cover all five sources and six tabs, including held
Escape on reentry, cleared row/scroll/description state and deferred costs.
The art replay uses programmatic tab selection/reopening; input packets,
widgets, task enqueue and audio playback are controlled in the native probe,
and fresh callbacks are directly dispatched rather than run through a complete
scheduler. Entry audio is checked by the separate wheel/spell-entry replays.

Rejected completed-target selection now preserves the original source/menu.
There are120 original `4dee80` completion controls executing `4f7820` group-mask
validity, real `4dc650` first-free task allocation/`5136a0` sequence IDs and
`4dc720` retirement. They cover five sources, attack/spell callback provenance,
valid/empty/removed-target masks and1/2/10/19 occupied task slots. Failure
retains source ownership and its held meter, queues the previous selector
with the generic wheel callback, and retires only the old task. Success
instead marks the pending command and retires the task without a return.
Presentation completion, packet/copy storage and destruction are supplied or
controlled; this is not full source-slot dispatch or allocation-exhaustion proof.
Physical group packets are controlled inputs, not admission of multi-attack.

The native-skinned live host previously cleared selection before deferred
validation, so failure could reopen the lowest ready actor rather than the
original source, or lose the spell menu. Supported attack/spell rejection
now restores the same still-ready idle source and its previous wheel/spell
selector, with once-only `wa003`, cleared pending/target state and remembered
tabs. It does not replay the failed command, charge resources or replace
the existing strict owned target-mask/resource checks. Those safety predicates
are stricter than the native `4f7820` mask check; the native return policy,
not identical rejection predicates, is being reused. Unready/busy sources,
disabled turns/round-limit gates, the no-skin fallback and other action paths
retain their prior behavior. There are960 actual-art return/steady frames
across all five sources and four viewports. A real host regression checks
late target disappearance for source4's attack and source0's group spell,
late MP loss, actual returned panel geometry and deferred costs, before the
existing successful cast/effect/settlement/save round trip. Source4 is not
granted spell316: its original usability mask rejects that grant.
The art callback replay supplies a supported catalog and directly invokes the
owned rejection callback; native task-slot capacity is not modeled by that UI
replay. Full manager/widget/modal update order and
natural windowed/GPU/PAL3A-art acceptance remain open. Ordinary encounters
and unsupported action/graphics gates remain closed.

The native-skinned host now holds the selected source's meter throughout
wheel/spell/target selection and rejection return. An explicit command-side
selection owner keeps that actor admissible without bypassing other held,
busy, preparing, unready or disabled actors. Cancellation clears only the
selection-owned hold; successful queueing hands it to the pending action.
Attack retains it until completion, while casting/defend release it at their
existing native preparation/start phases. Pending cancellation or invalidation
also releases a handed-off hold, but a failed queue attempt does not release
a still-open selector. The no-skin fallback does not acquire this hold.
Ten local original-executable controls execute `4dc3f0`, real `4dc650/720`,
`4dc510` and `4dc560/4df2f0` across five sources. Deactivation unpauses and
clears source/label state but retains the hold; final cancellation waits for
the other wheel task to retire before releasing it. Supplied storage and
direct callback dispatch do not verify complete widget/modal scheduling.
The owned single-selector host is not a native20-slot task scheduler.
Tab-memory and rejection art fixtures likewise keep at most four characters
present while covering each of the five possible source slots; all five
remembered-tab cells remain tested.

Loss of turn admission or reaching the round limit now cancels selection
in the host's advance phase, even when no UI draw intervenes. Wheel, spell
list, target picker and already-pending clicks are discarded without a
command attempt or resource charge, and the selection-owned meter is released.
Eight actual-art host cases cover those four phases at both gates.
Fifteen original `513840` controls across five sources and supplied modes
0/1/3 verify inactive-mode cancellation, idempotent `4dc560` enqueue and
final release through real `4dc610` dispatch. The same selector pass executes
`4dc7a0` wheel retirement through `4dc720`, then `4df2f0` cancellation and
hold release. Bitmap/input/item-capability leaves are supplied; complete
global widget/frame ordering and modal behavior are not established.

Unavailable native-skinned sources are likewise cancelled during advance,
before taking a pending click, using the same idle/readiness predicate as
drawing. Six actual-art host cases cover unready, removed and allocated-busy
sources with/without pending spells. A finished but not yet cleaned actor
task still blocks selection; normal task cleanup may proceed, but cancellation
does not release its separate protected owner. Costs and learned-spell state
remain unchanged. Ten original `5136d0` matching/nonmatching source-ID controls
verify cancellation enqueue, meter reset/disable and local wheel/cancel
dispatch. Actor-task clearing and alpha-rendering leaves are controlled:
the native caller/death event and model-pulse/material retirement are not bound.
These owned availability checks are safety gates, not identical native
invalidation predicates. The no-skin deferred-admission behavior is unchanged.

Ten normal-flow selector replays now execute real `4dc650` allocation,
`4dc610` ascending live-slot dispatch and `4dc720` retirement through
wheel-to-spell/target and target cancellation. Attack target slot1 returns
to earlier wheel slot0 on the next pass; spell target slot0 returns to
later spell slot1 within the same pass. Fresh `wa003` timing follows that
order, while source hold and single-task ownership remain intact. The
existing owned return-cue behavior matches:200 actual-art frames cover
all five sources, both routes and four viewports, with delayed right-button
cancellation and preserved command admission/deferred costs.
Source/task storage, bitmap/input/item capabilities, presentation completion
and audio leaves are supplied or controlled. This establishes local callback
order, not global paint timing, task exhaustion, modal/windowed/GPU behavior
or admission of the supplied native spell row as a supported live action.

Pending defend now hides the native wheel without prematurely dropping the
source's label or selected initiative-marker tint. Label selection is separate
from model selection: no model112 highlighting is enabled for that pending
command. Five original wheel/defend controls execute actual allocation,
dispatch, mailbox publication and retirement; real `513840` consumption
allocates the guard callback through `515b20` and calls `4dc510` to clear
label118 while retaining the action's meter hold. The original
wheel is hidden and label118 remains set between those phases. There are160
actual-art frames across five sources and four viewports, including delayed
physical button release, hidden-wheel vertices and label lifetime. A real
asset-backed host regression consumes the deferred command, clears the label
and starts `z14` through the existing owned guard path. Cached widgets,
actor/controller storage and input/item/audio leaves are supplied in the
native controls, with an empty action queue and one non-idle enemy supplied.
The queued `515760` callback, global paint ordering, windowed/GPU timing and
PAL3A artwork remain unverified by these controls; no
unsupported action or encounter gate is opened.

The exact physical Defend-consumption frame is now verified as well. Six
source0/4 histories compose actual global input, nine button updates,
`4dc240`/`4dc610`/`4dc7a0` selector consumption, `4dc250`/`5184c0` hiding,
`4dc720` retirement and `44f5b0`/`43ddf0`/`445cd0`/`43ad40` paint.
The wheel is already hidden in the frame that publishes pending`0x109`;
the source hold and label118 are still retained. Opening a modal during an
armed press prevents that command; a fresh press after closure still works.
Neutral status/escape and character-zero data, an already-initialized wheel
task, cached widgets/eligibility and graphics leaves remain supplied. The
combat-UI callback queue is empty, the wheel background handle is zero, and
the full main loop and `5137f0` command admission are not composed here.
Input/selector/paint sequencing follows original `40564e`, `4059c0`,
`5130d2` and battle render `4fc6ab`, rather than treating raw button updates
as a complete native frame.

Removing the old consumption-frame test exception reproduced one extra live
wheel draw. Native-skinned command input and painting are now separate: the UI
handles Defend before emitting its wheel artwork, without charging a cost,
starting `z14`, dropping label118 or changing command admission timing.
`PAL3_WHEEL_DEFEND_PAINT_ORACLE` checks56 nonmodal
physical-input artwork frames at four viewports; its modal histories remain
native-only, not a live modal binding. All160 earlier selector/artwork frames
now include the previously skipped consumption-frame visibility check.
Ten real-model host variants additionally use70 physical Defend UI frames
instead of programmatic selection, retain deferred admission, and then follow
the existing guard path. The shared input/paint change and both-title checks
do not admit PAL3A artwork, ordinary encounters, full poses or new graphics.

Attack and Spell now have their own composed consumption-frame paint controls.
Eight source0/4 histories (84 native frames) execute actual global physical
input, wheel consumption, ascending selector allocation/dispatch/retirement,
`4dee80` target-group allocation/kickoff/completion queries or `4dcf80`
spell-root initialization, and global paint. Both hide the wheel immediately;
Spell shows its newly initialized root in that same frame. The hidden spell
root cannot consume that frame's earlier global input. Physical right-button
cancellation hides it before paint, and the wheel-return callback in an earlier
selector slot waits until the next scan. The Attack-return controls instead
supply a completed target group/result`-1`; they do not establish physical
actor picking/cancellation or execute target callback`4fd3d0`.

The live native skin now resolves Attack/Spell transitions before wheel paint
and can paint a newly opened spell panel without processing tabs, list input,
scrolling or keys again. Scroll geometry is initialized from owned rows without
a synthetic input update. Spell input and artwork are separate, so a canceled
panel is not painted for an extra frame; enabled child notifications still
overwrite cancellation before that visibility decision. The optional
`PAL3_WHEEL_TRANSITION_PAINT_ORACLE` replays240 actual-art frames across four
viewports, including physical Spell cancellation/return, deferred costs and
audio. The opening pointer overlaps a populated live spell row, but description
and hover remain cleared until a later input frame. A portable regression also
checks that painting alone ignores concurrent logical keys and mouse-wheel
input.

These controls supply cached eligibility, source/controller storage, an
already-open wheel, neutral statuses and a resource-free spell root with13
registered empty generic children. Original GDB population/description writes
and device/clock/audio/render leaves are controlled. Actor-group storage is
separate from battle-role rows and can hold all256 native group slots, but only
one group is live in these histories. These opening controls alone do not
establish natural actor-group updates or model112/label118 handoff during
target callbacks; the following Attack controls compose that next owner.
Populated HUD callbacks, loader/windowed/GPU lifetimes, live global modality
and PAL3A artwork remain unbound.
No new action, ordinary encounter or full-pose admission is enabled.

Twenty Attack histories now compose the actual `4fc0a0` actor-manager update,
`4fc6f0`/`4fca80` group scan, full `4fd3d0` target callback, `4db7a0`/
`503680` default selection, `503ae0` masks/eligibility, `4fcc10` group
completion, selector consumption and global paint. Source0/4, one or two
enemy targets, ordinary hovering, right/Escape cancellation, confirmation
and simultaneous confirm/cancel cover256 native frames. Every actor-manager
and selector invocation is checked for a full return, not an emulator
instruction-limit stop. Role/controller storage and timeline meters are
supplied; hit bits`50a4b0`, facing`50a2b0`, camera/effect/audio/device/time
and neutral character/status leaves are controlled. Inactive model108 flags
suppress model updates, so this is not loader-backed model/render-clock
execution or original geometry picking.

The wheel-consumption frame retains source label118 with no model112
selection. The first target callback runs on the next actor-manager update.
Accept/cancel immediately clears all target labels/model flags, but the
group remains running until the next scan publishes completion. That next
selector pass publishes a confirmed command, or restores the canceled source
label and allocates an earlier wheel-return slot. The wheel itself therefore
returns one further scan later; it paints without receiving the input that
was dispatched while it was hidden. Source hold persists across these phases.

Physical native-wheel Attack selection now owns these UI-frame phases instead
of immediately publishing a command or returning to the wheel. Source
invalidation, cancellation and functional source reselection discard captured
completion before it can replay. The live host draws through label selection,
not model-selection flags, preserving the opening source label and the existing
pending-Defend label without enabling model112 effects. Functional/programmatic
target controls retain their existing behavior; the following Spell controls
bind that root's distinct scheduling separately.
`PAL3_TARGET_FRAME_PAINT_ORACLE` checks1024 actual-art frames across four
viewports, including exact label/model-selection masks, delayed command
publication, cancellation/return visibility, audio and unchanged source hold/
HP. Eight real-model host variants additionally use88 physical wheel/scene-click
frames, check actual opening-source glyph vertices, reject an invulnerable
overlapping target, and prove command admission cannot occur in the callback's
exit frame. Scene hit geometry and the existing atomic admission path execute
in those host checks; native hit queries remain supplied in the binary probe.
Full `5137f0` main-loop admission timing, live global modality/HUD callbacks,
model112 GPU effects and PAL3A artwork remain unbound.
Ordinary encounter, full-pose and unsupported-action/graphics gates stay closed.

Twenty Spell histories now compose physical wheel/root/list input, actual
`43ebe0`/`43f080`/`441730` list/keyboard/scrollbar code, `51a930` mailbox
forwarding, `4dcf80` consumption and `4f9590` compact owned-row mapping with
the same natural target-group/selector/global-paint path. Source0/4, wind301
(single) and earth321 (group), and steady/right/Escape/confirm/simultaneous
histories cover612 original frames. Shipped catalogs and GDB target modes/
costs execute; owned flags, neutral resources/status, five enabled rows and
cached widgets are supplied. The `4f9390` population/first-row/hover reset,
description writes and one-child scrollbar dispatch remain controlled, as do
the Attack probe's hit/facing/camera/effect/device/time/audio/render leaves.
Model108 remains inactive. This is not a full native constructor/loader,
font/OS/GPU or main-loop command-admission acceptance test.

On row consumption, the Spell root hides and queues the earlier target slot;
that slot cannot initialize its group until the following selector scan.
Its first actor callback runs one update later. Both opening frames retain
source118 and clear112; accepting a row must not highlight targets yet.
Callback exit clears target flags immediately, and the next group scan
publishes completion. Cancellation then reuses a *later* Spell-root slot,
which runs in that same selector scan: it restores source118, retained tab,
fresh rows/selection and the panel artwork without replaying hidden input.
Attack's extra wheel-return delay therefore must not be applied to Spell.

Native-skinned Spell-row activation now owns these phases. Programmatic
`begin_spell`/`begin_attack` and functional fallback controls are unchanged.
Reopened native lists also accept their next permitted pointer hover while
a scene-originated mouse button remains held; ImGui's outside-click ownership
must not suppress that native hit test until release. This uses focused-root
bounds without forcing focus or claiming native global/modal ownership.
`PAL3_SPELL_TARGET_FRAME_ORACLE` checks2448 actual-art frames across four
viewports: source/target label and model masks, wheel/Spell visibility, exact
pending command source/spell/single-or-group target, entry/activation audio,
retained tab, cleared/reacquired hover, source hold and unchanged HP/MP.
Live fixture definitions mirror native IDs/modes/costs but use controlled
offensive data; unsupported native target modes remain disabled and are not
activated. No original spell-effect/formula or selected-model GPU claim follows.

Twenty-four asset-backed host variants now cover420 physical UI draws, including
source0/4, four viewports, physical Earth-tab selection for source4, both
source-only opening frames, group targets and another source ready/not-ready.
Admission remains impossible on the callback exit frame. Completion either
admits one owned316 (source0) or
321 (source4) command into its existing preparation timeline and releases
selection hold, or paints the returned panel without a command or cost.
The next party source stays unheld/unselected through repeated draws until
another host update permits its wheel. Existing authored `z06`/one-effect host
coverage still passes separately. Source invalidation also discards the new
queued phase. Follow-navigation unload and retained encounter-owner tests
remain intact; frozen initial scene navigation is still not a live follow
planner.

The following manager/preparation/cast/Attack controls directly install
persistent `513840` in native command slot0. They verify that supplied
placement, not battle entry's placement; see the entry-owned correction below.

Twelve additional histories compose the physical wheel/Spell301 list,
natural target completion and selector/global paint with actual `5137f0`
manager scans, persistent `513840`, `515b20` command allocation, `4dc510`
clearing and `4dc3f0` next-source initialization. Two ready party slots0/4
and Attack/Spell confirm/cancel/hidden-new-press controls cover294 original
frames. A published command survives until the next manager pass; its entire
11-DWORD packet reaches a newly allocated later action slot in that same pass.
The consumer clears the pending packet, selected source/global and label,
unpauses the timeline, and does not restart its ready-source scan. Only the
following update selects/holds the other source and paints its cached wheel,
without delivering that frame's previously hidden input to the new root.

This exposed a live next-source wheel appearing one paint too early.
Native-skinned automatic selection now respects command consumption until the
following command-manager update, not merely until another GUI draw; newly
shown automatic roots also paint without receiving hidden input. Command
admission itself is **not** delayed another frame: the engine paints UI before
director updates, so the immediate post-publication host advance already maps
to the next native manager pass. Functional fallback and explicit source
selection remain caller-driven.

`PAL3_PLAYER_MANAGER_FRAME_ORACLE` checks1176 actual-art frames across four
viewports, including exact logical command, labels/model flags, cached button
states, root visibility, return hover/tab, audio and the other source's hold.
The existing target-frame replay supplies busy/readiness at the same bounded
action leaf as the native probe. Native Attack `513fd0` and Spell `514870`
bodies are capture-and-retire controls that execute real `515c50` retirement;
they do **not** verify action initialization, hold release/reset, preparation,
models or effects. Initial selector/current-source ownership, neutral role
flags, ready meters and round limit1000 are supplied; `4f7fc0` maintenance and
`4d5f40` HUD-message enqueue are controlled.
Prior population/widget/hit/device/audio/render controls and inactive
model108 remain. All89 focused portable/original-art/host tests pass, along
with normal and PAL3A-only checks. Full action-body admission, source/HUD/global
modality, loader/render clocks, model112 GPU effects, PAL3A artwork, ordinary
encounters, full-pose restore and unsupported actions/graphics remain gated.

The next Spell slice replaces the capture-and-retire preparation callback with
actual `514870` initialization and persistent waiting, including `4eea70`'s
no-combined-action path, `4db920` release, `4db6a0` readiness, `4db730` reset,
`4f76c0` owned rank and `4db640`/`4f3920`/`4db780` speed/rate selection.
Actual `4db5c0`/`4dba60` meter updates now execute between the manager and actor/
selector stages. Twelve histories cover396 original frames: source0/4, raw
ranks0..2, speed20, and the other party source ready/not-ready. Preparation
clears readiness, releases hold, preserves existing action progress, selects
the capped action rate and requests actor state4 exactly once.

This exposed a second live boundary error: choosing the next source during
GUI painting was too late to pause the preceding command update's meters.
The host now chooses automatic native sources in its command-update phase,
before advancing meters, never in GUI painting. At16ms/rank0/speed20, the
original and owned preparation progress both reach192 on admission. The next
update retains192 when another source opens its wheel, versus384 when no
other source is ready. Repeated GUI draws cannot select a source or advance
preparation; mode reactivation likewise waits for a command update.

`PAL3_SPELL_MANAGER_PREPARATION_ORACLE` checks1584 actual-art/core frames using
the actual owned spell queue and clock, not a supplied preparation result.
It compares readiness/action/rate/preparing/hold/pause alongside the existing
root, button, label/model, pending-command, audio and return checks. The24
real-host variants also verify pause before the meter tick and continued
preparation without another ready source. Their rebuilt scalar and host clocks
are aligned. The separate authored `z06`/one-effect test supplies no other ready
source until preparation completes; it must not rely on absence of GUI draws
to suppress native selection.

Combined-action count `479250` is supplied0; actor-state `50a8e0` is a recorded
leaf rather than native model playback. Timeline drawing `4dbb20`/`4dbd40`,
maintenance/HUD and prior widget/population/hit/device/audio/render leaves
remain controlled, with model108 inactive. Nonempty combined-action redirects,
real actor/model/render clocks, status/mode cancellation and
full-loop/global/modal/windowed/GPU/PAL3A-art acceptance remain separate.
Ordinary encounter, full-pose and unsupported action/graphics gates stay closed.

Preparation-to-cast controls now execute actual `514ae0`: source hold,
group14 allocation, all seven callback registrations, `4fc940` kickoff,
`4db710` reset of **both** meters, and `4fc9c0` persistent waiting. Eight
physical histories cover272 native frames: sources0/4, raw rank0 versus
instant raw rank3, and real earlier/later free callback slots. Rank0's
completion threshold is supplied after its real preparation initialization;
this is not a natural animation-clock completion test. The complete11-DWORD
packet survives allocation. A later cast slot initializes in the preparation
retirement pass; an earlier slot initializes on the next manager pass.
While waiting, action remains11500/preparing/unheld and readiness remains0.
First cast initialization holds the source and clears ready/action/preparing.
Consequently, a speculative extra readiness tick or unconditional cast-delay
fix would be wrong; the existing owned presentation startup already gives
the correct meter state for the later-slot path.

A second eight-history/272-frame control replaces the earlier-slot fixture's
supplied no-op manager callback with actual resident guard `515760` in slot1.
The guard initializes group19/three callbacks and persists while physical
Spell selection allocates preparation in slot2. With the guard retained,
cast3 runs immediately. A supplied other-role counter increase at row+590
instead executes actual guard cleanup `4f3a30`/`515c50` before prep2 runs:
cast1 then waits a pass. No callback-slot used flags are fabricated. Guard
group activation/model bodies and the damage pipeline are not bound here.
The existing owned command queue already retains guard entries after
presentation completion, independently of group19's actor-task lifetime.
The missing operation was preparation-to-cast **reallocation**, not a second
generic pool. Spell preparation now allocates a `CastQueued` entry in the
first free slot before retiring itself, preserving its logical action ID.
The ascending command scan publishes `SpellReady` only when it actually
reaches that new entry. Earlier holes wait a pass; later slots do not.
Exhaustion returns `QueueFull` without accepting a nonexistent cast; native
exhaustion/dialog behavior is not claimed.

`PAL3_SPELL_CAST_SLOT_ORACLE` checks544 actual-art/core frames across four
viewports for the four later-slot cases, including queued command, root,
button, label/model, audio and exact preparation/cast meters. It starts the
owned presentation from its own `SpellReady` event, not an oracle-supplied
cast result. `PAL3_GUARD_SPELL_CAST_SLOT_ORACLE` adds1088 actual-art/core
frames for all eight resident-guard cases, including earlier-slot waiting,
using the owned guard queue and processed-turn input rather than supplied
busy/readiness or cast results. Before the fix, the earlier-slot control at
source0/rank0/frame29 reproduced cleared/held cast meters instead of native
action11500/preparing/unheld. All16 native histories pass; the12 live-bound
cases supply1632 cast-boundary art/core frames. The separate dummy-manager earlier
fixture remains excluded because it has no live command owner.
Presentation timing is supplied and never advanced in this
bounded replay; native group14 actor/model/FX callback bodies are no-ops,
not actual effect or group-completion acceptance.

The actual asset-backed host test now covers32 variants/552 UI draws,
including eight raw-rank3 cases with owned316/321, actual authored cast
startup, cleared labels, held source and both meters reset in the admission
update. Existing raw-rank0 pause-before-tick and cancel cases remain. Eight
additional actual-actor host cases verify that real guard mode-expiry before
casting defers an earlier slot, while a retained guard allows later-slot
startup in the same update. These supply preparation completion and mode
inputs; they are not a natural damage/turn pipeline acceptance test.
Two portable regressions cover completed-but-resident guards and fail-closed
cast allocation. Prior party/enemy preparation oracles resolve the stable
action ID after handoff instead of assuming its storage slot never changes.
The106 portable command/UI/follow/encounter regressions and eight targeted
original-art/host tests pass, as do default and PAL3A-only checks.
The older group14 ownership oracle now explicitly supplies its over-only
model events at frames6/8, rather than accidentally including authored work
messages from a large mesh-clock step. Its actor-idle mismatch reproduced
with the old inline cast path as well; this corrects the controlled-input
fixture, not production event delivery or natural render-clock acceptance.
Shared PAL3A logic remains
the default; PAL3A artwork, natural render/model clocks, windowed/GPU,
ordinary encounters, full-pose and unsupported action/graphics acceptance
remain gated. Follow still requires a genuine mutable navigation owner,
never the scene's historical initial-navigation snapshot.

Attack initialization now executes actual `513fd0` after physical wheel/target
input, `513840` dispatch and `515b20` packet copying. Eight histories cover168
native frames: sources0/4, another source ready/not-ready, and steady versus
controlled callback completion. The actual no-combo `4eea70` branch holds the
source, allocates group11, registers `4fe550/4fe660/4fece0/4fefb0/4fe600`,
kicks the group, resets both meters and waits through `4fc9c0`. Actual
`4fe550/50a8f0` acquisition and `4fe600` release run as well. Only the three
middle camera/movement/hit/return callback bodies are controlled. In completion
histories they write their own finished state; actual group scanning publishes
completion, then the next manager pass cleans up and releases the hold.
This is not natural movement, pose or damage completion acceptance.

Sixteen separate original `4f7820` controls correct an earlier interpretation:
this function validates packet shape, not full source/target combat state.
A scalar target0..10 succeeds immediately, including absent/dead/excluded
targets. Otherwise it scans mask bytes at packet+1d, requiring a selected role
to be present, alive and clear of row+597/+598 exclusions. This does not justify
relaxing the owned action's safer admission/effect-time rules.

`PAL3_ATTACK_MANAGER_INITIALIZATION_ORACLE` binds the four steady histories
to336 actual-art/core frames across four viewports. It queues actual owned
Attack commands and advances their own manager/timeline, without supplying
hold/reset results. The actual-actor physical target test now adds32 variants/
448 UI draws across those viewports, sources0/4, overlapping eligible versus
invulnerable targets, and another source ready/not-ready. Authored melee
startup holds the source and resets both meters in the admission update.
Repeated GUI draws cannot select another source; the next host update selects
and pauses for it only when ready. That behavior matches this supplied-manager0
initialization path; actual entry-owned ordering is corrected below.
Shared PAL3A policy is unchanged. Controlled native completion cases
remain excluded from owned replay. Nonempty combined-action redirects,
allocation-failure behavior, natural group/model/render clocks, PAL3A artwork,
ordinary encounters, full-pose and unsupported actions/graphics remain gated.

**Entry-owned command order and capacity.** Local original initializer
`512e6d` registers entry `513eb0`. Executing that allocated entry through actual
`5137f0` shows that it allocates persistent `513840` **before** retiring itself:
entry0 becomes manager1/free0, not manager0/free1. Its camera-group registrations
execute; group storage is then cleared under the supplied ready/idle setup.
This does not establish natural entry-camera or constructor completion.

Four capture-leaf histories/102 frames establish the changed ordering. If the
selector publishes on P, manager1 consumes on P+1 and allocates earlier action0
after the scan has passed it. The source remains ready11500/held/not-preparing,
with no action startup that update. Action0 starts before manager1 on P+2;
the other ready source still opens its wheel on P+2, after selector update.
This is ascending-slot scheduling, not an arbitrary extra admission delay.

Twelve actual `514870` histories/396 frames cover sources0/4, raw ranks0..2
and another source ready/not-ready. Preparation starts on P+2. With another
ready source, manager1 pauses the same update before the scalar tick, so
initial preparation progress is0, not the supplied-manager0 control's192
at16ms/rank0/speed20. Four more histories/84 frames execute actual `513fd0`,
group11 registration/kickoff, meter resets, waiting and `4fe550/50a8f0`
actor acquisition under entry-owned order. Consumption leaves the actor
unacquired; initialization/acquisition occur on P+2. The three middle
camera/movement/hit/return callbacks remain no-ops; no completion is supplied.

The live host now scans command slots before manager1, consumes UI/adopts
the next source, then scans later slots and advances meters. Direct core
advancement still performs a full scan. This preserves first-free allocation,
earlier/later preparation-to-cast handoff, and source pause before ticking.
The portable regression exercises both earlier and later first-free action
slots. Old explicitly supplied-manager0 host controls retain that placement
rather than being relabeled as entry-built.
`PAL3_ENTRY_SPELL_PREPARATION_ORACLE` checks1584 actual-art/core frames;
`PAL3_ENTRY_ATTACK_INITIALIZATION_ORACLE` adds336. Asset-backed physical
Spell target and overlapping Attack tests exercise80 and64 variants over
sources0/4 and four viewports, covering both placements, cancellation/
invulnerability and other-source readiness. Raw-rank3 Spell startup is also
covered by the owned host; the earlier preparation-only controls cover
ranks0..2, with actual rank3 cast-boundary controls below.

Twelve actual `515b20/515c50` capacity controls cover Attack/Spell/Defend,
direct manager0 and actual entry-built manager1, and first/last reusable holes.
With supplied occupied-action used flags, the1024 native slots have room
for1023 actions because the persistent manager occupies one. Actual first-free
allocation/copying reuses native0 when manager1 owns slot1. The owned queue now
reserves that persistent slot, and full-queue/hole regressions preserve pending
selection hold, IDs, RNG, resources and Spell credits on safe rejection.
The native warning MessageBox is explicitly bypassed, including its
near-capacity warning; modal UI and native failed-command recovery are **not**
accepted. Natural scheduler/main/render/model clocks, combined executors,
PAL3A artwork, ordinary encounters, full-pose and unsupported graphics/actions
remain gated. PAL3A shares the fundamental ordering/capacity policy absent
contrary original evidence.

Verification:104 targeted portable regressions and11 original-art/core/host
tests pass, including the1920 new entry-owned art/core frames and both
real-model host tests. Default `shared`/`yaobow` and PAL3A-only
all-target checks pass; formatting/diff checks remain part of the gate.

Eight entry-owned cast histories/272 native frames now execute actual
`514870` and `514ae0` for sources0/4, raw ranks0/3 and another source
ready/not-ready. Preparation0 allocates cast2 before retiring itself, with
manager1 between them. Rank3 initializes the cast on P+2, not P+1; manager1
can select/hold the other ready source in that same P+2 update before cast2
holds the caster and resets both meters. Rank0 supplies its scalar threshold
only after actual initialization, then initializes cast2 on P+3. This is
not natural preparation completion. Actual group14 allocation, all seven
registrations, kickoff and persistent waiting execute; all seven model/FX
callback bodies remain no-ops, with no damage or group completion acceptance.

`PAL3_ENTRY_SPELL_CAST_ORACLE` binds1088 actual-art/core frames to the owned
queue, including instant casting with the next source's wheel already open.
The80-variant physical host test adds raw-rank3/other-ready cases for both
placements, using actual316/321 assets, retained authored casts, source holds
and initiative pause. The dedicated ignored test
`shipped_entry_owned_commands_match_original_frame_order` requires all three
entry-owned preparation/Attack/cast oracle variables and checks3008 frames
over four viewports. It cannot silently skip these controls when an unrelated
optional legacy oracle variable is absent.

The entry-owned defer window also exposed a host ownership gap: unloading
the source entity after admission could advance the command clock and
initialize scalar command state before presentation validation failed.
Queued source ownership is now checked before the host clock or command
scan, reusing the existing active-role/manual-playback owner check and
blocked-host policy. Sixteen actual-asset controls cover Attack, Defend and
ordinary/instant Spell, sources0/4, and individual source versus arena unload.
No clock, meter, MP or presentation startup occurs after invalidation.
These are owned runtime lifetime regressions, not native entity-unload
semantics or ordinary encounter acceptance. Existing death/interruption and
both-title follow-release/captured encounter-owner regressions remain required;
the historical initial-navigation snapshot is still not a mutable live planner.
Latest verification passes104 portable and15 original-art/core/host tests,
default `shared`/`yaobow` and PAL3A-only all-target checks, and formatting/diff
checks. Queued target rebinding, full native source-slot lifecycle,
group14 model/FX completion and windowed/GPU scope remain unaccepted.

**Target invalidation feedback and queued target owners.** Sixteen original
physical Attack/Spell301 histories/380 frames now vary battle-row life242,
presence241 and HP24c after a real hover selected slot8. The first dead update
retains raw8 but clears its model112/label118 feedback. The next update selects
fallback5. If all opponents die, that next update instead completes without
a command, then returns through the existing delayed wheel/Spell path.
Restoring8 after fallback does not steal selection back without a new hit.
An earlier first-frame-only interpretation missed this delayed retarget.
The live native-skinned UI now retains one update of invalidation before
reselecting or returning; invalid Attack feedback clears immediately rather
than keeping a stale highlight. Functional fallback remains immediate, and
safe command admission/effect validation is not relaxed.

**Native revive (`conditions[24] == 2`) for spells, items, and skills.**
Clean-room disassembly of `PAL3unpacked.exe` (`0x4f6cd0` `CanRevive`,
`0x4fd61a..0x4fd653` target eligibility, `0x4ef4a0` `ApplyConditions`, and
`0x4f2660`/`0x4f2690`/`0x4f2750` friendly spell/skill/item execution order)
verified that revive is signalled by `conditions[24] == 2` on friendly
spells/skills/items. When `CanRevive` holds, dead non-removed party slots
(`0..5`, `!vitals.enabled || hp <= 0`) stay selectable alongside living allies
and are preferred as the default target. Execution runs `ApplyConditions`
before `ApplyResources`. Yaobow's revive preparation re-enables a dead actor
(`vitals.enabled = true`), clears pending death/poison/stat modifiers/barriers,
and resets ATB timeline progress to `0` before healing HP. As in the retail
condition-25 clear (`0x4f44b2` / `0x4e6075`), an admitted packet requests
`wd004` here only if the battle slot was already disabled, before any HP
recovery cue. An already-alive ally only has its Death byte cleared, preserving
ATB progress. Ordinary KO and field revival do not use this battle cue. Under player AI
`strategy.negative`, dead-ally revival (`skill -> magic -> item`, native
`+100000` bonus at `0x4f5adc`/`0x4f5def`/`0x4f60da`) takes priority over
living-ally healing. PAL3 and PAL3A share this revive logic.

**Native Hermit (`conditions[22]`, state 23) and Dying (`conditions[23]`, state 24).**
Clean-room disassembly of `PAL3unpacked.exe` (`0x4f3e20` `SetRoleState`, enable
jump table `0x4f4780`, disable handler `0x4f46c0`) verified:
- `conditions[22] == 1` (`0x4f437b`, Hermit / `vitals.invulnerable`): clears
  mutually exclusive states `14..=23` (`0x4f3eaf..0x4f3ecf`), sets
  `vitals.invulnerable = true`, and assigns a 5-turn timer (`+0x4c6`). While
  active, `0x4f3e2b..0x4f3e40` ignores all other state mutations except
  `state == 23` (so `conditions[22] == 2` dispels it and `finish_turn` expires
  it after 5 turns).
- `conditions[23] == 1` (`0x4f4411`, Dying): sets the Dying byte and caps HP
  at `maximum.hp / 10` unless Hermit blocks the request. Request `2` clears
  the byte. Accepted turns and ordinary healing do not clear it.
- The resource normalization pass (PAL3 `0x4f7880`, PAL3A `0x4e885d`) also
  sets Dying for positive HP strictly below `maximum.hp / 10` (integer
  division), or clears Dying and sets Death (state 25) at zero HP while
  disabling the actor. Combined eligibility checks these stored bytes, not
  current HP. PAL3A skill `4505` can set Death directly, bypassing ordinary
  damage absorption while retaining its boss immunity.

**Native Seal Magic (`conditions[14]`, state 15), Seal Item (`conditions[15]`, state 16), and Poison Immunity (`conditions[25]`, state 26).**
Clean-room disassembly of `PAL3unpacked.exe` (`0x4f41f0`/`0x4f4212`/`0x4f446a`,
wheel checks `0x4dc2c4`/`0x4dc2f9`, dispatch checks `0x4fd7fc`/`0x4fd813`, and
AI checks `0x4f758b`/`0x4f7608`) verified:
- `conditions[14]` (state 15, `magic_sealed`) disables the Magic wheel button
  (`open_spells` / `enabled[1]`), cancels queued spell dispatch in `commands.rs`,
  and suppresses player AI magic choices.
- `conditions[15]` (state 16, `item_sealed`) disables the Item wheel button
  (`open_item` / `enabled[3]`), cancels queued item/skill dispatch in
  `commands.rs`, and suppresses player AI item choices.
- Enabling any condition in `14..=23` (`magic_sealed`, `item_sealed`,
  `reflect`, `physical_barrier`, `magic_barrier`, `invulnerable`) clears all
  other mutually exclusive conditions in `14..=23` (`0x4f3eaf..0x4f3ecf`).
- `conditions[25]` (state 26, `poison_immune`) coexists with `14..=23`, blocks
  poisons `1..=5` (`0x4f3ea1`), and is blocked only while invulnerable.
Shared PAL3/PAL3A parity across `battle.rs`, `commands.rs`, `ui.rs`, and `ai.rs`.

**Native Hold (`conditions[13]`, state 14), Sleep (`conditions[16]`, state 17), Chaos (`conditions[17]`, state 18), and Berserk (`conditions[18]`, state 19).**
Clean-room disassembly of `PAL3unpacked.exe` (`SetRoleState` `0x4f41c6`/`0x4f4234`/`0x4f429b`/`0x4f42d5`,
manual-control check `0x4f0760..0x4f07c8`, evade check `0x4f0bc0..0x4f0bf1`,
Protect check `0x4eeebd`, wake-on-damage `0x4f2dda..0x4f2df5`, ATB ready loop
`0x513925..0x513ab8`, and Chaos/Berserk AI `0x4d7156`/`0x4d8580`/`0x4d8793`/`0x4d8b01`/`0x4d8d41`) verified:
- `conditions[13]` (state 14, Hold/`cannot_evade`): 4-turn timer, blocks manual
  control, skips ready turns (resets ATB), suppresses evasion, and blocks Protect.
- `conditions[16]` (state 17, Sleep): `(rand() % 7) + 2` (`2..=8`) turn timer,
  blocks manual control, skips ready turns, suppresses evasion, and wakes
  immediately on HP damage (`delta < 0`).
- `conditions[17]` (state 18, Chaos): permanent (`0x7fff`) until dispelled/overwritten,
  blocks manual control, auto-attacks a random alive non-self actor across all 11 slots
  (allowing friendly fire).
- `conditions[18]` (state 19, Berserk/`double_damage`): permanent (`0x7fff`),
  blocks manual control, routes ready turns to offensive AI dispatch, and doubles
  physical attack damage.
All 26 native status conditions (`states 1..=26`) are now wired across spells,
items, skills, turn timers, UI, and AI with shared PAL3/PAL3A parity.

**Complete 19-icon native combat status HUD & enemy target-label parity.**
Clean-room disassembly of `PAL3unpacked.exe` (`CBUI::Create` `0x51706c..0x517615`,
texture table `0x570454`, and `ShowRoleState` `0x50b580..0x50ba50`) verified all 19
`ui/combat/state/specstate/*.tga` status icons:
- Stat buffs/debuffs (`states 6..=13`, order `attackinc/dec`, `defenceinc/dec`,
  `speedinc/dec`, `luckinc/dec`): Party HUD at `(PANEL_X[slot] + 15/39/63/87, 576)`
  with `[22, 23]` size; enemy target-label packed at `24px` (`0x18`) X-step.
- Exclusive conditions (`states 14..=23`: `stable`, `blank`, `forbid`, `sleep`,
  `chaos`, `mad`, `mirror`, `wall`, `bound`, `hermit`) at `(PANEL_X[slot] + 111, 579)`
  and Poison Immunity (`state 26`: `immunity`) at `(PANEL_X[slot] + 131, 579)`;
  enemy target-label packed at `20px` (`0x14`) X-step.
Verified against both PAL3 and PAL3A shipped assets (`shipped_status_icons_draw_packed_cropped_and_paused_at_four_viewports`,
`shipped_enemy_statuses_use_full_viewport_pixels_packed_steps_and_no_party_pulse`,
`shipped_pal3a_combat_ui_skin_loads_and_renders_party_hud_wheel_spells_and_results`).

**Enemy AI status-condition parity (`ai.rs`).**
Clean-room disassembly of `PAL3unpacked.exe` (`0x4d8400..0x4d86c0`,
`0x4d97e0..0x4d9850`, `0x4f7608`, `0x513a82`/`0x513a91`) verified:
- Enemy Hold (`14`) and Sleep (`17`) skip ready turns (`Ok(None)`).
- Enemy Chaos (`18`, `0x4d8580`) draws `rng.next_u15() % 11` up to 512 times for
  an enabled, non-invulnerable, non-self, at-rest actor across all 11 slots
  (allowing enemy friendly fire).
- Enemy Seal Magic (`15`, `0x4f7608`) suppresses offensive spell casting and
  falls through to physical attack.
- Enemy physical target selection (`0x4d97f9`) skips Hermit (`23`,
  `invulnerable`) targets, and actors with Hermit/Wall/Mirror/Hold/Berserk no
  longer trigger `UnsupportedStatusOrFormation`.

**PAL3/PAL3A normal weapon line damage.** Retail mask builders PAL3 `0x4ef980`
and PAL3A `0x4e1374` capture targets before the attack animation. Enemy
columns are slots `{5,8}`, `{6,10}`, and `{7,9}`. Enemy row anchors `5/7/10`
select `{5,7,10}`, anchors `8/9` select `{8,9}`, and anchor `6` selects itself.
Party lines use occupied formation tiles and rotate with the arena element.
Back-row protection is an anchor-selection rule, not a filter on secondary
hits. Each animation hit packet rolls critical once, checks rest separately
for every captured recipient, and in PAL3A credits titles once per packet
rather than per recipient. PAL3 Jing Tian's ordinary attacks use a column even
with the Wooden Sword (`6601`); Magic Sword (`6603`) charge and release are
separate from that pattern. PAL3A uses the equipped weapon's own subtype.

**PAL3 Magic Sword release (`0x10d`, `battle.rs`, `commands.rs`, `ui_skin.rs`, `ui.rs`, `presentation_host.rs`).**
Clean-room disassembly of `PAL3unpacked.exe` (`0x5196c0..0x519717`,
`0x4dc997..0x4dc9c0`, `0x514610..0x514860`, `0x4f0830..0x4f09d3`,
`0x4f1b20..0x4f1c3b`) verified and wired end-to-end:
- Wheel button `0x10d` (`ui/combat/control/mj{0,1,2}.tga`, PAL3-only) is created
  first in `CBControlPanel`, so reverse child dispatch (`0x445c60`) routes input
  to it only when no enabled wheel button (`0x103..0x10c`) is hovered.
- Clicking `0x10d` when Jingtian (`source == 0`) has `magic_sword == true` and
  `charge > 199.9f` (`0x4dc284`) hides the wheel and completes selection
  immediately without target picking (`BattleUiCommand::MagicSword`).
- `BattleCommands::queue_magic_sword` / `resolve_magic_sword_command_with_notices`
  read `spell_id` from `role0.magic_sword_charge`, fill alive non-invulnerable
  all-ally (`target_mode == 2`) or all-enemy (`target_mode == 4`) targets,
  display the trick name banner (`0x4fd880`), apply `0x4f27b0` per target and
  `0x4f2910` source cost, reset `charge = 0.0` (`0x4f1c2d`) and ATB timeline
  (`0x514805`), and emit `MagicSwordCancelled` if charge drops before execution.

PAL3 trick `2221` is an exception to that target filter: its `0x10d` target
mask admits present, non-removed KO'd allies and does not filter Hermit.
It applies resources before conditions. A KO'd ally receives
no HP or MP; the subsequent Death clear requests `wd004` once, and zero-HP
normalization disables the slot again. See
[`pal3_windows_verification.md`](pal3_windows_verification.md) for the captured
cue order and replay scope. This is not formal Combined Action command `0x10e`.

**Zi Xuan (slot 3) melee presentation (`movement.rs`, `melee_presentation.rs`).**
Clean-room disassembly of `PAL3unpacked.exe` (`0x4fe660..0x4fe8a7`,
`0x4fefb0..0x4ff169`, `0x50d440..0x50da50`) verified and wired:
- `ZiXuanTravel` (`0x50d440`) plays one-shot `"z03"` with `"we013"` (AIL loop
  count `1` = play once, stopped on finish/cancel) and footstep volume `0.4`
  (`0x3ecccccd`), waits for `"flyup"`/`"flydown"`/`"over"`, moves at
  `2.0 * distance` while spinning yaw at `720.0 deg/sec` (`0x56ffe0`) separate
  from `initial_heading` for the `FRAC_PI_2` overshoot snap, and restores her
  approach heading on arrival (`0x4fe865` → `0x50e0d0`).
- `MeleePresentation::motion_clips` and `phase_travel_sound` admit slot 3 with
  `"z02"`/`"wd027"` (`weapon_subtype == 4`) or `"z01"`/`"wd026"` otherwise.

**Long Kui (slot 2) bow ranged attack (`weapon_subtype == 5`, `melee_presentation.rs`).**
Clean-room disassembly of `PAL3unpacked.exe` (`0x4fe70a..0x4fe75c`,
`0x50e160..0x50e318`, `0x50e5f2..0x50e63f`, `0x50a2b0..0x50a475`,
`0x50e737..0x50e772`, `0x50e947..0x50e99c`, `0x4ff062`) verified and wired:
- `source < 5 && weapon_subtype == 5` stays at `rest`, faces the target in place
  (`Phase::FaceTarget`, `0x50e160`), plays `"z01"` (`0x50e550`, skipping primary
  marker and firing `hit_divisor` hits + `"wd024"` on secondary marker), and
  restores `rest_yaw` + idle `"z04"` without blinking or touching model alpha.
- Long Kui scythe (`weapon_subtype == 7`) uses `z02` and the blink/standard
  approach plus blink return. The public melee path also admits fallback
  weapons with `z01`; the shipped body/paired-weapon fixture completes
  scythe attack and return. Native rendered weapon appearance remains unverified.

**Physical on-hit status procs (`battle.rs`, `setup.rs`, `ai.rs`).**
Clean-room disassembly of `PAL3unpacked.exe` (`0x4f0e3f -> 0x4f1cc0`,
`0x4f0e4b -> 0x4f2560`, `0x4f98b0` mode 4 at `0x4f9f1f`, `0x4f3380`/`0x4f33d0`,
`0x4f3d10`, `0x4f1fa0` cases `1`/`27`/`28`/`30`) verified and wired:
- Party weapon on-hit procs (`0x4f2560`): `setup.rs` populates
  `PhysicalActor::weapon_on_hit_chances[0..23]` from `weapon_condition_flags`
  and `conditions`; on a non-reflected physical hit, `battle.rs` scans indices
  `0..23` in order, rolls `roll_percent(chance)`, applies the first winning
  native state `1..=23` (`0x4f3e20`), and returns immediately.
- Enemy `normal_attack` on-hit procs (`0x4f1cc0`, jump table `0x4f1f28`): rolls
  `5 + effective_luck(source) - effective_luck(target)` (`0x4f9f1f`) and
  dispatches `901..=911`/`916..=921`/`926..=928` (native states `1..=5`,
  `14..=19`), `912` (`AbsorbMP`/`AbsorbQi` up to 10 each), `913` (native
  `money/200 - money/100 <= 0` no-op), `915` (random poison `1..=5` unless
  `poison_immune`), and `922..=925`/`929` (no-op). Only `914` (steal item from
  external player inventory `0xc05f30`) remains gated as
  `UnsupportedOnHitEffect`.

**Equipment passives (`battle.rs`, `setup.rs`).**
Clean-room disassembly of `PAL3unpacked.exe` (`0x4edf10..0x4ee528`,
`0x4ecc3f..0x4ecd10`, `0x4ef1c0..0x4ef203`, `0x4f2d2d..0x4f2d78`,
`0x4f0cc3..0x4f0ee0`, `0x4fb41c..0x4fb451`, `0x4f98d9..0x4f992c`) verified and
wired across all non-weapon slots in `setup.rs` (removing the shipped
`unsupported_equipment` gate):
- `amounts[0..3]` (`+0x2a0/+0x2a4/+0x2a8`): per-turn HP/Qi/MP % regeneration
  in `process_turn_start_with_notices`.
- `combat_percentages[3]` (`+0x29c`): `throw_hit_bonus_percent` (`0x4f98b0(1)`).
- `conditions[25]` (`+0x2ee`): permanent `poison_immune` (`+0x48f`).
- `use_kind` `20..=24` (`0x4ee430`): `20` (`+5%` EXP), `21` (`+15%` EXP,
  `+5%` money), `22` (`+10%` positive item amount in `resolve_player_item`),
  `23` (`+5%` steal chance), `24` (`+20%` EXP).
- Special items (`0x4ee390..0x4ee405`): 5-piece set (`80015`/`84018`/`83012` +
  `{8153, 8154}`) sets `money_shield_set` (absorbs HP damage from party money
  in `apply_hp_with_notices`); ornament `8110` sets `counter = true` (`+0x2bd`).

**Enemy AI support/heal/buff/cure, `kind == 3` healing magic, and `uses_items` stub (`ai.rs`, `battle.rs`, `commands.rs`).**
Clean-room disassembly of `PAL3unpacked.exe` (`0x4d7120..0x4d8580`,
`0x4d94f0` AI cache, `0x4f4aa0` HP-delta estimate, `0x4f4da0` heal selector,
`0x4f5070` offense selector, `0x4f5330` buff selector, `0x4f6370`+`0x4f6d30`
cure selector, `0x4f3c20`/`0x4f3c4c` negative-state table, and `0x4ed060 -> 0x4014f0`)
verified and wired:
- `MagicDefinition.kind == 3` (healing/restore magic, `target_mode == 1 | 2`)
  is now admitted alongside `kind == 1` in `battle.rs` (`0x4f2660` executes
  both identically).
- Enemy AI Healthy (`0x4d71e0`), Wounded (`0x4d7820`), and Critical (`0x4d7ef0`)
  trees now select area heal (`enemy_needs_area_heal`, `0x4d9a70`), self/ally
  single heal (`0x4d9920`), 50%-chance negative-state cure (`0x4dadd0`), and
  Healthy-tree ally buff (`0x4d9e20`), and `commands.rs` builds ally-group
  target masks (`slot >= 5`) for `target_mode == 2` enemy area spells.
- `profile.uses_items` no longer errors with `UnsupportedItems`; it draws the
  native `party_needs_area_action` 30% roll and matches `0x4014f0`'s `false`
  stub.

**Five Spirit Beads / Poison Pearl (`6119..=6125`) & Item `0x1856` (`6230`) (`battle.rs`, `spell_selection.rs`, `ui.rs`, `ai.rs`, `presentation_host.rs`).**
Clean-room disassembly of `PAL3unpacked.exe` (`0x40be1d..0x40be31` charge init,
`0x4f7050` `IsSpiritBead`, `0x4f70a0` `IsSpiritBeadCharged`, `0x4f7140`
`ConsumeSpiritBeadCharge`, `0x4f9713..0x4f9755` `CBItemList` enablement,
`0x51517a..0x515198` non-consuming execution, and `0x4f275e..0x4f2787` +
`0x4f3cc0` `IsPoisoned` in `ApplyItem`) verified and wired:
- `BattleState` tracks per-bead charges (`[u8; 7]`, initialized to `[3; 7]`).
  `CBItemList` (`item_rows_with_charges`), player auto-battle (`ai.rs`), and
  `validate_player_item` enable `6119..=6125` only while charged (`> 0`).
  Executing a Spirit Bead decrements its charge counter without removing the
  bead from battle or persistent inventory (`presentation_host.rs` omits Spirit
  Beads from `report.consumed_items`).
- Item `0x1856` (`6230`) is now admitted: on a poisoned target (`0x4f3cc0`) it
  runs normal item effects; on a non-poisoned target it applies
  `ChangeRoleHP(target, -99999999, 1, -1)` (`0x4f2c70`) and returns.
- Special item `use_kind` effects (`0x4f2310` `ApplyItemSpecial` -> `0x4f1fa0`)
  are now supported before `ApplyConditions`/`ApplyResources`: `use_kind == 1`
  (`0x4f3d10` random 5-element poison unless immune or already poisoned),
  `use_kind == 2` (`0x4f1fdf` guaranteed battle escape subject to `no_flee`,
  updating `report.escaped` and flee banner in `presentation_host.rs`),
  `use_kind == 25` (`0x4f2390` 32-swap shuffle of party five-element positions
  `1..=6` with arena sync), and `use_kind == 24 | 30` (`0x4f22b7` native no-op).
  `use_kind == 27` is also a native no-op (the signed money range never yields
  a positive deduction); `use_kind == 28` shares enemy attack `914`'s inventory
  theft, including PAL3A's one-item removal and PAL3's stack removal.
- Combined Actions (`合击`, IDs `501..=510`, command `0x10e`) use the title's
  own GDB and effect links: `CombinedActionDefinition` decodes `name` (`+0x00..0x20`),
  `target_mode` (`+0x250`), and `amounts: [i16; 3]` (`+0x25e..0x264`).
  `BattleCommands` redirects eligible Attack (`0x514034`), Spell (`0x5148b0`),
  and Skill (`0x514db7`) starts to `CommandKind::Combined` /
  `CommandEvent::CombinedReady`, resetting initiator progress without spending
  spell/skill resources or redirecting already-started actions. `BattleState`
  implements `0x4f0360` (`SelectCombinedTargets` modes `0..=3`, including
  mode-2 boss/highest-HP enemy fallback) and `0x4ef16e`/`0x4f2800`
  (`2 * sum(0x4ef7e0)` with ±10% variance and HP/Qi/MP sign flags).
  PAL3A `0x4e0ba4`/`0x4e3ba6` uses its rounded damage multiplier and treats zero
  resource flags as reductions. The host starts the linked effect independently
  of settlement, holds the stage through the authored impact time, and then
  publishes resource and hit/death feedback. See the [combined attack catalog
  and coverage limits](pal3_windows_verification.md#combined-attacks).
- Enemy battle-entry `initial_conditions` (`0x4ed5fa..0x4ed61f` calling
  `0x4f3e20` for native states `1..=23`) and enemy turn-start effects
  (`0x4ecd10..0x4eceab`: `turn_escape_chance` fleeing without XP/money/drop
  credit in `settlement.rs`, and enemy `7372` gaining Attack Up on turn 3) are
  now supported; only mid-battle summoning enemies (`7378`, `7395`) remain
  gated by `unsupported_turn_effects`.
- Enemy AI (`ai.rs`) now tolerates `vitals.removed` (escaped) actors and
  remaps enemy spell `7711` (`0x1e1f`) via native `0x4d9c7f -> 0x4fb6b0` to
  `[207, 215, 232, 224, 240]`, accepted by `validate_enemy_spell`.
- Persistent party poisons now copy into battle on entry (`0x4ed3d8..0x4ed40e`,
  removing `SetupError::UnsupportedConditions`) and write back to
  `PersistentState` on settlement (`0x4ed800..0x4ed861`).
- Enemy `normal_attack == 914` item steal (`0x4f1fa0(28)` at `0x4f2202..0x4f228f`)
  now executes natively when inventory/item data are supplied (counting category
  `0x0e` recovery items per `0x40d2be..0x40d32d`, sampling `rng % count`, and
  removing the full stack at `m_inventory[idx]`), synced back through
  `PresentationHostStep::stolen_player_items`.
- Live combat presentation parity now admits all 5 party slots (`0..5`) in
  `HitReaction::preflight` (adding Zi Xuan slot 3), `GuardPresentation::preflight`
  (also removing the poison restriction per native `0x50eda0`/`0x4ed010`/`0x4ed040`),
  and `VictoryPose::preflight_resources`; `EndingSurvivor::advance` skips the `"z20"`
  victory pose on Sleep (`17`) or Hold (`14`) per native `0x501da4..0x501e22`; and
  `BattlePresentationHost::enable_trial_casting` admits enemy ally-targeted spells
  (`target_mode` `1 | 2`).
- Enemy turn-time summoning for `7378` (`0x1cd2`, `accepted_turns >= 3`, 5% =
  `51/1024` into first empty or dead enemy slot `5..11`) and `7395` (`0x1ce3`,
  `accepted_turns == 2`, 20% = `205/1024` into first empty enemy slot `5..11`)
  now executes natively (`0x4eceab..0x4ed001` / `0x4f8bb0`) with fresh timeline
  registration (`0x4dbe60`), `processed_turns` reset, and live 3D MV3 entity
  installation via `BattleArena::replace_enemy_actor` / `BattlePresentationHost::install_summoned_enemy`.
- Player flee (`BattleOutcome::Other` / `TerminalPhase::Other`) now settles and
  exits natively (`0x4f7f7c..0x4f7fa9`, `0x4ed870..0x4ed8bc`): `BattleTerminal::select_flee`
  transitions on `step.escaped`, `BattleSettlement::prepare` writes back party
  HP (reviving KO members to `hp = 1` with the native `-2` favor penalty via
  `0x4f34e0`) plus in-battle magic/money/favor mutations without Qi/MP/poison
  copyback or victory XP/money/item rewards, and `ActiveTrial` waits for the
  `"FleeSuccess"` banner without opening Victory/Defeat result UI.
- Two-phase boss `738` (`0x2e2`) → `739` (`0x2e3`) parity (`0x4f2e1f`, `0x4f8fa0`,
  `0x4d71e0 -> 0x4db160`, `0x4fe95e`/`0x4ff09d -> 0x50c320`): un-gated `738`/`739`
  from setup, spells/skills/items/magic-sword, melee/reaction presentation, and
  movement (`570.0` fast travel speed on approach and return); when `738` reaches
  `hp == 0`, it skips death/rewards, cancels its commands (`0x5136d0`), transforms
  in place into `739` preserving formation and applying `initial_conditions`,
  swaps its 3D MV3 entity and plays `"z39"` via `PresentationHostStep::boss_transforms`,
  and `739` deterministically opens with group spell `7709` (`0x1e1d`, zero RNG
  draws) whenever `cur_hp == max_hp`.
- Boss `720` (`0x2d0`) blink-travel parity (`0x4fe943`/`0x4ff083 -> 0x50c970`):
  un-gated `720` from melee/reaction presentation and movement, wired
  `ActorBlinkTravel` to use `"z1"` for enemy slots (`5..11`) vs `"z04"` for
  party slots (`0..5`), and dispatched `720`'s melee approach (single
  `BlinkApproach` -> `StartAttack`) and return (`BlinkReturn` -> `RestoreBlinkRest`)
  through `ActorBlinkTravel`.
- Native battle-arena terrain lookup (`0x407350..0x4073d1`) and ornament `8114`
  (`0x1fb2`) battle-start stealth (`0x512fa2..0x513042`): `ScnScene::combat_terrain_at_role`
  reads raw nav byte 5 (`distance_to_border >> 8`, defaulting to `2` out of bounds)
  for `state.role_controlled()` in `ActiveTrial::prepare` instead of hardcoded `0`;
  `BattleSetup::build` rolls `rng.next_u15() % 1024 < 102` per active party member
  wearing ornament `8114` in slot 3 or 4 and applies Hidden (`state 23`).
- PAL3A battle arena and combat camera parity: enabled `GameType::PAL3A` in
  `ArenaConfig::load`, `BattleArena::load_ordinary_entry`, `EntryCamera::load`,
  and `EndingCamera::load`, verified against shipped PAL3A assets
  (`shipped_pal3a_arena_config_and_entry_load`, `shipped_pal3a_ending_cameras_load`,
  `shipped_pal3a_combat_ui_skin_loads_and_renders_party_hud_wheel_spells_and_results`).
- PAL3A party combat models & native starting equipment: recovered PAL3A's
  party battle body table (`0x4fc853..0x4fc894`: `["101","102","103","104","105"]`)
  into `party_battle_model_for_game` (`arena.rs`, `trial.rs`) and PAL3A's native
  starting equipment (`0x40aa83..0x40b245`) into `StatsState::new_for_game` /
  `PersistentState::new` (`stats.rs`, `persistent_state.rs`).
- PAL3A `datascript/action.txt` combat clips & `flexeff.data` catalog: added
  `CombatActionClips` (`action_clips.rs`, verified against PAL3A's
  `/basedata/basedata/datascript/action.txt`) and wired it across `BattleState`,
  `BattleArena`, `HitReaction`, `GuardPresentation`, `VictoryPose`,
  `MeleePresentation`, `ActorTravel`, `ActorBlinkTravel`, `CastingAnimation`,
  `BattleCommands`, `BattlePresentationHost`, and `ActiveTrial::prepare`.
  Added `EffectCatalog::read_pal3a` (`fileformats/src/pal3/effect.rs`,
  `0x4bd19c..0x4bd2f8`: 4-byte LE unpacked-size prefix `0x101d000` -> `0x8c000`
  templates [2048] + `0xf91000` effects [1024]), PAL3A weapon visibility
  (`weapons.rs`, `0x4fd285..0x4fd444`, `0x4fce74`, `0x55e5e0`), PAL3A party
  melee attack clips & sounds (`melee_presentation.rs`, `0x501ea2..0x50203e`),
  enabled `GameType::PAL3A` in `trial.rs::enable_requested`, and verified a
  full Guard -> Melee -> live 3D `z15` + native result UI Victory -> adventure
  scene restore lifecycle via
  `shipped_pal3a_trial_prepares_with_native_ui_and_restores_scene`.
Full live windowed/GPU acceptance and remaining encounter/movement ownership remain open.


`PAL3_TARGET_INVALIDATION_ORACLE` is required by
`shipped_target_invalidation_matches_original_frames`. It binds12 life/death/
revival histories to1144 actual-art frames across four viewports, including
automatic all-dead return and canceled Spell repaint. The existing actual-
actor target test adds32 life-loss/fallback/revival sequences with real
overlapping scene hit boxes before continuing ordinary physical confirmation.
These supply logical death/revival, not natural damage/reaction or actor
removal. Four presence-only histories are native-only: supplied controller
pointers retain stale flags after their manager-row presence clears, even
after fallback5. This is not a valid loaded-model/slot lifetime policy and is
not copied into the runtime. Native hit/facing, row population/disabled flags,
device/audio/camera/model/render leaves remain controlled; cancellation is
outside the returned list to avoid claiming unowned cached-row eligibility.

The deferred unload regression also reproduced a still-live target's clock
advancing before failed presentation validation. Queued Attack and Spell
target masks now preflight required live target owners alongside the source
before clock or command scanning. Logically dead/removed targets remain for
existing cancellation/effect rules rather than requiring active models.
The real-asset matrix expands16 to24 cases across source/target/arena unload,
Attack/Defend and ordinary/instant/group/single Spell for sources0/4. It preserves pending
IDs, clocks, meters, RNG, MP and Spell credits on blocked ownership. This
does not establish target rebinding or the full native source-slot lifecycle.
Shared PAL3A policy, follow-unload/captured encounter-owner protection and
all ordinary encounter/full-pose/unsupported action/graphics/art/GPU gates
remain unchanged; a mutable live navigation owner is still required.
Verification:104 portable regressions and16 original-art/core/host tests pass,
including1144 new invalidation art frames,32 live hit-box lifecycle sequences
and24 deferred unload cases. Default/PAL3A all-target and formatting/diff
checks pass. No commit was made.

**Group Spell masks and missing scene resources.** Eight original Spell321/
mode4 histories/228 frames now cover sources0/4, single-target death,
all-dead return, revival and physical confirmation. The copied group packet
mask drops a dead member immediately and includes a revived member again;
selection remains usable while another member is eligible. The existing
shared UI already follows this group-mask rule, independently of its anchor.
`shipped_group_target_masks_match_original_frames` requires
`PAL3_GROUP_TARGET_INVALIDATION_ORACLE` and binds912 actual-art frames,
including the exact eleven mask bytes in the original published packet.
The80-variant physical Spell host regression now includes16 ordinary/instant
dead-member confirmation/startup sequences and8 revival/cancel sequences,
using Spell316/321, sources0/4 and the production entry-owned manager order.
These supply logical death/revival; they do not establish natural damage,
removal, target rebinding or effect execution.

The scene-loader prerequisite check found named item POL/CVD/default-POL
branches unwrapping missing resources before publishing source metadata.
They now retain the unloaded kind0 source slot, without a phantom entity or
cached bounds, instead of panicking. Thirty-two initial-load fixture cases
cover PAL3/PAL3A, synchronous/deferred loading, normalized layers, empty/
missing POL/CVD/default names and valid models on either side. Source
ordinals, visibility, footprints and trigger registration remain intact.
Another32 fixture cases require a model footprint and still reject kind0;
missing resources are not silently admitted as usable navigation owners.
Four original missing-resource controls were re-executed successfully;
native retained placeholder pointers are not copied into Rust ownership.
This initial-load failure handling does not bind mutable replacement/cache
lifetimes or make the historical navigation snapshot a live planner.
Ordinary encounter, full-pose, unsupported action/graphics and PAL3A-art
gates remain closed.
Verification passes156 portable combat/scene/follow/encounter regressions and
17 original-art/core/host tests, default/PAL3A all-target checks and formatting/
diff checks. No commit was made.

**Native Lineup Window (`button[4]`, `0x108`, `CBLineupWindow`).** Clean-room
disassembly of local `PAL3unpacked.exe` (`0x51b710` `CBLineupWindow::Create`,
`0x517cb3` call site, `0x570250`/`0x57026c` slot tables, `0x51b9f0`–`0x51bb60`
slot placement/drop/render, `0x4de330`–`0x4de660` drag/swap handler, `0x4df3d0`
`CanLineup`, `0x4f0700` dead-slot lock) established the 230×250 panel at
`[9, 232, 239, 482]` on the 800×600 canvas, 1-based formation slots `1..=6`
(`6` = center `[FiveLineup]` slot), 1.4× dragged-icon scaling (`0x3fb33333`),
maximum-overlap slot selection, dead-member icon disablement + slot locking,
and stay-open-until-right-click-cancel semantics. Implemented end-to-end across
`battle.rs`, `commands.rs`, `arena.rs`, `ui_skin.rs`, `ui.rs`, and
`presentation_host.rs` for both PAL3 (`jingtian..changqing` + `_d`) and PAL3A
(`zngh01/02..zlyg01/02`) artwork, while preserving ordinary initial-entry `1..=5`
validation. Verified with portable unit test
`lineup_window_swaps_formations_respects_dead_slot_lock_and_cancels`, shipped
PAL3 wheel/drag/arena test
`shipped_trial_native_wheel_lineup_window_swaps_formation_and_updates_arena`,
shipped PAL3A skin load test, and full PAL3/PAL3A portable combat suites
(280 passed each).

The drop updates the formation and rest coordinates, then moves only the
affected actors (PAL3 group `0x1b`, callback `0x5015c0`; PAL3A group `0x1c`,
callback `0x4f4912`). Slot 2 blinks in both games. PAL3 slots 1 and 3 use a
straight half-second run, and a slot 0/4 swap sends the runners around
opposite sides of the midpoint. The panel retains its selector until exit;
exit releases the selector without resetting ATB. A moving actor cannot
take a command until arrival.

**Overlapping melee.** PAL3 `0x4f0b0c` and PAL3A `0x4e21ae` check the target
at the attack marker: an XYZ distance greater than 13 from its current
formation rest point bypasses damage and hit reactions. Ordinary displaced
targets show the one-second `MISS` notice (group 7), not a speed-based evade.

**Native Protect Window (`button[7]`, `0x10c`, `CBProtectWindow`).** Clean-room
disassembly of local `PAL3unpacked.exe` (`0x517d23` `CBUI::Create`, `0x51bc70`
`CBProtectWindow::Create`, `0x51c1b0` right-click cancel, `0x4de8c0`–`0x4dee43`
`ProcProtectWindow`, `0x4dc379` wheel enablement, `0x4eed60` `CanProtectRole`,
`0x5136d0` death cleanup) and CPK asset inspection established the 230×200
panel at `[10, 271, 240, 471]`, favorability bars (`[27, 57/94/132, 211, 95/132/170]`
with insets `l=48, r=23, t=11, b=5`, `Progressbar`/`Progress`/`ball`), 32×32
radio-toggle heroine push-buttons (`[37, 57/94/132, 69, 89/126/164]`, states
`0`/`1`/`3`; PAL3 `xuejian`/`longkui`/`zixuan`, PAL3A `yhwh`/`yhpx`), OK button
(`[68, 170, 160, 196]`, `ok0`–`ok2`), center-formation gating (`source == 0 &&
formation == 6`), `CanProtectRole` thresholds (hero HP ≥ 50%, target HP ≤ 10%),
and clearing `protect_target` on target death. Implemented end-to-end across
`battle.rs`, `commands.rs`, `ui_skin.rs`, `ui.rs`, and `presentation_host.rs`
and verified with portable unit test
`protect_window_requires_center_formation_toggles_confirms_and_clears_on_death`,
shipped PAL3 test
`shipped_trial_native_wheel_protect_window_requires_center_formation_and_updates_target`,
shipped PAL3A skin load test, and full PAL3/PAL3A portable combat suites
(281 passed each).

**Native Skill List (`button[1]`, `0x104`, `CBSkillList`).** Clean-room
disassembly of local `PAL3unpacked.exe` (`0x517bd3` `CBUI::Create`, `0x51ad90`–
`0x51b108` `CBSkillList::Create`, `0x4dcd40`–`0x4dcf70` `ProcSkillList`,
`0x4f91b0`–`0x4f9340` `FillSkillList`, `0x4f7480`–`0x4f76c0` command/resource
validator, `0x4dc250`–`0x4dc390` wheel enablement) and CPK asset inspection
established the 256×256 panel at `[5, 237, 261, 493]`
(`control/SkillList/SkillPanel.tga`, shared by PAL3 and PAL3A), list box at
`[39, 110, 241, 226]` (19px rows, 150px name + 43px Qi cost, reusing
`itemlist/selpic.tga`, up to 6 owned `kind == 0` skills), `$`-stripped
description static at `(39, 219)` (`0x90000000`), Qi-cost affordability check
(`actor.qi >= def.qi_cost`), and Seal/Forbid exemption on wheel `button[1]`.
Implemented across `spell_selection.rs`, `ui_skin.rs`, `ui.rs`, `battle.rs`,
and `presentation_host.rs` (keeping skill combat execution gated until native
skill formulas are verified) and verified with portable unit test
`skill_window_lists_owned_skills_updates_description_and_closes_on_cancel`,
shipped PAL3 test
`shipped_trial_native_wheel_skill_window_opens_hovers_and_cancels`, shipped
PAL3A skin load test, and full PAL3/PAL3A portable combat suites (282 passed
each).

**Native Item List (`button[3]`, `0x106`, `CBItemList`).** Clean-room
disassembly of local `PAL3unpacked.exe` (`0x51789d` `CBUI::Create`, `0x513f80`–
`0x514650` `CBItemList::Create`, `0x4dccb0`–`0x4dcd3f` `ProcItemList`,
`0x4f95f0`–`0x4f9782` `FillItemList`, `0x40d010` / jump table `0x40d5d8`
`PlayerMgr::ItemFilter` cases `14`/`2`/`15`, `0x4f7050` / `0x4f70a0`
spirit-bead charge validators) and CPK asset inspection established the
256×256 panel at `[6, 278, 262, 534]` (`control/ItemList/ItemPanel.tga`,
shared by PAL3 and PAL3A), three 32×32 tab buttons at `[35, 27, 67, 59]`,
`[72, 27, 104, 59]`, `[110, 27, 142, 59]` (`control/itemlist/{recover,attack,
treasure}{0,1}.tga`), 5-row list box at `[39, 78, 241, 180]` (19px rows,
150px name + 43px stack count, reusing `itemlist/selpic.tga` and the native
spell scrollbar), `$`-stripped description static at `(39, 178)` (`0x90000000`),
tab predicates (`recover`: `category == 1` with revive `conditions[24] == 2` or
positive/percent HP/Qi/MP recovery; `attack`: `category == 2`; `treasure`:
`category == 1` with any status `conditions[0..26]` excluding `23`/`24` set to
`1` or `2`), spirit-bead charge gating for IDs `6119..=6125`, and wheel
`button[3]` Forbid (`condition 16`) gating. Implemented across
`spell_selection.rs`, `ui_skin.rs`, `ui.rs`, `presentation_host.rs`, and
`trial.rs` (wiring live `GlobalState` inventory into `BattlePresentationHost`
while keeping item combat execution gated until native item combat formulas are
verified) and verified with portable unit test
`item_window_filters_tabs_hovers_and_cancels`, shipped PAL3 test
`shipped_trial_native_wheel_item_window_switches_tabs_hovers_and_cancels`,
shipped PAL3A skin load test, and full PAL3/PAL3A portable combat suites.

**Native Magic Sword Wheel Button (`0x10d`, `control/mj{0,1,2}`).** Clean-room
disassembly of local `PAL3unpacked.exe` (`0x5196c0`–`0x519718`
`CBControlPanel::Create`, `0x4dc25f`–`0x4dc2bb` wheel visibility, `0x4dc998`–
`0x4dc9c0` click dispatch) and PAL3/PAL3A `basedata.cpk` inspection established
the PAL3-only 84×84 Magic Sword release button (`control/mj0..2.tga`, omitted
on PAL3A alongside `swordbar`) at `[-13, 185, 71, 269]` relative to
`COMMAND_PANEL [10, 225, 266, 481]`, shown only for slot 0 (Jingtian) with
`magic_sword` equipped and strict `magic_sword_charge.charge > 199.9f`
(`0x56fc58`). Implemented across `ui_skin.rs` and `ui.rs` (keeping Magic Sword
combat execution gated until native Magic Sword execution is verified) and
verified with portable unit test
`magic_sword_wheel_button_visibility_matches_native_threshold`, shipped PAL3
wheel test, shipped PAL3A skin test (`magic_sword.is_none()`), and full
PAL3/PAL3A portable combat suites.

**Native Combat Speech Bubble (`ui/combat/dialog.tga`, `CBUI +0x438`, ID `0x400`).**
Verified from `CBUI::Create` (`0x517970..0x5179fe`), `CBDisplayChain`
(`0x4fe290..0x4fe52f`), and its banter enqueue caller (`0x4f82c0..0x4f844a`):
shared by PAL3 and PAL3A (`256×128`), anchored above the speaker at world
`y + 80.0` (`0x56a77c`) with screen offset `(-184 + jitter[0..31], -112)`, text
inset `(63, 5)` (`0x442c60(5, 63)`), wrap width `190` (`0x442c80(190)`),
cyan-aqua tint `#32ffff` (`0x4fe450..0x4fe462`), and 2.0 s linear alpha fade
(`0x4f83fc`). Implemented across `ui_skin.rs`, `ui.rs`, and
`presentation_host.rs`, completing 100% of live `ui/combat/*` widgets (`pointer.CVD`
was verified dead/never enabled in shipping PAL3). Verified with portable unit
test `speech_bubble_fades_and_expires_after_native_duration`, shipped PAL3/PAL3A
skin tests, and both full portable combat suites.

**Native `CBSkillList` (`0x104`) & `CBItemList` (`0x106`) Row Enablement Parity.**
Verified from `CBSkillList::FillList` (`0x4f91b0..0x4f92ee`), `IsCommandValid`
(`0x4f7500..0x4f76b5`), `0x4f7480` (Qi/MP cost check), `0x4f7200` (skill
`prerequisite` / `prerequisite_value` check, including `0x1006` party-leader
level × alive enemies × 2 money gate, `0x10d1` ≥ 1000 money gate, and
`prerequisite == 16` item `0x17e1` gate), and `0x4f6fb0`/`0x4f7050`/`0x4f70a0`
(item availability + Five Spirit Beads / Poison Pearl `6119..=6125` charge
gate). Wired `SkillRow::enabled` (`skill_row_enabled`) and `ItemRow::enabled`
into `spell_selection.rs` and `ui.rs` (keeping unverified skill/item combat
execution gates closed), removed the duplicate disabled `"物品"` fallback stub
and matched native condition-16 item sealing on the fallback `"物品"` button.
Verified with portable unit test `skill_and_item_row_enablement_matches_native_checks`
and both full PAL3/PAL3A portable combat suites.

**Native Ally-Targeting Healing & Poison-Cure Spells (`kind == 1`, `target_mode == 1 | 2`) Parity.**
Clean-room disassembly of `0x4df370` (`SelectTarget` scope bitmask: `1 -> 0x10`
single ally, `2 -> 0x02` all allies), `0x4f0924` (`FillTargetMask`), `0x4f1420`
(`ApplyMagic`), `0x4ee990` (magic hit check — `0x105` always hits), `0x4eefcb..0x4ef00b`
(`player_spell_delta`), `0x4ef368..0x4ef40b` (HP resource modes `0` flat / `1`
percent-of-max / `2` full-restore), and `0x5038b1..0x503ab2` (`ally_default`:
first party slot carrying a curable poison, otherwise alive party slot with
lowest HP ratio under `<=` tie-breaking). Wired live `kind == 1`,
`target_mode == 1 | 2` HP healing and poison-cure spells end-to-end across
`target_selection.rs`, `spell_selection.rs`, `battle.rs`, and `ui.rs` (keeping
revival and non-HP/non-poison condition spells gated). Verified with portable
unit test `ally_healing_and_poison_cure_spells_select_and_resolve_natively` and
both full PAL3/PAL3A portable combat suites.

**Native Stat Buff/Debuff Conditions (`conditions[5..13]`, Native IDs `6..=13`) Parity.**
Clean-room disassembly of `0x4ef4a0` (`ApplyConditions`), `0x4f3e20` / `0x4f4078..0x4f4165`
(`SetCondition`: Attack/Defense/Luck/Speed Up/Down, 5-turn duration, paired
mutual cancellation, and `0x4db660` timeline speed rate refresh on Speed Up/Down),
and `0x4f37a0`/`0x4f3820`/`0x4f38a0`/`0x4f3920` (`base + fistp(base * ±0.25)`).
Added `StatModifiers` in `poison.rs`, `InitiativeTimeline::update_speed` in
`timeline.rs`, effective stat getters on `PhysicalActor` wired across `battle.rs`,
`commands.rs`, and `spell_selection.rs`, spell validation/resolution for
`conditions[5..13]` on both `kind == 1` and `kind == 2` spells, and end-of-turn
5-turn expiration. Verified with portable unit test
`stat_buff_and_debuff_conditions_match_native_formulas_and_timers` and both
full PAL3/PAL3A portable combat suites.

**Native Barrier Conditions (`conditions[19..22]`, Native IDs `20..=22`: `镜`/`壁`/`界`) Parity.**
Clean-room disassembly of `0x4f4300..0x4f4376` (`SetCondition` cases 20/21/22)
and `0x4f4734` (clear handler): `reflect` (condition 20) lasts 3 turns on party
slots (`slot < 5`) and 5 turns on enemies (`slot >= 5`); `physical_barrier`
(condition 21) and `magic_barrier` (condition 22) last 4 turns; clear only plays
its audio cue and zeroes timers. Added `barrier_remaining: [i16; 3]` and
`set_barrier_condition` on `PhysicalActor`, admitted `conditions[19..22]` in
`validate_player_spell`/`validate_spell_effect`/`resolve_spell_effects`, and
wired end-of-turn expiration and death cleanup in `battle.rs`. Verified with
portable unit test `barrier_conditions_apply_enforce_and_expire_with_native_turn_counts`
and both full PAL3/PAL3A portable combat suites.

**Native Combat Item Resolution (`0x4f2750` `ApplyItem`, `0x4eef20` `ApplyResources`, `0x503939` `item_ally_default`) Parity.**
Clean-room disassembly of `0x4f2750` (`ApplyItem`), `0x4f05d6..0x4f05f4`
(`IsGroupTarget` reading `item.use_scope` with the same `1/2/3/4` target-mode
encoding as magic), `0x4ef1ac..0x4ef2d9` (item HP/Qi/MP flat/percent/full
resource modes), and `0x503939..0x503a14` (MP-only item lowest-MP-ratio default
ally selection). Added `target_selection::item_ally_default` and
`BattleState::{validate_player_item,resolve_player_item,resolve_player_item_with_notices}`
with atomic inventory consumption, condition/barrier/stat-modifier application,
and strict gates for `use_kind != 0`, `category == 3` (spirit beads), and
permanent stat items. `CBItemList` rows for executable items now activate
`BattleUi::begin_item` -> target picking (with cancel-back-to-`CBItemList`) ->
`BattleUiCommand::Item` -> `BattleCommands::{queue_player_item,resolve_player_item_command_with_notices}` ->
`CommandEvent::{ItemReady,ItemCancelled}` in `BattlePresentationHost` (with
floating HP/Qi/MP feedback, item banner, death presentation, and immediate
`PersistentState::inventory_mut().remove_one` sync in `trial.rs`).
Verified with portable unit tests
`combat_item_selection_and_resolution_match_native_formulas`,
`item_list_to_command_execution_and_cancel_roundtrip`, and
`item_command_emits_item_ready_and_cancels_when_source_disabled` across both full
PAL3/PAL3A portable combat suites.

**Native Combat Skill (`特技`, `CBSkillList`, `kind == 0`, cmd `0x104`) Execution Parity.**
Clean-room disassembly of `0x4f1420` (`ExecuteSkill`), `0x4f2690` (`ApplySkill`),
`0x4ef00c..0x4ef114` (`ApplyResources` cmd `0x104`: signed `resource_amounts[0..3]`
with native `±10%` shared-LCG variance on enemy targets and percent mode
`(max * value) / 100` on single-target ally skills), and `0x4f2910` (post-loop
silent caster Qi/MP cost deduction). Added
`BattleState::{validate_player_skill,resolve_player_skill,resolve_player_skill_with_notices}`,
`CommandKind::Skill` + `CommandEvent::{SkillReady,SkillCancelled}` in
`BattleCommands`, `BattleUiCommand::Skill` + `BattleUi::{skill_availability,begin_skill}` +
executable `CBSkillList` rows with cancel-back-to-`CBSkillList` in `ui.rs`, and
`BattlePresentationHost::queue_player_skill_command` + `SkillReady`/`SkillCancelled`
handling (floating feedback, 3.0s skill banner, and death presentation). Clean-room
disassembly of `0x4f7200` (prerequisite affordability), `0x4f2910` (prerequisite
deduction), `0x4f2690` (`ApplySkill` special IDs), `0x4ef0f6` (`0x1006`), and
`0x4f17c0` (`0x1005` steal) further enabled special skills `0x1005` (steal money
and items from `StealPool` with immediate `PersistentState` inventory sync),
`0x1006` (洒金笺: heals `slot0.level * 2 + 40` HP and deducts healed amount in money),
`0x1069` (heals caster for 50% of target HP lost), `0x10d0` (restores caster MP by
`abs(hp_change)`), `0x10d1` (倾国银弹波: requires and deducts money), `0x1132`
(`0x4f26d3`/`0x4ecb9b..0x4ecc3a`: arms 4-turn HP drain `+0x56e`/`+0x56f` dealing
5%/10%/15%/0% of target max HP per accepted turn and healing slot 3 by `-delta`),
and prerequisites `0, 1, 2, 9, 10, 16` (HP/Qi/MP/Level/Money/Item `0x17e1` with
immediate inventory sync). Prerequisites `3..=8` are now admitted by the UI and
command path: `3/4` use effective attack/defense, `5` checks favor and deducts it
with the native role exclusions, `6` checks `+0x2c0` experience and deducts
`+0x2c4` battle experience, `7/8` check effective speed/luck and deduct from
the raw stat (speed updates initiative). `11..=15` remain native no-ops.
Verified with
portable unit tests
`special_skills_and_prerequisites_match_native_hooks`,
`skill_command_emits_skill_ready_deducts_qi_and_cancels_when_source_disabled`, and
`skill_list_to_command_execution_and_cancel_roundtrip` across both full PAL3/PAL3A
portable combat suites, plus `skill_prerequisites_admit_effective_stats_and_apply_native_costs`
and `skill_prerequisite_favor_cost_honors_title_exclusions_and_clamps`.

**Protect (`援护`) melee interception and favor persistence (clean-room verified):**
Disassembly of `0x4eed60` (`CanProtectRole`), `0x4feb3f..0x4fec9c`, `0x4eee60`
(`IsProtectingRole`), and `0x4f0ce8..0x4f0d18` confirms that when slot `0` is alive
in formation `6` with HP `>= 50%` and `protect_target` is an alive heroine with HP
`<= 10%`, an enemy physical hit targeting that heroine redirects damage (`recipient = 0`,
`protected = true`) and Qi gain to slot `0` (preserving the heroine's preparing cast)
and calls `0x4f34e0(target, +1)` (`ChangeFavor` `+1`). Wired in
`BattleState::resolve_physical_effect_with_notices`, seeded from `PersistentState`
in `trial.rs`, and persisted through `BattleSettlement::prepare` (`favor_deltas`).
Verified with portable unit test `protect_interception_redirects_enemy_melee_and_grants_favor`
across both full PAL3/PAL3A portable combat suites.

**Player auto-battle AI (`CBAIWindow` -> `CBAI`, clean-room verified):**
Disassembly of `0x4d86d0` (`0x4d8760` + `0x4d8af0`) confirms that `role+0x340..0x345`
(`attack`, `magic`, `skill`, `item`, `negative`, `enabled`) dispatch in exact priority:
when `negative` (`role+0x344`) is set, `0x4d8760` runs support/heal first (skill `0x4dab70`
-> magic `0x4daa40` -> item `0x4daca0` for injured allies); then `0x4d8af0` runs offensive
AoE (magic `0x4d9d00` -> skill `0x4da350` -> item `0x4da900`) and single-target (attack
`0x4d9740` -> magic `0x4d9ba0` -> skill `0x4da1d0` -> item `0x4da770`). Wired via
`ai::choose_player_ai_action` in `BattlePresentationHost` with `Defend` fallback when no
enabled action is executable. Verified with portable unit test
`player_ai_strategy_follows_native_heal_aoe_single_and_defend_priority` across both full
PAL3/PAL3A portable combat suites.


**UI-held actors before command admission.** An original-actor/art regression
reproduced host time advancing from0 to0.016 after the selected source unloaded
while its wheel was open, before any command existed. UI ownership now includes
the selected source, current highlights, the hidden completed selector command
and the published pending command. Required live actor owners are checked before
host time or command scans, rather than only after an ActionId is allocated.
Loss uses the existing blocked-host/canceled-selection policy; logically dead/
removed targets retain existing command/effect handling. A second regression
reproduced acquiring an already-unloaded ready source. Manual and automatic
source selection now require an active, manually owned actor as well as an idle
task/presentation owner; automatic selection can take the healthy other source.

The real-asset UI-owner test covers30 source/target unload cases across wheel,
Spell list, active Attack/single/group Spell and pending Attack/Spell/Defend,
plus two unavailable-source acquisition controls. The physical Spell test
expands80 to112 variants, adding32 source/group-member unload sequences during
hidden completion or publication across sources0/4 and four viewports. No
clock, MP, Spell credit, RNG or cast startup is consumed after ownership loss.
Existing original-frame/art replay also checks the required UI actor masks
against source/model feedback and upcoming publication, including original
group packet bytes where recorded. These are CPU host/real-art ownership
regressions, not natural model unloading or windowed/GPU acceptance.

Sixteen additional original entry-owned histories/268 frames clear source
life242/HP24c, optionally timeline30, during wheel/list/Attack/Spell selection.
The supplied source selector/hold remains active. All16 are explicitly
native-only: source flags alone do not execute the natural death/notification
producer, and controlled per-model/render leaves cannot establish its cleanup
policy. Do not copy this retention into the owned runtime or weaken safe
logical-death cancellation. Those flag-only histories did not establish the producer;
the only direct text call found to selector-clear4dc510 is normal manager
consumption at513e23, not a proven death notification or exclusion of indirect
callers. Mutable source-ordinal navigation/pass-state/model lifetimes remain
unbound: the historical OnceCell and no-rider switch projection are still not
live follow planning. Both-title follow-unload/captured encounter-owner
regressions pass, and ordinary encounter/full-pose/unsupported action/graphics/
PAL3A-art gates remain closed. Verification:156 portable and18 original-art/
core/host tests, default/PAL3A all-target checks and formatting/diff checks pass.
No commit was made.

**Fatal selected-source notification and UI retirement.** Twenty-four local
original histories/402 frames now compose actual HP mutation `4f2c70` with
`5136d0` cleanup, source-matched `4dc560` cancellation, `4fcd50` group
cancellation, `4db710` meter reset and `4df2f0` selector release. Sources0/4
cover stable wheel, Spell list, Attack target and Spell target, each with
fatal current-source, nonfatal current-source and fatal other-source controls.
The fatal current source loses model/label feedback immediately. Wheel/Spell
target releases the selector on the next update; Spell list/Attack target
first becomes entirely hidden while retaining the dead source index and global
pause, then releases on the second update. The dead source's meter hold clears
on the first update, independently of that retained selector index. The other
ready source opens on the update after release. Nonfatal damage or the other
source's death does not cancel the current selector.

The owned host now forwards actual pending-death notifications to the UI.
Repeated notification is idempotent; feedback and staged commands clear at
notification, input cannot publish a stale command during retirement, and
selection release also releases the UI-owned pause. Raw source unavailability
without that notification still follows the immediate safe cancellation path.
That first pass measured stable list/Attack retention only; the following
milestone extends opening/completed/input boundaries, not published dead actions.
The shared PAL3/PAL3A implementation keeps existing title-specific data/art gates.

Mandatory original-art replay binds all402 frames at four viewports
(1608 frames), including HP, source index, hold, pause, feedback and physical
wheel/list/target state. Another24 real-actor/art host cases cover the same
source/phase/damage matrix, retained-frame duplicate notification, no stale
Defend admission and next-source reselection without MP, Spell credit or RNG
consumption. This host fixture drives the real HP/death-notification owner,
not natural damage markers or the complete hit/reaction lifecycle.
The native fixture deliberately hides model110 to suppress number/reaction
group6 admission; alpha `50ab10`, actor-reset `50a200` and widget-badge-disable
`4db9c0` remain controlled leaves. The badge call is not a timeline30 disable.
Body-task cancellation/render clocks, transition races, combined group12,
live follow/navigation, ordinary encounters, full poses, GPU and PAL3A-art
acceptance remain outside this milestone. Verification passes157 portable
regressions and24 original-art/core/host tests, including existing fatal-marker,
guard, opacity, casting, UI-owner and physical input regressions. Default/PAL3A
all-target checks and formatting/diff checks pass. No commit was made.

**Fatal-source opening/completion and wheel-input boundaries.** Another72
original histories/1236 frames cover sources0/4, Attack/Spell wheel-command and
wheel-exit, target queued/open/active/hidden-completed, and already-published
commands, with fatal-source/nonfatal-source/fatal-other controls. Native Attack
opening and hidden successful completion retain the same extra hidden update
as active Attack; the owned selector previously released too early after a
confirmed target. Opening and completed Spell still release on the first update.
The shared PAL3/PAL3A phase owner now preserves the verified Attack ordering.

A second reproduced gap was the old wheel's pressed/hover state at death.
Global widget input still runs before selector cancellation hides the wheel.
Sixteen additional original Attack wheel histories/160 frames vary held/released
input inside/outside the button, and four Magic histories/44 frames verify the
same-update list callback. Wheel input now advances against its previously
enabled controls before retirement, without admitting a command. An Attack or
Magic release can register another selector callback, adding a hidden update;
Magic also emits `wa003` even though its list never paints. Existing button
states survive the hidden handoff as in the original, instead of displaying a
stale pressed image on the next source. Input stays suppressed after the old
wheel is hidden, and raw unnotified source invalidation keeps its safe fallback.

The mandatory three-oracle art test replays88 histories/1338 frames across four
viewports (5352 frames), checking HP, source identity, logical model/label masks,
pause, UI-held source meters, pending commands, wheel/list paint, button states
and audio. A completed accepted target remains a required owner even when the
next frame's death prevents its publication; the owner oracle no longer infers
that hidden ownership solely from a future pending packet. Controlled
action-body histories remain UI projections, not owned preparation/effect
acceptance. The physical Attack host test expands64 to96 variants, adding32
real-actor/AABB cases for source death after hidden completion or publication,
with another source ready/not-ready. Actual HP mutation and `receive_damage`
drive the notification/reaction owner; no stale ActionId, melee startup, RNG or
MP spending occurs, and hidden retention/pause release precedes reselection.
These are not natural hit-marker or windowed/GPU histories.

Four fatal-source/already-published original histories are explicitly native-only:
the manager copies the dead source's pending packet before the controlled action
leaf runs, while an old cancellation task survives source clearing/reselection.
Those capture/reset/retire leaves do not establish actual dead-source Attack or
Spell validation, resource consumption, effects or callback cleanup. The owned
runtime continues dropping the stale pending command; do not copy the apparent
dead action or second-source cancellation from these incomplete controls.
Actual body validation/retained-selector cleanup and Defend publication races
are the next native dependency. Existing badge/alpha/actor-reset/model110
controls, missing natural body/render clocks and PAL3A-art scope remain as above.

Both-title follow/unload and retained encounter-owner regressions still pass.
Raw clearance writes already have a mutable owner, but `script_path_cell`
explicitly requires live occupancy metadata; neither the historical OnceCell
snapshot nor the no-rider switch projection supplies mutable source-ordinal
model/pass-state lifetimes. No live planner or ordinary encounter gate is
enabled by this UI work. Full-pose, unsupported action/graphics and GPU gates
remain closed. Verification:157 portable and25 original-art/core/host tests,
default/PAL3A all-target checks and formatting/diff checks pass. No commit.

**Canceled-target death and return callbacks.** Another24 original
histories/612 frames cover physical right-cancel completion, the next return
callback and the restored wheel/list, for sources0/4 and Attack/Spell, with
fatal selected/other-source controls. Attack's hidden canceled completion
retains the extra update just like hidden successful completion; the owned
selector previously released the source and global pause too early. Its
already-queued wheel return still emits `wa003` if death arrives before that
callback runs, even though no wheel paints. Death before the return callback
is queued suppresses that cue. These are separate measured phases, not a
generic sound on death. Spell's hidden canceled completion releases on the
first update, while the restored list retains its normal extra update.

The mandatory transition art test now requires
`PAL3_FATAL_CANCEL_RETURN_ORACLE` alongside its previous three oracles:
112 histories/1950 original frames across four viewports (7800 replay frames).
It verifies retirement, source identity, pause, independent meter release,
paint, button states, feedback, HP, pending commands and audio. Cancel-return
Spell controls keep the pointer outside the list rather than incidentally
hovering another unsupported spell; unsupported row/action gates are unchanged.
The physical Attack host test expands96 to128 variants, adding32 actual
right-cancel/`receive_damage` cases at hidden completion/return, with another
source ready/not-ready. No stale command, melee startup, RNG or MP spending
occurs before safe reselection.

**Published fatal-source initializer evidence, not body acceptance.** Eight
additional original histories/212 frames replace the old capture-only action
leaves with actual Attack `513fd0` initialization and Spell `514870` preparation.
Both sources0/4 have fatal/nonfatal controls; snapshots inspect the actual
used action slot0, initialization flag, source HP/MP, group ownership and
preparation/state requests. Callback entry alone is not successful admission.
The controlled dead-source Attack still passes its target validator, registers
group11 and acquires the actor; the middle movement/hit/return callbacks remain
no-ops. In contrast, the fatal-source Spell callback retires without preparation
or actor-state4, while its healthy control prepares normally. MP stays unchanged
through this measured initialization window.

In both fatal controls the old selector-cancel task still survives source
clearing and briefly clears the next selected source. All eight histories
remain native-only: suppressed natural reaction group6, controlled actor
reset/model clocks and incomplete body/effect completion do not establish safe
dead-source Attack execution or natural selector handoff. The owned runtime
continues dropping stale pending commands, not copying that apparent admission
or second-source cancellation. Defend publication is measured below; natural
body/reaction ownership remains a dependency. Ordinary encounters, full poses,
unsupported actions/graphics, windowed/GPU and PAL3A-art gates remain closed. Verification:
157 portable and25 original-art/core/host tests pass, as do default/PAL3A
all-target and formatting/diff checks. No commit.

**Defend publication and nonfatal reaction-owned selection.** Another36
original histories/456 frames cover source0/4 Defend press, release and
publication, selected/other fatal and selected nonfatal HP changes, with another
source ready/not-ready. Actual `515760` allocates group19's three callbacks in
entry-owned slot0 and resets/releases the source meter. The source named by
the packet, not necessarily the originally selected source, owns Defend: an old
pressed button can release on the healthy source selected after death.

The mandatory `PAL3_FATAL_DEFEND_WHEEL_ORACLE` art/core replay binds28
histories/348 frames at four viewports (1392 frames), including the copied
Defend command, source-only owner mask, UI pause, living meter clocks, source
handoff, HP, paint and audio. Eight fatal release/publication histories remain
native-only. Death on the release update can leave a stale pending packet with
no selected source and no admission; without another ready source it remains
pending in this control. Death after publication still reaches actual guard
initialization under controlled group19 bodies. Its old cancellation latch
survives source clearing; without reselection the callback is not drained.
The owned runtime discards these stale commands. Pre-selector dead-meter
clocks are not bound: badge disable and actor reset/model clocks remain
controlled, as do group19 acquire/guard/release bodies in these originals.

A separate reproduced implementation gap required actual nonfatal notice
admission, not just changing HP. Eight original histories/88 frames enable
visible `4f2c70` group6 and actual `4fee60` -> `50b070` mode3 task allocation,
with selected/other-source and notice/no-notice controls. An allocated source
reaction makes native `50a6f0` report busy, but **does not cancel an already
selected source**: the wheel still publishes Defend. A reacting other source
is correctly unavailable for automatic acquisition. Number drawing/wait,
CRT registration and group19 bodies are controlled; allocated reaction tasks
are not dispatched through `50eb00`, so natural model completion is not
established by these traces.

The shared PAL3/PAL3A host now retains an existing selector only through its
validated, unowned reaction queue. Automatic acquisition still uses real idle
state; raw busy/unavailable, unloaded and stale owners do not get this exception.
UI-owned reaction playback is validated before clocks/scans, fixing a second
reproduced gap where stale reaction capture previously failed only after time
advanced. The physical host test requires
`PAL3_NONFATAL_SELECTOR_REACTION_ORACLE` as well as the Defend oracle and runs88
real-actor input replays across two viewports. It compares native source,
labels and widget audio, admits only the live guard, preserves `z05` while the
guard waits, then verifies one `z14` activation and held `z141`, without MP/RNG
spending. Owner-invalidity controls expand32 to36, including reaction-source
unload and stale playback before clocks. Other selected reaction command types
are investigated below; preparation-pose and rejection ownership remain
dependencies. No unsupported action gate is relaxed.

The16 original resource/grid scene-teardown controls and both-title portable
follow/unload/encounter-owner regressions still pass. Loaded object cache
publication occurs before scene entity attachment; restoration/chest/model
changes still do not provide a mutable source-ordinal navigation owner. No
live planner is bound from that historical snapshot. Verification:157 portable
and27 original-art/core/host tests, default/PAL3A all-target checks and
formatting/diff checks pass. Ordinary encounters, full poses, unsupported
graphics/actions, windowed/GPU and PAL3A-art gates stay closed. No commit.

**Selected reactions now admit supported Spell commands.** Another28 original
histories/844 frames compose actual visible nonfatal group6/task allocation
with Attack target confirmation, Spell list/target confirmation and normal/
instant Spell initialization. Sources0/4 have selected/other-victim and
notice/no-notice controls; instant-rank controls vary selected-source notice.
The original still publishes one command for the reacting selected source.
A reacting other source remains unavailable for automatic acquisition.

Actual `513fd0` validates/initializes Attack group11. Actual `514870` starts
normal preparation and calls actual `50a8e0`, which writes pending mode4 at
actor+`19a4`; it does not clear an unowned reaction. Instant preparation requests
mode4 followed by actual `514ae0` mode2/group14 initialization. Actual `4fe550`
acquires protected group ownership while preserving the allocated unowned
reaction. These traces supply initial pending state0, neutral statuses, original
owned catalogs and rank, remembered Wind tab and no scene hits. Number drawing/wait, CRT
registration, Attack's middle movement/hit/return and casting's middle/release
callbacks remain controlled. Allocated reactions are not dispatched through
`50eb00`; no natural reaction/default-pose/body/FX completion is established.

The mandatory `PAL3_SELECTED_REACTION_COMMAND_ORACLE` physical host replay
covers56 runs/1688 compared input frames across two viewports. It uses shipped
art/GDB and representative101/102 actor models, primes the remembered tab with
real input, and checks source, labels, widget audio, one deferred admission and
target5. Enemy meter rates0 and HP50/100 match the supplied native target
fixture; real scene hit boxes are checked to be empty at confirmation. Existing
Attack handoff already passes. The actual Spell gap reproduced as `NotReady`
on source0/list/visible selected reaction at frame28, before any admission.

The shared PAL3/PAL3A host now allows an already-confirmed supported Spell
through its validated unowned reaction queue, sharing the selector's trusted
capture check. It still rejects arbitrary busy/protected, unloaded and stale
owners; automatic acquisition still uses actual idle. Normal preparation runs
alongside the preserved `z05`; instant casting/Attack transfer the queue to their
existing group owners without discarding it. The bounded replay spends no
MP/RNG or spell uses and emits no hit/effect. Separate real-model updates verify
that the normal-preparation reaction can drain without losing preparation;
that check is not a native preparation-pose or model-clock comparison.

**Preparation default selection.** Twenty-four
additional original `50a8e0`/`50b430`/`50bbd0` controls use modes2/4,
sources0/4, living/dead roles and empty/active/finished-allocated tasks. For a
neutral living caster with no dispatchable task, mode4 selects original pose34
(`z061`), while mode2 selects pose32 (`z04`); dead roles select `z18` instead.
An active task prevents this default selection. A finished-but-allocated task
already permits it, although actual-idle acquisition still requires allocated
count0. Task states are supplied, not naturally cleaned up; `50a210` model
application and the active callback are recorded leaves. Preparation-specific
`z061` ownership, playback and retirement were not established by these controls
alone; the live binding below closes that bounded dependency. Full-pose
admission remains closed.

Default/PAL3A all-target checks,157 portable regressions and28 required
original-art/core/host tests pass, including the existing36 stale/unloaded UI
owner cases and physical Attack/Spell/death/Defend regressions. Formatting/diff
checks pass. Movement inspection additionally follows deferred publication
through the object-phase boundary and actual broken-chest replacement:
replacement removes/adds by entity name without refreshing the ordinal model
cache. It still cannot supply a mutable follow/navigation lifetime owner.
Ordinary encounter, unsupported action/graphics, windowed/GPU and PAL3A-art
gates remain closed. No commit.

**Live preparation defaults now retain their own playback owner.** The actual-art
reaction-command replay reproduced `z04` instead of `z061` after a selected
caster's reaction drained. The shared PAL3/PAL3A host now preflights `z061`
before admitting a supported player Spell and selects it only when no actor
callback is dispatchable. An active reaction retains `z05`; completion still
waits until the next scan to select `z061`, with no intervening `z04`.
Finished-but-allocated tasks permit this default without becoming actual idle.
Repeated default selection preserves both role and mesh playback generations.

The pose follows the live, started command's **Preparing** phase, not the
timeline's `preparing` bit. Fourteen original entry-owned preparation controls
cover sources0/4, continued preparation, readiness, silence, enemy removal,
interruption, fatal HP and unready rejection. Actual `514870` requests mode4 on
initialization and mode2 at readiness/retirement. Enemy-removal cancellation
can leave the scalar preparing bit set; an earlier allocated cast slot likewise
waits for its next scan after mode2 was already requested. Both must release
`z061` rather than retain it until `SpellReady`. The host transfers its capture
to casting, restores the existing appropriate idle on cancellation, and
relinquishes it to an owned reaction/ending. Silence is still a controlled
native condition leaf, not newly admitted rendered status behavior.

Two additional original selector controls retain a defending flag: mode4 still
selects pose34, while mode2 selects pose42 (`z141`). Two actual-art command
histories now finish real Defend groups, free an earlier other-actor command
slot, and start preparation before the source's retained Defend entry is
scanned. This reproduced a stale guard-idle capture after `z061` takeover.
Preparation now relinquishes that old capture; cancellation back to `z141`
captures the guard idle again so its subsequent expiry can restore `z04`.
The original priority controls supply the defending flag and do not compose
the native Defend/Spell command history.

Eight original model histories/640 frames execute actual `50a210`,
`536ce0`/`536c50`/`536ac0`, default `GotoAction(name,0)` and the native model
update using real101/102 `z061` durations, rates0.5/1 and intervals1/60 or0.125.
The default enters native descriptor state1 and advances its tick while80
repeated default requests issue only one `GotoAction`. `536ce0` controls
material transition, not repetition. These fixtures supply warm resources and
zero geometry; they do not prove native vertex sampling, loop seams, cold
loading or exact integer-tick equivalence to the owned floating animation clock.

Four further histories/155 frames compose actual `50b070`/`50eb00`, task
cleanup, two warm original `z061`/`z05` resources including named markers, native
model update, over-message production and consumption, and default application.
They produce `z061 -> z05 -> z061`: over removes the reaction without changing
that scan's pose33, then the next scan chooses pose34. Mode4 is supplied directly;
HP production, command initialization and full outer-manager ordering are not
part of these four controls. Audio/footstep/ancillary services remain leaves.

The mandatory `PAL3_PREPARATION_RETIREMENT_ORACLE`,
`PAL3_PREPARATION_MODEL_FRAME_ORACLE` and
`PAL3_PREPARATION_REACTION_MODEL_ORACLE` actual-art host test covers38 fixtures:
ten supported retirement controls, eight repeated-default runs, four reaction
lifecycles, twelve unloaded/stale role/mesh/active-or-completed reaction owners,
two finished-allocated controls and two live held-guard takeover/return controls.
Rejection precedes clocks/meters.
The reaction comparison checks the original pose sequence and next-scan
ownership transition, not equal absolute completion frames. The existing
56-run physical UI replay also now checks `z061` after preserved reactions drain.

All157 portable and29 required original-art/core/host tests pass, along with
default/PAL3A all-target checks and formatting/diff checks. The eight original
failed-resource recovery histories also pass again for the movement dependency.
Broken-chest replacement still removes/adds by entity name without refreshing
source-ordinal model metadata; the historical initial snapshot remains
unsuitable for live follow/navigation. Mutable source/model/pass-state ownership,
natural render/FPU clocks, full manager/body/FX composition, windowed/GPU and
PAL3A artwork remain unbound. Ordinary encounter, full-pose and unsupported
action/graphics gates remain closed. No commit.

**Completed group target packets retain their confirmed bitmap.** Sixteen
additional local-original histories/560 frames cover Spell321/mode4, sources0/4,
steady targets, one selected target dying, all selected targets dying, and an
initially omitted target reviving, with/without an allocated source reaction.
After actual `4fd3d0` callback completion, the next `4dee80` scan copies the
packet and calls `4f7820`. That validator accepts a group if any cached selected
member remains enabled and eligible; it does not refresh the bitmap. Partial
death therefore retains the dead member's bit, while revival does not add a
previously omitted member. An empty intersection returns to the previous Spell
selector before setting pending, retaining the selected source and its reaction.
Native in-range single indices are accepted unconditionally by this routine;
that unsafe behavior is deliberately not adopted.

The mandatory `PAL3_COMPLETED_GROUP_PACKET_ORACLE` shipped-art host replay
covers32 histories/976 compared input frames across both viewport sizes and
real101/102/B06 models. It reproduced rejected partial-death packets before the
fix. The shared PAL3/PAL3A path now separates fresh selection (exact current
bitmap) from deferred packet admission (a surviving selected member), retaining
core per-member existence, equipment/boss/capability and model-lifetime gates.
The physical replay compares source ownership, labels, enemy model-selection
flags and audio through publication or selector return, then checks deferred
admission, unchanged cached masks, retained source reactions, and no MP/RNG/use
spending. Party model effects and the post-publication native manager are not
part of this comparison. Portable cases additionally reject missing cached
members and an empty eligible intersection without weakening fresh selection.

These controls supply role-enabled/HP changes rather than running a damage or
revival producer. The original source reaction uses actual `50b070` allocation,
but does not dispatch its model callback; CRT registration `553041` is a no-op
leaf. Row/widget/hit/device/audio/render leaves retain the inherited controlled
scope. The host supplies the corresponding reaction notice and runs its owned
model tasks; this is not new natural HP/full-manager/FX/GPU acceptance. All158
portable and30 required original-art/core/host tests pass. Mutable scene-ordinal
navigation remains a separate prerequisite; ordinary encounter, full-pose,
unsupported action/graphics and PAL3A-art gates remain closed. No commit.

**MP loss after confirmation does not reopen the Spell selector.** Sixteen
additional local-original histories/560 frames run physical Spell301
publication and actual entry-manager/`514870` initialization for sources0/4,
with/without a selected-source reaction and another ready party source.
Supplying source MP0 after publication still admits preparation, requests mode4,
releases the old selector and selects the other ready source on the usual later
scan. It does not reject the pending command and reopen its Spell panel.

The shared PAL3/PAL3A path now distinguishes fresh commands/selections from
confirmed packets. Fresh requests still require affordable MP. Confirmed
packets retain living/enabled/nonremoved source, ownership, readiness,
busy/combined-action, target capability and model-lifetime gates, but do not
repeat the MP check during preparation admission. This corrects the actual-art
`InsufficientMp` mismatch rather than broadly disabling cost validation.

Affordability is still checked when `500220` first starts its casting callback.
If MP remains insufficient, that callback ends without `z06`, visuals, damage,
costs or use credit, and the owned group cleans up normally. The mandatory
`PAL3_PUBLISHED_SPELL_MP_ORACLE` plus `PAL3_PARTY_CASTING_ORACLE` actual-art
test covers32 physical histories/1120 compared input frames with real101/102/B06
models, then16 zero-MP continuations through this late rejection and complete
group release. These continuations supply the preparation threshold and close
any other source's UI; they are not a composed original full-manager/model
clock. Portable cases keep fresh MP rejection and reject dead/disabled/removed
sources even with a confirmed packet.

Ten additional raw original effect-dispatch controls cover sources0/4 with
MP0/1/cost-1/cost/100. Invoking `4ef8b0 -> 4f1070` directly still applies damage,
clamps the debit to available MP and grants one use: this does **not** justify
bypassing `500220`'s earlier affordability guard. Those dispatch controls do not
compose preparation, callback approval or actual model timing.
The physical histories supply MP rather than running a drain/recovery producer;
reaction tasks allocate through actual `4f2c70/4fee60/50b070` but their original
model callbacks are not dispatched. Number/wait, CRT registration, combined
catalog count0 and inherited widget/device/audio/render leaves remain controlled.

The movement dependency also reran eight original failed-resource recovery
histories. An owned actual-art `m01/1` object14 broken-chest check found identical
old/new native-format model boxes for that resource, despite different entity
owners; it did not reproduce a stale-box bug and no speculative scene patch was
made. General mutable source-ordinal replacement/removal/restore/pass-state
ownership remains unbound. Historical initial navigation is still not live
follow navigation; ordinary encounter, full-pose, unsupported action/graphics,
windowed/GPU and PAL3A-art gates remain closed. No commit.

Validation for this milestone:179 portable combat/navigation dependency cases
and32 required original-art/core/host/resource regressions pass, along with
default/PAL3A all-target checks and formatting/diff checks. The combined run
passed31 tests; its obsolete pending-MP rejection expectation was corrected to
unsupported-equipment rejection and that player-spell lifecycle test passed
on its focused rerun.

**Spell-name banners now paint in the regular and trial combat UI.** The
group14 name callback no longer only exposes a per-caster boolean to the debug
window. The shared PAL3/PAL3A callback now publishes one-shot show/hide events
to two side-owned widgets. Actual `4fd880` and `442d50` controls establish that
overlapping casts increment a side's visibility count and replace its shared
caption. Retiring the last writer does not restore an older caption or hide a
still-owned widget. Even cancellation on the first scan writes the new caption
before its matching hide; duration equality retains visibility, and only
strictly greater elapsed time expires the name.

The PAL3 skin loads the shipped `TricknameBack.tga`/`TricknameBack2.tga` images
and paints the native `[300,30,461,87]` rectangle, cropped bitmap UVs and white,
centered 20px caption. Actual constructor block `5178a2..517970`,
text-rectangle block `442a3c..442ab9` and `541160/541210` font selection/glyph
layout establish the `[308,38,453,79]` text area and fixed native character
spacing. Caption glyphs still use the host ImGui font: original Windows font
rasterization is **not** accepted by these controls.

Mandatory `PAL3_SPELL_NAME_ORACLE` controls cover22 original histories/154 scans,
including both sides, reversed same-side source order, overlapping captions,
first-scan cancellation and supplied singleton-byte+5 suppression. Actual-art UI
replay covers616 frames across four viewport shapes. The initial eight real-model
host lifecycles cover sources0/4/5/10 in both regular and trial UI through banner
expiry and complete command/group retirement. Party fixtures initialize
nonselected ready meters to zero; they are not a physical full-manager input
replay. Existing physical Spell/target/preparation/MP histories remain required
dependent regressions.

Warm callback/group/widget pointers, font tables and clocks are supplied.
Catalog lookup, caption-copy, widget-create, image loading, child visibility,
font glyph drawing and flush leaves are controlled. Live singleton-byte+5
production and arbitrary cross-source/global group-allocation order remain
unbound; the host retains its existing supported actor-scan order and unsuppressed
name path. This is native banner ownership/artwork integration, not full global
scheduler, windowed/GPU, tint/VFX/audio or original-font acceptance.
PAL3A shares the callback/ownership logic but its artwork gate remains closed.

Validation:181 portable combat/navigation dependency cases and35 mandatory
original/art/core/host/resource regressions pass, together with default/PAL3A
all-target checks and formatting/diff checks. Eight original failed-resource
recovery histories also pass again. Mutable source-ordinal model replacement,
removal, restore and pass-state ownership is still missing; the historical
navigation snapshot is not promoted to live follow/encounter state. Ordinary
encounter, full-pose and unsupported action/graphics gates remain closed.
No commit.

**Spell captions also survive the no-art path, and MP recovery respects callback
approval.** Removing per-caster debug text exposed a regression: regular/trial
hosts without a native skin had no spell captions. Shared side-owned captions now
fall back to noninteractive generic text, using the host's read-only casting
catalog rather than the separate player-spell capability. Enemy-only hosts do
not acquire player spell selection just to display a name. Actual PAL3 and PAL3A
catalog tests cover the no-art path; PAL3A's native-art gate stays closed. This
fallback makes no native layout/font claim.

Ten new original repeated-`500220` histories/44 scans cover sources0/4 with
recovery before startup, recovery after rejection, MP loss while waiting for an
idle actor, loss after animation approval and delayed animation startup. An
uninitialized callback checks affordability on every scan, before its idle wait;
recovering after terminal rejection cannot restart it. After actual animation
approval, later MP loss does not block the timed effect. Delaying animation
approval does not reset the callback's activation timestamp. The existing
casting core already matches these boundaries; no speculative approval change
was needed.

The mandatory `PAL3_CASTING_MP_BOUNDARY_ORACLE` extends the name-host regression
to28 real-model lifecycles:16 regular/trial and native/no-art lifecycles across
sources0/4/5/10, plus12 recovery/rejection/post-approval-loss continuations for
party sources0/4 with and without native art. They check banner visibility,
animation/effect counts, MP/use accounting, unchanged target HP on rejection and
complete command/group cleanup. Existing physical confirmed-packet MP,
selected-reaction, completed-group-mask and player-spell UI regressions remain
passing dependencies.

The repeated native callback controls supply idle/group/enabled inputs, clocks,
MP mutations and visual timing; actor animation, visuals and effect-dispatch
sinks are controlled. The recovery-before-start callback control and earlier
physical MP0 preparation controls are separate observations, **not** a composed
original full-manager or natural resource-recovery producer. Owned host
continuations use the real models/catalog and draw-list UI, not original GPU
rendering.

Further inspection found singleton-byte+5 writers in `5061a0`'s selected script
record+0x64 and script setter `4e15cf`. Neither proves a user setting or
fast-forward binding. Its live producer remains unbound and the supported name
path remains unsuppressed.

Validation:182 portable combat/navigation dependency cases and11 focused
original/art/catalog/host/resource regressions pass, together with default and
PAL3A-only all-target checks and formatting/diff checks. Eight original
failed-resource recovery histories pass again; the mutable source-ordinal
navigation owner is still missing, so ordinary encounters and live follow are
not unlocked by these controls. Other full-pose/action/graphics gates remain
closed. No commit.

**Empty spell captions no longer erase a visible native banner.** Eight
additional actual `4fd880`/`442d50` histories reproduce a renderer mismatch:
ID0 skips caption assignment but still claims the side widget. A first empty
caption must show the background; a later ID0 retains the side's previous text,
including text whose writer has retired. The shared visibility model now
preserves that distinction, and native drawing paints the background before
looking up caption text. The generic no-art path preserves the same lifetime.
This changes presentation only: no spell ID, combined action or other command
is newly admitted.

The expanded mandatory name oracle covers30 histories/210 scans, and actual
PAL3 artwork replay covers840 frames at four viewport shapes. Both-title no-art
catalog checks and the28 owned casting lifecycles still pass. This remains
callback/widget/artwork integration, not original Windows font rasterization,
arbitrary global group ordering or PAL3A native-art acceptance.

**Next presentation dependency: resource-feedback ownership, not cosmetic
randomness.** Sixteen original `4fdb10` histories/64 scans show that numeric
feedback consumes one draw from the shared gameplay RNG on initialization, then
reuses its jitter on subsequent scans. Actual `4dfaa0` text-queue submission,
24px font size, opacity/motion calculations and strict duration retirement
execute. Callback/manager/actor/text storage and clocks are supplied; projection
and `sprintf` are controlled. The initial callback artifact omitted viewport
globals and could not validate finite placement; it has been regenerated with
800x600 dimensions and finite-coordinate assertions. These controls are not live
damage-number UI.

Sixteen separate actual `4f2c70`/`4f3020`/`4f31c0` resource controls recover
notice payloads and durations with successful controlled allocation/registration.
HP notices are not reconstructible from the clamped HP delta: a requested
`-350` at HP10 still publishes `-350`, whereas a recovery50 with only10 HP
missing publishes10, and recovery at full HP publishes0. Invisible, disabled,
removed and invulnerable HP targets omit the HP notice. A complete money shield
still allocates a group8 money notice through `4f3430`/`4fdfc0`; a partial shield
publishes money first, then the remaining group6 HP notice. No independent
cosmetic RNG or report-derived approximation has been added. Notification-enabled
Qi/MP calls also allocate group6; the earlier controls used notification-disabled
calls, which mutate resources without allocating a notice.

**Resource-feedback callback kernel now matches a composed native scheduler.**
Three original manager histories/33 scans at800x600,1280x720 and400x900 execute
actual resource mutation, `4fc700` allocation, `4fc7d0` registration, `4fc940`
activation, `4fca80` scanning, `4fdb10`/`4fdfc0` callbacks, `4dfaa0` text-queue
submission and post-scan `503cf0` stacking decay. The Rust kernel reproduces
texts, exact f32 coordinates, colors/opacity, retained X/Z anchors with Y50,
RNG state/draw count, strict expiry, next-scan retirement and lowest-free-slot
reuse in these histories. The allocator/scanner in the Rust replay is test-only,
not a new live manager. Money captures the actor's `19c4` anchor rather than
numeric feedback's `19b8`, shifts left32 rather than16 pixels and lasts3 seconds
in the inspected resource path.

The surrounding native `4fc0a0` frame calls the normal scheduler before actor,
camera and text maintenance, then `503cf0`. Thirty-two additional native controls
verify that stacking decays by frame delta*30 and clamps negative results to0.
Offsets **strictly above160** clamp to160 without subtracting that frame;
exactly160 does decay. This distinction was established by execution rather than
an inferred inclusive clamp.

Warm actor/context/manager storage, clocks and viewport are still supplied.
Projection, `sprintf` and the money localization lookup are controlled; the
deliberately artificial `<Money>` suffix is not accepted as original UI text.
These controls do not establish full-manager execution, arbitrary mixed
action/effect ordering, pool exhaustion, reset ownership or original font/GPU
rendering. The kernel is not connected to the live host and does not change
gameplay RNG consumption. Resource-time payload capture, one global allocator/
scan owner and gameplay-RNG interleaving, localization/rendering and the remaining
miss/critical callbacks remain prerequisites for live feedback. Existing
PAL3/PAL3A gameplay and artwork gates remain unchanged.

Feedback-kernel validation:185 portable combat/navigation cases and the mandatory
original-backed feedback replay pass, including all33 composed scans and32 decay
controls. Default and PAL3A-only all-target checks, formatting and diff checks
pass. The corrected16 standalone histories/64 scans and16 separate payload
controls also pass again.

**Resource-time notice publication is now part of the shared scalar API.**
`CombatVitals` can publish HP/Qi/MP notice candidates at the original mutation
points, including money-shield spending before the HP notice. The supplied
publisher reports whether native group allocation succeeded and registers
accepted notices; it is not a draw callback. Six hundred twenty original controls
verify payloads, ordering,
durations, visibility, eligibility, discounts, shield spending and slot10's
must-fail HP restoration with successful/failed allocation.

Allocation changes more than presentation: visible healing200 at HP30/max100
returns70 if allocation succeeds, but200 if it fails. Notification-enabled Qi/MP
also return the capped gain/spending only after successful allocation; otherwise
they retain their discounted nominal return. The existing notification-disabled
entry points retain their previous behavior. Overkill HP feedback still publishes
the requested post-defense/shield loss rather than the clamped HP delta, and an
invisible actor still publishes money-shield spending. This API consumes no RNG
and does not attach an independent queue or cosmetic allocator to the live host.

The next dependency is one global group/scan owner, not simply attaching these
notices after the host's per-actor loop. Twelve actual allocator/retirement/
generation controls plus a packet-reuse control establish256 slots, lowest-free
reuse and a modal overload path beginning at count246, **not an allocation limit
of246**. Those initial controls record root-modal registration as a supplied
leaf. Twelve additional controls now execute actual `515b20` registration after
`5159a0` prepares the overload message. Root procedures, group allocations and
callback registrations consume the **same root generation counter**. Successful
overload-modal registration consumes a generation even when all256 group slots
are occupied and group allocation subsequently fails. Those allocation controls
do not execute the registered `515940` modal body; see the subsequent root-command
continuation for bounded modal controls. A null-packet allocation
after retirement resets only the source to-1 and retains the other packet words.
Normal group generations wrap to1 before reaching `0x7fffffff`.

Two further root-entry lifetime controls execute actual `515b20`, `515c90`,
`515ce0` and `515c50` against supplied root storage and null packets. Ordinary duplicate
delegates allocate separate entries; an exact duplicate of the special player
manager `513840` returns0 without consuming another generation. `515c90` returns
a delegate-match count, not a slot index, whereas `515ce0` reports whether a
generation remains allocated. Retirement zeroes the entire0x58-byte root entry,
removes its generation and permits lowest-free slot reuse. This differs from
group retirement's retained completion header. Those two controls do not execute
procedure bodies or the root-frame scan.

The shared `group_scheduler` kernel now supplies256 lowest-free slots,32-callback
prefixes, activation clocks, delays, cancellation, completion/result polling and
retirement. Its root interface deliberately leaves modal registration and the
shared counter with the eventual root owner. Two resource-producing histories/
eight scans and24 controlled delay/completion/cancel/actor-return histories/
216 scans execute actual `4fca80`. They compose production resource publication,
the new scheduler, numeric feedback and the shared RNG: allocations into later
slots run in the current scan, whereas earlier holes wait until the next scan.
Zero/nonnegative delays require strictly greater elapsed time from predecessor
activation, while negative delays require predecessor completion.

Completion recognition is not universally next-frame: a later already-finished
callback can expose completion in the scan where an earlier callback finishes.
Actual `4fc9c0` polling across those224 scans also verifies that auto-retirement
retains a completed header/result until slot reuse; the Rust kernel preserves it.
Actual `4fe600` calls actor ownership release; the scheduler forwards its
predecessor's result. Its `50a920` body is supplied in these controls, and the
production dispatcher still owns that release. A separate33-attempt control verifies the32-callback
registration boundary and shared generation consumption. These are valid callback
prefix controls, not acceptance of arbitrary native stale-pointer/reentrant-reset
behavior; Rust completion handles reject replaced groups/callbacks.

The live host still scans owned presentations by actor slot. Mixed action/effect/
notice ordering, global capacity/modal handling, reset/cancellation and shared
RNG timing must be bound before enabling floating UI. The publication API is
shared by PAL3/PAL3A, but this milestone is not live damage-number UI or new
encounter/action admission. Root procedure registration must join that binding;
the existing logical command IDs are not proof of native generation ownership.

Scheduler/publication validation:193 portable cases,15 focused scheduler/resource/
feedback tests including mandatory native replays, and eleven caption/art/host/
follow/resource/encounter-return dependency tests pass. This includes the
existing840 actual-art frames,28 owned casting lifecycles and48 retained-follow
frames, not a new floating-number UI test. Default/PAL3A-only all-target and
fmt/diff checks pass. Mutable scene-ordinal/navigation and live follow-planner
ownership remain unbound; ordinary encounter, full-pose and unsupported action/
graphics gates stay closed. No original Windows/windowed/GPU feedback acceptance
or commit.

Root-command storage continuation: actual `513060` invokes `5137f0` before the
timeline and controller updates. The group scan is reached through the
`4fc0a0/4fc6f0` tail wrapper, not a direct call to `4fca80` from the root.
`BattleCommands` now owns1024 physical root slots, including the reserved player
manager, instead of mapping a separate1023-entry logical array around it.
The supported cold entry topology consumes an entry generation, registers the
manager in slot1 and leaves slot0 free. Command allocation, preparation-to-cast
replacement and retirement now operate on that same storage; mutation of an
existing command does not consume another generation. Logical `ActionId`s and
existing actor-task IDs are deliberately unchanged.

The actual command owner also supplies `GroupRoot`: group-scheduler allocation,
callback registration and overload registration can borrow the command counter
and use the same wrapping rule. An overload reserves its physical root slot
before the group generation is consumed, including when a full group pool
rejects allocation. Dispatch remains explicitly unsupported for a requested
modal; this is not a silent cosmetic sink or a fake native window implementation.

Four original root histories/eight scans execute actual `5137f0`, `515b20`,
`515c50`, `4fc700` and `4fc7d0`. They compare same-scan later-slot publication,
earlier-hole deferral, retired generation removal, player-manager position and
interleaved root/group/callback generations against the live storage. Root
delegates receive argument0, and the original current-slot field returns to-1
after the scan. Warm storage and startup are supplied, command bodies are
controlled registration/retirement scripts, and `513840` is a recording return
leaf. Group callback bodies do not run in these histories. Existing full-pool
controls also now compare physical action holes directly for manager slots0/1.

The next dependency has six additional original modal histories/18 scans at
group counts246/256 and initial rates0.5/1/2. Actual `515940` first invokes
`513600(0)`, setting root, supplied scene and enabled actor rates to zero. On the
next scan it calls `5159a0`'s synchronous window path and retires its complete
entry. The prepared message's flags0x30 survive; the callback's argument0x40
does not replace them. A recording MessageBox leaf returns IDOK, but rates remain
zero through a third scan: this callback does not own restoration. Script-clock
pointers are absent, audio/camera interfaces disabled, and the persistent
manager supplied. Natural window/focus/resume ownership is not established by
these controls and must not be replaced with an assumed rate1.

Validation:195 portable combat/navigation cases,25 mandatory root/group/
original-art/UI/casting/follow/resource/encounter-return tests and six PAL3A-only
root/UI tests pass, as do default/PAL3A-only all-target and fmt/diff checks.
This completes the live command-storage prerequisite, not global presentation
integration: the host still advances owned presentations by actor slot, and
actor group generations, modal execution/resume, reset and shared RNG timing
remain unbound. Native cold-root controls are not proof of a natural full-game
root lifetime. Mutable scene-ordinal/model/pass-state/raw-terrain/live-follow
ownership, ordinary encounters, full poses, unsupported actions/graphics and
PAL3A artwork retain their existing gates. No commit.

Casting root-completion continuation: eight original histories place a `514ae0`
cast before/after the persistent manager for party sources0/4 and enemies5/10.
Actual `5137f0`, group14 registration/start/polling, `4fca80`, `4fe550/4fe600`,
`50a8f0/50a920/50b330`, timeline reset/hold and root retirement produce48 phase
snapshots. Actor ownership releases in the first group scan; the next group scan
recognizes completion but leaves the non-auto-release group allocated. The
following root scan retires the group, releases the meter hold and removes the
command. The manager observes retirement that scan only for an earlier root slot.
Warm topology, held source and roster are supplied; middle name/tint/idle/effect
callbacks are supplied as finished, and the manager only records snapshots.
These controls do not execute cast poses, effects/cost/damage, real widgets or GPU.

The live PAL3/PAL3A casting presenter now publishes group completion without
removing its command or releasing its meter hold. That command survives until its
actual before/after-manager root slot polls completion. Actor tasks are released
separately, without a second release during root retirement; the phase change
does not allocate another generation, consume RNG or apply another spell cost.
The older casting-group oracle polls its caller after group/actor scans, not in
`513060` root-first order; its replay now performs that explicit caller poll.

Validation:196 portable cases,27 mandatory native/art/UI/dependency tests and
eight PAL3A-only root/UI/casting tests pass, including the28 owned-model/native-
and-fallback-UI casting lifecycles through the extra retirement frame. Default
and PAL3A-only all-target checks and fmt/diff checks pass. This fixes live command/
hold lifetime, not live global group ownership: presenters still use local
groups, actor ownership still uses logical action IDs, and global pool retention/
allocation, callback generations, frame ordering and shared RNG remain unbound.
No new encounter/action/graphics/PAL3A-artwork gates or natural Windows/GPU
acceptance; no commit.

Living melee root-completion continuation:16 original controls execute attack
caller `513fd0` (not `514220`), root scan `5137f0`, group11 registration/start/
polling, return callback `4fefb0`, actor acquisition/release and root retirement.
Sources0/4/5/10 occupy slots before/after the persistent manager, with and without
an additional allocated reaction task. Middle idle/attack callback completion
and actor-task completion are supplied; these are not original model playback
controls. Return-task completion, actor release, group-finished recognition and
root command/meter-hold retirement occupy separate phases. A nonempty reaction
queue delays release.

The shared PAL3/PAL3A melee presenter now polls a local ending tail before actor
dispatch. Restoring the living actor's pose no longer immediately releases its
tasks or retires its command. After release, an unowned reaction remains valid;
group completion publishes a latch, and the command's physical root slot later
retires it. Late hit callbacks cannot apply damage during that final root gap.
This changes no RNG or generation allocation. Existing fatal/cancel safety
behavior is retained, including fatal handoff after ownership has already been
released; native fatal/cancel root-lifetime parity is not newly established.

Eight owned-model/native-art UI histories replay four phase boundaries at four
viewport shapes (128 tail frames), without source reselection, newly queued commands
or RNG changes. Validation:201 portable tests pass; the41 focused native/art/UI/
dependency tests pass across targeted runs, and21 PAL3A-only tests pass.
Default/PAL3A-only all-target checks pass. Local tails still do not implement
global group allocation/retention, real group-generation actor ownership, a
single global presentation scan or shared RNG interleaving. Movement/follow/
encounter dependency replays remain green, not newly enabled. Encounter,
unsupported action/graphics and PAL3A-artwork gates remain closed; no commit.

Spell-name suppression producer continuation: eight local-original controls show
`4c6370` initializes singleton byte+5 to zero, and actual `5061a0` normalizes
record byte+0x64 into it in both directions through `4c6410`. Unrelated vector
construction and other record flags are controlled. Static inspection also
identifies checkbox/window writes at `4e15cf/4e15e4`; those handlers are not
executed here. Natural record loading/ownership and the flag's user-facing
meaning remain unbound. This does not establish a persistent gameplay setting;
the live unsuppressed path was unchanged at that milestone.

Camera-owned spell-name continuation supersedes that producer limitation for
supported single-track cameras. The record is a204-byte `flexcam.dat` camera
track; record+0x64 is `CameraTrack.flags[12]`. Actual `505770/505290/506260`
select a group and reset its record masks; `5054f0/5061a0` publish its suppression
flag through actual `4c6410`. Sixteen composed original histories then execute
`4fd880` and reference-counted `442d50` show/hide for sources0/4/5/10. Initial
suppression prevents a claim; later suppression retires an existing claim.
Camera completion does not clear the flag. Selecting another camera can clear
it, but cannot resurrect a finished name callback.

These controls supply warm singleton/catalog/widget/root pointers, control
camera motion at `506340` and supply per-record completion. Ordinary group0
track0 and group20 track183 are individually limited to one record by a supplied
sentinel; this is not multipart/ambush-camera acceptance. A separate12-update
control uses untrimmed shipped group20: completion advances the record index
without processing the next record until a later update. The suppression flag
therefore remains unchanged on transition-only frames; its final record clears
it. GDB/caption-copy/widget/font leaves remain controlled, with no natural
global frame, Windows raster or GPU claim.

The shared PAL3/PAL3A live casting host now gets suppression from its supported
entry/ending camera owner instead of hard-coding false. Finished cameras retain
their flag; the ending owner supersedes the entry owner only after its first
update. Native `4fc0a0` runs group/actor scans before camera update `5054f0`.
An additional original selection/name/update control and owned-host regression
verify that selecting an ending camera alone cannot prematurely clear the prior
flag. The first group scan still uses the previous camera's published value;
later scans use the ending value without resurrecting a completed name.
The host regression supplies ending admission with a ready cast, not a natural
terminal decision or complete native frame. Thirty-two real-model
lifecycles cover all four sources, four suppression histories and native/fallback
UI. They sample two boundaries across four viewport shapes (256 sampled UI
states, each drawn twice for ImGui layout) and verify one effect/cost, unchanged
RNG across paint/variants, no revived banner and eventual root/hold retirement.
Tests install supported single tracks directly, not the group20 entry policy.
The shipped ordinary entry/victory/defeat flags are zero, preserving their
existing behavior. No persistent setting, arbitrary camera override or new
camera/action/artwork/encounter gate is exposed.

Validation:204 portable cases,19 focused native/art/camera/casting/navigation
cases and18 PAL3A-only cases pass; expanded four-source host coverage and the
ending-camera first-scan regression pass in
both builds. Default/PAL3A-only shared/yaobow all-target checks pass. Shared
follow-target, cached-model recovery and encounter-return controls remain green;
mutable source-ordinal/model/pass-state/raw-terrain/live-planner ownership is
still required before ordinary encounters. Natural multipart camera ownership,
external checkbox/window writes, global group/RNG ordering and Windows/GPU
acceptance remain open. No commit.

Fatal melee root-retirement continuation: source death no longer immediately
removes group11's command or clears its meter hold. The cancellation scan releases
actor tasks and hands the source to its unowned death reaction in that same scan.
A later group scan publishes completion; only the following physical root poll
retires/unholds the command. An already-released return can publish completion
with its fatal handoff, but still waits for the root poll. Subsequent reaction
playback belongs to the host, not the retained melee tail, and completing that
tail must not overwrite the unowned reaction queue.

Eight composed local-original histories cover sources0/4/5/10 and root slots0/2.
They execute actual `5137f0`/`513fd0`, group11 registration/acquisition,
`4fcd50` source cancellation, initialized `4fefb0` return, `4fe600` release,
`4fca80` completion and root-owned group retirement/hold release. Idle/attack
callbacks are supplied finished; the initialized return has one supplied actor
task and HP0 is supplied before cancellation. These are not natural damage or
`5136d0` cleanup executions. Cancellation does not set auto-release: the finished
native group remains allocated until the root retires it. `4db9c0` hides the
timeline marker; it is not the meter-hold setter (`4db920`).

The actual-model/native-art host regression matches all eight release/completion/
root histories, renders96 UI frames across four viewport shapes, and checks
same-scan reaction admission, continued reaction ownership, dead-source selection,
no extra hits and unchanged RNG. A portable regression covers fatal handoff both
before and after actor release, including playback replacement during the pending
tail. Validation:204 portable,25 focused native/art/camera/casting/navigation and15
PAL3A-only cases pass; default/PAL3A-only shared/yaobow all-target and fmt/diff
checks pass. PAL3A checks exercise the shared implementation with controlled PAL3
models/art, not PAL3A artwork acceptance. Actual shared group generations/pool
retention, global scan/RNG and native window/focus/resume ownership remain open.
No new encounter/action/artwork gate or commit.

Spell-row resource-lifetime milestone: the live PAL3/PAL3A menu now preserves
captured enabled flags, row tint, hover selection and widget activation/audio
until menu reentry instead of recomputing availability every paint. Actual
`4f9390` populates the flags once on `4dcf80` initialization; steady selector
updates do not repopulate them after MP changes. Thus an initially unaffordable
row stays disabled after recovery, and a previously enabled row stays visually
enabled after MP loss. Reentry rebuilds against current resources. Description
notifications still test current eligibility and preserve the previous caption
when that check fails.

Twenty original histories cover all five sources and low/high MP transitions
using actual `4f31c0`, population and selector/mailbox functions. Forty additional
actual list/key/mouse/parent/mailbox controls consume the captured enable flags
in separately supplied warm widget storage. Row insertion/text/enabling, sound
and task-allocation leaves are controlled; this is not one natural full widget/
root run or OS input. Injected selector activation notifications bypass widget
enabling and can enqueue a target task at zero MP; they are not cast approval.
The experimental UI still keeps fresh source/MP/capability/target gates before
opening targeting and at command admission. No zero-MP target handoff or new
spell/action is admitted by this widget parity fix.

Sixteen actual-art/GDB UI histories across four viewport shapes exercise144 menu
frames, including96 row-tint comparisons and48 click frames. They verify retained
hover/description, activation audio, fresh admission, reentry and no resource/RNG
consumption. Catalog/rank/use mutation while a menu is retained is not covered.
Validation:194 portable cases,16 mandatory UI/art/casting/follow/resource/
encounter-return tests, PAL3A-only row-lifetime test, default/PAL3A-only all-target
and fmt/diff checks pass. Shared root-procedure/group/RNG binding remains the next
live floating-feedback prerequisite. Retained-follow, cached-model recovery and
captured encounter-return controls pass again, but mutable scene-ordinal/model/
pass-state/raw-terrain and live follow-planner ownership remain unbound.
Historical initial navigation remains historical. Ordinary encounter, full-pose,
unsupported graphics/action and PAL3A native-art gates remain closed. No natural
resource producer, original windowed/font/GPU acceptance or commit is claimed.

Hover/mailbox continuation: the live PAL3/PAL3A spell list now lets a changed
enabled hover overwrite the parent's earlier Escape/right-button cancellation.
An unchanged hover, disabled row or vertical row-band miss does not generate
that replacement notification. This also applies when opening-time availability
remains enabled but the fresh MP/description check fails: the menu remains open
without approving a target or command. Hover descriptions now refresh only on
an actual row-change notification, not continuously during paint. Recovery after
a failed hover does not refresh its caption until another notification; existing
explicit tab/scroll notifications retain their live eligibility checks.

Sixteen original histories/64 paired input-and-selector frames execute actual
`4055d0/51ab00/43ebe0/43f080/51a930/4dc5c0/4dc760/4dcf80`, including MP loss and
recovery through `4f31c0`. Input snapshots, warm widget storage/enabled flags,
single-child dispatch, carried caption storage and sound/widget/task-allocation
leaves are supplied. Each final mailbox is consumed in a separately prepared
GDB selector context, not one natural full root/window. A horizontal miss in
this supplied single-child dispatch did not establish natural window clipping;
the accepted miss control is above the row band. No horizontal/GPU/windowed
clipping claim is made.

Actual-art replay compares256 UI frames over four viewport shapes against those
mailboxes and consumed visibility, plus the existing warm/return-edge checks.
The portable cancellation and caption tests also cover fresh MP rejection and
recovery without a new hover.194 portable cases,17 mandatory UI/art/casting/
follow/resource/encounter-return tests, PAL3A-only coupled UI tests, default/
PAL3A-only all-target and fmt/diff checks pass. Root-procedure/global-group/RNG
ownership, mutable scene/model/pass-state/raw-terrain/live-follow ownership and
natural encounter activation remain open. No ordinary encounter, full-pose,
unsupported graphics/action or PAL3A-art gates are expanded; no commit.

Prior caption/movement validation:183 portable combat/navigation cases, four
mandatory caption/art/catalog/host tests and two original-backed follow/resource
dependency tests pass, along with default/PAL3A-only all-target and fmt/diff
checks. Eight original failed-resource histories and48 retained-follow frames
also pass again. The movement primitive already reads the shared follow target
for retained work4/8; no duplicate-endpoint fix was needed. Mutable scene-ordinal
model/pass-state/raw-terrain ownership and the live scene follow planner remain
unbound. Ordinary encounters, full poses and unsupported action/graphics gates
stay closed. No commit.

Nonempty combined-action controls now execute the actual shipped catalog,
`479250/479260/4791e0`, `4eea70` and both condition helpers. There are165
eligibility controls over all ten PAL3 definitions, plus six physical
Attack histories/126 native frames: neutral sources0/4 and source0's eligible
redirect, each with another source ready/not-ready. An eligible Attack rewrites
the packet to type10e/id508, allocates `514220` before retiring its original
slot, and initializes the later slot in the same scan. Actual `514220` holds
the source, globally pauses the timeline, retargets through `4f0360`, registers
group12's thirteen callbacks, kicks it and resets both meters. The middle
group12 camera/movement/participant/effect callbacks remain no-ops; this is
initialization evidence, not natural multi-actor ownership or damage.

The eligibility controls distinguish present from alive: `4eea70` requires
participant presence but does not independently check the alive flag.
Condition26 calls `4f3cc0` and requires **any of the first five poisons**;
it does not require poison-free participants. The initiating participant's
condition entry is not tested. Single formation requirements compare the
low byte; formation7 accepts2/3/4 and formation8 accepts1/2/5 as full integers.
Weapon requirements compare the native subtype byte. These observations
do not weaken the independent owned source/target validity checks.

Production now reads every combined-action rule from each title's own GDB and
binds them through `BattleSetup` into the command owner. A matching unowned
combined action returns `UnsupportedCombinedAction(id)` instead of silently
executing ordinary melee. The same validation disables physical wheel Attack
targeting; rejection does not spend readiness, release selection hold, consume
RNG or queue an ordinary action. A queued command is checked again before
startup; a newly eligible redirect blocks it without resetting its meters.
Already-started melee is not retrospectively redirected by later status
changes. Unknown non-poison condition consumers remain conservatively gated
when the structural requirements match, rather than inventing their state.
The shipped PAL3 Attack rule uses the verified poison condition.

The original PAL3 combined records are632 bytes; PAL3A's own records are636
bytes and contain no Attack-triggered row. PAL3A also ships a PAL3 database;
it must not be used in place of `PAL3A_Softstar.gdb`. Both actual title
databases load through the new reader, so shared gating follows their own
data without imposing PAL3's508 Attack rule on PAL3A. This is data evidence,
not execution of PAL3A's combined-action interpreter or artwork acceptance.
Twenty original Attack eligibility controls bind to the owned predicate.
Sixteen actual-art/physical-host variants supply112 wheel draws, covering
the eligible case and each other participant's poison removal at four sizes.
Portable tests cover both record strides/truncation, production setup binding,
atomic rejection, startup revalidation and non-retroactive action ownership.
All eight GDB tests,110 dependent portable tests and ten original-art/host/
catalog tests pass, along with default/PAL3A-only checks and formatting.
Actual group12 participant/status/presentation ownership remains a dependency;
combined actions are still disabled, not implemented as ordinary attacks.
Follow's historical initial-navigation
snapshot remains unsuitable for live ownership; both-title unload and captured
encounter-owner regressions still pass. No ordinary encounter, full-pose,
unsupported graphics/action or windowed/GPU gate is opened.

Spell routing now has nine additional actual-binary handoffs/27 manager,
timeline and group frames. Real eleven-DWORD packets enter `515b20` and
`514870`; eligible `4eea70` redirects allocate `514220` before retiring the
Spell slot and initialize the later group12 slot in the same scan. This
happens before normal preparation, readiness-release or cast handling.
The source hold, global pause, retarget, thirteen registrations and both
meter resets execute. Eligibility states are supplied and middle group12
bodies remain controlled; these are not physical original Spell-selection
or natural combined-action completion controls.

The shared command owner now rejects eligible Spell redirects at admission
and rechecks only before first preparation. Read-only admission consults the
supplied title database even for a directly constructed battle; successful
queueing retains that catalog for startup revalidation. Rejection does not
spend resources or publish an ordinary cast. A status change after preparation
has started cannot retrospectively turn the action into a combined action.
The existing physical spell-list validation disables these rows as well.
The initial165-case native eligibility binding covered the owned predicate:
147 cases match exactly;18 deliberately remain blocked where the original
cleared an unowned non-poison condition. This is conservative admission,
not ownership of those status lifecycles.

Initially eight actual-art physical Spell-row variants supplied128 draws: native
combined509/Spell325's eligible setup and its wrong-source-formation control,
each at four sizes. The eligible row cannot enter targeting or queue ordinary
casting; the negative control enters normal targeting without paying costs.
Portable command tests cover both ordinary and instant ranks, rejection
without mutation, newly eligible startup and non-retroactive preparation.
All eight GDB tests,111 dependent portable tests and eleven original-art/
host/catalog tests pass, as do default and PAL3A-only checks. PAL3A uses its
own ten rows and the shared PAL3 predicate assumption; zero weapon requirements
remain exact subtype comparisons, not invented wildcards. Its protected
interpreter and artwork have not been accepted. No ordinary-encounter,
full-pose, unsupported-action/graphics or windowed/GPU gate is opened.

Further static inspection also corrects the tentative group12 callback
labels: `4ff360` resolves a combo resource-cache slot through
`508880/5088d0`; `4ff3d0` writes formation-table vectors for present/alive party rows and handles
special target anchors; `4ff560` waits for the source, not every participant;
`4ff5c0` schedules visual stages, calls `4ef8b0` and waits for source/effects.
Their natural resource, participant and effect ownership remains unimplemented.

The condition binding now distinguishes already-owned flags from unknown
lifecycles. Actual `4f3d90` reads a one-based condition byte; combined selectors
0..25 pass selector+1, while selector26 separately tests any first-five poison.
Combined503's selector13 therefore uses the owned cannot-evade flag14, and
combined505's selectors20/21 use physical/magic barriers21/22. The shared
condition reader also serves the seven actual HUD icons; it never infers
unknown conditions from an aggregate flag or a default false value.
The rerun165 native controls now retain all26 raw condition bytes per actor:
150 match exactly and15 remain conservatively blocked for unowned conditions.
These kind0 skills remain unsupported independently; this does not enable them
or implement their status application/duration.

Actual-art Spell-row coverage now includes both supported elemental triggers,
309/combined507 and325/combined509, with eligible and negative source-formation
controls at four sizes:16 variants/256 draws. Disabled rows cannot enter
ordinary targeting; negative controls can enter targeting without spending
resources or publishing a command.102 focused portable tests and six
original-art/catalog/HUD-oracle tests pass, together with default and PAL3A-only
checks. Both-title unload and captured encounter-owner regressions still pass.
The scene's OnceCell initial-navigation snapshot is still historical; no live
mutable follow adapter was bound.

The next group12 dependency has120 additional actual `4ff3d0/4ff740` controls,
using supplied controller/layout storage, all ten records, targets-1/8/10
and presence/life/exclusion variations. `4ff3d0` writes layout vectors selected
by the full formation index into controller+19b8 and copies+19ec to+19e8 for
present/alive party rows. For target mode2 with a target other than-1/10,
it overwrites that target's+19b8 from slot10's+19c4. This is **not** a general
capture of current participant positions. `4ff740` visits all eleven slots,
not just combined participants or living party members: presence and the
battle-row+598 exclusion flag select copies of+19c4 to+19b8 and+19ec to+19e8.
Both callbacks initialize once and report state4; repeated calls do not recopy
changed inputs. The raw vector channels are measured, not assumed to be live
entity positions. These are direct callback controls, not natural scheduler,
movement, model/FX or global-pause cleanup acceptance. The special controller
visibility branch remains controlled, and no encounter/full-pose/unsupported
action/graphics/PAL3A-art/windowed/GPU gate is opened.

The pending-defend probe's earlier `0x10d`/`514610` routing was a research
identification error: that packet belongs to a different action. Corrected
defend `0x109`/`515760` controls reproduce the same hidden-wheel/retained-label
contract, so the owned UI fix remains valid. Five composed controls now
dispatch the real copied guard packet through `515760`, register its three
guard callbacks, release the source hold/reset readiness, activate through a
supplied matching `50eda0` animation-end signal, and retire on supplied
readiness via `515c50`. There are220 additional actual-art UI/core frames
covering command consumption, white/reset initiative markers, absent source
labels, activation and expiry. A real asset-backed host also advances
`z14` through its authored activation/finish to `z141`, then follows the
existing default-pose policy on readiness expiry (`z04` for this healthy party
fixture). This matches existing runtime behavior; no new action
or graphics admission was needed. The copied callback is dispatched directly
with its current slot supplied, not through the full global manager loop.
Guard-group allocation/registration/kickoff, playback-rate and matching
native animation stage are controlled; full native actor/group scheduling
and windowed/GPU/PAL3A-art acceptance remain open.

Twenty-five composed wheel-to-guard controls now execute `5137f0`'s live ascending
manager-slot dispatch rather than supplying a current slot/direct callback.
They also execute real group allocation/registration/kickoff, `4fca80` guard
scheduling and retirement, actor append/interruption/dispatch/cleanup, across
five source slots and normal/early-readiness/interrupted/cancelled/marker-prefix
histories. Non-over envelopes do not activate guard; the actual-art recovery
tests now bound their polls by the authored reaction envelope count instead
of assuming that two polls consume every marker and restart the guard.
Early readiness removes the command, but its protected group survives and
the matching later actor signal still sets guard. The real-art UI/host test
replays normal and early-readiness cases for supported sources0/4 through
actual authored clips, preventing premature source reselection and proving
late activation after command removal. Other source/graphics gates remain
closed. Widgets, model play/transform/volume, matching animation signals,
readiness and the chosen manager/group/actor pass order are controlled.
Original `513060` calls manager dispatch before the controller update;
`4fc0a0` reaches group scheduling through `4fc6f0`, but the full natural
frame/render pass has not been executed. This is not global paint timing,
selector capacity/exhaustion or windowed/GPU/PAL3A artwork acceptance.

Twenty bounded outer-frame controls now execute original `513060`, including
its scaled/unscaled clocks, idle-key input handling, manager scan, enabled
scalar timeline, controller/group pass, actor envelope consumer and selector
update. The source consumer `513840` is a persistent callback registered by
`515b20`, not the diagnostic draw helper `513430`. It allocates the defend
callback in a later slot that executes in the same live ascending manager
scan. These controls supply tagged model packets and unrelated clock,
camera/context-turn/terminal/FX/diagnostic leaves; they verify that non-type1
packets and non-over markers cannot activate guard. A paused timeline retains
its current readiness without freezing scaled time or guard-group ownership.
The meter can already have advanced on the command-consumption frame; pause
does not reset it to zero.

Sixteen stronger controls compose that outer frame with original
`gbengine.dll` selected-action/rate/update and message-ring functions in one
VM. Original models101/102 `z14` MV3 durations feed the supplied resource
records; native `536ce0`/`100030a0` material-transition configuration,
actual `5371b0`/`10002e50` bounded action selection and replay queue drain, `536d00` rate,
`5099a0`/`100166a0` message consumption, `50a180` callback and the trailing
`536fb0` virtual `100032e0` model update execute. The model update produces
and queues `over` through `10016640`; guard activates when the next frame
consumes it, then releases ownership on the following group pass.
Both timeline pause states, manager rates0.5/1 and supplied render intervals
1/60s and0.125s pass. Model timers use those render intervals rather than
the supplied game-frame delta. Clip/resource/queue allocation and the
zero-geometry model are controlled, as are cold resource acquisition,
audio, default-idle and unrelated outer-frame services. This is not a
constructor/loader, full mesh, natural render-begin or GPU acceptance test.
An earlier probe incorrectly bound the `56a4a0` material-transition import
to `10002dd0` (`GotoAction`) and stubbed the play wrapper. That binding has
been corrected, and all sixteen model-frame and eight main/render histories
have been regenerated using actual warm-resource action playback. Completion
ticks now respect the native bounded endpoint rather than extrapolating past it.

The actual-art CPU host/ImGui regression now also opens the other supported
party source's command wheel during `z14` for sources0/4. It preserves the
guard actor's nonzero readiness while paused, consumes the authored end only
on the next host pass, activates guard, releases ownership into `z141`, and
keeps the other source's wheel/hold intact until cancellation. Optional
`PAL3_DEFEND_OUTER_FRAME_ORACLE` and `PAL3_DEFEND_MODEL_FRAME_ORACLE` inputs
compare these lifecycle stages with the bounded original controls; frame
counts across different supplied clocks are not treated as identical.
Global modality, selector exhaustion, natural windowed paint ordering,
full render/GPU behavior and PAL3A artwork remain unverified. No ordinary
encounter, unsupported action or graphics gates are opened.

Live `GroupScheduler` ownership milestone: `BattlePresentationHost` now binds
the 256-slot `GroupScheduler<LiveGroup>` onto `BattleCommands`'s shared
`GroupRoot` generation counter (`MANAGER+0x88`). Melee (kind11, 5 callbacks,
`auto_release=false`), casting (kind14, 7 callbacks, `auto_release=false`) and
guard (kind19, 3 callbacks, `auto_release=true`) allocate their groups and
callbacks through `BattleCommands` (`GroupRoot`), acquire/own/release actor
tasks using `u64::from(group.generation)` (distinct from root `ActionId`), and
dispatch in ascending global group-slot order (`0..256`) rather than actor-slot
order (`0..11`). `BattleCommands` emits ordered `RootScanItem` entries so
physical root retirement and new group allocation execute in exact ascending
root-slot order: finished non-auto-release melee/casting groups stay allocated
in `GroupState::Finished` until their physical root poll retires them, whereas
auto-release guard groups retire immediately on completion.

Four composed local-original controls (`pal3_live_group_owner_probe.py` ->
`pal3-live-group-owner-native.json`) execute actual `5137f0`, `513fd0`,
`515760`, `4fc700`/`4fc7d0`/`4fc940`/`4fc8d0`/`4fca80`, and `4fe550`/`4fefb0`/
`4fe600` (with middle melee idle/attack and guard `5014e0` pose leaves
controlled). They verify actor5 in group slot0 dispatching before actor0 in
group slot1, `actor.owner == group.generation != root.generation`, non-auto-
release retention before root poll, `retire_before_start` reusing group slot0
vs `start_before_retire` allocating group slot2, and guard group19 auto-release.
A portable `GroupScheduler` test and an actual-model/shipped-asset host test
(`live_group_scheduler_matches_native_order_ownership_retention_and_auto_release`)
verify all four controls alongside existing fatal-melee and casting host tests
(274 PAL3 portable, 275 PAL3A-only portable, 3 shipped-asset host tests, and
PAL3/PAL3A all-targets checks pass).

Live `ResourceFeedback`, shared `CombatRng`, and live `0..256` slot-scan
milestone: `BattlePresentationHost` now scans `for group_slot in 0..256` live
via `GroupScheduler::retire_if_finished_at` + `running_at` +
`finish_first_callback`, matching native `4fca80` same-scan later-slot
execution, earlier-hole deferral to the next scan, and next-scan auto-retirement
for finished single-callback groups. `BattleState`, `BattleCommands` (via
`CommandQueue: GroupRoot` split-borrowing), `MeleePresentation`, and
`CastingPresentation` publish live `ResourceNotice` groups (kind6 `4fdb10`
number / kind8 `4fdfc0` money) gated on actor visibility (`actor + 0x110`) for
melee hits, spell packets, and poison turns (while melee Qi gain and spell
Qi/MP costs pass `notify = 0` per local `PAL3unpacked.exe` `4f0e33`/`4ef2d0`/
`4ef32a`/`4ef35c`). `LiveGroup::Feedback` advances `ResourceFeedback` against
the shared `BattleCommands`/`BattleState` `CombatRng` (`rand` / `BattleState.rng`),
projects current (`0x19b8`) vs rest (`0x19c4`) world anchors to NDC, stacks and
decays `feedback_offsets` via native `503cf0` (`0.04 * dt`), and renders
floating numbers onto ImGui's background draw list in `BattleUi::draw_feedbacks`
at native `24.0 * scale` font size with `0xAARRGGBB` -> ImGui `ImU32` color
conversion. Verified by portable `group_scheduler` (`live_slot_scan_matches_same_scan_later_slot_earlier_hole_and_next_scan_auto_retire`),
shipped-asset host (`live_resource_feedback_binds_global_scan_shared_rng_stacking_and_ui_draw`
and `live_group_scheduler_matches_native_order_ownership_retention_and_auto_release`),
and full PAL3/PAL3A portable combat suites. Separate `4fca80` vs `5099a0`
actor-task dispatch, live effect-group (`CCBEffect`) scan ownership, natural
modal resume, and GPU acceptance remain open. No new encounter,
full-pose, or unsupported action/graphics gates are opened; no commit.

PAL3A combat UI artwork milestone: clean-room comparison of shipped
`/Users/dontpanic/data/Pal3A/basedata/basedata.cpk` against PAL3 verified
identical paths and TGA dimensions for shared combat HUD, command wheel,
spell panel, scrollbar, timeline, status icons, result overlays, and
`lang.txt` label keys (`Jingtian`=`南宫煌` .. `Changqing`=`雷元戈`,
`Level`/`Levelup`/`GetItem`/`Money`/`Mastered`). PAL3A replaces party
portraits with `ui/combat/state/tx1..tx5.tga` (`64x128`) and vertical
nameplates with `ui/combat/state/wz_{ngh,wh,px,xx,lyg}.tga` (`32x64`,
non-transparent pixels `y=16..64` matching `bitmap_uv([32, 64], [20., 48.])`),
and omits PAL3's Magic Sword (`StatePanel0`/`Sword`/`SwordBar`), using
uniform `StatePanel.tga` alignment (`PANEL_X[slot] + 33`, `y=506`) across all
four party HUD slots. `BattleUiSkin`, `party_hud`, and shared result overlays
(`ending_ui`, `ending_exp`, `ending_gains`, `ending_rewards`) now bind
`GameType::PAL3 | GameType::PAL3A` with `HudArtwork::sword: Option<...>`
(absent in PAL3A). Verified by portable `pal3a_party_hud_omits_slot0_magic_sword_shift`,
shipped-asset `shipped_pal3a_combat_ui_skin_loads_and_renders_party_hud_wheel_spells_and_results`,
and full PAL3/PAL3A combat test suites (275 passed each). PAL3A-specific
Wuling/Transform (`bs0..2`/`wt*`/`ImbibeNimbus*`), Protect/AI/Lineup artwork,
camera/arena, and encounter gates remain closed until verified; no commit.

Live ending UI overlay milestone (`BattlePresentationHost::draw_ui`):
extracted shared `EndingUiOverlays` in `trial_result.rs` (`EndingOverlay`,
`ExpPanelOverlay`, `GainNoticeOverlay`, `RewardNoticeOverlay` backed by
`ResultArtwork`) so both `TrialResultUi` and `BattlePresentationHost` share
one rendering path without duplicating overlay state. `BattlePresentationHost`
now initializes `ending_ui` from `BattleUiSkin::result_overlays()` in
`begin_ending`, feeds every live `EndingGroupStep::{Victory, Defeat}` event
into `ending_ui` inside `advance_frame`, and draws in-flight `feedback_draws`
plus `ending_ui` (banner, EXP rows/gauges, gain notices, reward notices,
foreground fade) in `draw_controls` while keeping party/command widgets
hidden and failing closed via `guard_result` on invalid viewports or missing
textures. Verified by shipped-asset host test
`live_ending_ui_renders_victory_banner_exp_gains_rewards_and_defeat_fade`,
PAL3/PAL3A `--all-targets` checks, and full PAL3/PAL3A portable combat suites
(275 passed each). Full live story-VM settlement handoff, GPU/windowed
acceptance, and encounter gates remain closed; no commit.

Live trial ending integration milestone (`ActiveTrial::advance` in `trial.rs`):
when `BattleUiSkin` is installed and `BattlePresentationHost::begin_ending`
accepts the terminal handoff (ordinary Victory with at most pending party
returns/enemy reactions, or idle Defeat), `ActiveTrial` now runs the live 3D
arena ending (`EndingCamera`, surviving party celebration poses, in-flight
returns/`ResourceFeedback`, `EndingMusicState`, `EndingHostStep::play_audio`,
EXP rows/gauges, `EndingUiOverlays` via `draw_trial_ui`, and native
`BattleTerminal::finish(host.ending_terminal_signals())`) instead of freezing
the 3D scene behind standalone `TrialResultUi`. Unsupported pending states
(such as `max_rounds` firing mid-enemy-cast) remain fail-closed and defer to
standalone `TrialResultUi`. Verified by both shipped-asset PAL3 trial suites
(`shipped_native_result_groups_preserve_paused_battle_and_settle_once_on_completion`
and `shipped_trial_fights_settles_once_and_restores_the_original_scene`),
PAL3/PAL3A `--all-targets` checks, and full PAL3/PAL3A portable combat suites
(275 passed each). GPU/windowed acceptance and encounter gates remain closed;
no commit.

Live `EffectWorld` (`CCBEffect`) + `SpellVisualAnchors` milestone
(`arena.rs`, `commands.rs`, `casting_presentation.rs`, `presentation_host.rs`):
clean-room disassembly of local `PAL3unpacked.exe` (`0x511970`–`0x511a33`)
verified `[FiveLineup]` reads `"x"`, `"y"`, `"z"` directly into native
`controller+0x14` (`+0x384/+0x388/+0x38c`) without POL/MV3 X/Z reflection.
`ArenaConfig::parse` now parses `[FiveLineup]` (fail-closed on missing or
nonfinite entries), and `BattleArena::visual_anchors` exposes native-space
`SpellVisualAnchors` (`party_lineup`, `Role10` `enemy_reference`, and
un-reflected `actor_rest`). `BattlePresentationHost::enable_trial_casting`
now owns a live `EffectWorld` + cached `EffectPlan` runtime backed by
`AssetManager::combat_effect_catalog()`: emitted `CastingStep::visuals`
stages are positioned via `SpellVisualAnchors::position_stage` (preserving
`SpellTargets::Single(slot)` vs `SpellTargets::Group(_)`), supported
`Callback`/`Audio`/`Quad` graphs spawn and advance on the host clock,
`PresentationHostStep::effect_audio` delivers live effect `AudioCue`s through
`play_motion_audio`, and unsupported effect kinds (`Particle`, etc.) stay
gated without faulting or blocking casting while unknown effect IDs fail
closed. Verified by portable `[FiveLineup]`/`visual_anchors` unit tests,
shipped-asset `shipped_live_casting_binds_effect_world_and_gates_unsupported_kinds`,
both shipped PAL3 trial suites (2 passed), PAL3/PAL3A `--all-targets` checks,
and full PAL3/PAL3A portable combat suites (276 passed each). Quad GPU draw
submission, unsupported effect kinds, and encounter gates remain closed; no
commit.

Active party `group19` guard-to-Victory cancellation handoff milestone
(`commands.rs`, `guard_presentation.rs`, `presentation_host.rs`): clean-room
disassembly of local `PAL3unpacked.exe` (`0x4f8af0` Victory cleanup and
`0x4fcd50` per-owner group cancellation) confirmed that for each enabled party
slot `0..5`, Victory cleanup cancels every active task in every active group
owned by that slot (including `group19`), while Defeat does not cancel
`group19`. `BattleCommands::has_unowned_defend_presentations` and
`GuardPresentation::validate_for_ending` validate active party guards before
`BattlePresentationHost::begin_ending` mutates state. On Victory, active party
`group19` guards are cancelled via `guard.cancel()` and handed off through
`pending_ending_handoffs` to `SurvivorGroup` (`awaiting_return = true`),
skipping `guard_idle_playback` when `step.cancelled` is set so the cancelled
guard cleanly restores default idle and transitions into `z20` (`VictoryPose`).
Defeat-side in-flight guards and unstarted queued defend presentations remain
gated. Verified by `shipped_victory_cancels_active_party_guard_into_victory_pose_while_defeat_stays_gated`
(1 passed), `shipped_live_casting_binds_effect_world_and_gates_unsupported_kinds`
(1 passed), both shipped PAL3 trial suites (2 passed), PAL3/PAL3A `--all-targets`
checks, and full PAL3/PAL3A portable combat suites (276 passed each); no commit.

Native trial UI parity milestone (`presentation_host.rs`):
`BattlePresentationHost::draw_trial_ui` now enables the native Defend command
wheel button (`button[8]`) via `allow_defend = true` whenever
`guard_supported(source)` passes, and suppresses the fallback `"PAL3 spell
trial"` ImGui debug window when native `BattleUiSkin` is loaded (since native
`PartyHud`, `enemy_statuses`, and `spell_names` already render poison icons and
spell captions). When no skin is loaded, the fallback window remains available
with updated status text. Clean-room disassembly of `0x514ae0` (`group14`
callback index 2) in local `PAL3unpacked.exe` also recorded the exact
asymmetric casting-tint alpha curve (`fade_out = duration * 0.25 = 0.5s`,
`fade_in = fade_out * 3.0 = 1.5s`, `0..=255`) for party FiveLineup floor
circles (`0x4fce70` -> `0x4dfed0`) and enemy casting overlay (`0x4fcfb0` ->
`0x4dff90`). Verified by
`shipped_trial_ui_enables_native_defend_and_hides_fallback_debug_window_with_skin`
(1 passed), both shipped PAL3 trial suites (2 passed), PAL3/PAL3A
`--all-targets` checks, and full PAL3/PAL3A portable combat suites (276 passed
each); no commit.

Native command-wheel Flee milestone (`battle.rs`, `commands.rs`,
`spell_name.rs`, `ui_skin.rs`, `ui.rs`, `presentation_host.rs`): clean-room
disassembly of local `PAL3unpacked.exe` (`0x4dc250`, `0x4dcaff`, `0x4f1fa0`,
`0x515200`, `0x5155d0`, `0x500d50`, `0x5024d0`, `0x4f98b0(3)`, `0x4f38a0`,
`0x4f3920`) recovered native Flee (`button[6]`, `0x10b`, action kind 8):
ATB preparation uses speed (`+0x26c`) with rate `((speed as u8) << 3) + 0x14`,
success percentage uses luck (`+0x270`) and integer-divided average enemy
level `((actor_luck - min_enemy_luck) * (actor_level - avg_enemy_level) + 3) * 10`,
roll skips RNG when `chance <= 0` else tests `(next_u15() & 0x3ff) < native_integer(chance * 10.24)`
with `forced_flee` and `no_flee` overrides, and resolution spawns a 3.0s
`[CBUI+0x430]` text banner loaded from `/basedata/basedata/datascript/lang.txt`
(`FleeSuccess` / `FleeFail`), resetting ATB on failure or pausing the timeline
and reporting `PresentationHostStep::escaped = true` on success (while keeping
authored `settlement.rs` escape settlement gates closed). Verified by
`flee_chance_and_roll_match_native_formula`,
`flee_command_prepares_and_resolves_like_native_action_8`,
`shipped_trial_native_wheel_flee_prepares_rolls_and_displays_banner` (shipped
PAL3 assets), PAL3/PAL3A `--all-targets` checks, and full PAL3/PAL3A portable
combat suites (280 passed each); no commit.

Native command-wheel AI Strategy Window milestone (`battle.rs`, `commands.rs`,
`ui_skin.rs`, `ui.rs`, `presentation_host.rs`): clean-room disassembly of local
`PAL3unpacked.exe` (`0x4dcb2a`, `0x4dd650..0x4ddc65`, `0x4f9790`, `0x517c43`,
`0x518af0`, `0x51b210..0x51b4ab`) and PAL3/PAL3A `basedata.cpk` inspection
recovered `CBAIWindow` (`button[5]`, `0x10a`, `[CBUI+0x46c]`): 158x158 screen
panel `[14, 316, 172, 474]` (`ui/combat/control/AI/back.tga`), per-role
nameplates at `[57, 31, 95, 47]` (`jingtian..changqing` for PAL3, `w2..w6` for
PAL3A), six 2-state toggle buttons (`0xd6..=0xdb`: `attack`, `item`, `skill`,
`magic`, `affirmative` = `!negative`, `ai` = master toggle) with native toggle
coupling (`ai` ON forces `attack` ON; `ai` OFF or `attack` OFF clears sub-flags
and master `ai`; sub-toggles when `ai` OFF play `wa004`), 3-state `ok` button
(`0xdc`, `[35, 127, 127, 153]`, `wa001`), right-click cancel without saving,
unchanged-snapshot no-op return, and `PlayerAiStrategy` (`role+0x340..0x345`)
persistence + ready-turn basic auto-attack in `BattlePresentationHost`. Verified
by `ai_window_toggle_coupling_sounds_and_confirm_match_native`,
`shipped_trial_native_wheel_ai_window_toggles_confirms_and_auto_attacks`
(shipped PAL3 assets), PAL3/PAL3A `--all-targets` checks, and full PAL3/PAL3A
portable combat suites (279 passed each); no commit.


Eight further controls execute the original main-loop admission branch and
the full mode3 `4055d0` update / `405c00` draw functions in that same VM,
including graphics virtual `BeginScene` (`1001db10`). The original actor
constructor (`10002ad0`/`10016590`) enumerates the supplied zero-geometry
model's actions and owns its queue, clip and matrix allocations; actual
`10002c20` teardown releases all three through recording heap leaves.
Across sources0/4, two manager rates and pause states, model ticks follow
the previous render-begin interval, including the widened-f32 `0.1` fallback
for intervals at least0.5s, not the current game-update delta. Both admitted
main-loop branches run; a supplied blocked-window decision advances neither
combat/model nor render-begin state. Wallclock/input/menu/audio/auxiliary
updates, controller/effect drawing, renderer reset, `EndScene` and model
reference release remain controlled. Resource fields still come from MV3
headers rather than a constructor/loader-backed full model. This closes a
bounded CPU frame/actor-allocation composition, not natural OS/device/GPU
acceptance or the coordinated live MV3 clock/profile integration.

The constructor also exposes a live capture mismatch: native `gbVisNode`'s
eight-slot ring holds seven unread messages and rejects the newest packet
while full. Rust's captured event list was unbounded. PAL3-family MV3 loading
now installs the seven-event capture limit; other animation users retain
unlimited capture, and observer delivery remains independent. Four actual
constructor/push/pop/destructor histories cover empty queues, overflow,
interleaved consumption and wrapped reuse. Both loaded PAL3 party models
replay those synthetic packet-ID schedules through mesh event capture;
normal authored marker delivery and the guard/spell ImGui regression remain
separate original-art checks. Dropped events stay consumed, rather than
being retried after a pop; fresh action selection/replay clears pending events.
Overflow is latched for the playback, and combat animation polling rejects
it before dispatching any retained marker or synthesizing completion.
The host's existing error path blocks further command execution: native
completion-envelope/fallback behavior after a dropped message is not
silently claimed or approximated. Fresh action selection/replay clears that
latch; selected-reaction rewind deliberately does not.
This does not establish exact completion-envelope/fallback behavior under
overflow, native copied-model aliasing, coordinated body clocks or PAL3A
artwork acceptance. Those limitations do not open new combat admission.

Eight further original-binary controls now saturate the constructor-owned
ring through actual model updates, using models101/102 `z14` and `z05`
durations and authored `work` records, not injected message IDs.
Bounded and default playback both retain the first seven produced packets
and drop later packets while full. Bounded playback stays four ticks before
its endpoint and attempts another `over` on subsequent updates; draining
the ring permits a later completion envelope to be captured. Replaying
through `5371b0` flushes all seven retained messages and restarts the clock,
whereas selecting the same default action through `536ac0` preserves the
clock and full queue. These controls deliberately withhold the game consumer;
they do not establish natural-frame overflow or interruption/death ownership.
The live overflow gate therefore remains in place. If polling blocks the
host, any other source's command wheel and selection hold are now cancelled
immediately, before another paint; controlled overflow cases in the original-art
UI regression cover both supported party sources and reject further input.

Twelve constructed-model outer-frame controls further recover the disabled
guard exception. Native `50eda0` checks `4ed010` before comparing the incoming
marker: a disabled actor activates guard even when no `over` is available.
Sources0/4 with empty, saturated and fully drained rings verify that enabled
actors still wait without an end marker, while disabled actors finish the
callback and release guard protection on the next group pass. Native model
updates produce the saturated messages; HP/enabled writes, withheld consumption,
game/render intervals, zero-geometry warm resources, idle/death-model selection,
terminal and unrelated services remain controlled. This is not a full fatal
damage/reaction interruption or natural windowed/GPU test.

The live guard callback now performs the same enabled-state short circuit
before polling animation events, after validating its role, playback and task
owner. A disabled valid guard therefore cannot block combat merely because
its abandoned event capture overflowed. Original-art host/ImGui cases preserve
the other source's wheel and meter hold through activation and release into
`z18`; enabled overflow still blocks and cancels input. Separate stale role,
mesh and unloaded-owner cases reject completion before this shortcut.
`PAL3_DISABLED_GUARD_COMPLETION_ORACLE` optionally compares callback activation
and guard-protection release. Generic overflow recovery, fatal interruption
ownership, coordinated live clocks and unsupported-action/encounter/artwork
admission remain gated.

The PAL3A artwork audit reads only original CPK metadata and LZO-decoded TGA
headers/hashes:352 PAL3 and374 PAL3A combat images,252 shared logical paths and
198 byte-identical payloads. PAL3A portraits are `state/tx1..tx5`, and name art
uses `state/wz_ngh`, `wz_wh`, `wz_px`, `wz_xx`, `wz_lyg` with32x64 resources,
instead of PAL3's named32x32 name sprites. PAL3A has no `StatePanel0`, `swordbar`
or `sword` combat image. These combat images are standalone CPK resources,
not entries in `UIArtist.plug`; reusing the general menu-atlas adapter would not
resolve this HUD. Shared paths or dimensions are not proof of native actor
index/name/crop/geometry equivalence. Its artwork guard remains closed until
those title-specific bindings are verified; no PDB or external source was used.

The party resource HUD now uses the original bottom-panel, portrait/name and
HP/Qi/MP coordinates on a centered uniform 800x600 canvas. Original `0x516a30`
construction and `0x4ec910` packing were exercised for all 31 supported roster
combinations: present characters pack in role order, including disabled/KO
members; five present characters are rejected. Live bars follow the original
`0x43fca0`/`0x43fdf0`/`0x440560` retargeting and maximum-change behavior.
Horizontal bars have 76 fill pixels at 108 pixels/second; Jing Tian's sword
meter has 75 vertical pixels at 36 pixels/second and uses the actual charge.
Numbers use the shipped number atlas and interpolated gauge values. Portrait
poison tint priority and the KO-gray override follow `0x4f8480`; not-ready
portraits are not artificially grayed. Gauge animation uses the effective host
delta, continues while command selection holds initiative, and freezes on
engine pause.
Controlled original gauge draw packets, all packed layouts and physical
portrait clicks/draw vertices at four viewport sizes have CPU checks.
A windowed check used the same isolated level-98 checkpoint with real packed
portrait/Attack/target inputs and B06 AI. The resource HUD was visually inspected,
paused combat frames were pixel-identical, and genuine victory ran native
results before one settlement and the original m08/1a story return. Save/dialog
requests stayed blocked during results; late input did not repeat settlement.
This does not establish natural-level balance or original-game GPU parity.

The seven condition flags already modeled by the actor now draw their original
`state/specstate` icons: stable(14), mad(19), mirror(20), wall(21), bound(22),
hermit(23) and immunity(26). Bound uses the existing magic-barrier flag and its
original19x17 crop; it overlaps at the same party x offset as wall/hermit.
Immunity's separate x offset remains tied to condition26, not an array index.
Visibility follows `0x4f8480`, uses packed party positions,
and does not independently suppress retained flags for KO/disabled members.
Icons retain their original overlap and bitmap crop. Original `0x518e60`
pulses RGB brightness with `200 + round(50*sin(12*time))`, leaving alpha opaque;
the clock includes combat entry and freezes with engine pause, not with command
selection or ImGui wall time. Cleared flags remove icons on the next draw.
Poison still uses portrait tint, and the passive counter bonus is not the
separate bound(22) condition. This adds presentation only: no new condition
admission, duration, player actions or unsupported status effects are enabled.
Status-specific checks replay 111 original visibility/KO/disabled cases and
161 native pulse timestamps. Original-asset CPU draw packets verify coordinates,
cropping, tint, clearing and pause at four viewport sizes; this is not a new
original-game GPU-parity acceptance.

The provisional readiness bars are replaced by the original `AttackSequen`
background and model-name actor markers. Original `0x517650`, `0x4db9f0`,
`0x4dbb20` and `0x4dbd40` provide their rectangles, identity paths, separate
readiness/preparation tracks and enabled/not-removed visibility. Marker positions
retain native truncation and overshoot rather than clamping a progress-bar ratio;
the background's last three native pixels extend beyond the canvas and clip.
Selection uses the original opaque party-gray/enemy-red pulses and persistent
raise-to-front order, driven by effective host time, not ImGui time or actor
animation activity. The current source and persistent selected target supply
selection intent; this does not implement keyboard target cycling or clickable
timeline markers. The initiative simulation and core command admission are
unchanged. Checks replay 20 original all-slot position cases, 44 visibility cases,
165 pulse samples and six selection
orders. Original-asset draw packets check identities, crop, colors, layering,
clearing and pause at four viewport sizes. A rebuilt Vulkan-host check visually
inspected the native track/markers, verified pixel-identical paused combat, and
used real portrait/Attack/target inputs with B06 AI to reach victory, native
results, one settlement and the original m08/1a story return. Save/dialog requests
remained blocked during results and late input did not resettle. This still uses
the isolated level-98 checkpoint, not natural-level balance or original-game GPU
parity.

Ordinary Attack now follows original `0x503680` mode `0x11`: prefer the soonest
opponent from the initiative track, validate it with native target restrictions,
then fall back to the original HP-ratio scan and f32-store tie behavior.
Fallback selection precedes final eligibility, so an ineligible fallback winner
is cleared rather than silently replaced by another target. Player selection
excludes invulnerable targets and revalidates deferred clicks in both basic and
live hosts; core/system attacks retain their existing invulnerability handling.
The default/current target stays highlighted when the pointer leaves an actor.
Original `0x4fd3d0` and its completion handoff return target cancellation to the
command wheel; Escape uses one delayed logical edge, so holding it does not cancel both
stages. Checks replay 67 original-executable selection cases
and real ImGui input/draw packets at four viewport sizes. This slice is limited to
ordinary single-opponent Attack with the trial's existing actor flags; native
model selection effects, alternate target modes and keyboard routing remain unimplemented.
This is CPU/artwork validation, not new windowed or original-game GPU-parity
acceptance.

Scene-target confirmation now uses the delayed native left-mouse record, not
the raw ImGui press. Original `4fd3d0` accepts a logical edge with flag1 or2;
right-click cancellation accepts only flag1, while Escape uses its delayed
logical key edge. Cancellation is processed after confirmation and wins when
both occur in one frame. Classifiers continue advancing while target input is
hidden or after an accepted request; reopening during a hold does not replay
the edge. Menu/wheel back controls retain their existing behavior; this is a
target-stage change, not a complete native input-dispatch replacement.

A clean-room probe executes60 physical-input frames through original polling,
physical transition/mapping, `4055d0` translation and `402a90` logical records,
then complete `4fd3d0`, actual target-mask construction and eligibility.
It covers held/quick clicks, current-frame last-hit selection, rapid flag2
confirmation, held/rapid reopening, hidden edges, right/Escape cancellation and
simultaneous confirm/cancel, including right/Escape edges while dispatch is
disabled and subsequent held reopening. Actor flags/HP, active task/default target and
controller storage are supplied; DirectInput/cursor/clock, actor hit-test and
facing leaves are controlled. Completed or disabled task dispatch is supplied,
not original scheduler/modal ownership. Actual-art UI replays all60 frames
for Attack and supported single-target spell301 at four viewports:480 frames,
checking deferred requests, cancel priority, selected-enemy flags and pulsed
initiative draw packets, silence and unchanged readiness/resources/spell uses.
The exact156-record classifier oracle additionally checks the target filter,
including clock/zero-sentinel cases. These are bounded CPU/input/artwork checks,
not new natural OS/windowed/GPU acceptance or separate PAL3A binary verification.
Fallback target cancellation also works without scene-hit data. With native
artwork installed, unavailable scene input still suppresses cancellation; the
global classifiers advance so a hidden right/Escape edge is not replayed later.
A portable regression covers the no-hit fallback.

With native artwork installed, ordinary Attack now picks scene actors through
the current camera and each active animation's collision bounds, replacing the
provisional target-list window. Original `0x41cac0`/`0x50a4b0`/`0x50a560` and
`gbRay::IsColOBB` supply full-viewport screen rays and yaw-only oriented boxes,
not triangles, a world AABB, nearest-depth selection or scenery occlusion.
The ascending native slot scan makes the last eligible overlapping actor win.
A miss retains the current target; a left press confirms that target even in
empty space, while entering Attack does not consume the opening click.
The original unbounded-line and near-parallel-plane behavior are preserved,
rather than replaced with conventional forward-ray slab rules.
Checks replay 48 original screen rays and 144 original OBB queries. Real ImGui
input through the asset-backed live host checks two overlapping MV3 actors at
different depths, eligibility rejection and deferred admission at four viewport
sizes. CPU hosts without native artwork retain the basic target buttons.
This remains limited to the supported ordinary single-opponent mode; native
model selection effects and other target modes remain open. No original-game
GPU/pixel parity or new windowed acceptance is implied by these CPU checks.

Selected actors now receive the original bobbing HP/name label, distinct from
the initiative highlight. Original `0x509c21`/`0x50a9b0` and
`gbCamera::PointWorldToScr` establish the active-animation box-top anchor,
role-707 offset, effective-clock bob, full-viewport projection, integer
baseline clamps and GBK-byte width. Enemies show labels only within 13 units
of their rest position; party labels do not have that movement gate.
Ordinary B/b-model enemies conceal HP behind their original localized GDB name
until HP reaches the truncated quarter-maximum boundary. Model IDs are not
display names. Confirmation clears the label without spending the turn during
draw, preserving deferred command admission.

Checks replay 73 original-executable cases and exercise localized labels,
movement hiding, source/target changes and confirmation through the asset-backed
host at four viewport sizes. This covers the ordinary context with the special
slot-10 name override disabled, not alternate target modes. Labels outside the
camera depth range are omitted: the original leaves their Y coordinate
uninitialized. The game-font glyph renderer is provisional, not verified original
rasterization. Unmodeled condition icons and controller `+0x112` remain
open; that flag drives a pulsing **model render effect**, not an arrow sprite.
No arrow artwork has been established. These CPU checks are not new windowed
acceptance or original-game GPU/pixel parity.

Selected-enemy labels also show the seven already-modeled condition icons:
stable(14), mad(19), mirror(20), wall(21), bound(22), hermit(23) and immunity(26).
Original `0x50b580` places the active icons at the label baseline, packed
left-to-right in 20-pixel steps regardless of their individual widths.
These are full-viewport pixel coordinates and unscaled widget dimensions,
not the party HUD's overlapping slots or centered 800x600 canvas.
The row is opaque white: original `0x518e60` pulses only the four packed
party columns, not enemy slots. Poison and the passive counter bonus do not
add icons. Clearing flags removes icons immediately; source selection,
confirmation, cancellation and the enemy label's movement gate cannot leave
a stale row. No additional condition effects, durations or target modes are
enabled. Checks replay 783 supported-state layouts from796 original controls
and five native pulse write masks; artwork draw packets and source/target/pending/cancel
transitions are checked at four viewport sizes. This remains CPU/artwork
validation, not new windowed or original-game GPU/pixel-parity acceptance.

Standalone combat bitmaps use the original `0x540210` source crop and
half-texel UV bias, not full-texture shrinking. This matters for padded
command buttons, portraits, EXP-card resource labels and gain/reward frames.
The crop is computed in native control coordinates before viewport scaling;
the original text positions and hit rectangles are unchanged. Controlled
original-executable paint packets and CPU draw vertices verify this mapping,
not original-game GPU parity.

With texture services installed, the staged result now runs the recovered
native UI group23/25 on the frozen trial arena: victory/defeat banners,
animated EXP/resource cards, gain/reward notices, audio/music callbacks and
the closing fade. These are read-only views of the staged settlement.
Click, Enter or Space advances eligible notices; their normal timeouts also
apply. The old single Continue button is replaced by automatic return after
the UI group retires, and only then is settlement committed once. Pause freezes
the UI clock, counters and gauges, while press-edge dismissal remains available.
This does **not** enable native camera/survivor poses or in-flight casting-ending
handoffs; the arena remains frozen as in the basic trial. CPU fixtures without
texture services still use the basic confirmation screen.

A windowed native-result check used the same isolated level-98 checkpoint:
real portrait/Attack/target input and B06 AI produced victory, then the native
banner, animated EXP/resource cards and 300-money notice appeared. Paused frames
were pixel-identical and save/dialog requests remained blocked during results.
Without a result click, normal group retirement committed settlement once and
the original SCE continuation returned to m08/1a. Late input did not repeat
settlement. This is a narrow live-host check, not natural-level balance or full
native presentation acceptance. The check was repeated after the bitmap-crop
correction, with visual inspection of the result panels on the Vulkan host.

Jing Tian, Xue Jian and Xu Chang have basic attack presentations; other party
attack paths still stop explicitly. Party bodies now follow the original
`0x509540` slot mapping (`101`, `104`, `106`, `107`, `102`), rather than copying
adventure models. In particular, Long Kui's battle body is `106`.
Xue Jian uses her distinct native movement
callback: authored `flyup`/`flydown` events gate travel, and `over` completes it.
Supported party attacks now request native weapon sounds at authored `work`/
`work1` markers. Travel audio preserves native AIL loop counts: zero loops indefinitely,
one plays once; Xue Jian and blink cues are single plays, not infinite loops.
Party hit reactions now request their native single-play voices on initialization.
Repeated hits rewind the selected reaction clip rather than switching it when
the guard flag changes.
The same-class native path uses actor virtual `+18` (`10003260`), which
rewinds ticks/weights without flushing unread messages, unlike `5371b0`.
The actor has already popped one envelope before callback initialization.
Live captured reaction rewind now preserves the remaining queue and overflow
latch, rearms markers, and advances both playback identities so disposing an
old binding cannot disable the new capture. A retained end envelope can retire
the reaction before the rewound clip reaches its new end; overflow still blocks
rather than being silently cleared by another hit. Fresh action playback and
other animation users retain their previous reset behavior.

Twenty-two additional original-binary histories execute this ownership in one
VM with three warm resident action records and a constructor-owned message ring.
Sixteen cover guard/reaction/guard transitions for sources0/4, pause states,
supplied enabled/HP states and deliberate saturation; actual `5371b0`
selection drains remaining guard messages before reaction playback. Six cover
same-reaction reentry with empty, partially filled or full queues, using actual
`10003260` rewind rather than a substituted play wrapper.
`PAL3_GUARD_RESIDENT_INTERRUPTION_ORACLE` compares the retained-event/guard-resume
stages in the original-art ImGui host regression. The live UI retains another
source's wheel and meter hold through a normal repeated reaction; overflow
instead blocks and cancels that input. Portable PAL3/PAL3A cases cover marker
rearming, obsolete binding disposal, overflow retention and actual entity unload.
Native model updates deliberately run without consumption to fill the queue;
HP/enabled writes, warm zero-geometry/tagless resources, independent supplied
game/render intervals, heap/model release, idle/terminal/audio and unrelated
services remain controlled. These supplied lethal flags do not execute fatal
HP mutation or group cancellation and must not be used to infer that a real
fatal hit resumes the guard.

Thirty-two further original-binary histories compose actual `4f2c70` HP
mutation, `5136d0` fatal cleanup, `4fcd50` group cancellation and `4f7880`
normalization with those resident resources and model-event services.
Visible actors admit actual damage-group6 and its reaction callback; only the
number-notice drawing/completion leaves are substituted. Sources0/4, pause,
initial guard/already-selected reaction and deliberately saturated queues are
covered. Nonfatal damage preserves the protected guard and eventually resumes
`z14`. Fatal damage instead cancels that group before the alpha reset and
damage-group6 allocation. Its next central scan clears the protected tasks
before admitting the unowned reaction; no `z14` resume or guard activation
follows. When `z05` is already selected, this handoff still preserves unread
model messages through the actual queue-preserving rewind.

The live host now retires the fatal guard without selecting an intermediate
idle clip or changing playback, before resetting alpha and queuing the unowned
reaction. Animation bindings relinquish capture on this validated handoff so
disposing the old tasks cannot erase retained events or launder overflow.
`PAL3_GUARD_RESIDENT_FATAL_ORACLE` checks the original-art regression, including
the dead idle, retained completion and still-rejected overflow. Portable
PAL3/PAL3A controls exercise actual binding disposal before the rewind. Stale
role/mesh and unloaded-owner fatal cases reject the handoff before releasing
the guard. Another
source's command wheel/hold survives a valid fatal handoff. Conversely, a
cancelled melee that blocks the host now clears that selection immediately,
without waiting for another UI paint; sources0/4 cover role/mesh playback
invalidation and actual entity unload.

The new histories supply the signed damage amount, not attacker markers,
RNG or damage arithmetic. Normalization is explicitly called ahead of the
outer scan, and model resources remain warm, zero-geometry and tagless.
Full fatal-pipeline coverage, cold resource loading/eviction, coordinated live
clocks and natural windowed/GPU/PAL3A artwork remain unverified. No ordinary
encounter, full-pose or generic overflow-completion gate is lifted.

Elemental equipment flags no longer incorrectly reject supported offensive AI.
Long Kui's distinct fade/teleport movement is recovered and scalar-tested
against the original executable. Vulkan has an instance-local alpha override
with GPU readback coverage. Model alpha now survives cached/new animation clips
and geometry reloads without fading shadow children. A scene binding
now drives blink opacity, idle animation, teleport and rest yaw, with playback
invalidation and callback reinitialization checks. Original traces and controlled
alpha-backend fixtures cover these transitions, not native rendered parity.
Long Kui's ordinary reaction callback is also
bound without resetting blink opacity. Original traces show that fatal HP
mutation restores opacity before death-reaction admission; ordinary damage-group
completion does not. The body host now drains those fatal events before later
actor callbacks or resource normalization, without changing animation playback.
The staged scythe body path now allocates blink then standard approach,
and blink then rest-facing return, as separate tasks in the shared actor queue.
Its tests cover animation-marker damage, reaction interruption/reinitialization
and delayed rest completion; cancellation does not invent an alpha reset.
An original-assets CPU fixture now also completes the full staged approach,
scythe attack and return on body106 with paired scythe weapons and a controlled
alpha backend. Its shipped
`z02` marker produces two damage applications with the fixture's hit divisor
of two, and one `wd030` request; synthetic tests separately exercise clips
containing both supported markers.
The original weapon loader (`0x4ee540`) constructs two independent POL nodes
from the equipped item's model and texture suffix. The draw path binds them to
`tag_weapon1` and `tag_weapon2`; it does not simply draw both weapons throughout
every clip. MV3 tag transforms now follow the displayed body pose, including
finished, replayed, looping, held and cached animations. The sampler preserves
native per-track wrapping and quaternion interpolation; its POL coordinate
conversion reflects X/Z on the left, not on both sides. Local original-engine
execution covers 2,355 shipped samples and 30 quaternion edge cases.
Original-assets CPU checks cover Long Kui's cached clips and missing tags without
changing playback or body opacity. The trial now instantiates two independently
owned POL nodes from the combat `weapon/` assets, not the inventory `Item/`
previews, using the equipped texture suffix. Scene-level updates apply tag
transforms after body animation and world transforms, avoiding a frame of lag.
Normal clip visibility matches 250 original decisions. Another 140 original draw
cases verify the missing-tag fallback: one identity matrix is reused within each
actor draw, so a missing second tag retains the first weapon's transform.
Both nodes, including hidden ones, now share model-opacity changes and fatal
resets with the body; shadow children remain unaffected. Tests cover partial
backend rejection and reloads. All 19 bow/scythe variants load their selected
combat textures, and original-assets fixtures cover both visible weapon nodes,
cached clips, KO/missing tags, actor transforms and frozen result poses.
Weapons use the current actor lighting/alpha material; native rendered weapon
lighting and appearance parity remain unverified. Vulkan readback covers both
dynamic cutout bodies and static opaque weapons, including queued-frame opacity.
Equipment eligibility now preserves the GDB's five consecutive party-role flags:
the original equipment predicate (`0x469eb0`) indexes `item+0x266+role`
directly. The former guessed Long Kui/Zi Xuan/Changqing permutation incorrectly
rejected bows/scythes for Long Kui and reassigned other equipment. Local original
execution covers all 32 masks across six native slots and all five roles, plus
226 shipped equipment records; the same catalog is replayed through manual
equipment eligibility. This correction does not admit unsupported combat actors,
weapon presentations or actions.

MV3 body-frame timestamps, hold and action markers, attachment sampling, and
glTF import/export now share the original actor's 4,800-tick/second conversion,
correcting the former 4,580 rate together rather than moving weapons off the
displayed body clock. Local original-engine execution checks 36 shipped
wall-clock tag poses and captures 52 frame-delta/playback-rate conversions.
This fixes timestamp units, not complete actor-clock parity: native per-frame
tick truncation, accumulated playback-rate scaling, the timer's long-frame
clamp, full-action header periods versus bounded ranges, and exact body
hold/completion boundary scheduling remain separately tracked. MSH timing is
unchanged.

The actor's time source is now traced independently of the battle clock.
Ten original main-loop-span controls execute update before draw, bridging to
the original graphics `BeginScene` and actor update. Actor timing uses the
**preceding render-begin interval**, not the current game-update delta:
`BeginScene` replaces the cached timestamps only after that iteration's actor
updates. One admission-gate control skips both update and draw. The timer's
`>= 0.5` fallback is `0.1f32` widened to double, not literal double `0.1`;
a large-rate control distinguishes the resulting integer tick counts.
OS time, outer game-update/draw bodies and renderer-resource reset are controlled
leaves in these traces. This does not establish modal extra-draw behavior,
complete scene scheduling or native device parity.

Clock arithmetic is also precision-profile dependent. Across 162 original
controls, double `1/60` at rate `1` produces 79 ticks under x87 control word
`037f`, but 80 under `027f` or `007f`; plain f64 multiplication is not equivalent
to every profile. Single precision can also round an interval just below `0.5`
onto the fallback threshold. Ten original device-create-prefix controls recover
behavior flags `0x20`, `0x80`, `0x40`, `0x50` or `0`, none containing
`FPU_PRESERVE` (`0x2`). The external device call remains controlled: these flags
do not establish the actual Windows/driver control word or later FPU writers.
Earlier `037f` traces must not be mistaken for natural device-state acceptance.

Another 42 original controls recover precision ownership: twelve complete CRT
initializer-helper calls select 53-bit precision; twelve library-owner and
twelve execution-context enter/leave controls save and restore precision only.
Deliberately changed rounding bits survive the leave paths. Six already-marked
context entries skip saving and selecting precision. Comparisons mask reserved
control-word bits because the emulator's CRT mapping drops reserved bit 6.
These bounded calls and instruction spans do not establish full object
admission/lifetimes, natural process startup or the Windows/device frame state.

Original body rendering now has 459 local executable samples across eight
shipped clips: each mesh wraps at its last key timestamp, separately from the
file-header marker period (typically one tick later). Guard and casting instead
select a bounded marker range: null start/end markers resolve to zero/header
duration, with completion clamping to `max(begin, end - 4)`. This is not the
ordinary unbounded default-action mode. Eighteen original guard/casting traces now
use actual engine queue messages rather than injected completion hashes,
including guard interruption, reaction acquisition and replay at authored
clip durations, plus pre/post-initialization B06 casting interruptions with
the native enemy flag and shipped `b` reaction clip.
The recovered actor-update block pops at most one message, dispatches the combat
callback, then advances the model; generated messages wait for a later actor
update. Separate queue controls preserve duplicate `work` envelopes across
successive updates and distinguish bounded overshoot from unbounded marker
crossings. Combat animation polling now delivers at most one captured marker,
preserving FIFO order and duplicates. A delivered `over` finishes the callback;
the trial's mesh-finished fallback waits until no marker is pending. Replay
flushes the old tail without allowing an old binding to disable the new capture.
Bulk event capture and generic MSH/CVD clock behavior remain unchanged.
Native marker generation, remaining hold/replay/default-action cases and
scene/render ordering remain open; the integer-clock rewrite stays gated.
Complete original actor-update execution adds four guard traces, 72 rate/flag
controls and three early-return controls. Its base scale is computed before
callbacks change the action class: `1.3`, or `0.65` for the two idle classes,
with separate pause, override and multiplier rules.
Six further guard traces and twelve timed enemy-casting traces now execute the
native default chooser, default dispatch and same-name comparison, with actual
engine playback behind resource prebinding. Completed tasks are cleaned up
before a later update selects the default pose. Repeated default requests do
not restart the selected clip. Guard `z141` retains base rate `1.3`; enemy `z1`
uses `0.65` after the transition update, whose rate was already computed.
The guard cases include early interruption and a reaction after an established
default loop. Casting includes normal and pre/post-initialization interruptions,
all dispatching once and retiring without queued actor tasks; four additional
actor updates verify stable idle playback after each timed callback retires.
Six persistent multi-action fixtures now execute forty action changes and
120 actor updates without resetting the actor or rebinding its resources between
actions. The actual game wrappers select the action **before** draining pending
messages. Exact-name ordinary repeats preserve playback, tag matrices and the
queue; bounded repeats reset and flush them. Native tag enumeration resets the
selected clip's matrices to identity; model update samples the advanced integer
tick before marker enqueue. Named-tag lookup matches a separate original sampler.
All eighteen guard/casting default-handoff traces also pass with these persistent
resources and actual wrappers, without the earlier synthetic pre-selection flush.

Six additional persistent fixtures compose 200 native update/model-queue/body-render
pairs. Native queue emission packs the resource index into the render item;
body dispatch reads that byte rather than relying on the model's cached resource.
Deformed vertices match the separate original body reference at the advanced
actor tick, including wraps and bounded holds. Rendering preserves actor slots,
updated tag matrices and pending messages. This is a controlled first-mesh,
one-LOD triangle profile with original compressed positions, a constant normal
table, identity view input and external effect; queue allocation, item setup and
GPU-buffer operations remain CPU leaves. Resources start resident and tag capacity
is preallocated. Cold loading, eviction, multi-model wrapper search, natural
effect/camera admission, culling and sorted whole-scene dispatch remain open.

Actor initialization is now partly recovered: two poisoned-storage reset
controls and eleven activation-prefix controls establish initially clear
pause/override flags, multiplier `1`, idle class32, and activation of both party
and enemy slots.
This does not execute the rest of model loading.

Thirty original scale-fan-out controls establish that the multiplier is shared
battle-rate state, not just an actor status: all present slots receive it,
including disabled actors. The first effect world follows that rate, while the
second stays at `1`. Twenty original frame-clock-prefix controls distinguish
scaled battle accumulation from unscaled accumulation, including long frames;
the actor's separate long-frame clamp must not be applied to both clocks.
Thirty-six controls of the native visual-interval callback establish its freeze
and restoration ownership. Starting the first visual sets the shared rate to
zero and enables only the source actor's override. Visual retirement restores
the global default rate, **not** the previously active rate, clears the override,
and dispatches the scalar effect only if the source remains enabled.
Its explicit abort branch restores the global rate but does not clear
the source override. Twenty further controls run original cancellation,
three-callback dispatch, wait/release and group deletion: neither group nor
source cancellation clears that override downstream. Cancellation before the
first dispatch can still start a visual before the callback observes abort.
The separate hard-drop helper bypasses both visual-rate restoration and actor
ownership release; it must not be substituted for ordinary cancellation.
Caller-specific hard-drop recovery and full action admission remain unverified.
These controls execute original reset, lookup, rate fan-out and callback code;
actor-task/visual allocation, visual liveness, scalar dispatch and auxiliary
freeze/resume leaves remain controlled. They do not establish natural admission
of those authored effects into a complete rendered action. Full activation,
pause/status ownership and whole-frame/render scheduling remain open; no
standalone speed adjustment or blanket animation freeze is enabled.

A bounded particle backend now uploads the recovered 24-byte camera-space
triangles through fence-owned native draw batches, without applying camera view
twice. Dedicated blending preserves `p_add` ONE/ONE for RGB **and alpha**, versus
`p_alpha` SRCALPHA/INVSRCALPHA for both. Inherited depth/cull/sampler state must
be supplied explicitly; the original bounded profile rejected fog, non-LESS active
depth comparisons, unsupported alpha operations and alpha comparisons other
than ALWAYS/GREATER. It does not guess an additive alpha stage when the frame
baseline leaves that stage disabled. Local original-engine compilation and
submission cover 144 contexts/288 particle passes. Vulkan readbacks cover 1,080
blend/alpha/depth/cull/projection controls and queued-frame cutoff isolation,
not original-Windows rendered acceptance. The current effect renderer now
accepts explicit inherited fog using scene linear range/color and native eye
depth; combat's default frame still disables it.

The shared native-effect texture loader now accepts authored JPG fallbacks,
after preferred DDS, preserving opaque alpha and native bottom-up rows. Local
execution of the original engine and shipped IJL codec covers all 30 distinct
particle texture paths: 28 JPEG fallbacks and two preferred DDS resources.
Portable JPEG decoding is **not byte-identical** to IJL: the shipped flame atlas
differs by up to 30/255 in a channel (mean error below 1.581/255); the other
decoded resources differ by at most 5/255. Decoder fidelity remains tracked.
These renderer/resource prerequisites do not enable public Particle/EffectWorld
admission, whole-graph casting, or spell VFX in the basic combat trial.

Defeat selection now restores status-derived body/weapon opacity once for every
present actor, including disabled, zero-HP and removed actors: condition23 keeps
the native `.44` override; otherwise the authored material is restored. The same
boundary is supported when ending admission follows an externally selected
terminal, without applying the reset twice. This is separate from the
unconditional fatal-HP reset and does not replace animations or fade shadows.
Original-executable probes cover 44 status-helper cases and 96 terminal-prefix
cases; original-assets tests exercise both host admission paths with paired
weapons. These are CPU/property-leaf checks, not native GPU parity.
The recovered reset loop belongs specifically to defeat. Victory now clears
the supported party condition23 flag and schedules native group22 for every
enabled, present party actor, even if that condition was already absent.
Disabled party actors lose the flag without a fade; enemy flags/opacity are
untouched. This unowned group survives actor-slot cancellation. Its first
dispatch captures current opacity, skips values at or above `.99`, otherwise
restores opacity over one second using the existing `.98` material policy.
Exactly one second is not task completion; retirement needs another group scan.
Explicit cancellation does not short-circuit the callback. Both host admission
paths preserve the same task rather than restarting a partially completed fade.
Another 192 original condition-clear/scheduler traces verify these boundaries;
42 original-assets host scenarios cover admission, disabled/removed actors,
paired weapons and unchanged enemies. Synthetic renderer tests cover clip
replacement, hidden weapons, untouched shadows and backend failure/retry.
Victory condition23 cleanup also requests `wd020` once per present party actor,
including disabled/removed actors and an already-absent condition. The host
publishes these requests once, on terminal selection or the first successful
advance after external ending admission; rejected clock input does not consume
them. Requests precede motion/reaction audio and retain duplicates. The shared
sound manager reuses a stopped first matching voice, but allows overlapping
voices when that first match is still playing.
Another 384 original-executable cases verify the cue boundary; the original
WAV plays through the real silent OpenAL backend. These checks do not establish
audible parity or implement general status audio.
Released guard idles can now hand off to either ending while their scalar defend
command is still held. The next command update expires it through the native
mode-change path. Victory takes the owned `z141` directly into `z20`, without an
invented intermediate idle; defeat restores the HP-derived idle (`z18` at zero
HP). Role/mesh playback generations remain checked across admission.
Sixteen original-executable handoff traces cover acquisition, active guard,
activation and released idle. Victory selection cancels party-owned group19 tasks,
but defeat selection does not: a pending guard callback can reassert the flag after command
expiry. In-flight/unstarted guards therefore remain gated until that separate
cancellation/actor-release composition is implemented. Twenty-four original-
asset scenarios cover the released-idle path, closed pending gates and stale
role/mesh ownership before and after admission. Terminal HP/over inputs and
model/audio/UI leaves are controlled; this is not full native ending/GPU parity.
Removed-survivor, unsupported physical/casting and source2/3 gates remain.
Conditions14/17, general status application/expiry, selected-command UI/audio
cleanup and other group/cancellation boundaries remain unfinished. The basic
trial still freezes its result scene rather than playing full native endings;
no shared victory or per-frame opacity reset is inferred.
This is not Long Kui trial admission: blink particles, remaining status/ending/
group cleanup and special weapon visibility overrides remain unfinished.
The staged blink uses the native condition23 opacity cap;
the bow-facing approach remains unsupported.
Her weapon-dependent attack clips, sounds and hit multiplicity are
recovered, but this does not enable Long Kui in the trial.

The supported trial subset uses the real arena, actor animations,
enemy AI, Attack controls and settlement. With texture services it uses the
native result UI flow described above; the no-texture fallback accepts Continue
or Enter. Full native ending presentation, in-flight Defend handoff, terrain
selection and ordinary exploration encounters remain unfinished.
The ordinary formation-generation prerequisite is implemented separately from
world activation. Original `407560` reads the three enemy IDs at SCN role
`74/78/7c` and only the low byte of `80` as the count. Its generator
`4118d0`/`569020` removes empty palette entries without deduplicating repeated
IDs, samples with replacement and consumes one EXE CRT random draw per enemy,
even for a single-entry palette. This uses seed `60ac60`, **not** combat seed
`5dfdec`; subsequent `4ed170` slot shuffling consumes its separate 200 combat
draws, including for an empty formation. The implementation accepts an explicit
caller-owned CRT seed and rejects oversized formations or a positive count with
an empty palette before mutation; it does not invent RNG seeding/lifetime rules.
The original executable passes 148 composed generation/shuffle controls and
216 wrapper controls over all 27 authored M01 encounter records, including the
native `c10cc1` count-six override. Its helper-item meaning is not assumed.
The owned generator agrees with both sets through
`PAL3_ENCOUNTER_FORMATION_ORACLE`.

The contact-stage prerequisite is also implemented, without admitting ordinary
world encounters. `EncounterContact` preserves native `417420`'s enabled/current-
player, signed RoleInput counter, player action4, game mode2 and two blocker-list
count gates. It uses the separate logical/navigation height at actor+a4: the
height difference must be strictly below24, and the original extended-precision
3D distance must be strictly below the sum of actor radii. A stored f32 distance
below12 skips facing classification. Otherwise, `41ba10` considers each actor
facing the other only when its extended distance is at most500 and either its
stored distance is below1 or its normalized forward dot product is strictly
positive. Perpendicular/zero forward vectors do not count as facing at normal
distances. Explicit native vector stores and x87 intermediate ordering are
preserved, including tangencies and the different extended/stored thresholds.
Nonfinite inputs or negative radii are rejected as an owned safety policy.

A rear approach is an intent, **not an automatic ready meter**.
`BattleSetup::ordinary` composes the native 200-draw slot shuffle, all five
saved-character weapon-pattern initializations, `4edc60`'s opening roll, then
timeline initialization. Normal approaches consume no opening draw; rear
approaches consume one combat draw and grant the corresponding side ready meters
only when `rand()%1024 <512`. Existing `BattleSetup::new` retains fixed/scripted
slot order and already-resolved openings unchanged. Formation sampling still
uses the separate EXE CRT stream.

Local original instructions pass139 contact/opening controls,19 global/list
gate controls,163 complete facing controls and72 composed ordinary setup/timeline
controls. Full player stop `4181e0`, including `4142e0`, `412710` and `412940`,
executes before the authored `407560` formation wrapper; movement/reset metadata,
cached destination and once-before-request ordering are checked. NPC base tick,
party model clip/speed playback and downstream battle request remain controlled
leaves; the NPC phase4 fixture deliberately bypasses patrol/chase transitions.
Owned contact and complete scalar setup agree through
`PAL3_WORLD_ENCOUNTER_ORACLE` and `PAL3_SETUP_ORACLE` respectively. These geometry
controls use explicit x87 CW037f, not a recovered natural Windows FPU profile.

Command27's original registry/handler `4365e0 -> 41e720` identifies global
`58b230` as the signed, nested RoleInput counter, initially1: zero arguments
decrement it, nonzero arguments increment it, and only positive counts enable
the contact path. Seventeen original handler steps cover nested disables/enables,
missing arguments, signed wrapping, five saved-party notifications and the
player action3-to2 transition. Notification callbacks are recording leaves.
The host now preserves this PAL3 counter independently of transient movie,
dialog and battle input overrides: releasing a command or reaching script EOF
cannot erase nested disables. Both titles use wrapping counter arithmetic.
Their shared fades
are independent of RoleInput's legacy curtain reset, as described below.
This is input accounting, not native notification/playback parity.

The paired calls at `4229ca`/`422be7` belong to **scene transition `422950`**,
not procedure entry/return. Its paths load `scene/%s.scn` and `scene/%s.sce`.
Scene-entry helper `432500` resolves `_%s_%s`, then `432170` creates and registers
an execution context; it does not run the script body synchronously. Twelve
original complete registration controls cover successful, missing-name and
missing-body paths with positive/zero/negative counters. Original context
creation, constructors and vector insertion execute; definition lookup and
allocation are controlled, with minimal metadata/no locals and a fixture SEH
head. The counter remains unchanged and registered contexts retain their initial
bytecode PC. Twenty original command27 steps also agree with the host through
`PAL3_INPUT_OWNERSHIP_ORACLE`. No artificial per-procedure counter balancing is
added. Full scene-transition notifications, wait-list host bindings, full NPC
AI, logical-height binding, world enemy death/escape/cooldown/respawn, CRT stream
seeding/lifetime, exploration helper effects and ordinary battle admission remain
gated.

The encounter-return prerequisite now includes native owner presence. Seventy-two
original controls execute `405a20..405b3b`, the full `411f60` actor tick around
`417420` contact, and `41bc30` role-state capture. Only result2 publishes the
victory flag. Other results enter game over when enabled, leaving the owner
unchanged. Otherwise, `405b06` clears **only the captured nonnull owner's**
DWORD at actor+278; actor+90 contact enable, pose, AI and queued-work metadata
are unchanged. Null owners and different owners do not retire a nearby enemy.
The outer actor tick and draw admission both skip presence0. Three supplied
zero-delta post-return ticks cannot re-encounter the retired owner. Role-state
capture stores the presence's low byte, not a normalized boolean.

`EncounterOwnerState` composes that presence guard with contact and applies the
verified return policy to a supplied owner. Scripted settlement uses the shared
`BattleReturn` outcome policy unchanged; Rust replays all72 controls through
settlement and subsequent contact checks. This replay supplies the owner state;
it does not exercise whole-scene save/load integration. Model/base-motion/task,
mode/audio/game-over and downstream battle services remain controlled; the draw
probe executes its presence guard only, not rendering. These controls do not
classify result4 as escape, establish a respawn timer or admit ordinary encounters.

The live-role adapter captures a loaded PAL3 controller by its **SCN source
ordinal**, not its authored role ID. Synchronous and deferred loading retain
source-slot holes when models fail to load. After successful settlement,
consuming `EncounterRoleOwner::finish` applies the verified return policy to
that exact instance; game over leaves it untouched. Retirement hides the role
and freezes its owned work and ambient patrol without clearing retained movement.
Scene unloading prevents new captures, while an existing handle cannot retarget
a replacement scene's same-ID role. Portable regressions cover duplicate IDs,
missing models, failed settlement, reloads and resumed movement; original-asset
CPU loading checks cover m01/1 and m24/3 in both loading modes. PAL3A uses the
same owner/patrol lifecycle.

The battle host now retains an optional captured owner with its accepted
`BattleId`. Scripted requests explicitly have no owner. Failed requests cannot
replace a pending owner, and stale callbacks or failed settlement cannot consume
it. `take_battle_return` consumes the matching handle only after successful
settlement, before exploration input and the original scene resume. Game over
leaves the role present; duplicate return callbacks cannot retire it again.
PAL3A also accepts captured-owner requests without enabling battle presentation.
All72 original return controls also replay
through this actual host/controller binding, preserving and comparing raw DWORD
presence rather than normalizing it to a boolean. That replay controls the
settlement callback; result4 is still not admitted to real settlement. Both
original-asset CPU battle
trial suites alternate explicitly supplied owners with scripted requests,
covering victory, nonfatal defeat, game over and native result-UI completion.
Fatal defeat drops the finished arena without reactivating the adventure
and starts Game Over at zero elapsed over black. Acknowledgement returns to
the title without resuming the story. The retail acknowledgement calls enter
PAL3 mode 4 (`0x45020a` → title setup `0x44c120`) and PAL3A mode 3
(`0x456636` → title setup `0x451581`), as identified by the shipped `Menu`
assets they load. Nonfatal defeat still restores the original scene.
No world-contact caller submits owned requests yet. Only role presence is bound
to file checkpoints; full role-state restoration and native opening handoff
remain unbound, so ordinary admission stays disabled.

The next persistence prerequisite has60 original capture/restore controls plus
three runtime role-array save/load controls. `41bc30` writes a28-byte record:
presence low byte at0, XYZ at4/8/c, layer low byte at10, yaw at14 and actor+108
(the role's script procedure field) at18. The two three-byte padding spans are
not written. Movement field actor+4f4 equal3 captures logical XYZ at+a0/a4/a8;
other states capture the actor's current XYZ at+4/8/c.

`41bca0` always restores presence by zero-extending that byte. If the destination
actor's movement field is already3, it restores **nothing else**. Otherwise it
sets the saved low-byte layer, invokes placement and immediate yaw, and restores
the procedure field. Normal placement preserves the current physical Y and
resamples logical height through navigation when actor+27c is0; blindly copying
saved XYZ into the render transform is not equivalent. Original layer,
placement, yaw and height
dispatch execute in these controls; the scene getter and navigation-height
provider are controlled leaves.

The native save loop `538bdd..538c4d` writes a count followed by28-byte records
in runtime actor-array order (stride2200); `538150..5381b2` restores the same
order. Zero-, one- and three-role controls deliberately share authored IDs,
confirming this payload is not keyed by role ID. These are current-scene
role-array slices, not complete native save files or evidence of persistent
despawn across scene exits.

Initialization now has160 original `417040` actor controls, eight original
`41fc53..41fd05` role-array rebuild controls and32 original cached/fresh entry
controls through `4229e5..422a42`, including the full `41fa90` constructor.
The source count is installed before iteration; source records advance by1c8
and runtime actors by2200, without inspecting the model-load return to compact
the array. Null/non-null model states are supplied at the resource boundary;
this is not actual failed-model-parser or rendering validation.

`4171f0` initializes presence from the **low byte of source SCN+54**, independently
of procedure ID, patrol and actor kind. PAL3 loading now follows that presence
instead of enabling every scripted/patrolling role or hiding idle roles with no
procedure. Eighty real-model loading variants compare both title variants
against the PAL3 native presence policy. Returning encounter
owners retire only the old instance; fresh role loading recovers the authored
presence and procedure. Original m01/1 and m24/3 synchronous/deferred scene checks
also verify every loaded role's presence.

Even when the cached scene's map and block names both match, `41fa90` still
reinitializes roles from the source records. The reuse flag skips prior scene
teardown and geometry loading, **not** role initialization: supplied retired
presence and changed procedures are replaced by authored defaults in both native
scene slots. Scene teardown/geometry services, model/clip services, navigation
height and loading UI are controlled; these controls stop before `421830`
visual graph attachment. Thus a file-load role snapshot must remain distinct from
fresh-entry defaults, not become an invented permanent per-map enemy-death map.
Raw live presence is now retained. Another120 original controls execute actual
SCE command28 (`RoleActive`) through decoding and a registered-context frame,
with present/absent role resolution, initial presence0/1/255/256/u32MAX, arguments
0/1/-1/255/256/i32MIN and supplied work states0/3. Whole2200-byte actor snapshots
show that the command writes only the full DWORD at+278, without resetting
action/work metadata or invoking model/clip/task-attachment callbacks. Original
`41bc30` capture and movement-state3 `41bca0` restore also execute in each control:
raw256 remains active before capture but saves0 and restores inactive. Missing
roles leave the actor unchanged. Work metadata is supplied; this is not an
independently scheduled actor frame.

PAL3/PAL3A `RoleActive`, source initialization and captured-owner return use this
raw presence. Toggling it freezes/resumes retained clip clocks and movement
without restarting playback or releasing held actions. Initial role
construction binds its default clip even when absent; changing clips while
absent keeps the replacement paused. Existing boolean activation can still
resume it. Portable regressions cover clock, movement and held actions for both
titles;60 present-role native command cases replay against live PAL3 controllers.
The80 real-model initialization variants also compare raw presence for both and
check the bound initial clip. Full role-record serialization, scene callback
lifetimes and script-registry restoration remain unbound. No timed respawn is inferred.

File-load ordering investigation now adds32 native compositions and75 actual
entry-script controls. The original loader calls `422950(map, block, 1, 0)` at
`537ec9`, before its role-array restore. The post-construction dispatcher
`422a42..422be1` calls visual graph attachment `421830`, party reset `40ca40`, module load
`4320a0` and entry registration `432500` in that order. The32 controls supply
those leaves, apply the actual source-ordinal role-array restore, then execute
the cached constructor again **without clearing the restored actors first**:
saved presence, procedure and position restore, and a fresh cached entry still
recovers authored defaults. Both scene slots, cache-match combinations,
supplied model states and two presence arrays are covered.

The75 script controls execute the actual module reader and `432500`
registration, original presence capture/restore, then the actual first
registered-context frame. Registration itself leaves the actor and marker
unchanged. With the supplied registration/restore/frame ordering, an entry
`RoleActive` can intentionally override restored presence on that frame; an
entry without that command retains the saved low byte, including raw256
restoring0. Whole-actor comparisons again exclude unrelated writes. These
are composed slices, **not a contiguous full file load**: scene callbacks
and intervening loader services can still have unverified effects. Do not
infer whole-load script-generation lifetime or delay restoration until all
entry-script work finishes from these controls alone.

Further local-binary inspection identifies the previously generic notification
leaves more precisely: `421830` attaches scene+84 through the original
`gbSceneGraph::AddVisNode` import and sets scene+78658; `40ca40` resets the five
party actors and drains owned objects. After scene construction, the file loader
applies a28-byte **camera** state through `41d410`, restores party records and
selects the controlled party member through `40e5f0`. Its `421f70` calls restore
NAV dimensions/grid bytes, not placed-object records. This is static
classification, not proof that all underlying callbacks/destructors are inert.
There are now192 contiguous **post-scene** loader controls through
`537ece..5381ca`, including the original successful function return. They supply
an already-loaded stack frame, constructed actors, a registered entry context
and an in-memory file; scene construction/registration and root/header reads
are outside this interval. Unlike the earlier composed slices, no instruction
between the scene-call return and the file-loader return is skipped except
inside the explicitly controlled service leaves below.

The original camera deque push/pop, `41d410`/`41c710` application, five party
record restores, `40e5f0` controlled-role selection, `4181e0` stop/reset,
`41d980` selection and `41c170` target binding execute. Both matching and
replaced party-model names are tested, including role2's additional model-form
branch. The fixture retains one older camera record to exercise single-block
deque movement without allocator/destructor paths; its bytes and final count
remain intact. Settings accessors use supplied initialized objects, and the
disabled scene-effect path executes with no existing effect to destroy.

The same uninterrupted interval selects each native NAV buffer set through
`423600`, restores two2x2 byte grids with `421f70`, executes the no-GPU-buffer
path of `4204b0`, then restores three source-ordinal roles with `41bca0` and
closes the supplied stream. Controls vary selected party member0/1/2/4,
destination role work0/3, first-entry `RoleActive` absent/1/256, NAV set, model
replacement and audio-object availability. They verify grid contents, camera
fields, party selection, preserved physical Y and resampled/supplied logical
height. For destination work3, full2200-byte actor comparisons prove that only
presence changes. The selected party member's subsequent stop resets its
work3 to0, while unselected party members retain it.

Guards reject scheduler/context/bytecode-frame entry anywhere in this interval;
the registered context and global marker remain untouched through file close
and return. The actual first registered-context frame afterward preserves the
saved presence when no command overrides it, or applies the authored raw
`RoleActive` value, including256. These controls narrow the first-frame ordering
gap but **do not prove a complete file load**: CRT stream I/O, model
load/clip/speed, UI lookup, party effects, audio volume and navigation-height
provider are controlled leaves. Enabled scene effects, existing-effect
destructors, GPU NAV updates, deque allocation/destruction, earlier
scene-attachment/reset callbacks and full script-generation lifetime remain
unverified. Native physical/logical pose and work-state mapping to the host is
still required before expanding production restoration beyond presence.

The pose investigation now has216 additional original initialization/frame/
draw/capture controls for non-monster role kinds0/1/3. SCN work3 does not mean
scripted backstep: `417254..4172b3` copies physical X/Z into logical position
and takes **logical Y directly from float SCN+60**. Physical Y remains0.
The initializer skips navigation-height sampling for this authored work mode.
The ordinary NPC frame path `417fd9` skips work3 steering, and the work
dispatcher itself has no work3 handler. Across three supplied frame deltas,
zero/nonzero procedure IDs, presence0/1/255, two-point paths and both authored
animation flags, these roles retain the same pose.

The original `412400` draw dispatcher translates its real `gbMatrixStack` by
logical XYZ, not physical XYZ. The controls execute the engine's original
identity/push/translate/rotate/scale/pop operations and inspect the resulting
matrix at the controlled model-draw boundary. Negative, zero and positive
authored heights remain exact, without adding the normal navigation lift.
By contrast, ordinary work0 samples the controlled ground provider plus the
native lift for logical/render height, while capture still writes its physical
XYZ. This confirms that the host's render transform cannot blindly stand in
for every native saved position.

PAL3/PAL3A loading now preserves these fixed authored heights and does not
start automatic patrol for such NPCs, even if they have path data and no script
procedure. Normal ground placement and monster handling remain unchanged.
An original-asset inventory finds93 work3 roles in PAL3's shipped SCNs, all
non-monsters (90 kind0, one kind1, two kind3); m01/1 source17, role28/model259,
has authored height121. The regression initially reproduced ground placement
at124.25 instead of authored-45.5, then passed all432 original-model loading
variants across both title modes. Its ordinary-work control supplies an already
matched ground height; it does not establish native NAV interpolation parity.
Synchronous/deferred original-scene checks also verify actual authored work3
heights. Model resources/clip operations, model tick/draw, navigation height and
the empty-task predicate are controlled in the native probe; no GPU output,
complete AI, PAL3A binary equivalence or full pose-restoration binding is claimed.

Another840 original pose-transition/capture controls execute2520 complete
`411f60` NPC frames with the real `412230` height publisher. An authored work3
is not a permanent height lock: `RoleStop` changes work3 to0 without moving
the role or resampling its height, so capture immediately switches from
logical XYZ to physical XYZ (including physical Y0). Direct `416490`
placement preserves work3 but samples the new ground unless actor+27c is set.
Backstep and straight requests select work8/4 without moving the actor;
subsequent movement can resample its logical/render height.

At `412170..4121c8`, a normal moving actor rejects a sampled logical-height
change **strictly greater than45**. It restores physical, ground and logical
positions, retires work and clears velocity. Exactly45 in either direction
is accepted; a zero-delta frame can still sample and retire work. The candidate
in the previous-position buffer is not rolled back. Supplied actor+27c
suppresses ground/logical publishing instead. Action mode4 bypasses the
height-change guard;36 additional branch controls execute108 frames with
`4150c0` explicitly controlled to return1 without changing work. These are
not additional proofs of action-tag scheduling. Selected-actor identity is
also varied in the NPC controls, not evidence for complete party follow logic.

Loaded PAL3/PAL3A roles now share the scene's live NAV state for scripted
backstep height sampling, including later mechanism-floor changes. Ordinary
backsteps apply the strict45-unit guard; held script actions retain the
action-mode bypass. Inactive roles and stopped work do not sample. Two portable
regressions first failed on stale height and unretired work; the host then
replays144 title-mode variants of the native idle/stop/backstep and controlled
held-mode trajectories. The432 original-model loading variants additionally
exercise the actual loader binding and later live floor changes.

The actor-transition replay supplies raw ground123.25 and now initializes the
host's separate physical/ground/logical pose, including the normal1-unit lift.
It checks all four pose vectors, including the retained rejected candidate; its
`421440` height provider and `414350` collision/position-installation remain
controlled leaves. The separate sampler controls below remove the height-provider
boundary for ground lookup, not for the entire actor frame. Backsteps with
bound navigation now sample zero ground outside the grid and apply the same
height-change guard, rather than silently retaining stale height.

The ground prerequisite now executes original `41f6c0`, which initializes
`C12B14` to **12 units**, followed by complete `421440`, `420f30`, `421230`
and `4209f0` ground samples. There are3456 map/node cases,12 missing-index
controls and6 precision-boundary controls, each also executing `412230` with
the real sampler. Coordinates truncate toward zero; a negative fractional
cell can still select cell0, but out-of-grid indices return zero. The sampler
returns the cell's stored height, without within-cell interpolation. Preserving
the subtraction/division precision matters near world zero: spilling the
intermediate to float32 can select the neighboring cell.

Active indexed kinds5/7/19/33/38/40 supply node Y; kind29 supplies Y+24.
Kinds22/34/37 supply node Y when the **live raw cell clearance is0/1**,
and `max(cell ground, node Y)` only when clearance is at least2. Missing,
inactive and unsupported index entries fall back to cell ground. Kind11/work0
is a fallback control; its transformed model-box/work1 branch is not proven.
The fixture supplies object-index cells, not mesh-rasterized ownership.

An inventory of382 original PAL3 NAV layers finds that every layer's
`(max-min)/(dimension+1)` spacing differs from12. These extents are not
grid boundaries. PAL3/PAL3A role initialization and backstep ground lookup
therefore use fixed12-unit cells, independent of those extents. Conditional
floor heights now read the mutable script clearances; enabling/disabling a
group can change which ground wins. Native cell-space ground queries no
longer clamp out-of-grid indices to the edge. Portable regressions reproduced
all three prior bounds/floor/stale-height errors, and the host sampler replays
all3474 original controls, including deliberately non-grid-aligned extents.

This is not a global NAV rescale: other scene-coordinate and footprint helpers
retain their existing coordinate plumbing pending their own binding. Nor does
ground lookup by itself complete logical/render pose: original `412230` adds
the normal1-unit lift, whereas authored work3 has its exact stored height.
The actor replay still uses a controlled constant-ground fixture, not a
claim that every host movement writer applies the native lift. Collision,
height-lock state, straight/path work, full physical/logical pose persistence
and ordinary encounter admission remain unbound or gated. PAL3A follows the
shared-logic assumption, not an independently probed executable.

The next straight-movement primitive is now composed against real ground
publishing, rather than assuming physical XYZ equals the rendered transform.
`ScriptStraightMotion` owns current work, speed/force and retained velocity;
`ScriptMotionPose` keeps physical, ground, logical and previous/candidate
positions separate. Accepted ordinary movement publishes cell ground and the
native1-unit logical lift, then checks the strict45-unit discontinuity.
Rollback restores physical/ground/logical XYZ but keeps the attempted candidate
and retires work. Height lock suppresses publishing without stopping physical
movement. Near requests clear only work, allowing retained velocity to drift.

**Final straight-target snap is different:** work retirement installs and
publishes the target *inside* the dispatcher, before the enclosing frame
snapshots its height guard. Applying the normal discontinuity guard to this
snap incorrectly rejects it. A rejected collision still retires work but does
not publish. NPC retirement-frame acceleration and party desired-velocity
copying retain their distinct ordering.

A new local-original replay executes216 straight/terrain trajectories,
32 lock/collision/drift controls and4 supplied-position final-snap controls:
5956 original actor frames. Native initialization, straight request, NPC/party
branch dispatch, steering, acceleration, integration, raw ground lookup,
logical publishing and capture execute together over a supplied64x64 NAV,
including exact45-unit and just-over45-unit cliffs. The host primitive and
actual host NAV match physical/ground/logical/candidate XYZ, current/desired
velocity, acceleration, speed/force, current work and captured XYZ bit-for-bit.
Collision installation, model/task/resource leaves, scene getter and no-op
static-vector destructor registration remain controlled. Party mode2 and height
lock are supplied branch controls, not proof of full party construction/input.
Final-snap controls supply the approach position; they do not prove an actor
can naturally cross a forbidden cliff.

This investigation also found an inherited native-probe hook that bypassed
`413cd0` in the older pose-transition controls. That bypass is removed and
the840 NPC/36 controlled-action cases have been rerun successfully. The new
straight probe additionally asserts that real work dispatch and steering execute
on each active-work frame, and rejects inherited controlled-base-tick events.
These are **movement primitives, not an enabled command migration**:
`RoleMovTo` still uses its legacy command-owned path. Connecting the actor-owned
core requires the live physical/logical mapping for other transform writers,
grid-request wiring and captured-owner wait/action lifetimes. No
ordinary encounter, unsupported graphics or full pose-checkpoint gate changes.

The request-grid prerequisite now executes original `411760`: request-cell
storage `C1109C` is initialized to12 from `56a984`, independently of ground
sampler storage `C12B14`. Full `412a90` requests convert physical X/Z with
extended-precision subtraction/division and truncation toward zero. A request
for the current cell leaves the **entire actor unchanged**, even with nonzero
physical Y or existing backstep/drift. Otherwise the target is
`origin + (cell + 0.5) * 12`, with target Y0; it is not clamped to the map
dimensions or max extents. The resulting direct request can still be within
the12-unit threshold and clear only work, retaining velocity and speed/force.
`ScriptStraight::grid_target` and `ScriptStraightMotion::request_grid` preserve
these distinctions; invalid/nonfinite current coordinates are rejected safely.
144 native requests cover same-cell, neighboring near-cell, negative,
world-zero precision, out-of-grid and extreme signed target coordinates.
These request controls have model/scene-getter leaves controlled and do not
claim original frame movement, collision or SCE214 wait/flag binding.

Direct/grid placement is now separately composed against original ground:
96 controls execute `4163b0`/`416490`, real `412230`/ground lookup and capture
with physical Y0/30, source work0/3 and optional current straight work4.
Placement always preserves physical Y, copies target X/Z and sets previous XYZ
to that physical pose. With height lock it copies the supplied target to
logical XYZ and leaves ground unchanged; without lock it samples ground and
publishes the normal1-unit logical lift, **without the movement height guard**.
Work, speed/force, velocity and acceleration remain untouched. Locked grid
placement uses the raw cell height, or zero outside the grid, rather than a
dynamic floor sample. `ScriptMotionPose::place` matches all96 physical,
ground, logical, previous and current-work-dependent captured XYZ projections
through actual host NAV. Selected actor is null in these
controls, excluding the grid-placement camera notification; no camera, SCE21,
full checkpoint or native height-lock-acquisition proof is claimed.

**Live placement is now bound for PAL3/PAL3A `RoleSetPos` (SCE21).** It
retains signed grid arguments until conversion, uses12-unit cell centers and
the role's current layer, and immediately places even absent/inactive roles.
Missing roles are a no-op. Existing action/playback and movement work are not
cancelled or ticked, and the command does not create a borrowed wait. A new
registered-original-script probe runs32 present/missing, presence0/1 and
work0/8 cases through actual grid placement and ground publication; the following
global assignment executes in the same script frame with no task attachment.
For present cases, the live controller matches native physical/logical/previous
XYZ for both titles and retains its movement owner. Model/scene resolution
remain controlled and selected actor is null; native camera notification is
still not bound. Existing host persistent-position update behavior is retained.

Source-loaded NPC controllers now retain a separate live pose: physical Y0,
ground XYZ and logical/render XYZ. Ordinary initialization applies the verified
1-unit lift, whereas non-monster authored work3 retains its exact authored
logical Y and zero-initialized ground vector. Their backsteps update physical
XZ without turning rendered height into physical Y, publish ground+1 and
retain the candidate on height rollback. Ambient patrol ground placement uses
the same pose publication so it does not immediately undo the initialization
lift; this does not claim native patrol acceleration/path/collision parity.
All432 real-model initialization variants also check explicit grid placement,
presence/work retention and eligible patrol publication.

This is **not yet a complete live-pose migration**. `RoleMovTo`/`RolePathTo`,
ordinary controlled-party movement, carrying, ladder and other director
transform writers still need unified velocity/work and pose bindings. Party
controllers establish a separate pose on explicit placement; unposed legacy
fixtures retain their previous height path. Native height-lock acquisition,
camera notification, straight/path command ownership and full pose persistence
remain unbound. No ordinary encounter or unsupported graphics gate changes.

The shared movement primitive now retains velocity across straight/backstep
replacement. Original `412c30` installs work8 and backward current/desired
velocity, preserving the previously selected speed, force and acceleration.
Work8 arrival clears work/current/desired but **does not call `4142e0`**:
NPC acceleration integration can therefore move the actor again on its
retirement frame, and subsequent work0 can drift. There is no backstep target
snap. Near straight requests retain backward drift, while same-cell grid
requests leave the entire work/velocity state unchanged.

A local-original replay covers144 replacement/stop sequences and1728 complete
actor frames across NPC/controlled-party branches, movement modes, zero/normal/
capped frame steps and collision acceptance/rejection. Physical, ground,
logical, candidate and capture XYZ plus work, velocity, acceleration and
speed/force match bit-for-bit. Explicit `RoleStop` (`4181e0`) additionally
copies physical XYZ into the candidate buffer; generic retirement and height
rollback do not. This candidate reset is also bound in the live PAL3/PAL3A
controller without republishing height. Collision/model/task leaves and a
constant supplied NAV remain controlled.

**Backsteps now use the unified live velocity owner.** PAL3/PAL3A controllers
retain current/desired velocity, acceleration and selected speed/force across
work replacement and retirement, rather than dropping a separate backstep
object. Explicit stop clears work/velocity/speed/force but retains acceleration.
Their posed update uses the shared physical/ground/logical publisher and height
rollback; held actions bypass that guard, and inactive roles still do not tick.
Unposed legacy fixtures retain their original no-lift ground mapping. A new
live-controller replay now covers72 original accepting NPC/controlled-party
replacement sequences/864 frames for each title, comparing pose and all
velocity vectors bit-for-bit.
Straight requests in this replay are supplied directly to the owner, and
backstep facing uses an exact supplied transform basis; collision rejection,
full party/monster dispatch and live `RoleMovTo` are not newly claimed. Existing
native action/backstep and height-transition replays also pass.

The next command dependency now has720 registered-original SCE214 controls
executing actual grid/straight requests and borrowed actor-task attachment,
predicate and removal, rather than a controlled request failure. Flag1 selects
movement mode2; flag2 selects3; other tested flags select1. Missing actors
advance immediately. Present actors attach a borrowed wait even when absent or
the request leaves work0; task removal precedes the following script assignment.
Same-cell requests retain old work and velocity, including work8; a neighboring
near target can clear work only. These controls cover physical Y0/30, supplied
NPC/party kinds, NPC speed override25 and prior work0/4/8. Changing the authored
ID resolver after issue does not retarget the wait; stopping the captured actor
releases it without touching the replacement. Scene/model leaves remain
controlled, and these request controls do not execute frame integration.
Command animation selection, monster runtime-state dispatch and the live
SCE214 wait migration remain the next dependencies.

Live source binding now retains the authored role kind and unsigned walk-speed
override: original `417040` copies source byte1 to actor+`ad` and source
DWORD`150` to actor+`1fc`. Twenty-four constructor controls include absent/
present roles and overrides0/20/25/`ffffffff`; all432 host source-model variants
also verify their loaded kind/override. Player loading supplies kind`ff`, and
the live owner now chooses the controlled-party velocity branch for those
actors. Portable retirement controls distinguish the NPC's retained acceleration
from the party's cleared retirement velocity. This does not implement party
input/following or monster primary-mode5 AI.

Original `412710` now has336 speed/force controls, including monster runtime
states0/1/2/3 and raw GDB selector values0/1/2/3/255. Mode2 selects `PRunSpeed`
for every tested kind; modes1/3 select party `PWalkSpeed`, ordinary NPC unsigned
override/default `WalkSpeed`, or monster-specific values. GDB byte`2f3` selects
monster free speed:0 gives zero,1/2 choose `FreeSpeedS/M`, others choose L.
When runtime state is1, byte`2f4` instead selects chase speed:1/2 choose
`AttackSpeedM/L`, other values choose S. These are selectors, not numeric
velocities, and a monster's NPC override is ignored.

The GDB decoder now retains both raw selectors, with a host replay against all
167 original role records and an unknown-value decoding regression. Named
native parameter records are verified as a float value followed by a16-byte
name and populated from original packed `scene.txt`. Constructor model/
definition/ground leaves and monster runtime states remain controlled; these
are not native AI-state transitions. Stored source speed metadata and decoded
monster selectors are not yet a live SCE214 speed-selector/command binding.

Locomotion animation selection now has864 original `4126d0`/`412940` controls.
Models beginning with `1` select numeric movement-mode names directly:
mode0/1/2/3 gives `c01/c02/c03/c15`. Other models use `z3` for modes1/2
and kinds0/1/2/4, otherwise `z1`; models not beginning with `2` first try
named `z4`/`z0`, respectively. Failed named preference falls back to the numeric
tag. Non-`1` models use playback rate2.4 in mode2, otherwise1. Actual native
numeric/named cache fast paths preserve already-selected playback. Different-name
resource selection is controlled, including its write-before-selection name cache;
failed-fallback body-resource retention is not established.

Actual `536d00`/`gbVisNode::SetTimeScale` executes on a supplied root and two
children, updating their multipliers without changing supplied sentinel fields.
Four additional original `RoleShowAction` controls reset rate2.4 to1 for repeat
counts1/2/-1/-2. Locomotion selection preserves action/work/primary/held metadata
and clears bytes`5a4/5a5`. This does not establish complete native body-clock,
weapon-child playback or GPU behavior.

PAL3 and PAL3A now share a host locomotion selector that preserves action ownership,
held/inactive pause and cached playback while applying a body-only rate. Script
action elapsed time still uses world delta, and `RoleShowAction` resets the body
rate even when the requested clip is unavailable. Live `RoleStop` selects the
native mode0 default without first switching through authored idle; unavailable
default clips retain the legacy idle fallback. Original model101 MV3 and model252
MSH assets pass host clip/rate/repeated-stop-clock controls for both titles using
CPU rendering fixtures and a supplied attachment-time sampler. Modes1/2/3 are
tested prerequisites, not live SCE214 migration; monster AI and ordinary encounters
remain gated.

The next monster dependency has162 original kind2/primary5 admission frames,
executing actual `417040`, `411f60`, `417420` and `413cd0` for supplied runtime
states0/2/3, work0/4/8, presence0/1, delta0/0.125/0.5 and native enable
DWORD`58b230` values-1/0/1. No selected player is supplied, so native checks
exclude chase/contact; the free-state radius is supplied large enough to avoid
boundary-force changes. Original ground publication executes with accepting
collision installation and controlled model/resource/definition leaves.

When disabled, states0/2 stop work and enter state3, but an already-state3 actor
retains its work and velocity. Enabled state2 with work0 returns to state0;
enabled state3 requests a return-home path and enters state2. The native monster
integration only caps velocity above the selected speed, unlike ordinary NPC
normalization: the supplied straight request initially moves below speed50,
while work8 velocity70 is capped to50 even at delta0. Missing presence skips
the dispatcher entirely. These controls do not establish state1 chase,
selected-player contact, wandering or the full AI lifecycle. Live source-kind2
still uses the existing NPC movement branch; it is not native monster parity
and must not be used to justify opening SCE214 or encounter gates.

Monster acquisition `4178a0` now has1024 original controls and a shared host CPU
selector. It first rejects the disabled byte`c04667`, missing player or unequal
navigation layers. The player's three-dimensional distance from home X/Z with
home Y0 must not exceed actor`594` multiplied by the original f32 value0.8.
The subsequent enemy/player distance is stored as f32: below120 acquires without
facing or visibility, while120 and above requires distance strictly below
actor`598` and a normalized-direction dot strictly greater than original f32
0.7. Normalized components are stored as f32 before the native dot order.
Only then is visibility queried.

Actual request-grid initialization/conversion executes before the controlled
`4215b0` visibility leaf; the probe captures its exact layer/start/target-cell
arguments, including negative fractional cells. Near/home/sight/facing boundaries,
layer/missing/disable gates and128 randomized vectors replay against the host
selector, including whether visibility was queried. Obstacle visibility itself
and live source-role/AI binding are not implemented by this selector.

A further576 actual primary5 frames cover supplied states0/1/2/3, work0/4/8,
enable0/1 and both `c04668` chase modes. In state1, distance-only mode returns
home when player distance exceeds actor`598` times original f32 value1.4.
The other mode issues a follow request first, then checks the monster's
three-dimensional distance from home against actor`594`; exceeding it issues
a home request and enters state2. Disabling subsequently stops state1 to3,
but does not suppress those preceding request calls. Acquisition by state0 or
state2 with nonzero work takes priority over disabling: a supplied near player
enters state1 even with enable0, and distance-only mode replaces work with6
and selects chase speed210 in these controls.

Follow `412e60` and home `412d90` leaves here are controlled success without
mutating their owner, with exact point/flags captured. Delta0 isolates decision
order; game mode0 excludes combat contact through its actual gate. These are
not path trajectories or a complete monster lifecycle. Acquisition is staged,
not live `RoleMovTo`, full role-state persistence or ordinary encounter admission;
visibility and follow/return-home request ownership are verified further below.

Grid visibility `4215b0` now has3112 controls executing the actual tracer and
`421020`/`403180`/`4209f0` terrain/occupancy predicates. The shared CPU tracer
reuses `ScriptPathCell::from_object`, without applying path-search clearance-cost
restrictions. It checks start and target first, then start again for a nonempty
line. Integer-error ties advance the minor axis, making reversal directional;
orthogonal corner neighbors are not checked. Controls cover all octants, same/
outside/extreme cells, individual terrain blockers and object kinds0..40 with
active/pass/substate combinations and raw clearances0/1/2/255. Exact cell query
order and results replay against the host.

Another1120 controls execute original acquisition and actual obstacle visibility
together, with no controlled visibility return. The composed host acquisition/
tracer matches both line and cell query order for supplied32x32 terrain and
object metadata, near/far targets and an outside-grid target. The native near
bypass still ignores obstacles. This is grid passability, not a visual mesh ray
cast or a proof of live occupancy publication.

The next ownership dependency now has264 same-layer home/follow request controls
executing actual `412d90`/`412e60`/`413010`, `408460`/`401070` search and visibility,
not controlled pathfinder success. The home near-test uses target X/Z and actor
physical Y, ignoring target Y; below12 leaves the whole actor unchanged and
returns success, unlike a near straight request.
Follow always copies target XYZ/layer and marks tracking; changing the caller's
point afterwards does not retarget it. An existing work2 with clear visibility
refreshes a two-point route without changing its locomotion/speed or retry count.
Blocked visibility without force retains the old route through retry30; the next
increment or a forced request resets retries and rebuilds. Blocked-start failure
retires work and clears speed/force; wall controls can retain partial native routes.
Supplied monster states1/2 and prior work0/2/4/8 distinguish chase/free selection.

Heap allocation/free, model and scene getter leaves remain controlled. These
request controls do not execute follow trajectories, cross-layer portal selection,
live actor/command ownership or combat contact. Visibility and acquisition remain
staged shared PAL3/PAL3A CPU mechanisms. The next dependency is unified live
work2/follow ownership and its frame publication before full monster policy and
captured SCE214 waits; the ordinary-route runtime milestone below addresses only
the work2 route portion. Encounter/full-pose/graphics gates remain closed.

The retained `ScriptStraightMotion` owner now also holds ordinary work2 routes,
sharing velocity, desired velocity, acceleration, speed/force and cancellation
with straight/backstep work. Route installation preserves velocity; same-grid
requests preserve the route, near straight requests clear work only, and stop/
backstep/far-straight replacement cannot leave a stale route active. Route frames
consume an explicit actor forward basis rather than deriving facing from the
route tangent.

The new144 original source-NPC/controlled-party trajectories execute actual
work2 steering, acceleration/integration and ground publication for3456 frames.
Their three routes include corners and a raised waypoint, prior work0/8,
delta0/0.125/0.5, a strict-height rollback step and accepting/rejecting collision
installation. Four supplied endpoint crossings additionally verify that final
snap height publication precedes the outer guard, even with a100-unit height
change. Route search is supplied at `408460` for these frame controls, with
actual native path metrics; it is separate from the real-search request controls
above. Native forward is sampled before every frame and supplied to the host.

`RoleController::start_script_route` now installs that work into the runtime
owner; its normal tick publishes central physical/ground/logical/candidate pose.
SCE20/201/214 locomotion also publishes visual facing from accepted movement,
including corners and native mode3's reversed facing, without treating the
route-retirement endpoint snap as a facing change. SCE208 backsteps preserve
the actor's forward yaw while playing the forward-walk clip in reverse.
Accepting trajectories and final snaps replay for both PAL3 and PAL3A, including
raw velocity/desired/acceleration and borrowed-task readiness. Portable controls
also retain held-action ownership, pause work during a playing action and clear
both on explicit stop. Existing straight/backstep native regressions,534 portable
tests, normal app/PAL3A-only/editor checks and formatting/diff checks pass.

This entry consumes a supplied route and settings; **no SCE command calls it yet**.
The runtime replay injects the native basis into the host transform each frame,
so native host-heading evolution is not established. Hidden/pending-removal
retirement, tracked follow replanning, monster integration/state policy, live
search/occupancy and other transform writers remain separate. Next is retaining
follow target/layer/retry ownership and refreshing the same work2 route, then
connecting verified native requests and captured waits. This is not live
`RolePathTo`/`RoleMovTo`, full role-state persistence or combat completion.

The shared `ScriptFollowState` now retains copied target/layer/tracking/retry
metadata and selects direct refresh, old-route retention or rebuild. Regenerated
264 original request controls also capture planner/visibility entry order and
generic-retirement versus explicit-stop tracking. The host replays all192 follow
cases using the real shared visibility tracer against the supplied clear/wall/
blocked-start terrain, matching dispatch order, copied target and retained retry.
Clear same-layer work2 refresh takes priority over force and preserves retries;
blocked unforced retry29 becomes30 and retains the route, while30 becomes a
rebuild with retry0. Generic `4142e0` retirement retains tracking; explicit
`4181e0` clears tracking without clearing target/layer/retry.

Three focused portable/native tests and53 surrounding portable scene-script
regressions pass, as do normal shared/app and PAL3A-only all-target checks and
formatting/diff checks. This is still a **staged request-state kernel**, not
follow metadata bound to the movement owner or an enabled command. Tracked
`4138b0` can force `412e60` refresh before integration instead of ordinary
endpoint snap/retirement, with the prediction fast lane taking precedence.
The staged steering/frame-composition milestone below establishes this ordering;
runtime refresh still needs binding before tracking joins ordinary work2.
Shared target-field replacement across straight/
backstep/follow work, cross-layer portals, live occupancy, heading and monster
policy remain dependencies; encounter/full-pose/graphics gates are unchanged.

`ScriptRoute::steer_follow` now distinguishes forced refresh from movement or
retirement, while ordinary `steer` remains unchanged. Another168 original
tracked/ordinary steering controls execute actual `413850`, forced `412e60`,
same-layer visibility/search and path metrics. They establish a near-follow
test before prediction: target X/Z minus physical X/Z, with physical Y rather
than target Y, must have squared distance strictly below144. Near retirement
does not snap. Otherwise the prediction fast lane takes precedence over
endpoint lookahead; reaching the route end with tracking refreshes instead of
ordinary final snapping. Refresh passes the retained target pointer/layer and
current locomotion with force1, and skips steering acceleration `414250`.

Another24 actual `411f60` NPC/supplied-party frames compose this decision with
real same-layer search and subsequent velocity/integration. The host kernels
match exact request/acceleration/integration order, current/desired/acceleration,
candidate positions, retry state and work retirement. Clear refresh keeps the
old acceleration; a wall rebuild retains a partial route, while blocked-start
failure clears work/current/desired and retains acceleration/tracking. The
fast-lane frames still update acceleration normally. Initial routes, actor
pose/settings and navigation are supplied; flat rejecting collision/height,
model and heap leaves remain controlled, so this is not real-ground or live
actor-follow parity.

All12 portable/native route tests,55 portable scene-script regressions, normal
shared/app and PAL3A-only all-target checks and formatting/diff checks pass.
PAL3A remains the shared-logic assumption, not separate binary verification.
These APIs and frame composition are **staged**, not called by the movement
owner/controller/SCE commands. Next is unifying the retained native target field
across follow/straight/backstep replacement, then installing the verified
refresh into owner ticks with navigation callbacks. Encounter admission, full
pose persistence, native host heading, portals/occupancy, monster policy and
unsupported graphics remain unenabled or unverified.

Another48 original request/frame controls establish the shared-target coupling
before follow binding: a near `412e60` request overwrites XYZ at`+540` while
retaining work4/8, the original start, locomotion, speed/force and current/desired
velocity. Actual `411f60` frames then steer/check arrival against that new
target, including target Y0/30/999, rather than the old straight/back-step
endpoint. Straight steering retains the full target Y before the outer frame
clears physical vertical velocity; supplied NPC normalization and party
desired-velocity integration therefore differ for elevated targets.
At the new endpoint, work4 attempts its final snap and clears speed/force;
work8 clears movement but retains speed/force. Both retain follow tracking.
The caller's target buffer is overwritten after the request to verify copied
ownership. Original request/search/steering/frame code executes, with supplied
NPC/party pose/settings/NAV and flat rejecting collision/height/model/heap
leaves. This is native evidence, **not a new live follow binding**. Independent
straight/back-step target storage must be unified before installing synchronous
follow refresh/navigation callbacks; current encounter/full-pose gates remain
closed.

`ScriptStraightMotion` now owns the retained `ScriptFollowState`, including
target XYZ/layer/tracking/retry. Work4/8 retain only their original starts;
steering, arrival and straight final snapping read the state's shared target
rather than independently captured endpoints. Generic retirement preserves
follow metadata, while explicit `stop`/`stop_at` clears tracking without
discarding target/layer/retry. Standalone straight/back-step helpers and existing
controller request APIs retain their behavior.

The live controller's legacy height-guard fallback now invokes generic
retirement rather than explicit script stop, removing a stray tracking clear
from that rejection path. The portable strict-height-boundary regression now
also checks retained target/layer/tracking/retry and explicit-stop clearing.
Twelve focused original UI/movement tests, including native ground/replacement
owner and both-title controller replays,113 portable UI/scene/controller tests,
normal shared/app/PAL3A-only all-target checks and formatting/diff checks pass.
This preserves ownership semantics; it does not install live follow requests,
navigation/planner callbacks or synchronous tracked refresh. Those bindings,
SCE/monster ownership, ordinary encounters and full-pose persistence remain
unfinished and gated.

All48 near-follow native frames replay through the host owner, matching target,
current/desired/acceleration, candidate/snap attempts, work retirement,
retained/cleared speed/force and retained tracking. The replay now supplies the
follow metadata request step through the owned state, rather than writing only
the target field; the near-search outcome is still supplied and no live follow
request/planner was installed. The portable elevated-target/arrival regression
also checks tracking retention and explicit-stop clearing. Three existing
native straight/terrain, work-replacement and route/ground owner replays,
70 portable UI/scene-script regressions and normal shared/app/PAL3A-only checks
pass. The shared-target-owner todo remains in progress: route installation and
planner outcomes, retry/request policy and synchronous refresh/navigation
callbacks still need binding. No new SCE/monster/encounter/full-pose path was
enabled.

The next planner binding must distinguish direct visible-route refresh from
new navigation search. Strengthened264 original home/follow controls verify
that all16 visible work2 refreshes replace the route with exactly the current
physical XYZ and full copied target XYZ, retaining locomotion/speed/force.
The supplied target Y30 is therefore retained in that two-point route, whereas
new searches in the same flat NAV fixture produce ground-Y0 route points.
Flattening every follow route or reusing the search geometry for the direct
branch would lose this distinction. Original visibility/search code executes;
the supplied actor/NAV and heap/model/scene leaves remain controlled. This
clarifies the pending owner/planner contract, not a new live request or encounter
binding.

The current owner/controller milestone now binds follow requests and synchronous
refresh through an explicitly supplied `ScriptFollowPlanner`. The owner commits
Direct/Retain/Rebuild policy with copied XYZ/layer/tracking/retry; Direct retains
full target Y and current settings, while searched routes use planner geometry.
Near preserves existing work/settings/velocity; failed search invokes generic
retirement without clearing retained follow metadata or acceleration.
Unsupported request geometry/layers/planner errors leave prior work unchanged.
Tracked endpoint refresh calls the planner synchronously before outer velocity
integration, skipping only the steering acceleration update. Missing/failed
refresh planning and an unverified navigation-layer change retire safely.

`RoleController::start_script_follow` requires initialized native physical pose
and bound ground navigation, installs its supplied planner only after an
accepted request, and uses it from actual movement ticks for both titles.
Planner callbacks must not reenter the borrowed movement owner. The concrete
grid planner used by replay tests is test-only: there is still **no scene-owned
live occupancy/visibility/path adapter or SCE/monster caller**. Native host
heading, locomotion/animation policy, portals, full persistence and ordinary
encounters remain unbound or gated.

All192 original follow requests and24 refresh frames replay through the owner;
the same24 frames replay through each title's controller with supplied native
forward bases and accepted flat-ground candidate poses. The48 near-follow
shared-target controls now use actual owned follow requests and test-grid
planning instead of supplying only a staged metadata outcome. Ten focused
native owner/controller/original-art tests,116 portable UI/scene/controller
tests, normal shared/app and PAL3A-only all-target checks pass. PAL3A remains
the shared-logic assumption, not separate binary verification. This supersedes
the earlier staged-owner status, but does not enable new gameplay callers.

The unverified-layer retirement guard now runs before **every** tracked work
branch, including retained straight/back-step work after Near, not only work2
routes. Four portable cases cover both retained kinds with/without a planner,
preserving copied target/tracking and preventing movement or ground queries.
Compatibility wrappers without a navigation owner retain the target layer;
actual controller ticks supply their current source layer. This is a safety
gate for unverified portals, not reconstructed native cross-layer behavior.
Eleven focused original wheel/movement tests,119 portable UI/scene/controller
tests, normal shared/app/PAL3A-only all-target and formatting checks pass.
Live occupancy/visibility/path ownership and SCE/monster/encounter/full-pose
bindings remain unfinished; frozen initial navigation must not feed actors.

PAL3 and PAL3A now bind a **presence-only current-scene checkpoint**. Its JSON
`scene_role_presence` array retains SCN source ordinals and null holes for
unavailable host controllers. Live presence cells are sampled when any existing
save path serializes state, so a just-retired owner is captured without waiting
for another adventure frame. Each value captures only the low byte, including
raw256 becoming0; malformed values outside0..255 are rejected.

File loading applies those bytes after deferred actor loading and before the
first entry-script frame, using the non-restarting native presence setter.
Missing host controllers are skipped without compacting slots; a mismatched
array count rejects the presence restore as a whole, logs a warning and retains
authored defaults. The loaded scene is then rebound to live cells so subsequent
script changes are saved. Ordinary scene transitions only bind fresh authored
actors, and clear the previous binding even for the same map/block. This is not
a permanent per-map enemy-death map or a respawn timer.

Portable file round trips cover immediate retirement, raw-byte truncation,
duplicate authored IDs, model holes, held movement/playback retention, fresh
reentry and post-load script overrides for both titles. Original m01/1 and m24/3
checks serialize synchronous source slots and restore their bytes into newly
loaded deferred scenes. The60 native role-state
controls also replay their **presence projection only** through host checkpoint
serialization for both titles; PAL3A equivalence remains the shared-logic
assumption, not separate PAL3A binary proof. Full pose/logical-height/native-work,
procedure and script/task-registry restoration are still unbound; this milestone
does not enable ordinary encounters or unsupported battle graphics.

The two native blocker counts belong to **tracked SCN-node waits** and **tracked
registered-script instances**, not every running script or animation.
`53d1a0` appends nonnull owners without deduplicating them. `53d1e0` prunes
script handles absent from the `432170` registry, then nodes complete according
to `42c1c0`, preserving survivor order and duplicates. `53d2d0` only reads the
two counts; it does not prune implicitly. `53d1d0` clears the node list **only**.
A registered but untracked script does not prevent this manager from being idle.

Retail automatic NAV dispatch checks the node and script wait counts before
polling contact (PAL3 `0x422f03`–`0x423085`, PAL3A `0x423128`–`0x4231ba`).
The contact routines then compare the resolved tile's node with the previous
node and pass the same-node flag to the activation handler (PAL3
`0x420c68`–`0x420cbb`, PAL3A `0x420955`–`0x4209a3`). Both type-14 branches
reject same-node contact (`0x425787`, `0x427dac`). PAL3 also checks the door's
phase and saved script handle before spawning; PAL3A's door work resolves the
script in a separate callback (`0x434848`), which checks the saved handle.

Yaobow keeps its existing NAV region selection and mechanism checks but now
polls regions only when no tracked script or child is active and admits a
procedure only on fresh region contact. PAL3's Q01/BA door nodes 12/13 call
195/196, which can both start child 1902 at story value 10800. The former
level-triggered polling could start further copies while the player was still
in a door region. An untracked script does not suppress NAV admission, and
explicit SCE `Call` instructions are unchanged. This does not port the full
native door activation state machine.

For inactive nodes, `42c1c0` returns complete immediately. Active-node completion
depends on the low node-type byte at runtime+f4 (SCN+48) and raw fields +50/+368:

| Node type | Native completion condition |
| --- | --- |
| 5 | +368 equals0 and +50 is0 or3 |
| 22 | +368 equals0 and +50 is0 or2 |
| 26 | +50 is0 or1, regardless of +368 |
| 36 | +368 equals0, regardless of +50 |
| Other types | +368 equals0 and +50 equals0 |

Original instructions pass 7,830 node predicate controls and 60 composed
append/prune/selective-clear lifecycles, including empty results, duplicate
owners, stale handles, packed high-byte type controls and original deferred
script registration. The host `NodeWaitState::complete` agrees through
`PAL3_ENCOUNTER_BLOCKERS_ORACLE`. It accepts raw snapshots; owned mechanism
phase/pending-field bindings remain unresolved. Only fixture vector heap frees
are recording leaves in these lifecycle controls; registry deletion there is a
controlled membership change, not original script destruction.

A separate 16-case original-instruction audit identifies `436a60` as opcode16
**Call**, not EntryRow. It creates a separate registered child instance through
`432170`, resolves the current instance from execution context `d8e468`, and
adds the child to script waits only if that parent instance is already tracked.
Missing arguments, unresolved parents and missing child bodies do not add waits.
Duplicate parent waits add the child only once per Call; a three-generation
control confirms inherited tracking. These controls also execute full registry
destruction `432550 -> 431cd0 -> 431d20 -> 433cd0`: instance/context registries
empty and each owned instance, context, definition and code allocation is freed
once, while tracked handles persist until explicit `53d1e0` pruning. Definition
lookup, argument retrieval and heap operations are controlled; contexts have no
locals or active tasks. RoleInput is unchanged. These 16 controls establish
ownership and destruction without executing bytecode bodies.

Separate controls execute real Call16/ScriptRunMode2 fixture bytecode through
original registry initialization `4329b0`, scheduler `4323c0`, instance tick
`4322c0`, step `4341e0`, decoder `433f90/434130` and argument retrieval `434c00`.
All 80 three-frame schedules pass: the parent continues after Call and may
finish/destruct that frame; new children first tick **next frame**, in insertion
order. Controls cover every three-generation mode0/1 combination, one/two roots,
mixed tracking and duplicate waits. Only definition lookup and heap operations
are controlled. They do not execute active tasks.

Another 212 complete schedules add native **Idle1** allocation/attachment
`434ce0/434c40`, predicate `434d20`, update `434d40`, destruction `434d50` and
task-vector insertion/removal. Mode1 stops issuing on task attachment; mode0
issues both Idle tasks before awaiting their parallel task list. Newly attached
tasks do not advance on the issue frame. Later ticks update only while
elapsed is strictly below duration; equality retires the task, with bytecode
resuming on the following tick rather than in that removal pass. Controls
include negative/zero/tiny durations, adjacent-f32 boundaries and nonbinary
0.1 accumulation in 0.3/1.0 waits. Children run while parents await their tasks;
tracked parents remain blockers until actual task retirement and destruction.
The host matches this Idle timing through `PAL3_SCRIPT_TASKS_ORACLE` and uses
the same timing for PAL3A.
At this milestone the host's procedure stack had not yet been replaced with native parallel instances.
Other task classes, cancellation, string-local ownership, script generations
and mechanism bindings, and ordinary encounter admission, remain gated.

Scalar-local ownership is now checked separately: 972 original-instruction
controls execute `433dc0` initialization, actual bytecode decoding/argument
retrieval, variable lookup `4343b0`, Let13 `436360` and full destruction.
Kinds1/2/4 copy raw 32-bit defaults into each context, including float bits
without numeric conversion. Two instances of the same procedure retain
independent local storage and do not mutate definition defaults; globals are
shared. Only definition lookup/heap operations are controlled, with a supplied
global table. Every owned allocation is freed once. String locals and float
arithmetic are outside these controls.

The host now initializes those PAL3 scalar defaults and fixes Let's local/global
destination routing. Let mask bit0 marks its destination as a variable reference;
bit1 marks its source as a variable reference. References occupy 16 bits and
use bit15 to select globals; literals occupy 32 bits. Variable sources now
resolve from the current local context or shared globals, while literal
destinations only affect native argument temporaries and are consumed as no-ops.
This prevents both local writes leaking into persistent globals and reference
operands desynchronizing the following instruction. Both titles use this
initialization, decoding and assignment behavior.
`PAL3_SCRIPT_LOCALS_ORACLE` checks the owned defaults/assignment snapshots.
Generic operand-reference support in other opcodes was a separate prerequisite;
native multi-instance scheduling was not implied by this Let-specific port.

Branch-condition ownership is independently verified by 144 interleaved
two-context traces through actual FOP5 `436760`, EQ8 `4367e0`, accumulator
`4366c0`, clear4 `436730`, NOT18 `436740` and TestGoto12 `436910`. Each context
starts with operator0/value0 at +10/+18. FOP changes the operator **without
clearing the value**: 0 replaces on comparison, 1 ANDs, 2 ORs, and other raw
operators leave the value unchanged. Clear and NOT affect only the value;
TestGoto jumps on zero, including in a fresh context. Both contexts' operator,
value and PC are checked after every interleaved instruction, then full
destruction executes. Only definition lookup/heap operations are controlled.

PAL3 host condition state is now owned by each procedure context instead of
shared globally; comparison/query updates and TestGoto use that owner. Clear4
and NOT18 are implemented, and FOP0 no longer erases an existing result.
PAL3A uses the same context-owned accumulator and reset behavior.
`PAL3_SCRIPT_CONDITIONS_ORACLE` checks the owned accumulator traces. These
controls use equality of literal 0/1 values, not ordered-comparison signedness
or generic reference-operand parity; full native instance scheduling had not
yet been enabled at this milestone.

Module lifetime now has 36 complete original-file-loader controls through
`4320a0/4344f0`, definition parsing `4348e0/433c50` and actual deep-clone lookup
`434760`, without substituting procedure definitions. Reloading the same table,
replacing it with different same-ID definitions, or failing to open a replacement
does **not** cancel existing instances. Their cloned code/name, PC, scalar locals,
condition/operator, run mode and active Idle task state survive unchanged.
Later Call16 resolves against the current table; a failed reload leaves that
table empty, so old code continues but cannot create the missing child.
Fresh named entry uses the replacement's defaults and definition, independently
of an old same-ID instance. Controls cover tracked/untracked owners, optional
new entries and replacement before issuance or during an active wait.

Four full-reset controls execute `432480/432550/434240`, distinguishing reset
from ordinary scene-module replacement: reset destroys active contexts/tasks and
releases the runtime global-variable table. Tracked handles still require explicit
manager pruning. Only heap/file-I/O leaves are controlled, with a preallocated
current-path string; the bump allocator does not test address reuse. Original
serialized-local reader temporaries (allocation return site `433ca0`) remain unretired;
all other fixture-owned allocations are freed exactly once. This does not justify
replicating those leaks or claim complete scene-transition parity.

The host already retains each frame's source file while changing future module
lookup. Its current-procedure diagnostic now resolves against that retained owner,
not the replacement header table, including when the same ID is renamed or absent.
Regression coverage preserves old bytecode/locals and replacement lookup. At
this milestone, native parallel instance scheduling and its task/run-mode and
encounter-wait bindings were still separate; this audit did not enable ordinary encounters.

Another 2,646 original comparison controls execute GT6 `436780`, LT7 `4367b0`,
EQ8 `4367e0`, NEQ9 `436860`, GEQ10 `436890` and LEQ11 `4368e0` through the actual
decoder, variable lookup and accumulator. Ordered comparisons use **unsigned
32-bit raw values**; equality compares raw bits. The matrix covers all four low
flag masks, every literal/local/global operand pairing, signed extrema, equality
and adjacent boundaries, with deliberately distinct local/global backing values.
Mask bit0 identifies the logical left operand as a reference, bit1 the right;
serialized right comes first. References occupy 16 bits, literals 32 bits.
A following run-mode instruction and balanced argument stack verify each width;
all context-owned allocations retire once. Definition lookup/heap leaves are
controlled; global storage is supplied.

The PAL3 host now implements those comparisons, including both variable operands
for GEQ instead of its old zero-right-hand-side fallback. Dedicated decoding
coverage checks the full operand/scoping matrix without losing the next command;
`PAL3_SCRIPT_COMPARISONS_ORACLE` checks the native truth tables. PAL3A uses the
same decoder/comparators. Between19 is a separate, signed native predicate and
is deliberately unchanged; these controls do not establish its operand parity.

Run-mode ownership has 45 interleaved original decoder/handler controls and 30
complete native Idle schedules. ScriptRunMode2 `434d70` stores the argument's
**low byte** in the current context; fresh same-ID instances start at 1.
Decoder `4341e0` yields after a command only when that stored byte is **exactly
1**, not for every nonzero byte. Thus 257 and -255 are serial, whereas 2 and
255 batch commands. Literal/local/global operands and the following command's
alignment are checked; a variable reference occupies 16 bits, a literal 32.
The host now owns PAL3 run mode per procedure, retains it across module
replacement and supports that reference form. PAL3A uses the same context-owned
byte mode and decoder. `PAL3_SCRIPT_RUNMODES_ORACLE` checks the owned mode/
decoder snapshots; the global host task vector and stack-based Call had not
yet been replaced at this milestone.

Fade waits demonstrate why task migration must distinguish ownership: 160 bounded
original lifecycles execute all four SCE fade handlers, global controller
`de7df8` construction/queueing, effect-owner timer `4be460`, draw/queue dispatch
`4be4a0`, script polling/cancellation and controller destruction. Only heap/file
I/O and four rendering leaves are controlled. Both script/owner/draw and
owner/draw/script ordering are exercised; this is not execution of the full
original frame loop. Script waits borrow controller-inline objects (`owned=0`);
same-type fades from different scripts alias the same object. Script polling
does not advance it, even with delta99, and destroying the scripts leaves the
controller and queue unchanged.

Native fade duration is 2.5 seconds, completes strictly **after** equality, and
black-in skips its first owner timer update. Completed outs stay at the front
until a new request removes them; a different fade queued while an out is still
active can remain pending behind it. Restart happens **before** testing the old
front, so restarting that same out keeps its old entry and appends an alias.
Controls preserve pending states, duplicate borrowed handles, early/mid-effect
script cancellation and explicit owner queue clearing. Clear `4be5f0` empties
only the queue, not the inline components. All non-reader-temporary allocations
retire once after controller destruction. Another 130 direct original timer
controls cover adjacent f32 values, equality and tiny increments: completion
compares the unspilled x87 sum before rounding elapsed to f32. These controls
use CW037f precision64; they do not establish the whole game's FPU profile.

Static main-loop tracing establishes ordinary script `4058e4`, common owner
update `405ba9`, then draw `406187`. The direct state-indexed switch `405676`
maps state3 to the combat branch; draw `40615e..406165` skips state0 and state3
without skipping the common timer update. Separate world reset `407790`
clears the queue at `4079e7`; its callers include new-game registration of
procedure51 (`44dcb9`) and the save reader (`537a9f`). Ordinary script reset
and scene-module replacement do not clear the effect controller.

The PAL3 host now shares an app-lived controller through `Pal3Service`,
directors and the VM. Fade commands borrow its four components instead of
owning playback timers. The adventure postlude advances it after scripts,
including while combat suspends the VM, and suppresses drawing/queue removal
during combat or loading. Paused frames still paint the curtain but do not
consume black-in's hold or advance its clock. New-game/successful-load director
creation clears the queue; module replacement does not. Agent fast-forward
deliberately completes the front effect. PAL3A shares this controller lifecycle.
`PAL3_SCRIPT_FADE_ORACLE` checks the production controller/wait code against
the 160 native lifecycles and 130 timers.

Live rebuilt-host checks use original init51/q01 scripts, isolated saves, movie
fast-forward followed by real fixed0.5-second black-in steps. They verify the
initial black hold, partial fade, unchanged paused wall pixels and clear
endpoint, on first entry and a same-process new-game restart. The restart
exposed a canonical-module bug: a fresh init VM must install q01 even when the
previous director's physical scene already belongs to that CPK. PAL3 now
checks VM module identity as well as archive changes; PAL3A now does so too.

The existing signed-curtain renderer is retained, including its approximate
white-fade composition. Neither live checks nor controlled original draw leaves
establish original GPU/color-byte parity. At this milestone the host still used
stack-based Call and a global active-command vector; ordinary encounters remain gated.

Sound ownership has separate local-original controls: real SCE79 decoding,
handler `437650`, scheduler and destruction/reset execute for counts 0, 1, 3,
-1 and -2. Each script reaches its following global assignment and retires in
the same tick, without attaching any task; playback survives full scripting
reset `432480`. Count -1 instead calls named stop `53e310`. Other counts reach
`53e4e0`/`53e2e0`, the original sound manager and `gbSound2DNode::Play`.

The original manager `53dfb0` compares ASCII names case-insensitively and tests
only the **first** matching record. It reuses that voice if not playing; a busy
first match allocates another voice even when a later duplicate is stopped.
Named stop scans past inactive matches and stops only the first active one.
Failed loads and disabled requests leave the pool unchanged. After 32 records,
successful allocations replace slots cyclically, releasing even playing victims;
reuse does not advance that cursor. Controls execute the original lookup,
string/vector operations, node construction/load/play/stop/status/destruction,
and 35 replacements across a complete cursor wrap. Heap, singleton address,
asset and audio-device leaves are controlled.

The shipped `Mss32.dll` setter `211147b0` forwards all count bits unchanged.
Eight bounded original EOF controls at `211124cd` establish 1 = finish,
0 = repeat without decrement, otherwise repeat and decrement modulo 32 bits.
Thus other negative script counts are large unsigned finite totals, not another
stop/infinite sentinel. These controls do not execute the full sample mixer.
No external PAL3 implementation or source reference was used.

PAL3/PAL3A SCE sounds finish their command immediately and share the combat sound
pool in `GlobalState`. Engine-owned OpenAL
playback handles finite/infinite repetition, including while the VM is suspended.
Stopped voices remain cached until replacement, and command/effect destruction
does not stop them. `PAL3_SCRIPT_SOUND_ORACLE` checks controlled enabled pool requests,
completion, retained name, voice identity, stop, eviction and EOF counter against
the host. Original WAV/effect-graph tests and a real silent OpenAL check cover
counted playback, pause, restart and completion driven only by engine updates.
These establish ownership/count behavior, not original mixer timing, audible
output, non-ASCII locale folding or general script-scheduler parity.

Role actions have 112 bounded local-original controls: SCE22/221 decoding,
request `414f90`, borrowed `role+38` attachment/predicate `416500`,
scheduler polling/removal/destruction, actor world gate `411f60`, action timer
`4150c0`, stop/end and the real `over` scanner `537060`/`537070` execute.
Prepared actors, lookup, clip play/length/rate/events, a final-pose virtual
operation and allocation/file leaves are controlled. Non-action world modes
are not simulated after completion. No external implementation/source was used.

SCE22 count 0 does nothing; only positive counts and -2 attach a wait.
Other negatives request an action without waiting. Requests set the separate
visibility flag but do not activate the actor's logical world gate. The task
captures the physical actor, not a role ID resolved again on every poll.
Same-actor waits alias its current state; loop replacement or stop releases an
older wait, while script destruction/reset does not cancel the actor action.
Attachment is not polled in its issuing frame, and removal does not resume
bytecode until the following scheduler tick.

Finite actions use an actor-owned clock, not a mesh-finished predicate:
duration is model ticks / 4800, capped at 10 seconds. At most one repetition
is counted per world tick, preserving overshoot. Counts below -2 finish at
their first duration boundary. Count -1 never waits or advances this timer.
Count -2 consumes one kind-1 tag per owner tick; exact `hold` leaves action mode
and pauses, while `over` completes without a hold. Either can leave a borrowed
wait busy if the actor still has pending movement. Unknown tags defer later
tags; uppercase controls do not match. SCE221 always attaches a borrowed wait
when the actor exists. It cancels an unheld action, including a loop, rather
than leaving it running. A held action resumes as action21 until an `over`
tag or elapsed time strictly greater than 10 seconds; generic mesh completion
alone does not release that wait.

PAL3 now implements this logical clock in `RoleController`, with captured
command waits and world-owned event consumption. Inactive actors pause both
the clock and script clip; reactivation preserves playback identity and pose.
Script hold pauses are tag-driven rather than the legacy mesh hold-time
heuristic. Replacing/stopping actions clears their event capture. PAL3A uses
the same SCE behavior; non-SCE combat animation paths remain unchanged.
`PAL3_SCRIPT_ROLE_ACTIONS_ORACLE` checks request policy, timer bits, hold/tag
sequences and continuation against original execution. Portable owner/wait
tests cover cancellation, replacement, inactivity and polling without clock
updates; the original-assets ghost-form test also exercises native-path hold
and resume through real entity updates.

These controls do not establish original model-cycle/final-pose rendering,
whole-frame component order, all party activation branches, scene-unload
ownership or general movement/work states; registered-instance scheduling was
not established by these controls.
Role movement, camera/UI ownership and instance/encounter wait integration
remain prerequisites; ordinary encounter and unsupported graphics gates stay
closed.

Initial movement investigation adds 166 original controls:
96 real SCE208 requests, 30 SCE20/201/214 handler cases with controlled failing
path-request leaves, and 40 direct original work8 updates with externally
positioned actors. SCE208 is nonblocking and does not teleport the actor.
Its argument is a target displacement, not speed: `412c30` sets work8,
computes the backward target from yaw, and installs velocity of magnitude
70. It leaves an existing action mode unchanged. Script destruction/reset
does not cancel that work. The tested collinear work8 controls clear activity
and velocity on reaching/passing the target; these are not integrated world
motion, navigation, collision or frame-order tests.

SCE20/214 map flag 1 to internal mode2, flag2 to mode3, otherwise mode1.
SCE201 instead uses mode2 only for flag1 and sets pending-removal `role+4f8`.
All three attach borrowed `role+38` even when the controlled path request
fails without creating work; a missing actor continues immediately. SCE20/201
clear `role+5b4`, while SCE214 preserves it. These handler controls establish
decoding, flags and task retirement only: original path creation/following
and activation/removal lifetimes still need recovery before replacing the
host's command-driven movement.

A further 72 original world controls cover 54 complete back-step trajectories,
four logical-gate/collision controls, six action/world trajectories, six direct
action/work cases and two held-stop/end cases. They execute `411f60`, `417c50`,
`413cd0`, `411e00` and the action timer. Only model publishing and accepting or
rejecting flat-ground position installation are controlled leaves.

PAL3/PAL3A SCE208 starts actor-owned motion and finishes its command immediately.
Inactivity pauses motion. Each owner
tick caps displacement to 18 units. Arrival uses the original projection and
strict -0.1 tolerance before displacement: it retires on a later tick without
snapping, so a long tick can overshoot. Negative distance does not reverse the
fixed backward velocity. `RoleStop` and unheld `RoleEndAction` cancel movement.
Legacy PAL3 path-command requests cancel back-step motion before taking over;
those commands are not yet native path requests.

Actions retain priority over pending movement. Finite and continued actions
clear it on completion; a `hold` or initial hold-mode `over` restores the previous
mode and retains it, skipping movement on the transition tick. Later movement
can therefore keep the same borrowed actor task busy even while its model is
held. `RoleStop` clears work but preserves the separate native `role+500` held
latch: a subsequent `RoleEndAction` still resumes until `over` or elapsed >10.
An effective new `RoleShowAction` clears that latch; count 0 does not.

`PAL3_SCRIPT_ROLE_MOVEMENT_WORLD_ORACLE` checks trajectory position bits,
activity, action/work priority and held-stop/end behavior. Portable owner tests
cover inactivity, retirement independent of legacy clip state, cancellation and
held-latch replacement. The 112-action oracle and real ghost-form hold/resume
regressions also pass. This does **not** implement terrain collision, ground
height changes, original full-frame/model publishing order or path following;
production back-steps currently preserve height.

Real path-request research adds 144 original controls: 96 grid requests through
`412a90`/`4132b0` and 48 direct requests through `412b60`/`412d90`. Original map
lookup, cell conversion, locomotion/animation selection, failure cleanup and
`407dc0` path metrics execute. The pathfinder is a controlled failure or supplied
two-point path. Cell size, map origins and distinct speed/force values are
explicit fixtures, **not recovered shipped configuration defaults**.

Both grid wrappers leave existing work unchanged when the current cell matches.
Otherwise they target cell centers, not grid edges. A direct path request below
the 12-unit near threshold succeeds without replacing old work; the direct
straight request instead clears only the work code, retaining old velocities.
The near check includes actor height even though these wrappers supply target
Y=0. Pathfinding failure clears work/velocity and consumes pending removal,
deactivating the actor when set. These are recovered request semantics, **not a
host path port**; configuration-aware host path search/following and captured
path waits remain movement prerequisites.

The shipped `datascript/scene.txt`, read through the repository CPK decoder,
contains WalkSpeed=80, RunSpeed=180, WalkForce=800, RunForce=1200,
PWalkSpeed=100 and PRunSpeed=200. Original `412710` mode2 selects **PRunSpeed**,
including the tested generic NPC, not RunSpeed or the host's old 175.
Modes1/3 select walking speed; the player-kind branch selects PWalkSpeed,
while the ordinary NPC branch uses its nonzero native `+1fc` override or
WalkSpeed. Monster-metadata branches still need their own actor fixtures.
Twelve additional original selection controls cover modes1/2/3, generic
NPC/player kinds and zero/nonzero speed overrides.
Actual static initializers `407d90`/`411760` set the separate pathfinder
`bfdaac` and actor `c1109c` cell-size globals to **12**, not the earlier
request probe's explicit 32-unit fixture. Cell-center targeting therefore
adds six world units in the shipped configuration.

Another 122 original controls execute full NPC and party path movement:
90 straight/polyline trajectories across modes1/2/3, primary modes1/2,
zero/short/long ticks and flat/elevated starts; 32 visibility, pending-removal,
accept/reject collision-leaf and retained-velocity cases. They run original
`413390` straight steering, `413850` following,
`407dc0`/`407ec0`/`408010`/`4080f0` path geometry, `414250` acceleration
limiting, world dispatch and displacement. Paths are supplied fixture polylines,
not native search output. Only model publishing/playback, flat position
installation and CRT registration of no-op static-vector destructors are
controlled leaves.

The follower uses a **36-unit** look-ahead and native endpoint projection, not
command-driven waypoint chasing. Straight movement can overshoot then snap
back to the target on its retirement tick, unlike work8 back-step retirement.
NPC mode1 caps `desired_velocity - velocity` by force, integrates it by delta,
then normalizes horizontal velocity to configured speed. Party mode2 instead
copies desired velocity directly. In the accepting flat fixture, replacing
backward NPC velocity with a forward path can retain negative velocity despite
a positive desired velocity; the party fixture turns immediately. This is a
bounded original behavior, not a claim about real-map collision recovery.
Pending-removal paths terminate as soon as the actor is invisible, while an
ordinary invisible actor's logical movement continues.

Native path search now has 42 additional controls through the actual
`408390`/`401000` constructor, `408460` finder, `401070` search,
`4083e0`/`421020`/`403180` predicates, `408410` clearance cost,
`4017a0` cleanup and original path metrics. Explicit 8x8/32x32 flat NAV grids
have empty object occupancy; only heap operations are replaced. The search
itself is **not** a controlled leaf. Cases cover same-cell, open, full-wall,
one-gap, blocked-start/destination, clearance1/2 and search-budget behavior.

A successful native search is **not guaranteed to reach the requested cell**:
it can return a partial path on the near side of a complete wall, including
when its iteration counter exceeds 300. Blocked starts and clearance1 fail;
clearance2 is traversable. Diagonal expansion can pass a blocked orthogonal
neighbor, and returned points are cell centers ordered from start to endpoint.
Replacing this with an unrestricted generic A* or treating success as exact
arrival would change script wait/removal behavior.

The host ports this grid search in `find_script_path`. Another 39 original
controls cover varied clearance, four destination-clearance variants, a
512x1 corridor and two compact relaxation-sensitive grids. In total, all 81
original routes agree with the host. Native instruction hooks confirm existing
open/closed-node improvements and descendant propagation execute in these
fixtures. The portable 4x4 regressions distinguish leaving improved open nodes
in place from re-sorting them, and propagating closed-node improvements from
omitting propagation.

Original `401560` inserts a new node before equal priorities. Improving an open
node does not reorder it; improving a closed node does not reopen it, but
`4015b0` propagates improvements through recorded neighbors with a LIFO stack.
Varied-clearance controls also establish that step cost uses the **neighbor's**
clearance, while every heuristic uses the **requested destination's**
clearance, not each node's clearance. New-node priority retains the unspilled
heuristic; propagation compares and adds the unspilled candidate cost.
The host preserves the observed spill boundaries, strict best-heuristic fallback,
300-expansion budget and 256-point prefix limit. Unsupported clearance-table
indices fail explicitly instead of inventing costs.

Live SCE20/201 and scripted clip routes call the shared search through the
scene's mutable NAV grid. PAL3 `408460` and PAL3A `409564` first reject a
blocked start. For a blocked goal, `421710` / `4216bc` scan from the goal
toward the start, excluding the start, under generic passability. The finder
uses the last admitted cell, or keeps the original goal if the first probe
fails. In PAL3A the actor search can reject a cell that the ray admits:
actors use minimum clearance 2, except initial models `101`–`105`, whose
threshold is `trunc(radius / 12 - 1)` clamped to 2–6. Navigation points have
zero Y in both titles; the ground is sampled during movement.

Four controlled grids executed through each retail finder and search cover
ordinary arrival, a ray interrupted by a wall, an unobstructed ray back
toward the start, and an immediately rejected ray. These are separate from
the 81 PAL3 search comparisons above.

PAL3A's actor search has a separate rule for active kind-51 objects (`4210a0`):
admit immediately if terrain meets the actor's clearance and the object's
pass flag is set. Otherwise, admit only if the actor's published Y lies
strictly outside the interval from object Y minus half the cached model-box
height to object Y plus half that height. Both endpoints block, and being
outside the interval bypasses terrain rejection. The generic goal-adjustment
ray (`421238`) does not use actor height and still checks terrain and the pass
flag.

The scripted route grid registers kind-51 footprints, expanding the full
model width and depth by one NAV cell each without changing the model height.
Controlled calls into the retail predicate verified both height boundaries
with different clearances and pass states. The shipped `M10/2` fixture
verifies that all six kind-51 models publish occupied NAV cells with positive
cached heights. The same predicate admits actor-separation pushes but is not
used by ordinary field movement.

PAL3A kind-25 `+` effects use their authored NAV rectangle instead of model
bounds (`42d33a`). In `Q01/Q01` the opening route to `(149, 60)` previously
failed because the grid builder required bounds for this effect. A shipped
scene regression now checks that the route reaches that cell. A windowed
OpenPAL3A replay with fast-forward off observed the leader walk the route,
enter the `春日下蜀山` dialogue, and return to player control. This was not a
live retail trajectory comparison.

The host `ScriptRoute` CPU primitive now ports native route metrics,
nearest-segment projection, arc-distance sampling and ordinary work2 steering.
Four original geometry fixtures cover 54 projections and 28 samples, including
non-axis-aligned/elevated points, exact vertices, negative extrapolation and
out-of-range samples that leave the native destination unwritten. Segment
directions divide by the unspilled length, while total length accumulates stored
f32 segment lengths. Projection selection compares the next unspilled distance
against the stored f32 minimum; equal vertex distances retain the earlier
segment's tangent.

Another 1,211 native follower decisions agree bit-for-bit on desired velocity,
retirement and snap attempts: 1,153 captured during the existing 68 path-world
controls, plus 58 direct fixtures. Instruction-level recovery of `4138ea`
corrects the earlier 24-unit research note: look-ahead is `12 * 3 = 36`,
fast-lane proximity must be **strictly below 6**, and tangent/forward alignment
must be **strictly above 0.5**. End projection uses the stored f32 segment length
and strict -0.1 tolerance. Hidden pending-removal paths finish without snapping;
ordinary arrival still retires if its final position installation is rejected.
Original `gbengine` normalization maps vectors shorter than 0.005 to `(0,1,0)`,
not zero; this is a desired-velocity result, not a claim that the actor should
move vertically.

These are callable CPU primitives, not live SCE movement integration.
Behavior5b4 replanning, actor metadata/primary-mode binding, live motion/terrain
installation and replacement/unload lifetimes remain unported.
In particular, original `411f60` zeros current velocity Y
after primary-mode dispatch; this must remain separate from follower output.
The generic mechanism `Polyline` is unchanged. No encounter or graphics gates
are widened.

The next movement dependency has 192 additional original world controls with
explicit speed/force fixtures, zero/small/long ticks and retained zero,
backward or diagonal velocity for NPC/party primary modes. These do not replace
the recovered shipped settings. Force limits `desired - current` **before**
delta integration; NPC velocity is then normalized to configured speed, with
current Y cleared before normalization and again by world dispatch afterwards.
The native up-vector fallback therefore leaves zero horizontal movement when
the integrated vector is shorter than 0.005. From rest, zero force never starts
NPC movement; force0.01 with ticks through 0.125 also stays at rest in these
fixtures. Party mode copies desired velocity independently of those force
settings. Native `418041`/`41804b` spill the X/Y acceleration products before
addition, whereas the Z product remains unspilled through addition at
`418065`; `411e00` separately spills all three displacement products before
capping length at 18.

The host `ScriptVelocity` and `ScriptStraight` CPU primitives now port this
kinematics and ordinary work4 steering/arrival. A larger original frame oracle
covers 327 controls and 10,464 transitions, comparing current/desired velocity,
acceleration, position and installation attempts bit-for-bit. It includes the
192 settings controls, existing world trajectories, near/elevated requests and
exact arrival. Native work transitions and path steering inputs are supplied by
the fixture; this is not a live actor-owner or terrain-collision test.

A near straight request clears only work, not velocity: an actor can keep
drifting while its script wait is complete. Its near test ignores target Y but
uses the actor's current height; stored start/target heights are zero.
Work4 steers before arrival, even at the exact target where original x87
produces indefinite NaNs. Retirement clears current/desired velocity but
preserves acceleration. Native normalization's unordered fallback to UP and
the world Y reset prevent these NaNs from becoming physical displacement.
An additional 38 original short-back-step controls exposed a rounding
regression: arrival divides by and subtracts the stored f32 segment length,
not the unspilled length. The host now preserves that strict -0.1 comparison.

Another 5,904 original occupancy calls cover types0–40, clearances0/1/2/7,
active/pass-state combinations, substates0–2 and three flag values.
Native `421020` ignores that flag argument. No object or inactive objects use
terrain passability. Active types5/7/19/22/34/37/38/40 and type11/substate1
use terrain-passable **OR** object pass-state; other active objects use **AND**.
Passability therefore must remain separate from raw clearance cost.
`ScriptPathCell::from_object` ports this predicate against supplied
`ScriptPathObject` metadata, matching all 5,904 results.
Twenty-four occupied-target searches verify these overrides, including
walkable raw-clearance0 targets. For blocked goals, the actual finder calls
`421710`, which writes the same endpoint, repeats the same predicate and
returns0 unchanged. This verifies the finder fallback, not the general
adjustment routine's remaining ray logic or live SCN-field bindings.

Object navigation initialization now has a separate verified adapter,
`ScriptPathObject::initial_for_node`. The pass-state byte is **SCN +0x25**
(`w24` high byte), not switch-state at +3. Kind is the low byte at +0x48;
the predicate's substate is the DWORD at +0x4c. Original `42ad40` rewrites
pass-state by kind and parameters, rather than deriving it from floor
availability. The adapter matches 1,512 original initialization controls and
43 `+3`-name short circuits. Footprint construction and kind28's height sample
were controlled leaves in those initializer tests. Type37's model-owned
initialization explicitly errors instead of guessing its state.
Later mechanism/task writes, including `42ec99`, can change pass-state
independently; this adapter must not be used to recompute live state every tick.

`ScriptPathOccupancy` now ports the original byte-grid registration operations:
27 inclusive rectangle transitions, 1,038 polygon transitions and 144 circle
transitions match original code. Slots are runtime load-order ordinals, not
SCN node IDs. Registration overwrites earlier slots; writing255 erases even a
different overlapping owner, without restoring an underlying object.
Rectangle clipping mutates the caller's bounds. Polygon spans are half-open,
but spans shorter than4 are expanded by2.5 on each side before truncation and
clipping, on **both** axes. Circle boundaries are inclusive, and squared
distance retains native signed-DWORD wrapping.

Polygon edge projection requires the original x87 64-bit significand:
ordinary f64 changes coverage even for small integer quads. Bounded i128
fixed-point arithmetic now preserves each operation's rounding without a new
dependency; polygons outside the native +/-60,000 scan sentinels fail
explicitly. PAL3 mechanism-floor queries share this rasterizer, fixing missing
narrow right-edge cells. Two original 15x15 rasters verify the live floor
fixture before/after a quarter-turn; activity, save/restore and other-layer
regressions remain covered.

The complete original footprint producer `42a010` now has 545 differential
controls, executing real `429db0` cached/authored-box extraction, `429ee0`
object transforms, GBEngine matrix operations and the original grid writes.
Original initializer `423670` sets the footprint cell size to12. These controls
supply cached local boxes and poses; they do not execute shipped model loading.
`ScriptPathBox::local_for_node` preserves a supplied model-owned cached/virtual
box, but types20/27 instead use their authored SCN AABB. A missing model box
remains absent, not a fabricated zero box.
`at_pose` ports original `429ee0`: optional type28/substate0 runtime Z-angle,
authored pitch, current yaw, then world translation. It must not reuse rendered
pitch, which some native draw paths suppress. The model box's own orientation
and off-center translation participate in those rotations. GBEngine's matrix
layout is transposed relative to host `Mat44`; its `RightMultiply` corresponds
to premultiplication in the host's column-vector convention.
Degree/radian multiplication remains unspilled before trigonometry, while
matrix multiplication spills each product/add accumulator to f32. For example,
native yaw90 produces cosine bits `32510b46`, not `90_f32.to_radians().cos()`.
The oracle now compares local and posed matrix bits before projection, rather
than injecting the original's already-posed matrix as a host input.
`ScriptPathBox::footprint` consumes that world-space box frame and
ports size adjustments, AABB/cell conversion, six-face selection, rectangle
exceptions for type23/m15/2 and type22/m22/3, and circle rules for types37/38/42.
It preserves face ordering, strict score improvements, native intermediate
spills and face0 fallback when none qualifies. Tilted boxes can select an end
face rather than the top. `g01.cvd` and model-kind4/+4 skip registration.
All shape parameters, bounds, adjusted size bits, supplied-frame corner
transforms and 32x32 output grids match the controls, including narrow/zero
dimensions, off-center boxes, rotations/pitch, clipping and erasure.

Platform floors share the verified size-adjustment helper. In particular,
type5 expands **both** local axes by2.5 cells; the old long-axis/cross-axis
approximation incorrectly narrowed it. A live floor regression covers the
newly reachable edge, next-cell rejection and deactivation.
This still does not establish shipped model-bound extraction or live
object-grid ownership parity. Original `429af0` classifies `.pol` as model-kind2
and `.cvd` as kind3; both cache `gbGeomNode::GetTotalOBBox` before later queries.
That getter (`1000fec0`) preserves the mesh's frame for a single contributing
mesh, but merges transformed AABBs into an identity-frame box for multiple
contributors. Eight original getter controls confirm the zero/single/multiple
mesh branches, with the single mesh at either the root or a child. They supply
concatenated node matrices and mesh AABBs, not file loading, mesh-bound
generation or animation updates. `ScriptPathBox::from_mesh_bounds` now ports
that getter and matches all output matrix/size bits in those eight controls.
It preserves the single-mesh local-center translation order and uses the
original corner transform order before merging multiple contributors.

The original CVD geometry reader (`10011c60` through `10012028`) computes
mesh bounds across **all vertices of all frames**, before reading materials.
Forty native controls, including 39 shipped-asset meshes, verify the host
decoder's corresponding source bounds. Only file access and GPU-buffer
creation/lock/unlock are supplied leaves; original vertex copies, cursor
advancement and bound comparisons run, stopping before timestamps/materials.
The host previously derived model bounds from material-indexed render subsets,
which omitted unused extreme vertices and meshes with no material draws.
Loaded CVD components now retain immutable source-mesh bounds separately;
legacy model-bound queries use them, while render-subset bounds, drawing,
lighting and animation behavior remain unchanged. A portable regression
covers unreferenced vertices, later-frame extrema and material-less meshes.

The current host CVD recursive AABB helper still cannot simply stand in for
every original cached model box: it merges frames and uses current child
transforms, not the original load-time cache. CVD loading now computes a
**separate native cache from raw parsed metadata**, retained immutably by the
loaded root component and exposed through `cvd_entity::script_model_box`.
Animation and entity placement do not change it; a replacement load owns a
fresh box. The existing render hierarchy and legacy bounds query are unchanged.

Nine original load controls (four synthetic, five shipped assets) run the
original CVD loader, track readers, attachment, Reset(0), SetTimeScale(0),
Update and GetTotalOBBox. File access, allocation and graphics-resource leaves
are supplied; the geometry-reader leaf delegates vertex scanning to the
separately verified original reader. ANI is absent and the timer returns zero.
All cached matrix/size bits, contributing node frames and 126 individual
quaternion-composition controls match. The replay starts from file bytes and
also exercises the production host loader, not injected frame results.

This recovers three important distinctions. The loader installs the original
precision -90-degree X matrix at root+0x98 (`10010a95`), and attaches **every
decoded node directly to that root**, flattening authored nesting
(`10010b84`, `10010c10`). Neither the vertex-axis permutation nor animated
host child transforms substitute for these frames. Also, native Slerp can
change quaternion bits **even at time zero**: its trigonometric branch mixes
a spilled degree angle with an unspilled one. Finally, LeftRotate keeps
64-bit-significand accumulators until each matrix output is spilled, unlike
the per-term spills used by RightMultiply. The cache uses a bounded integer
extended accumulator to retain tiny cancellation results lost by f64.
Portable regressions cover both precision differences and real loader/root
ownership, raw box axes, flat topology, animation/placement independence,
replacement loads, and unsupported-source admission.

Footprint margins operate in the cached box's **local axes**; swapping its
dimensions and compensating with a matrix is not generally equivalent after
those margins. ANI sidecars, missing/empty tracks, unsupported axis-angle
rotation tracks and invalid metadata yield no native cache, without preventing
ordinary rendering.

POL loading also caches its native box separately from the legacy merged AABB.
`StaticMeshComponent` retains optional oriented model-bound metadata;
`pol::script_model_box` retrieves it without applying entity placement or
deriving it from renderer/material geometry. Twelve original file-loading
controls cover zero through three meshes, header variants100/101, authored
bounds excluding the supplied vertex, and nonidentity auxiliary matrices.
Original mesh-bound reads, vertex file copies, node attachment, reset/update
and getter run; file/allocator/graphics-resource leaves are supplied, with
synthetic zero-material meshes rather than textures/shipped POL models.
All cache matrix/size bits match. The original loader places one mesh on its
identity root and multiple meshes on identity-framed children; auxiliary
matrices do not become model frames. The existing loaded hazard-model
regression also checks the actual retained cache against its authored bounds.

`Nav` now owns a separate mutable PAL3 path-clearance buffer, seeded from the
parsed NAV low bytes. `script_path_cell` combines those bytes with supplied
occupancy metadata using the verified native predicate; it does not call the
legacy `Nav::get` or inherit that getter's floor/group normalization. An
object can consequently make clearance0 walkable without changing its path
cost. PAL3A exposes cells through the same adapter.

Original `42c0c0` changes matching group bytes on **layer zero only**, even
when the calling object is on another layer. Enabling raises clearances0/1
to2 and preserves larger values; disabling changes values2..255 to0.
Re-enabling does not restore old costs: clearance7 becomes0 then2.
Non-byte group arguments do not wrap to a byte. These writes are now bound
to M09 type31 initialization, gate completion, activity changes and scene
restore, separately from the unchanged legacy floor/group state. Pose
refreshes must not replay completion writes after a later activity change.
Initialization skips `+3` objects as original `42ad40` does.

Thirty-five original group transitions and 1,008 paired raw-clearance/
passability samples match, along with 24 original type31 initializers across
scene-name casing, both activity states/layers and `+3` early exits. Original
`42ad40`, `42c0c0`, `408410` and `421020`/`403180` execute against supplied
two-layer NAV and object/occupancy metadata, not original NAV file ingestion
or a whole loaded scene. Portable controls also cover clearance-history
loss, live activity/completion/restore and PAL3A isolation from PAL3's map-specific
group writes. The existing
native floor-raster regression checks that floor coverage never contaminates
these raw path bytes.

Registration investigation found another required distinction: original
`420940` clears each layer's byte grid, then visits matching-layer objects
in SCN record order, passing the original global ordinal to `42ad40`.
When that initializer returns0 and the runtime flag byte's bit0 is set, the caller also
publishes the authored NAV-trigger rectangle (`object+0xe4`). Types5/7 can
therefore publish a model footprint **and** this fallback rectangle under
controlled runtime flags; a
generic one-footprint-per-object or active-only registration loop is not
an established replacement. Type36 sets pass-state1 and returns0 without
requesting a model footprint; type37 instead needs its global/model owner.

`ScriptPathRegistration` retains the initial predicate
metadata, model-publication request and optional authored rectangle
independently. The 1,512 existing initializer controls and 43 `+3` controls
now directly check these host results, including the caller fallback
condition. Twenty-four original two-layer registrations additionally verify
global slot order, model-request order, every rectangle write and resulting
cell, stored clipping and final pass-state against the composed host plan.
These controls cover 1,056 initialized records and 772 rectangle writes,
including nonordinal SCN IDs, inactive objects, three substates,
zero trigger rectangles, overlaps and `+3` objects. Original `420940`,
`4208f0`/`4202a0`, `42ad40` and `420320` execute; the `42a010` model leaf
publishes a supplied rectangle through original `420320`, kind28 height is
supplied as zero, and CRT allocation leaves are controlled. Type37 is
excluded except for its `+3` early exit. This verifies publication planning
and order, not original file/model geometry or a bound live object grid.

Source loading introduces a separate flag translation: original `423a70`
calls `4243e0` to reset the object, copies the SCN record, then replaces
**only** the low flag byte at `object+0xd0` with `422430`'s type classification.
The authored `w24` low byte is ignored; the high pass-state byte survives.
`ScnNode::script_flags` ports both classification bits, using the type's low
byte. `ScriptPathRegistration::initial_for_node` now derives these flags
instead of treating the file's low byte as runtime state. Consequently,
ordinary type5 requests both model and authored publications even with
authored flags0, whereas type7 normally requests only its model footprint
even with authored flags255. Zero authored rectangles remain valid writes.
The previous initializer fixtures intentionally supplied runtime flags;
they were not evidence of this source translation.

All 256 original type classifications match. Fifty-two original reset/copy
prefixes additionally verify low-byte replacement, high-byte preservation,
nonboolean activity, initial position/yaw/pitch bits, zero roll and slot255.
The host replay reads the same 620-byte records through the production SCN
parser, including type words with nonzero upper bytes. Execution redirects
at `423cb6` through the original epilogue, before type/model/resource loading.
Twelve of the layer-registration controls additionally run this original
reset/copy prefix on every record before registration; the other twelve
retain their supplied runtime flags. Full resource loading, inventory-owned
type24 activity, type13 post-model motion setup and type37 global/model
initialization are not established by these controls. Source metadata must
not be advertised as fully initialized live object state.

`ScnScene::script_initial_navigation` now exposes an explicitly historical
**initial registration snapshot**, built at the placed-object phase boundary
in both synchronous and deferred loading. Actual POL/CVD cache values and
model kinds are captured from each successful load by SCN source ordinal,
before scene placement, without looking up `OBJECT_<authored ID>`. Model-less
and invisible records still consume ordinals. The snapshot owns both layer
grids, frozen raw clearance bytes and per-source predicate/cache metadata,
model footprints and clipped authored rectangles. Model publication precedes
the optional authored rectangle, independently for each matching layer.
Footprints use that layer's NAV origin and the native initial cell size12,
not the legacy derived `Nav::block_sizes`.

The outer native scene loader adds another translation after record loading:
`41fb47` clamps a low layer byte outside the loaded map count to0, preserving
the packed high byte. The scene snapshot now applies this correction to
private runtime-node copies before registration for both titles; authored SCN
data is unchanged. All 2,304 original low-byte/high-byte/count
controls match through `PAL3_SCRIPT_OBJECT_LAYER_ORACLE`. Real POL integration
tests cover invalid packed layers in both loading paths, and an invalid-layer
type37 can no longer bypass the unsupported-initialization gate.

Twelve additional original executions compose the reset/copy prefix,
`420940`/`42ad40`, cached-box extraction/pose, **unredirected `42a010`**
and rectangle/polygon/circle writers, then `421020`. All final grid cells,
stored model/authored bounds, pass-state and 1,536 passability samples match
across 552 source records. Controls include distinct layer origins,
high-byte-packed types/layers, inactive objects, three substates, tilted
POL/CVD-like cached boxes, overlaps, clipping, zero rectangles, invalid-layer
type37 and `+3`/`+4`/`g01.cvd` skips. These isolated initializer controls supply
runtime layers directly, so their invalid-layer skip is not the outer
scene loader's normalization. Cached boxes and NAV bytes are supplied;
this is not full original resource loading. Type28's post-publication height
query returns zero. A portable real-POL-loader test independently exercises
both loading paths, duplicate authored IDs, an intervening model-less record,
invisible publication, header bounds exceeding renderer vertices, phase
readiness and snapshot independence from later clearance/placement changes.

The API fails closed before object loading finishes or on unverified
slot/layer counts, missing requested native caches, unsupported model getters,
type37 global/model initialization or inventory-owned type24 activity.
Unsupported snapshots do not prevent normal scene rendering. PAL3A uses the same
snapshot API, without PAL3's scene-name footprint exceptions.

**This snapshot is not live actor navigation:** restoration, activity/model
replacement or removal, queued pass-state changes, height ownership and
actor motion still need a separate mutable owner and lifecycle integration.
Its frozen cells must not be used to admit those routes. Encounter/graphics
gates are unchanged for both titles.

The next mutable-owner investigation distinguishes native **object-queue
kinds**, not SCE opcodes: dispatcher `42ebe0` handles kind9 by calling
`42a010` with the supplied removal parameter, kind10 by copying the low
parameter byte (`task+0x3c`) to pass-state, and kind17 by copying that byte to
activity. Queued activity does **not** call the SCE activity helper or its
M09 group2 clearance writer. Forty-two original controls verify scalar
truncation, ordered10/17/10 draining within one call (including activity0),
unchanged M09 group2 bytes and stopping at a retained kind20 ahead of another
write. Those controls supply a single deque block and do not establish timers
or enqueue provenance.

Follow-up original-binary controls execute the actual `42c920` task constructor
and `42d670`/`42d830`/`42e870` enqueue helpers. The first two mask footprint/
pass-state arguments to a byte at enqueue time; `42e870` appends kind20 with
the supplied float duration and zero elapsed time. Kind17 enqueue provenance
remains unverified; its controls supply that record explicitly.

`ScriptObjectQueue` implements the verified record-level immediate/wait core,
not scene scheduling. `42ebe0` stops even at a zero-duration wait.
`42f460` adds delta to elapsed, stores an f32 copy, but compares the
**unspilled sum** against duration. Completion pops one timed record and
resumes immediate dispatch; overshoot is discarded and the next wait is
not advanced in that call. Thirteen original timelines (86 transitions)
verify native enqueue output, footprint/scalar event order, stored clocks,
remaining records and byte states, including rounding up to duration without
completing until the next update. Rust replays these transitions through
`PAL3_SCRIPT_OBJECT_TIMER_ORACLE`. Nonfinite/negative clocks and advancing
undrained immediate records are rejected by this deliberately scoped core.
Native footprint calls execute on supplied cached-model/NAV state, but their
changing grids are not yet bound to a Rust mutable scene owner.

Three additional original `426eb0` entry-prefix controls verify that activity0
skips **both** model and queue advancement. Nonzero activity calls model update
before the timer, before per-kind behavior. Reactivation resumes the retained
clock, not elapsed wall time. These controls supply a no-model wrapper and
skip per-kind behavior through the original epilogue; they do not prove full
world scheduling, animation/lifetime behavior, the special type43 branch or
deque block expansion. The queue core is not installed as a world updater;
doing so without these ownership and scheduling boundaries would be incorrect.

Queued footprint histories now have a separate differential replay,
`PAL3_SCRIPT_OBJECT_GRID_ORACLE`: 45 original timelines, 360 transitions
and 46,080 passability samples compare both complete occupancy layers,
per-object bounds and queued predicate changes. They cover cached POL/CVD
boxes, rectangle/polygon/circle writers, current position/yaw changes,
type28 roll, the M15/2 and M22/3 rectangle exceptions, inactive writes,
overlapping owners and the `g01.cvd`/kind4 `+4` skips.

An important removal invariant is now controlled: kind9 **recomputes the
shape at the current pose**, for both publication and removal. A nonzero
removal DWORD writes slot255 through that same shape's rasterizer,
unconditionally erasing any overlapping owner. It neither erases the old
registered pose nor restores an underlying owner. Polygon/circle removal
does not clear their entire bounding rectangle. The helper's enqueue-byte
mask is separate from the dispatcher's full-DWORD removal test.

The replay composes the production queue, box/pose, raster and predicate
helpers in test-only mutable state. It is not a mutable API for the historical
snapshot or a live actor-route owner. Poses, caches, overlapping slot writes
and kind17 records are supplied; full restoration, resource/model lifetime
and world scheduling remain unbound.

The next lifecycle controls distinguish model cleanup from object reset.
Sixteen original controls execute `429ca0` followed by `4243e0`, including
queues of 0, 2, 30 and 80 records built by native enqueue helpers. With
supplied cached POL/CVD boxes and null resource pointers, model cleanup
changes the model kind to0 but leaves cached box bytes, predicates, slots,
bounds, grids and queued records intact. This is not a request to unpublish
an object's footprint.

Object reset then clears source metadata/activity, parent/grid registration,
slot ownership and stored bounds, and cancels pending records **without
dispatching them**. Native queue growth and reset cancellation cross deque
blocks in the larger controls. Crucially, reset still does **not** rewrite
occupancy cells: stale source-ordinal bytes remain in both grids, while
passability changes to raw terrain through the now-inactive metadata.
These controls do not establish actual resource destruction, full object
destruction, replacement/re-registration ordering or normal timed-dispatch
block transitions. They are lifecycle evidence, not a host cleanup binding.

Fourteen subsequent normal-dispatch histories execute original multi-block
append/pop/empty cleanup with29/30/31/32/33/64/80 pass-state records between
two waits. The112 transitions cover exact wait boundaries and overshoot;
the production queue replays their emitted low-byte writes, remaining counts
and retained elapsed clocks exactly. Neither grid changes. Unlike the
single-block timing fixture, these controls exercise normal draining across
allocator-block transitions without modifying task kinds. Allocator/free
storage and source/model/NAV records are supplied. This closes that bounded
queue-lifetime control gap, not actual world/restore/resource scheduling or
the mutable scene/follow owner; historical grids still must not feed live
actor queries.

Sixteen full `423880` embedded-object destructor controls now execute
`4243e0`, wrapper destructor `429da0`/`429ca0`, queue cancellation and base
destructor `4b6ca0`. Supplied cached POL/CVD boxes have null resource pointers;
queues of0/2/30/80 records are built with native helpers. Both final vtables,
cleared inline metadata/slot ownership, cached box retention and complete
non-dispatching queue cancellation are checked. Both grids remain byte-for-byte
unchanged, and retained source ordinals resolve through raw terrain after
metadata becomes inactive. These controls extend reset-only evidence to the
full destructor, with supplied SEH and allocator/free storage. Actual mutable
scene/model-slot/follow/world scheduling remains unbound; this does not make
historical grids live.

Eight further controls compose the full `423880` destructor with
parser-backed POL and full no-material CVD resources, at both fixture origins
with0/30 native queued waits. They execute recursive gbengine node destruction
and mesh-reference release, clear the model pointer and inline owner metadata,
cancel the queue and retain cached bounds and both grid byte arrays.
File streams, heap allocation and GPU-buffer/delete leaves remain supplied;
this is not textured/ANI resource or renderer teardown acceptance. These
resource-backed controls close the null-pointer-only destructor evidence gap,
not the missing live scene-owned ordinal/restore transaction or actor/follow
adapter. Ordinary encounter and full-pose gates remain closed.

Missing-resource lifetime is a distinct case. Four original missing-POL/CVD
replacement controls destroy the old model, retain an allocated new node
with model-kind0, replace cached bounds with an identity/zero-size box,
and still perform erase/publish/pass-state updates. The subsequent full
object destructor does not destroy or clear that kind0 node pointer in
these supplied controls. This is not proof of a full-game leak, nor a reason
to leak owned Rust resources. Successful-resource and null-pointer teardown
samples must not be generalized to this state; the supplied-cache failure
projection is not an actual missing-file loader policy. The previous
missing-POL boundary was an unresolved `EnterCriticalSection` IAT entry,
not established exception dispatch: its raw import-name RVA was being
executed. Supplied single-thread CRT synchronization imports now allow
both POL failure/teardown controls to complete, with the same kind0,
empty-cache and retained-pointer outcome. This does not verify DLL/CRT
startup or actual Windows locking. File/heap/GPU leaves are also supplied;
mutable scene/follow failure admission remains closed.

Eight additional failed-resource recovery histories cover both missing
POL/CVD kinds followed by valid parser-backed POL or full no-material CVD,
at two navigation origins. The original replacement skips old-footprint
erase and kind0 node destruction, overwrites the pointer with the valid
resource and publishes its recovered cache. Full object destruction later
clears that valid resource; the failed kind0 allocation remains retained in
the supplied controls. Production footprint replay matches all eight new
publication phases and1024 navigation predicates. This is a bounded cache/grid
prerequisite, not live mutable scene/restore/follow ownership or a reason to
retain failed Rust resources. File/heap/GPU and single-thread CRT leaves are
supplied; real directory/CPK/renderer and failure admission remain gated.

Sixteen resource-backed scene-teardown controls execute full `41f8c0`,
registered-object `4243e0` resets and both navigation-grid destructors.
Successful POL/full no-material CVD resources are destroyed; failed kind0
nodes retain their pointers, just as in standalone reset controls. Queued
waits (0/30) are cancelled, cached boxes remain, and both occupancy-buffer
pointers are cleared. Actor count zero and null background owners are
supplied, alongside file/heap/GPU-buffer and single-thread CRT leaves.
This verifies object/grid retirement together, not actor/follow teardown,
textured/ANI/CPK/renderer lifetimes or a live mutable scene-navigation adapter.
Historical initial registration remains explicitly separate from actor queries.

Eight additional full `41f8c0` controls include1/3 source roles at native
`e0e4 + ordinal *2200`, followed by resource-backed object/grid retirement.
Original `412680` clears presence/follow/path ownership and path counters,
while retained work504/target540 and an out-of-count role remain unchanged.
The opaque path's virtual destructor is a supplied recording leaf, not an
actual path allocation/model/follow/renderer lifetime proof. Rust's PAL3/PAL3A
role unload now clears source presence and releases bound follow planner,
height navigation, route and tracking without ordinary work/velocity
retirement. Retained external role handles become inactive and cannot reuse
the unloaded navigation; focused lifecycle tests exercise real entity unload
for both titles. This does not bind the live mutable ordinal/model/restore
grid adapter or enable follow/encounter callers.
The retained-follow-owner regression also captures an encounter owner before
real entity unload and commits both story-return input policies or game-over
afterward. For PAL3 and PAL3A, none can reactivate the unloaded role, restore
its released planner/navigation or move its retained entity.
Pending battle-animation events are retained in that fixture too; polling
the old animation owner after unload/return rejects the invalidated role
instead of delivering a stale hit/guard marker.
Each return policy now covers both ordinary and overflowed pending capture,
for twelve PAL3/PAL3A cases. Invalidated-owner rejection still takes precedence
over overflow or disabled-guard completion, and neither path restores released
follow/navigation ownership.

The located reset callers are the record loader, object destructor and scene
teardown. Scene teardown `41f8c0` resets all objects and then clears both grids;
standalone-reset samples must not be interpreted as stale occupancy surviving
a completed scene transition. The located direct callers of switch helper
`42c030` belong to `42afa0`'s substate2 linked-plate handling, not a generic
restore path.

Saved-object restore is a separate `42b5b0` path. Original type5/type7/type34 controls
execute its runtime-SCN/state copy and ordered erase/republication against
cached boxes. Saved low flags/pass-state are copied verbatim, not reclassified
like authored source loading; the live pointer at object+34 is preserved.
Type7 temporarily reinstalls the captured initial yaw to erase, then publishes
the restored yaw. Type5 erases at the loaded current position and republishes
at the saved position, or at the last saved waypoint for work-state3 outside
substate1. A separate trailing source-field policy can move current position
after publication without rebuilding the grid.

Type34's `42bd86` branch erases at the loaded current position and republishes
at the restored source position, using the restored yaw for both calls.
Unlike type5, it never reads a path endpoint, even for work-state3; unlike
type7, it does not use the captured initial yaw. Eighteen additional original
controls cover both layers, shifted NAV origins, saved active/pass bytes,
empty routes, work-state255 and the trailing position policy.

A separate48-control type33 corpus executes `42b5b0` through its `42bd69`
position-only branch. Same-low-layer restoration copies saved XYZ for
work0/3/255, both saved activity bytes, both NAV origins/layers and either
trailing-position flag, without any `42a010` calls. All6,144 retained grid bytes
match the pre-restore grids. This must **not** be admitted to the existing
two-raster `ScriptPathRestoration`. The separate
`ScriptPathPositionRestoration` now returns saved position and predicates without
exposing erase/publication poses or touching grids. Rust composition replays all48
controls, including6,144 retained grid cells and6,144 passability samples after
metadata replacement. Another48 original controls change the saved low layer in
both directions: native metadata/XYZ copy still leaves both grids untouched.
The projection now accepts these saved-layer changes; the two corpora replay96
controls/12,288 grid cells/12,288 passability samples. Unchanged kind33 identity
and finite used XYZ
are required; unused initial pose, saved yaw/path and trailing flags do not
invent a raster phase. The mutable source-ordinal lifetime remains a prerequisite:
this projection is not bound to scene restore or follow callers. Original cached models,
saved records and backend leaves are supplied/controlled; this does not implement
actor portal transfers. Serialized save, actual world scheduling and live follow/encounter integration
remain unbound.

The production `ScriptPathRestoration` projection now preserves these ordered
poses, restored predicates and final position separately. Its replay covers
44 original controls, 88 complete-grid erase/publication transitions and
5,632 final passability samples. The type5 endpoint reader uses raw saved waypoint
bytes: count1 is valid for restoration even though the ordinary route decoder
intentionally excludes single-point paths. Changed kinds/layers, unsupported
types, invalid endpoint counts and nonfinite used poses remain explicit gates.
This is a projection for supplied state/cache composition, not save reading,
model/resource restoration or live scene binding.

Ten further original controls execute the matching-scene restore wrapper
`538d60` through return, including its real scene-key comparison, exclusion
lookup, object lookup and type5/type7 restoration calls. Scene keys compare
case-insensitively. Saved records are consumed **in saved-vector order**, not
reordered by source slot. Their byte IDs resolve to the **first matching source
record, even when inactive**; unknown IDs are skipped. Exclusions compare the
zero-extended saved byte ID against full DWORD entries, not slot ordinals or
truncated exclusion bytes. Repeated saved IDs execute repeatedly; matching-path
completion clears the exclusion list. The serialized object record stride is
620 SCN bytes plus 36 state bytes (`0x290`), with state starting at `0x26c`.
This ID lookup does not change occupancy ownership: grid bytes still identify
source ordinals. The controls include duplicate/inactive source IDs, both
two-object restore orders and repeated saves of the same ID.

The located scene-setup path calls initial scene construction at `422a3d`
before the restore-wrapper call at `422c78`, with additional per-layer and
scene setup between them. This ordering is disassembly evidence, not execution
of that whole resource-loading caller. The wrapper controls supply matching
scene/save vectors, caches and NAV; missing-scene insertion, serialized-file
reading, role-vector restoration, other object kinds and host live navigation
remain unbound.

Type40 layer restoration now has a separate `ScriptPathLayerRestoration`
projection. Thirty-two original controls cover both directions and unchanged
layers, supplied POL/CVD caches, different layer origins, saved active/pass
bytes and the trailing position policy. Rust matches all 32 full-grid
erase/publication transitions and 4,096 final passability samples. A changed
layer erases and republishes **before** the saved SCN copy, using the old yaw,
pitch and X/Z. Destination height is sampled at the **old** SCN coordinate
pair for that layer, then increased by the cached oriented-box Y size; the
coordinate pair is not a new world X/Z. Samples include raw terrain and an
occupied type5 cell's original height predicate. Parent/grid ownership changes
without changing the object's source ordinal. Only afterward are saved
metadata and the optional final position applied. An unchanged low layer byte
does not sample height or republish, even if saved yaw/pitch/position differ.
The projection requires a native destination-height provider; it does not
bind a live provider or substitute renderer terrain.

The next 21 original controls execute type22 restoration, `42b510` switching,
`42b350` linked-object synchronization and original raster/passability helpers.
Restored work-state2 installs signed-integer target height and forces pass-state1,
even for an inactive restored object. A nonzero transfer flag selects layer1:
`42b510` sets the SCN layer byte first, erases through grid0 and publishes through
grid1, including when the object originally occupied layer1. The linked object's
ID is read as a WORD and resolved by the original first-match lookup. Its Y is
synchronized; differing layers trigger erase/republication, but its SCN layer
byte changes only **after** both writes.

These intermediate states distinguish coordinate frame from raster destination:
`42a010` chooses the coordinate origin using the object's SCN low layer byte,
but writes through its parent/grid pointer. In type22 transfers the two can
temporarily disagree. Do not implement all transfers as erasing in the old
frame and publishing in the new frame. Unlike type40, type22's restore writes
use already-restored SCN yaw/pitch. A trailing position override affects the
parent after linked-object synchronization, without resynchronizing the child.
These first 21 controls retain rider flag0 and an empty foreign saved-scene
link. Another 36 original controls recover the cross-scene saved-link and rider
branches. The saved reference uses the current primary map, the NUL-terminated
subscene name in source `b14a[0..32]`, and byte ID `b14a[32]`. Empty names and
ID255 disable lookup. Original catalog lookup compares scene keys
case-insensitively and uses the first matching saved byte ID, including
duplicate records; its nonzero switch-state byte, not activity, enables the
link. Work0 restoration skips synchronization, whereas standalone `42b350`
queries the link even with work0. An enabled link can repeat a switch already
performed by work2 restoration; the repeated erase/publication must not be
collapsed.

`ScriptSwitchNavigation` now projects restoration and standalone synchronization
without riders. Rust replays 49 of the 57 controls, matching 88 complete-grid
transitions, separate coordinate/destination layers, final poses and parent
layers, bounds and 6,272 final passability samples. The remaining eight controls
verify that attached riders are explicitly rejected before saved-link lookup.
The projection accepts unchanged type22 identity/source layer and an optional
first-match, non-aliasing type7 linked object; saved-catalog and live-record
resolution remain caller responsibilities. It preserves linked synchronization
before the parent's trailing position override.

The native rider controls execute `412230` and its NAV height refresh when
actor field `27c` permits it. A successful linked-object lookup subsequently
overwrites actor shadowY with the parent height; a missing linked object returns
before that write. These controls do not establish mesh boarding, carrying or
full actor-update parity. Live restoration/navigation ownership, serialized save
loading, other linked kinds and type37 model-resource lifetime remain unbound.
The type40 projection must not be used as a generic type22 switch implementation.

Type37 model-switch lifetime now has 46 original-executable controls: 36 direct
`42c280` switches, six type23 global restorations and four direct type37
restorations. A type37 saved record has **no dedicated model-restoration
branch** in `42b5b0`: it copies saved metadata/state, preserves the current
model and grid, and follows the common trailing position policy. In contrast,
type23 restoration with source `ladder_nav_coord2.0 == 1` sets global byte
`d8bc38` to logical-not of its switch-state byte, replaces its own model via
`42c730`, then visits type37 records in source order. The controls include an
inactive type37 object on layer1; activity does not exclude it from the fanout.
A later type37 saved record can overwrite its pass byte without replacing its
model again, so saved-record ordering must not be replaced by a final-state
global recomputation.

For each type37 switch, `42c280` erases using the old model whenever the old
model kind is nonzero, activates `scene\<primary map>`, builds the replacement
path from manager string `+40` and the SCN model name, and calls `429af0`.
Enabled byte0 replaces the **last five bytes** of the complete path with
`2.pol`; nonzero bytes retain the path. This is not a generic extension
replacement. `429af0` releases the old model via `429ca0` before allocating and
loading the replacement. It classifies `.pol` as kind2 and `.cvd` as kind3,
case-insensitively. After successful loading it refreshes the cached box.
`42c280` then republishes through the existing parent grid/source ordinal,
and only **after publication** copies the supplied enabled byte into pass-state,
including noncanonical255. It does not erase using the new model's footprint.

Rust's existing cached-box/footprint core matches the 18 successful-load
controls, including 30 complete-grid transitions and 2,304 final passability
samples. This is phase composition with supplied caches, not a new live model
owner. The other 18 direct controls exercise controlled loader failure:
the native code clears model kind but retains the allocated pointer, continues
animation/box calls and still calls the publication helper. Kind0's box getter
does not fill its caller's temporary box, so those raster results are not
admitted as a deterministic zero-sized or empty-model Rust policy.

The probe executes original allocation call sites, cleanup/destruction wrappers,
path formatting, classification, fanout and raster code. Directory activation,
gbengine constructor, loader, destructor, animation and box-query leaves,
and heap allocation/free leaves are controlled. Actual resource-file ingestion
and renderer object lifetime remain unverified, as do complete saved-scene
ordering and live world binding.
The type37 initialization gate therefore remains closed.

A subsequent 24-control resource composition now follows `42c280` and `429af0`
through the **original gbengine constructors, file loaders, cache queries and
recursive node destruction**, rather than supplying a replacement cache.
Repeated POL/CVD/POL cycles cover single- and multi-node models at both fixture
NAV origins. The controls verify that all retired nodes are destroyed/freed and
their mesh references released before constructing the replacement; successful
file opens are fully consumed and closed. The CVD filename metadata helpers
also execute unchanged, stripping the model extension before querying its
`.ani` sidecar.

Sixteen replacements parse synthetic zero-material POL100/101 data. Four more
execute the complete original geometry/timestamp reader for a synthetic
zero-material CVD. The remaining four load original `scene/M01.cpk:_B.CVD`
bytes, checked directly against the local archive: original track, hierarchy,
reset/update, box-query and destruction code runs, but its geometry leaf still
delegates raw vertex bounds to the separate original-reader probe and skips
material/GPU construction. All CVD controls deliberately lack an ANI sidecar.
File access, GPU objects/buffers, heap and directory activation remain controlled;
native CPK mounting, textured POL loading and actual renderer lifetime are not
established by these controls.

The Rust regression now loads both sides of each replacement through the
production POL/CVD entity loaders and compares every cached matrix/size byte.
It also verifies that loading and dropping a replacement does not mutate an
already-held old entity's cache. The existing footprint core matches all 48
erase/publication transitions and 3,072 final passability samples, starting from
each cycle's preceding grids rather than reusing the initial snapshot. This
closes the parser/cache composition gap for these inputs, not live model-slot
retirement or mutable navigation ownership; the type37 gate remains unchanged.

Spell names and poison status use a basic trial window; spell VFX,
screen tint and spell audio are **not rendered**. The production effect
graph/backend admission gates are unchanged.
Original-asset CPU tests cover both B06 spells, interrupted casting,
caster death, poison-turn reactions, victory and defeat, once-only
settlement and scene/input restoration, including finite-round results during
preparation and before/after spell effects. These do not establish live GPU
effect parity or general SCE/story playability.

Before native result UI integration, a windowed check used an isolated, seeded
q01/x checkpoint at plot 31100, not a natural new-game walkthrough.
Original procedure 1005 added
Xue Jian and entered its authored two-B06 formation. Unboosted new-game
resources produced a genuine defeat; clicking Continue committed GameOver
without advancing the suspended story. A separate checkpoint advanced Jing
Tian to level 98 through canonical progression; the original script raised Xue
Jian to 99. Actual source/Attack/target mouse input and supported enemy AI produced
Victory, without forcing a result. One Continue click settled 300 money and
454/590 EXP respectively; an extra click did not settle again. The original
SCE resumed through procedure 1012, loaded m08/1a, reached plot 31400 and restored
exploration. An Up-key test moved the leader 35 units. Saving, reloading and
saving again preserved plot, position, party, resources, inventory and rewards,
without repeating settlement. This establishes that narrow enter/fight/confirm/
return path, **not natural-level balance, full story coverage or spell-effect
rendering**. Dialog/movie fast-forward was enabled during the cutscenes.
The log records trial start, staged result and committed settlement separately.

That continuation required `LK_Ghost`: original opcode 42 targets role 2,
selects 105 for zero or 106 for any nonzero argument, reloads the body and
refreshes its current state. The supported idle handoff preserves the entity,
controller identity and visibility, invalidates old-model clips, and loads the
106-only `j05` action instead of waiting forever on 105. Non-idle handoffs stop
explicitly pending recovery of their native state-refresh semantics.

While combat owns the adventure, save, teleport, status-menu and dialog
advance requests return **409**. Load/new-game still rebuild the session
and can recover from an explicitly stopped unsupported encounter. Snapshot
polling during a combat reload tolerates the old arena having no SCN component.
Paused combat still draws its UI, but arena animation advances only on the
effective battle clock; script barriers are not treated as scene loading.

### Snapshot field semantics (`/v1/state`)

PAL3 maps the shared `StateSnapshot` shape to its own engine state.
Differences from PAL4:

| Field                | PAL3 value                                                  |
| -------------------- | ----------------------------------------------------------- |
| `scene`              | `PersistentState::scene_name()` (e.g. `"q01"`, `"m22"`)     |
| `block`              | `PersistentState::sub_scene_name()` (PAL3's "sub-scene")    |
| `leader`             | `GlobalState::role_controlled()`                            |
| `leader_pos`         | Live adventure-role transform; default `[0,0,0]` during combat |
| `party`              | Always `[]` — battle roster is not exposed by this adapter |
| `money`              | Always `0` (not modeled)                                    |
| `quest_percentage`   | Always `0` (not modeled)                                    |
| `inventory`          | Always `[]` (not modeled)                                   |
| `dialog`             | Always default — PAL3's SCE dialog state is not yet exposed |
| `world_map_open`     | `true` while the PAL3/PAL3A world-map destination list is open |
| `script_running`     | `true` when `!adv_input_enabled` or the SCE proc stack is non-empty |
| `current_script_fn`  | Name of the proc on top of the SCE call stack, when running |
| `movie_playing`      | Always `false` for now (no SceVm hook yet)                  |
| `frame` / `fps` / `dt` / `paused` / `fast_forward` | Same as PAL4 (driven by the shared bridge) |

### Endpoint matrix

| Endpoint                              | PAL3 status        | Notes |
| ------------------------------------- | ------------------ | ----- |
| `GET  /v1/state`                      | **Supported**      | See snapshot semantics above |
| `GET  /v1/log/tail`                   | **Supported**      | Transport-layer, game-agnostic |
| `GET  /v1/screenshot`                 | **Supported**      | Reads back the last presented swapchain frame |
| `POST /v1/input/key`, `/v1/input/axis` | **Supported**     | Routed through the synthetic-input bridge |
| `POST /v1/input/mouse`                | **Supported**     | Shared app-local UI pointer queue; screenshot-pixel coordinates |
| `POST /v1/time/pause` / `resume` / `step` | **Supported** | `AdventureDirector::update` honors `bridge.effective_dt` |
| `POST /v1/time/fast_forward`          | **Supported**      | `SceVm` reads the flag: dialog/movie waits are skipped and timed SCE tweens (camera/role/fade/quake) collapse to their final state in one frame |
| `POST /v1/player/teleport`            | **Supported**      | Teleports `GlobalState::role_controlled` and mirrors to `PersistentState` |
| `POST /v1/dialog/advance`             | **Supported**      | Synthesises a `Space` tap |
| `POST /v1/dialog/choose`              | **not_implemented**| Deferred; needs an injection point in the SCE dialog system. (Under fast-forward, PAL3 auto-picks the first option so runs don't stall.) |
| `POST /v1/save`                       | **Supported**      | Checked `PersistentState::try_save`; **409** while loading, running an SCE script, or traversing |
| `POST /v1/load`                       | **Supported**      | Rebuilds the `AdventureDirector` from the slot (PAL3 has no in-place restore, so the menu/in-game auto-route resolves to the same fresh boot) |
| `GET  /v1/script/globals`             | **Supported**      | Dense window over `PersistentState::get_global(i16)` |
| `POST /v1/menu/new_game` / `/v1/menu/exit` | **Supported** | Routed through `Pal3Service`; `--pal3 --agent-port` must have been the launch flag so the asset path is known |
| `POST /v1/menu/status`                | **Supported**      | Body `{ "open": bool }`. Opens/closes the in-game character-status (状态) menu overlay (the avatar-click screen) without forging a click. Requires an active director; takes visible effect on the next idle (player-control) frame |
| `POST /v1/script/eval`                | **not_implemented**| PAL3 has no AngelScript VM |
| `POST /v1/script/trace/*`             | **not_implemented**| No `SceVm` trace adapter yet |
| `GET  /v1/scene/triggers` / `objects` | **not_implemented**| Deferred — PAL3 enumerates triggers as SCE proc entries, not EVF |
| `POST /v1/scene/fire_trigger`         | **not_implemented**| Deferred — will route to `SceVm::call_proc_by_name` |
| `POST /v1/object/interact`            | **not_implemented**| PAL3 has no GOB `research_function` analog |
| `POST /v1/world_map/choose`           | **Supported**      | `scene` accepts a zero-based element ID, native procedure ID, label, or `cancel`; `block` is ignored. Requires an open world map. |
| `GET  /v1/perf`                       | **Supported**      | Shared with PAL4 (`radiance::perf` snapshot) |

### Differences from PAL4 you should know about

* **Mode-control**: PAL3 has no separate start-menu director that the
  agent dispatcher must respect — the start menu is a scripted overlay
  that hands off to `AdventureDirector` on click. `EnterNewGame` and
  `EnterLoadGame` install a fresh adventure director directly on the
  scene manager, skipping the menu.
* **Save slots**: PAL3 uses slots 1..=36, matching its original save browser.
  Num1..Num4 remain quick-save shortcuts. Failed writes are reported as errors.
  Save only after player control returns: saves retain persistent progress, not
  the in-flight SCE stack or cutscene commands. The agent rejects busy saves
  without creating or overwriting the slot.
* **`script_running` semantics**: PAL4 derives this from the
  AngelScript VM call stack. PAL3 ORs the SCE proc stack with the
  inverse of `adv_input_enabled` and pending SCE commands, so dialogues and
  movies (which disable adv input) read as `script_running = true` even when the
  underlying VM is in a `Yield` waiting for input.

## PAL5 / SWD5 support

The PAL5 (`yaobow --pal5` / `--pal5q`) and SWD5 (`yaobow --swd5` /
`--swdhc` / `--swdcf`)
binaries speak the same wire protocol, but both are early **single-script
bootstrap** runtimes. SWDHC and SWDCF have title menus, and the SWD5
family implements field actors and save/load, but not combat. Endpoints
with no counterpart in those runtimes return HTTP 501
`{"error":{"kind":"not_implemented", …}}`, so external drivers can probe
and fall back.

PAL5 currently implements only the game-agnostic observability + control
subset. SWD5 additionally serves the gameplay endpoints its Lua layer can
genuinely back: live dialog text in `/v1/state`, `/v1/camera/pose`,
`/v1/script/globals`, a narrow `/v1/script/eval` allow-list, and
`/v1/player/teleport` reinterpreted as a map change.

Both adapters reuse the shared `agent_common::AgentBridge` and the
generic command handlers in `agent_common::handlers`; the per-game
adapters (`shared::openswd5::agent`, `yaobow_lib::openpal5::agent`) add
snapshot construction, the game-specific endpoints, and the
`not_implemented` routing.

### PAL5 / PAL5Q gameplay NPC placement

The shared Lua handlers for `npc.Create`, `npc.CreateChest`, `npc.CreateObject`,
and `npc.SetPos` use the map's authored `.ctr` collision paired with its `.mp`
terrain. Both retail games cast down from Y=10,000 without the server-map
precheck and use Y=0 on a miss. If the scene cannot load its collision set,
Yaobow logs the failure and keeps the previous heightfield placement instead.
CTR v7 uses LZO1X and v8 uses zlib; both decode into the same collision tree.

`npc.CreateFloat` and `npc.SetPos3D` use the supplied Y directly. Party and
movement height sampling are unchanged. `npc.CreateMonster` also keeps its
previous heightfield placement for now: retail uses a separate prechecked
query from Y=30,000 in PAL5 and Y=20,000 in PAL5Q.

### Supported endpoints (PAL5 and SWD5)

The SWD5 column applies identically to `--swd5`, `--swdhc` and
`--swdcf`: all three share one Lua game layer
(`OpenSWD5Director` + `SWD5Context`) and therefore one dispatcher
(`shared::openswd5::agent`). The title assets and some Lua host functions differ.

| Endpoint                              | Status        | Notes |
| ------------------------------------- | ------------- | ----- |
| `GET  /v1/state`                      | **Supported** | Frame/fps/dt/paused/fast_forward + `scene`, `script_running` (and `leader_pos` on PAL5 once the player entity exists) |
| `POST /v1/input/key` / `axis`         | **Supported** | Injected through the synthetic-input overlay the Lua context polls |
| `POST /v1/input/mouse`                | **Supported** | Shared app-local UI pointer queue; independent of the Lua input overlay |
| `POST /v1/time/pause` / `resume` / `step` | **Supported** | Freezes / single-steps the script clock (the Lua VM `Wait`/`sleep` tick) |
| `POST /v1/time/fast_forward`          | **Supported** | Collapses pending `Wait`/`sleep` and dismisses the current dialog so scripted waits skip |
| `POST /v1/dialog/advance`             | **Supported** | Synthesises the Space tap the player presses to dismiss a story/talk box |
| `GET  /v1/screenshot`                 | **Supported** | Last-frame readback via the shared bridge |
| `POST /v1/camera/pose`                | **Supported** | Absolute eye + look-at placement. On SWD5 a later scripted `set_camera_src_pos` / `chang_camera_view` can overwrite the pose — pause time first for a stable shot. `409` before the first map loads. |
| `POST /v1/camera/debug`               | **PAL5 only** | Free-fly debug camera (freezes the plot). SWD5 has no such mode and returns **not_implemented**. |
| `GET  /v1/log/tail`                   | **Supported** | Served by the transport (shared `AgentLogSink`) |
| `GET  /v1/perf`                       | **Supported** | `radiance::perf` snapshot |
| `GET  /v1/script/globals`             | **SWD5 only** | Lua global table, name-keyed — see [SWD5 script globals](#swd5-script-globals) |
| `POST /v1/script/eval`                | **SWD5 only** | Narrow host-function allow-list — see [SWD5 script eval](#swd5-script-eval) |
| `POST /v1/player/teleport`            | **SWD5 only** | Reinterpreted as a **map change** — see [SWD5 teleport](#swd5-teleport) |
| `POST /v1/save`, `/v1/load`           | **SWD5 only** | JSON save slots `1..=99`; restores game state and supported Lua scalar globals |
| `POST /v1/menu/new_game`, `/v1/menu/exit` | **SWD5 only** | Starts the game / returns to the title menu where the title has one |
| `/v1/dialog/choose`, `/v1/world_map/choose` | **SWD5 only** | Selects an active choice or destination |
| `/v1/scene/triggers` / `fire_trigger` | **SWD5 only** | Lists decoded `.fld` triggers and starts a named Lua event |
| `/v1/scene/objects`, `/v1/object/interact` | **SWD5 only** | Lists loaded roles and dispatches their interaction scripts |
| `/v1/script/trace/*`                  | **not_implemented** | No trace adapter for the Lua VM yet |

For PAL5/PAL5Q shadow comparisons, the retail asset install's `[video] ShadowQuality=0`
disables directional shadow maps without substituting a blob in the ordinary actor
render path. Yaobow likewise does not attach synthetic actor blobs. Set
`PAL5_NO_SHADOWS=1` to force the maps off, or `PAL5_NO_SHADOWS=0` to force them on
for an A/B capture at the same camera pose.

In the retail Kuangfengzhai opening, the terrain sun vector matches
`envinfo.env`'s azimuth/elevation (221°/22°), not a near-overhead default.
The shadow camera uses the same azimuth but a separate 76° elevation.
Both retail engines read that elevation from the second signed word after
the water records in `envinfo.env` v13 and later; older versions use the
sun elevation. Yaobow applies the authored shadow direction independently
of direct lighting and of the choice of atlas fitting mode. The same rule
gives 76° in the Prequel bank (`sn_mingzhou`) and 45° at the Prequel title
harbor and outdoor Mingzhou.
Retail medium directional shadows use three 1024×1024 tiles in a 3072×1024
atlas. Yaobow uses the same tile resolution, the full-frame horizontal
optics for projection fitting, and the same projected XY selection and
weighted nine-/four-tap filtering. The opening's eye-depth 1800–2000
occlusion fade is separate from projection selection. Yaobow does not yet
replicate retail's region refresh cadence or separate static and moving
casters into their retail passes.

#### SWD5-family save UI

SWDHC and SWDCF share the native Rust system UI, including the
original talk/choice artwork. Title-menu Load and in-game System Save/Load
browse 99 slots, three at a time: use Up/Down, the mouse wheel, or the
scrollbar arrows/track. Enter/Space or a row click activates the selected
slot. Occupied slots show the map, play time and party.

Overwriting a slot, loading from the in-game menu, returning to the title
and exiting require confirmation; Escape cancels without performing the
action. Saves, loads and errors display status messages. The agent save/load
routes use the same persistence directly, without opening confirmation UI.
Files are stored as `<save_dir>/<app_name>/Save/<slot>.json`, separately for
each title. Saves restore supported Lua booleans, finite numbers and strings,
not a suspended Lua coroutine.

#### SWD5 opening

Launch with `yaobow --swd5` and a build that enables `swd5` and `video-bink`.
The installed base game uses `GUI/Start.txt` rather than `StartMenu.txt`,
so Yaobow starts the retail script directly. The script plays `movie00.bik`
and then runs `mainevent001` on map `14036`. Advance the narration, dialogue,
and mission prompt with Space. After the mission prompt, the script returns
the camera and movement controls to the player. SWD5 uses ATP face textures
on the actor's body material, not SWDHC's separate face animation.

For automation, poll `movie_playing` for the movie's start and end, then
advance while `dialog.open` is true. `script_running` can be false between
Lua coroutine resumes; it does not by itself indicate that the cutscene
has finished. Check the end-of-cutscene mission prompt and verify that
the player's position responds to movement afterward. The native SWD5
title menu, interactive props, and full collision parity are outside this opening support.

`Dark` and `Undark` on SWD5 change the current black overlay alpha by an
integer step per frame, defaulting to five for a nonpositive argument
(`0x414cc0`, `0x414cf0`, `0x45cc20`). SWDHC and SWDCF instead fade between
the transparent and opaque endpoints over half a second and ignore the
script's speed argument (`0x417d30` / `0x417db0`, `0x42a7e0` / `0x42a860`).

#### Shared SWD field loading

The retail `TERRAFORM` loader reads a model count after the texture and
terrain streams (`0x51fc30`). It reads each clump's position, quaternion,
uniform scale, and filename (SWD5 `0x51eb90`) and composes the placement onto
the clump (SWD5 `0x51f010`, SWDHC `0x593d07`, SWDCF `0x576a37`). Yaobow
loads the full list and applies those transforms in all three titles. This
covers ground and scenery authored as map DFFs, not the separate terrain
stream (SWD5 `0x54c290`).

SWD map models and ATP-backed DFFs (including static field props and traps)
check for a sibling `.uva` dictionary, including members of model FMB archives.
The three retail loaders are SWD5 `0x529000`, SWDHC `0x59a270`, and SWDCF
`0x590320`. Yaobow follows the linked UV keyframes and their
authored scale, offset, and timing on the base material channel; the opening
`Leaf` track uses an intermediate key rather than a straight interpolation
between its endpoints. All three titles bind tracks through the material's
`0x135` UV-animation plugin, not its editor name (stream readers: SWD5
`0x674c50`, SWDHC `0x710ba0`, SWDCF `0x714370`). For example, SWD5's
`S5_29.dff` contains an unmarked material named `S5_02-7_sk0001` that matches
a dictionary entry but should not animate. Rotated or skewed tracks, secondary
UV channels, and scripted effects are not covered.

PAL4, PAL5, and PAL5Q use the same plugin-only material binding (stream
readers `0x7a2b50` in PAL4 and `0x40d750` in PAL5/PAL5Q). Dictionary
discovery and animation timing remain title-specific, including the
explicit dictionary path and draw-gated clock for PAL5/PAL5Q socket effects.

SWD map DFFs can contain hidden collision atomics (`#mask` or `#_mask`).
The last `#mask_only` atomic overrides the other collision candidates in
the native clump loader (SWD5 `0x51dbd2`, SWDHC `0x5926d6`, SWDCF `0x5753e9`).
Yaobow uses the authored mask triangles with the DFF frame hierarchy and
map placement. Legacy floor sampling and base SWD5
movement prefer `.msk` and use tagged DFF masks only when it is absent.
Collision from untagged geometry, terrain, and dynamic props is not covered.

Retail SWD5, SWDHC, and SWDCF initialize the shared character movement rate
to 30 world units/second (`0x404e38`, `0x405e4b`, `0x41501b`). Walk (motion
103) and run (104) multiply that same rate by elapsed seconds, independently
of clip length. Ordinary direct player movement selects run 104
(`0x40980b` → `0x405154`, `0x40baeb` → `0x406669`,
`0x41a444` → `0x415601`); walk 103 is selected by a separate waypoint tick
(`0x40673e`, `0x407e9c`, `0x416b6f`). Yaobow uses run 104 for ordinary
directional input without a Tab modifier. `Set_Walks` truncates its Lua
argument toward zero and writes the signed rate directly (`0x413654`,
`0x41657c`, `0x428b74`); it changes both free-roam and scripted travel.
`Set_Role_Speed` writes a separate controller field.

`Role_Goto` in all three titles enqueues mode-zero NPC requests and uses a
direct target otherwise, including mode zero for the main role
(`0x4128b0`, `0x415300`, `0x427960`). Waypoints are consumed in order, with
exact consecutive duplicates suppressed and a 0.1-unit arrival tolerance.
SWD5/SWDHC waypoint ticks select walk 103; SWDCF only substitutes walk for
idle 100 and can retain an authored motion. The expansion waypoint segment
from candidate Y +3.5 down to candidate Y gates the step without replacing
the authored height (`0x408075`–`0x4080d6`, `0x416d35`–`0x416d99`).
`Lock_Player` and a pending `AnyKey` bypass that admission check. Yaobow
implements the check against the decoded floor meshes; SWD5 waypoints and
explicit direct script targets still use XYZ interpolation.

The retail DFF-backed field placement path passes the role record's XYZ
to its position setter (`0x408b1a`/`0x407370`, `0x40a71a`/`0x408c10`,
`0x418edb`/`0x417790`). Yaobow likewise keeps authored XYZ when placing or
repositioning a role, including zero and elevated Y values, rather than
using the free-roam walkmesh to snap the placement.

The SWDHC and SWDCF direct run loops subdivide the proposed displacement
into at most 0.5-unit probes (`0x4067bf`, `0x415741`).

The retail direct run path probes vertically from 3.5 units above the
candidate, and separately compares the returned height with the current
height (`0x405599`/`0x405665`, `0x406a54`/`0x406b23`,
`0x41593c`/`0x415a02`). SWDHC and SWDCF check a sphere with radius 3.5
centered 7 units above the resulting ground point (`0x406ce6`/`0x406d2e`,
`0x415b4b`/`0x415b9a`). SWD5 instead uses the cached role sphere radius
(`0x405773`, `0x4058d0`). For DFF-backed roles, retail folds the
frame-transformed atomic spheres of the body clump (`0x50bf20`,
`0x50b9d0`, `0x5927a0`), caches the aggregate radius in the model
(`0x4c4b55`), then subtracts 2.5 and applies role overrides (`0x407840`).
The direct overlap query adds the candidate displacement to the cached
wrapper center (`0x40573e`–`0x405784`). Field updates refresh the center
at the role's current XYZ plus half the integer-truncated model box height
(`0x407eae`–`0x407f45`, box vertices at `0x50b8d0`); it is not the
expansions' fixed offset from the floor hit. A field overlap rejects the
base-game step (`0x4058d0`–`0x4058d7`).

Yaobow builds the base-game radius and box height from the decoded body
DFF and uses one full candidate step with a short ground probe and the
role sphere. It commits the probed elevation only after the overlap
check. Missing or unusable model bounds retain the older geometric
resolver.

Base SWD5 sends a short-probe miss to waypoint recovery (`0x4055ff`,
`0x406410`). The recovery raises both the current position and movement
goal by 7 units and calls the field's authored `.nav` graph
(`0x421e92`, `0x4e48e0`). The short direct-route check runs before
anchoring to the graph (`0x52de00`, `0x4e1f00`); the graph stores XYZ nodes
and directed, weighted links (`0x52f770`, `0x52d3c0`). The role projects
returned points down from point Y +3.5 to point Y -1000 before queuing
them (`0x4064d7`–`0x406562`). The field ticks the queue in walk mode
instead of running directly (`0x409804`–`0x409817`); each waypoint step
re-probes ground and clears the route if it cannot stay within the
3.5-unit height change (`0x406fa0`–`0x40712c`).

Yaobow now uses that sequence over its decoded field collision for base
SWD5, rather than snapping down on the missed run tick. It uses the
frame's proposed destination as the recovery goal and a weighted graph
search with local endpoint visibility. Retail's exact goal dispatch,
spatial-index ordering, field collision sources and actor checks are not
fully reproduced. The expansions still use their existing resolver.

Retail SWDHC/SWDCF query tagged map clumps separately from other field
collision. The segment path compares hits by distance (`0x56855e`,
`0x56516e`); the overlap path also checks the clumps (`0x5682f7`,
`0x564f07`). Yaobow keeps MASK1 and tagged DFF masks available together
for expansion free-roam running. Each substep takes the first eligible
floor from either source between the raised probe origin and current
height, then checks the raised sphere against both meshes. This models
the queries over the mesh sources Yaobow loads, not every retail source
or face filter.

Retail can route a missed floor probe into waypoint generation and
re-probe deeper, and calls a separate recovery routine on sphere overlap.
Yaobow still approximates those paths with bounded descent and projected
slides in the expansions. Base SWD5 does not project a slide after a
decoded-mesh sphere hit; the later native model/actor collision and
recovery paths are not implemented. Native direct-script dispatch and
movement rate restoration from retail role records are not fully modeled.

The `.fld` header also gives the count of gameplay-owned records and the
offset of the following scenery records. The native field loader skips the
gameplay prefix before loading scenery (SWD5 `0x4227cb`, SWDHC `0x42a65e`,
SWDCF `0x41df91`), so these records are
not instantiated as scenery a second time. Yaobow loads
the type-10 DFF placements in the scenery suffix using ATP resources and
the authored final position, pitch, yaw, and percent scale (`0x41ab40`,
`0x41af50`, `0x4229fa`). ATP lookup uses the starting resource ID in each
archive header; missing archives do not shift later IDs. Non-DFF scenery
and static prop lighting, motion, and collision are not covered by this pass.

All three titles separately activate prefix records with the active byte
at `+7` equal to 1, routing category bits `0x0e` to the trap registry
(SWD5 `0x408f64`, SWDHC `0x40ac2b`, SWDCF `0x41945b`). Yaobow loads those records' type-10 DFF
models by ATP resource ID but addresses them in scripts by the distinct
instance ID at `+12`. It uses the authored yaw, scale, and final position,
and applies the hide byte at `+4`. `Hide_Trap(id, 0)` shows the trap and
nonzero hides it (SWD5 `0x4146a0`, SWDHC `0x417520`, SWDCF `0x429e60`).
Position and immediate integer direction updates apply to the model.
`Get_Trap_ChangeDir` returns an absolute heading in degrees, not a signed
turn delta. It ignores height and uses the native axis nudges, including the
extra positive-Z nudge in SWDHC and SWDCF (angle helpers: SWD5 `0x4e4610`,
SWDHC `0x54a300`, SWDCF `0x55bb00`). Position, direction, and visibility
commands only update registered trap instances.

`Set_Trap_Motion` selects an ATP motion on the existing trap instance and
starts its DFF armature at the beginning of the ANM clip (SWD5 `0x412fc0`,
SWDHC `0x415ea0`, SWDCF `0x428530`). Motion ID `-1` leaves playback unchanged.
`Is_Trap_Motion` reports active playback for these clips: looping motions
stay active and finite motions stop and hold their final pose. This covers
scripted skeletal trap motion, not automatic startup motion, ATP duration
overrides, non-DFF effects, or dynamic trap collision.

Field distance fog uses the first word after the map ID in `MAPS.DAT`
as the enable flag (SWD5 `0x422175`, SWDHC `0x429ee5`, SWDCF `0x41d7f5`).
SWD5's `FL2` and the expansions' `FL3` `.flf` files both store the fog
color in RGB byte order at `0x28` and absolute start/end distances at `0xfc`
and `0x100`. Yaobow follows the native renderer's caps: half the camera far
plane for the start and the far plane for the end (SWD5 `0x4f4291`, SWDHC
`0x55ec71`, SWDCF `0x558e21`). This does not change the camera clip plane
or implement other field lighting or the `FL3` extension.

#### SWD field weapons

`Set_Role_Weapon` resolves the selected ATP model and replaces the attachment
at HAnim socket `5003`, preserving its visibility. ID zero is a no-op.
`Use_Role_Weapon` controls visibility separately. SWDCF takes an optional
third argument on both commands: nonzero selects the independent `5004`
socket. The corresponding retail role helpers are SWD5 `0x408580`/`0x4085c0`,
SWDHC `0x40a130`/`0x40a170`, and SWDCF `0x418ad0`/`0x418b50`.
The mounted model follows the animated socket; a missing socket is not
replaced with the actor root. In particular, SWD5's opening selects weapon
3021 for role 46, but the stock `dm0038.dff` has no `5003` frame, so the
command does not mount a weapon on that model.

#### SWD field head turns

The watch commands layer a turn on HAnim head node `5400` without rotating
the role or interrupting its animation. `Set_Role_Watch_Role` samples the
target's head once, rather than following it continuously (SWD5 `0x415080`,
SWDHC `0x418380`, SWDCF `0x42ad90`). `Set_Role_Watch_Move` modes 1 and 2
sample a point ten units from the role at its current head height, offset
from its heading by ±30° in SWD5 or ±40° in SWDHC and SWDCF. The expansions
also have forward modes 3 and 4, five units above or below the head.

The local turn follows the retail easing and limits: each model update
moves one sixth of the remaining angle and snaps within one degree.
`Set_Role_Watch_Back` eases the offset to zero without restarting the
animation (native model updates: SWD5 `0x4c590e`, SWDHC `0x52b232`, SWDCF
`0x52b21f`). Retail binds compatible skinned parts to the primary
hierarchy (SWD5 `0x4c52b7`, SWDHC `0x52abd7`, SWDCF `0x52ac07`). The
stock SWDHC and SWDCF leads have a separate head/hair skin with the same
HAnim slots as the body and weights on `5400`. Yaobow binds such skins
to the body's published pose but keeps each part's own inverse binds
and weights. The separate face follows the published `5400` transform
and retains its independent expression animation.

#### SWD opening prompt text

The retail SWD5 opening uses `GUI/MainTalk.txt`; SWDHC and SWDCF use
`GUI/HUD.txt`. Yaobow reads the canvas, box art, label rectangles, colors,
spacing, and memo insets from those files. In the legacy layout, `StoryMsg`
uses the authored anchor and `StoryMsgPos` moves the label to the supplied
coordinates. The HUD implementation centers the narration panel with a
vertical lift for `StoryMsg`; `StoryMsgPos` docks it at the bottom center
instead of using its two numeric arguments. SWDCF's `StoryMsgAnyPos` uses
the supplied coordinates relative to the HUD canvas. These are command and
layout behaviors, not opening-scene overrides.

All three retail executables create GUI fonts through Windows GDI. Their
GUI initialization requests `宋体` (SimSun); the font-creation code can
retry with `細明體` / MingLiU. No font files were found loose or in the
IMD/FMB pack indexes of the inspected Steam installations, nor in the
executables' PE resources. SWD5 does ship static lettering textures for UI
art. SWDCF's additional named PE resources are `LUA_MAIN` and `LUA_FIGHT`.
Yaobow still uses its existing UI font, so glyph shapes and exact advances
differ from Windows GDI.
Sizing comes from authored `fontSize`, or the retail `fontID` table
(`12, 16, 18, 20, 22`) for HUD labels that use it.

Opening talk and narration, and the SWD5 mission memo, share a text
parser. Mission IDs select one-based GLL records. `~[Crgb]` and `~[Brgb]`
change the text and border colors:
each channel is the square of its digit (`F` becomes 225, `G` becomes
255). `~[R]` resets the style, `~[L]` starts a new line, and `~[[`
prints `~[`. Unrecognized or incomplete escapes remain visible.
Agent dialog snapshots contain plain text, including line breaks.
Story illustrations and narration are drawn in the same layer, with the
caption above the picture even when the script changes the image mid-story.
The desktop UI font atlas includes box-drawing and geometric symbols used
by the original text, such as U+2500 and U+25CB.
The legacy SWD5 mission memo uses a separate retail mode tint, which this
layer does not apply. Other native escape effects (such as icons and timing)
and modern mission notices are outside this prompt layer.

Reference entry points in the inspected builds: `StoryMsg` at
`0x413870` / `0x416850` / `0x428e40` and color-channel conversion at
`0x537a60` / `0x5a96a0` / `0x5c93a0` (SWD5 / SWDHC / SWDCF).

#### SWDCF opening

Select SWDCF in the Yaobow launcher (or launch with `yaobow --swdcf`),
then choose **開始新遊戲** (New Game). The current title menu starts the
offline main story directly; it does not offer online play or chapter selection.
The Steam edition's
offline main story starts at `Text/Off_Line/mainA/0000.C01`. The opening
loads map 10, plays an illustrated narration, then plays `movie00.bik`
before returning to the in-engine scene. The rest of the opening goes
through map 310 and hands off to the next event on map 309. Advance the
narration and dialogue with Space. A press during an animation on a
visible line is queued until the script is ready to advance it.
For automation, call `POST /v1/menu/new_game`, advance while `dialog.open`
is true, and watch `movie_playing` go true and then false without using
fast-forward.

The opening's illustrated backdrop changes use SWDCF's white (kind `3`, ATP
`9995`) and black (kind `4`, ATP `9996`) masks. Both advance by the Lua alpha
step each story update, swap the backdrop at full opacity, and reveal the new
backdrop before releasing the script wait. A zero fourth argument clears
story picture overlays at the swap; a nonzero value keeps them (retail
`0x4c16d0`, `0x4c1880`). Styles not used by the opening still use a crossfade.

The dream trap `7201` is authored in map 310's FLD, but the opening transfers
it to map 10 before the narration. After the movie, still on map 10, the
script places it at role `18`, reveals it, and plays motion `1`. The shared
field transfer path resolves the trap by instance ID from the installed
field data and applies the scripted destination and position. It does not
look up a role model using the trap's instance ID.

SWDCF numbers music cues across `Music.sfb` and the numbered `MusicNNN.sfb`
banks in suffix order (retail discovery `0x55a0c0`, lookup `0x55a4f0`).
The loader uses each mounted bank's entry count to translate global cue IDs
to local entries. For example, the opening's cues `178` and `157` resolve
to entries `38` and `17` in `Music001.sfb`. SWD5 and SWDHC use the base
bank only.

`Story_Music` uses its second Lua argument as the Miles total play count
(`0` repeats indefinitely, `1` plays once). `Story_Music_Off` uses its second
argument as a fade flag, not a duration. A fresh story cue's native fade
duration is zero in SWD5 and one second in SWDHC/SWDCF. A request made during
a story fade replaces the pending cue, not the fading cue. The sixth
argument to `Story_Music` marks it to fade on map change.

Scene music uses a separate slot and yields to story music with a fade.
The scene slot reads authored `(map, first cue, second cue, mode)` records
from `Maps.dat` (section offset at header `+0x18`). Mode 1, used by all three
stock tables, alternates the two cues or loops if they match.
`Scene_Music` overrides a map's record for subsequent entries; it does
not play its first argument as a cue ID. Entering a map with the same
cue pair does not restart scene music. The native map-music entry routines
are SWD5 `0x4047e0`, SWDHC `0x405760`, and SWDCF `0x414360`.
Other scene modes and alternate story cues are not implemented.

The dream map's DFF is authored around the origin; its `.map` model
translation places it at `(400, 0, 400)`, where the script stages the actors.
SWDCF uses the retail 4:3 view window (`0.5`, `0.375`) and clip planes
(`1`, `5000`) for the wide and close shots. In the retail camera, the
depth calculation uses the near and far fields at `+0x80` and `+0x84`;
the `5` at `+0x88` is fog distance, not the near plane.
IMD texture names are matched case-insensitively. IMD types 3 and 5
expose raw RGBA to the SWD material loader even when the member name ends
in `.png`.

`Chang_Camera_View` takes integer milliseconds in all three titles. Its
timed path records `GetTickCount` and enters camera mode `2` (SWD5
`0x41c050`, SWDHC `0x423bf0`, SWDCF `0x4036e0`). `IsCamera_Run` tests
that mode, not the independent `Chang_Camera_Rot` axis flags (SWD5
`0x41c500`, SWDHC `0x4240a0`, SWDCF `0x403b90`). Yaobow matches the
duration units and wait distinction; the view interpolation path and
signed per-update orbit step (`0x407be0` in SWDCF) are not yet reproduced
exactly.

The dream ground is not static in retail. SWDCF opens the sibling `.uva`
at `0x59041a`. The ground DFF has explicit material bindings for
`S5aa_01_ea_001t1` and `S5aa_01_ea_001t2`; both use `0x1c1` tracks with
rotation keys at roughly 33, 67, and 100 seconds in a 133-second cycle.
The base channels start by rotating in opposite directions. The shared
SWD decoder follows the authored key links and times, wraps the angle
delta to the shorter arc, and applies centered rotation after the
scale, shear and translation. Retail interpolation and matrix callbacks
agree across SWD5 (`0x675490`, `0x6753f0`), SWDHC (`0x7113d0`,
`0x711330`), and SWDCF (`0x714ba0`, `0x714b00`). The two
additive-effect translation tracks remain separate. The dream diffuse
texture is opaque; the fading layer instead carries graded DFF vertex
alpha. The shared SWD loader preserves that alpha for source-over draws
and uses source-alpha additive blending for atomics tagged `#add` in
material UserData (SWDCF `0x563740`, `0x563a65`, `0x54b372`; matching
tag branches in SWD5 `0x4f84c5` and SWDHC `0x565615`). The opaque layer
does not enter the translucent pass. The ground DFFs for maps 310 and
309 have no material UV-animation binding or sibling `.uva`.

The three opening maps have fog enabled in `Maps.dat`. Their FL3 files
author a `0..500` range for the dream and `0..1100` for maps 310 and 309.
These are already read by the loader. Matching visible fog, lighting,
and geometry admission still needs a shot-by-shot retail comparison;
the authored fog ranges alone do not establish render parity.

Use an optimized build for the 1280×1024 Bink movie. For a development
build without a full release build:

```shell
cargo --config 'profile.dev.package.shared.opt-level=3' run -p yaobow --no-default-features --features swdcf,agent,video-bink -- --swdcf
```

<a id="swd5-teleport"></a>
#### SWD5: `/v1/player/teleport` means "change map"

Since there is no player entity, `POST /v1/player/teleport` is routed
through the engine's own `chang_map` path instead. `pos[0]` is the
target **map id** — the same value `/v1/state` reports as `scene` — and
`player` / `pos[1..]` are ignored:

```bash
# Jump to map 12.
curl -s -XPOST localhost:8765/v1/player/teleport \
     -d '{"player":0,"pos":[12,0,0]}'
```

A negative or non-finite `pos[0]` is a `400`; a map that fails to load
is a `409`.

<a id="swd5-script-globals"></a>
#### SWD5: `/v1/script/globals`

SWD5's Lua 5.0 VM keys globals by **name**, not by the flat index array
PAL3/PAL4 expose. The response therefore populates the `named` array
rather than `globals`:

```jsonc
{
  "len": 37, "start": 0,
  "globals": [],                       // always empty for SWD5
  "named": [
    { "name": "g_chapter", "value": 3 },
    { "name": "g_flag_met_npc", "value": true },
    { "name": "g_hero_name", "value": "云天河" },
    { "name": "g_party", "value": "<table>" }
  ]
}
```

Entries are sorted by name and windowed by the same `?start=` / `?limit=`
query parameters. Lua stdlib names and the host functions registered by
`create_lua_vm` are filtered out, so what remains is the game's own
state. Nested values are not walked — tables, functions, userdata and
threads are reported as a type tag string (`"<table>"`). Strings are
BIG5-decoded.

`named` is `#[serde(default)]`, so existing index-based PAL3/PAL4
clients are unaffected.

<a id="swd5-script-eval"></a>
#### SWD5: `/v1/script/eval`

The Lua coroutine is suspended mid-`sleep` for most of a frame, and
resuming it out of band would corrupt the script's control flow. SWD5's
`script_eval` therefore does **not** re-enter the VM — it calls the same
host functions the registered C shims call, restricted to an allow-list
of pure state mutations:

`chang_map`, `story_music`, `story_music_off`, `play_sound`,
`stop_sound`, `play_movie`, `openstorypic`, `closestorypic`, `dark`,
`undark`.

All arguments must be JSON **numbers** (mirroring the Lua ABI, where
every SWD5 builtin takes numbers); missing trailing arguments default to
`0`. Any other function name, or a non-numeric argument, is a `400`. The
reply carries no `result` — none of these functions return a value.

```bash
curl -s -XPOST localhost:8765/v1/script/eval \
     -d '{"function":"play_movie","args":[3]}'
```

### Snapshot field mapping

| Field            | PAL5 value                                   | SWD5 value                                  |
| ---------------- | -------------------------------------------- | ------------------------------------------- |
| `scene`          | Active map name (`kuangfengzhai`, then `kuangfengshanlu`) | Current map id (`chang_map`), as a string |
| `block`          | Always empty                                 | Always empty                                |
| `leader_pos`     | Player-1 entity world position when created  | Always `[0,0,0]` (no role entities)         |
| `script_running` | `true` while the Lua VM is executing or driving a movie | `true` while not parked in `sleep`        |
| `movie_playing`  | `true` while `global.PlayCg` is playing a BIK movie | `true` while a bik movie is playing         |
| `dialog`         | `open` + markup-stripped `str.xml` text; `avatar` is the numeric script speaker/role id | `open` + `text` from the live `storymsg` / `talkmsg` box; `avatar` carries the `talkmsg` speaker name (empty for `storymsg`); `choices` always empty |
| `frame` / `fps` / `dt` / `paused` / `fast_forward` | Driven by the shared bridge | Driven by the shared bridge |
| `debug_camera`   | Set via `/v1/camera/debug`                   | Always `false` (no free-fly mode)           |
| `camera_eye` / `camera_target` | Pose reflects the live scene camera | Live `Swd5Scene` camera position / look-at; `[0,0,0]` before the first map load |

> **`script_running` vs `dialog.open` on SWD5.** `script_running` is the
> VM-level truth (is the coroutine outside a `sleep`?). `dialog.open` is
> the "waiting on the player" signal: while it is `true`, drive
> `/v1/dialog/advance` until it clears. Poll both rather than assuming
> one implies the other.


> **Single-director invariant.** PAL5/SWD5 only ever install their one
> Lua story director (no menu/title mode), so the per-frame drainer
> resolves the active director straight off the `SceneManager`. Both
> host their drainer on a per-game COM service exposed through the host
> context: `Swd5Service::pump_agent` (`host.swd5()`) and
> `Pal5Service::pump_agent` (`host.pal5()`). The same
> `host.<game>().create_director(...)` entry is used by both the
> title-selector launch and the CLI direct-boot, so the agent bridge is
> installed on the service before either builds a director.

## PAL4 Combat Endpoints

PAL4 exposes combat automation endpoints handled by `Pal4Service::pump_agent`
in both Story and Battle modes:

| Method | Path | Body / Response |
| ------ | ---- | --------------- |
| `GET`  | `/v1/combat/state` | Returns `{"type":"combat_state","data":{...}}` with `active`, `director_phase`, `sim_phase`, `waiting_actor`, `outcome`, `bout_count`, `scene`, `auto_fight`, `combatants`, and `settlement` (or `active: false`, `combat_generation`, `last_outcome`, `last_settlement` outside battle). |
| `POST` | `/v1/combat/start` | `{"scene":"m01","monsters":[2501,2501],"bgm":"PI01","allow_flee":true,"auto_fight":false,"seed":12345}` — queues a battle transition from Story mode. `monsters` takes `Monster.MONSTER_ID` values, not model IDs. |
| `POST` | `/v1/combat/command` | `{"action":"attack"|"magic"|"stunt"|"item"|"defend"|"flee"|"auto"|"quick"|"dismiss","actor_id":1,"target_id":4,"id":1001}` — submits a command or toggles auto/quick/dismiss on the active `Pal4BattleDirector`. `dismiss` returns a conflict during timed defeat and Game Over screens or when no dismissible ending is active. |

### PAL4 developer combat skip feasibility

No outcome-preserving PAL4 combat skip was established. Keep the existing
controls separate; PAL3's debug shortcut relies on an explicit `must_fail`
flag that PAL4 does not have. This is an offline code-path audit, not a
retail or live parity claim.

- **The authored outcome is not a start-of-battle result.**
  `scripting/party.rs::config_combat_param` and
  `session.rs::start_staged_combat` map `bMustWin=false` to permission to
  continue after defeat, not a requirement to lose. An explicit config forces
  manual entry. `combat/battle.rs::check_round_limit_outcome` evaluates the
  configured result (`0` defeat, `1` victory, `2` flee) only when the specified
  enemy reaches the exact action count. Inferring defeat from `bMustWin`, or
  victory from the absence of a boss, would skip that decision.
- **Quick Combat is a different ruleset, not neutral acceleration.**
  `combat/director.rs::run_quick_combat` requires a fighting manual encounter,
  no pending action, and no boss in the current enemy roster. It runs up to
  500 simulation ticks of 250 ms. `combat/battle.rs::run_quick_combat` clears
  active dialogue, suppresses dialogue waits, and invokes `finish_quick_end`
  afterward. That fallback directly defeats remaining enemies, processes
  reserves and can advance waves without waiting for the configured enemy
  action. `combat/settlement.rs::BattleSettlement::compute` forces Fourth
  grade and uses reduced EXP for Quick Combat. The existing `quick` command
  is suitable only when those semantics are intended; it is not a fallback
  for a story-safe skip.
- **Settlement and continuation are reusable only after an actual ending.**
  `combat/director.rs::finalize_battle_settlement` computes and applies the
  packet once from the simulation: party resources, consumption, steals, and
  outcome-dependent drops, EXP and counters. `close_battle` releases runtime
  resources and publishes through `session.rs::finish_battle`, which records
  the result and then increments the combat generation. `giStartCombat` waits
  for that generation, not a timer or a Fast Forward flag. Publication alone
  does not apply rewards or choose between returning to Story and the
  must-win defeat/Game Over path. Field chains also carry every source group
  name in `PendingBattleRequest`: `scene.rs::update_field_monsters` builds a
  flat roster with overflow going to reserves, while adventure activation
  applies victory removal or flee cooldown to all recorded sources. The
  simulation's separate `chain_waves` queue is not a substitute for that
  field bookkeeping.
- **Story Fast Forward is not a combat clock.** The adventure director
  forwards the debug flag to the VM, where `scripting/mod.rs::wait` can finish
  immediately. Battle simulation instead uses the battle presentation's
  time scale, and automatic-entry timeout and ending timers consume the
  director delta separately. Reusing the story flag would change unrelated
  waits without running combat faster; multiplying just the simulation delta
  does not establish equivalent action or presentation ordering.

**Recommendation:** Do not add a skip toggle or synthesize victory or defeat.
If faster developer iteration is needed, first prototype an off-by-default,
session-only **battle pacing** option on explicitly requested developer test
encounters. Advance the normal battle update sequence in bounded steps without
changing entry mode, enabling Quick Combat, dismissing dialogue, or touching
story Fast Forward. Stop on required input, dialogue, or an exhausted budget;
never force an ending. Before widening admission, compare normal and accelerated
runs with the same seed and commands for timed scripted defeat/flee, Game Over
versus Story return, single settlement and generation publication, and a
multi-group field encounter with a reserve and its return-to-field effects.
No such pacing path has been established here.

