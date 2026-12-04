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
| `GET`  | `/v1/state`                         | Full snapshot: scene/block, leader pos, party HP/MP, money, dialog (text + open + avatar + `choices[]`), `inventory[]`, fps, pause flag, `script_running`, `movie_playing`, current script function, `debug_camera` flag, and `camera_eye` / `camera_target` (world-space camera pose). |
| `GET`  | `/v1/log/tail?after_seq=N&n=M`      | Ring-buffered log records since `after_seq`. The `dropped` flag warns when records were evicted before the caller polled. |
| `GET`  | `/v1/screenshot`                    | **Binary `image/png`** of the most recently presented swapchain frame (includes UI). Response carries `X-Screenshot-Width` / `X-Screenshot-Height` headers. Returns **501** when no frame has been presented yet, when the swapchain format is unsupported, or in headless builds without a presentable surface. |
| `GET`  | `/v1/scene/triggers`                | EVF event triggers for the currently loaded block: `{name, function, center, half_size, shape}`. `shape` is `"box"` (8 vertices), `"plane"` (4 vertices), or `"other"` — `"other"` triggers are skipped by the live engine but still surfaced here for inspection. |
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
| `POST` | `/v1/dialog/choose`                 | `{"index":N}` — choose a 1-based on-screen item (`1` = first). PAL4 selection dialogs now wait for a decision, exposing their items through `/v1/state.dialog.choices`. A choice can also be pre-buffered before firing the trigger. Out-of-range choices do not dismiss the prompt. The VM preserves its native result conventions: select-dialog getters are 0-based; common-dialog getters are 1-based. |
| `POST` | `/v1/world_map/choose`              | `{"scene":"M02","block":"1"}` — buffer a destination for the next `giShowWorldMap` continuation tick. While the world map is open `/v1/state.world_map_open` is `true` and the surrounding script is suspended in a `Yield`. The buffered choice is one-shot and only consumed when the map prompt actually fires, so it's safe to pre-buffer the catalog-predicted destination before posting `/v1/scene/fire_trigger`. |
| `POST` | `/v1/scene/fire_trigger`            | `{"name":"ev01"}` (legacy) **or** `{"name":"ev01", "wait_until_idle":true, "collect_trace":true, "timeout_ms":5000}`. With `wait_until_idle` set the dispatcher defers the response until the VM becomes idle for two consecutive frames (or `timeout_ms` elapses); the reply then carries `{settled, waited_frames, trace_seq_start, trace_seq_end, current_script_fn}` so the caller can drain just this fire's trace events without races. **409** while a script is already running; **400** when the name is unknown or has no bound function. |
| `POST` | `/v1/object/interact`               | `{"name":"npc_lingsha"}` — fires a GOB/NPC callback or starts a supported native metadata pickup/chest/linked switch/standalone camera controller. **409** for hidden, disabled, exhausted, busy or ineligible native objects; **400** when no supported handler exists. Named interaction bypasses distance, but uses the same eligibility and settlement as physical input. |

`action: "tap"` emits one frame of `pressed + released + is_down` and
naturally goes back to `up` next frame. `down` / `up` are sticky.

PAL4 `script_running` also remains true during a native chest's opening/reward
sequence or a standalone object-camera task, even when `current_script_fn` is
null. Wait for it to become false
before issuing another gameplay interaction. Stored chest progress can be saved
mid-opening and resumes without repeating earlier grants after load.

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
(no combat-command endpoints, no world-map prompt, no GOB
`Examine` callback, and SCE bytecode instead of AngelScript). The
unsupported endpoints return `{"type":"error","data":{"kind":
"not_implemented","message":…}}` so external drivers can probe and
fall back gracefully.

### Experimental PAL3 story combat

`YAOBOW_PAL3_COMBAT_TRIAL=1` opts into the work-in-progress `CombatBoss`
handoff. It is disabled by default. A **limited windowed story round trip**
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
Must-fail encounters with finite round limits remain unsupported.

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
combat trial. Unsupported player status/resource/skill spells and fully
rendered player casting acceptance remain gated.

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
overlay now uses its native gray/alpha tint. Four-viewport real-art tests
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
UI**, not complete native UI: command-wheel viewport anchoring remains
provisional; remaining condition icons, actor selection effects, submenus and full
presentation remain open.
No native GPU/layout-parity acceptance is implied. CPU fixtures without texture
services retain the basic controls; a configured artwork-load failure explicitly
stops combat instead of silently substituting graphics.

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

The six condition flags already modeled by the actor now draw their original
`state/specstate` icons: stable(14), mad(19), mirror(20), wall(21), hermit(23)
and immunity(26). Visibility follows `0x4f8480`, uses packed party positions,
and does not independently suppress retained flags for KO/disabled members.
Icons retain their original overlap and bitmap crop. Original `0x518e60`
pulses RGB brightness with `200 + round(50*sin(12*time))`, leaving alpha opaque;
the clock includes combat entry and freezes with engine pause, not with command
selection or ImGui wall time. Cleared flags remove icons on the next draw.
Poison still uses portrait tint, and the passive counter bonus is not the
separate bound(22) condition. This adds presentation only: no new condition
admission, duration, player actions or unsupported status effects are enabled.
Status-specific checks replay 108 original visibility/KO/disabled cases and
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
command wheel; Escape uses a press edge, so holding it does not cancel both
stages. Checks replay 67 original-executable selection cases
and real ImGui input/draw packets at four viewport sizes. This slice is limited to
ordinary single-opponent Attack with the trial's existing actor flags; native
model selection effects, alternate target modes and keyboard routing remain unimplemented.
This is CPU/artwork validation, not new windowed or original-game GPU-parity
acceptance.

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

Selected-enemy labels also show the six already-modeled condition icons:
stable(14), mad(19), mirror(20), wall(21), hermit(23) and immunity(26).
Original `0x50b580` places the active icons at the label baseline, packed
left-to-right in 20-pixel steps regardless of their individual widths.
These are full-viewport pixel coordinates and unscaled widget dimensions,
not the party HUD's overlapping slots or centered 800x600 canvas.
The row is opaque white: original `0x518e60` pulses only the four packed
party columns, not enemy slots. Poison and the passive counter bonus do not
add icons. Clearing flags removes icons immediately; source selection,
confirmation, cancellation and the enemy label's movement gate cannot leave
a stale row. No additional condition effects, durations or target modes are
enabled. Checks replay 398 supported-state original layouts and five native
pulse write masks; artwork draw packets and source/target/pending/cancel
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
`work1` markers. Travel audio preserves native AIL loop counts: zero repeats,
one plays once; Xue Jian and blink cues are single plays, not infinite loops.
Party hit reactions now request their native single-play voices on initialization.
Repeated hits rewind the selected reaction clip rather than switching it when
the guard flag changes.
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
be supplied explicitly; the supported profile rejects fog, non-LESS active
depth comparisons, unsupported alpha operations and alpha comparisons other
than ALWAYS/GREATER. It does not guess an additive alpha stage when the frame
baseline leaves that stage disabled. Local original-engine compilation and
submission cover 144 contexts/288 particle passes. Vulkan readbacks cover 1,080
blend/alpha/depth/cull/projection controls and queued-frame cutoff isolation,
not original-Windows rendered acceptance.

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
them. Requests precede motion/reaction audio and retain duplicates, restarting
the existing cached one-shot voice rather than overlapping new voices.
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
cannot erase nested disables. Command27 uses wrapping counter arithmetic, while
PAL3A retains its previous boolean behavior. Existing curtain behavior is
unchanged. This is input accounting, not native notification/playback parity.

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

The two native blocker counts belong to **tracked SCN-node waits** and **tracked
registered-script instances**, not every running script or animation.
`53d1a0` appends nonnull owners without deduplicating them. `53d1e0` prunes
script handles absent from the `432170` registry, then nodes complete according
to `42c1c0`, preserving survivor order and duplicates. `53d2d0` only reads the
two counts; it does not prune implicitly. `53d1d0` clears the node list **only**.
A registered but untracked script does not prevent this manager from being idle.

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
The host now matches this PAL3 Idle timing through `PAL3_SCRIPT_TASKS_ORACLE`;
PAL3A retains its previous immediate accumulation/strict-greater completion.
The host's procedure stack is not yet replaced with native parallel instances.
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
operands desynchronizing the following instruction. These changes are PAL3-only;
PAL3A retains its previous initialization, decoding and assignment behavior.
`PAL3_SCRIPT_LOCALS_ORACLE` checks the owned defaults/assignment snapshots.
Generic operand-reference support in other opcodes and native multi-instance
scheduling remain separate prerequisites, not implied by this Let-specific port.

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
PAL3A retains its previous shared accumulator and reset behavior.
`PAL3_SCRIPT_CONDITIONS_ORACLE` checks the owned accumulator traces. These
controls use equality of literal 0/1 values, not ordered-comparison signedness
or generic reference-operand parity; full native instance scheduling is still
not enabled.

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
| `world_map_open`     | Always `false` (PAL3 has no world map)                      |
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
| `POST /v1/save`                       | **Supported**      | Checked `PersistentState::try_save`; **409** while loading or running an SCE script |
| `POST /v1/load`                       | **Supported**      | Rebuilds the `AdventureDirector` from the slot (PAL3 has no in-place restore, so the menu/in-game auto-route resolves to the same fresh boot) |
| `GET  /v1/script/globals`             | **Supported**      | Dense window over `PersistentState::get_global(i16)` |
| `POST /v1/menu/new_game` / `/v1/menu/exit` | **Supported** | Routed through `Pal3Service`; `--pal3 --agent-port` must have been the launch flag so the asset path is known |
| `POST /v1/menu/status`                | **Supported**      | Body `{ "open": bool }`. Opens/closes the in-game character-status (状态) menu overlay (the avatar-click screen) without forging a click. Requires an active director; takes visible effect on the next idle (player-control) frame |
| `POST /v1/script/eval`                | **not_implemented**| PAL3 has no AngelScript VM |
| `POST /v1/script/trace/*`             | **not_implemented**| No `SceVm` trace adapter yet |
| `GET  /v1/scene/triggers` / `objects` | **not_implemented**| Deferred — PAL3 enumerates triggers as SCE proc entries, not EVF |
| `POST /v1/scene/fire_trigger`         | **not_implemented**| Deferred — will route to `SceVm::call_proc_by_name` |
| `POST /v1/object/interact`            | **not_implemented**| PAL3 has no GOB `research_function` analog |
| `POST /v1/world_map/choose`           | **not_implemented**| PAL3 has no world-map prompt |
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
bootstrap** runtimes (one Lua VM, one hardcoded intro scene, no start
menu / save-load / battle). Endpoints with no counterpart in those
runtimes return HTTP 501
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

### Supported endpoints (PAL5 and SWD5)

The SWD5 column applies identically to `--swd5`, `--swdhc` and
`--swdcf`: all three share one Lua game layer
(`OpenSWD5Director` + `SWD5Context`) and therefore one dispatcher
(`shared::openswd5::agent`). Only the asset loader differs.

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
| save/load, `/v1/menu/*`, `/v1/load`   | **not_implemented** | Single bootstrap script — no persistence or mode graph yet |
| `/v1/dialog/choose`, `/v1/world_map/choose` | **not_implemented** | No structured choice / world-map prompt |
| `/v1/scene/triggers` / `fire_trigger` | **not_implemented** | SWD5 maps carry no EVF-equivalent trigger volumes; the Lua script drives all transitions |
| `/v1/scene/objects`, `/v1/object/interact` | **not_implemented** | SWD5 has **no role/actor entities** (see below) |
| `/v1/script/trace/*`                  | **not_implemented** | No trace adapter for the Lua VM yet |

> **Why SWD5 has no role endpoints.** The SWD5-family game layer never
> creates actor entities: `chang_role_map`, `set_motion`, `set_walks`
> and `set_role_face_motion` are empty stubs in
> `shared/src/openswd5/scripting.rs`, and `Swd5Scene` holds only the map
> DFF plus a camera. There is consequently no player position to report
> or teleport to and no NPC list to enumerate. These endpoints are
> blocked on game-layer role loading, not on the agent surface.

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

