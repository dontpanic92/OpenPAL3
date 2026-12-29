//! Wire protocol for the agent server.
//!
//! All commands and responses use serde's external-tag layout so the
//! JSON stays self-describing without depending on `#[serde(tag = …)]`
//! gymnastics. The transport layer maps each HTTP route directly to a
//! constructor and back; clients that prefer JSON-RPC over a single
//! `POST /v1/rpc` can send `{"command": <AgentCommand>}` and read back
//! the matching `AgentResponse`.
//!
//! ## Stability
//!
//! The enum is `#[non_exhaustive]` so new commands can land in minor
//! releases without breaking clients that match on `_`. Field names
//! are part of the public contract — rename via `#[serde(rename = …)]`
//! if the Rust identifier needs to change.

use serde::{Deserialize, Serialize};

/// Top-level agent command. One per request.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", content = "params", rename_all = "snake_case")]
#[non_exhaustive]
pub enum AgentCommand {
    /// Read the current game state snapshot.
    GetState,
    InspectUi,
    HighlightUi(UiHighlightParams),
    GetActorPoses,
    SetCaptureProducerIndex(DebugCameraParams),
    /// Inject a key event into the synthetic input bridge.
    KeyInput(KeyInputParams),
    /// Set an axis state (e.g. gamepad stick) into the synthetic
    /// input bridge.
    AxisInput(AxisInputParams),
    /// App-local UI mouse input; coordinates are screenshot pixels.
    MouseInput(MouseInputParams),
    /// Teleport a player slot to an absolute world position.
    TeleportPlayer(TeleportParams),
    /// Advance the currently open dialog box (equivalent to pressing
    /// the dialog-advance key).
    AdvanceDialog,
    /// Pause the game loop. While paused, [`StepTime`] is the only way
    /// to make progress.
    PauseTime,
    /// Resume the game loop at the platform's real frame rate.
    ResumeTime,
    /// Advance the game N fixed-step frames. Only valid when paused.
    StepTime(StepTimeParams),
    /// Toggle plot fast-forward (skips scripted waits).
    FastForward(FastForwardParams),
    /// Save the current game state to the given slot.
    SaveSlot(SlotParams),
    /// Load a previously saved game state from the given slot.
    ///
    /// This is the single public load command (`POST /v1/load`). It
    /// auto-routes per the active mode: when a playthrough is live the
    /// game restores it **in-place**; when at the start menu the
    /// dispatcher boots a **fresh** director from the slot (equivalent to
    /// the internal [`Self::EnterLoadGame`] intent).
    LoadSlot(SlotParams),
    /// Read a slice of the ring-buffered log.
    LogTail(LogTailParams),
    /// Capture a PNG screenshot of the current framebuffer.
    Screenshot,
    /// Invoke a whitelisted `gi*` script function with literal args.
    ScriptEval(ScriptEvalParams),
    /// List the EVF event triggers for the currently loaded block,
    /// with their handler function names and world-space bounding
    /// boxes. Lets an automation driver answer "what scripted
    /// transitions exist right here?" without re-parsing EVF.
    GetSceneTriggers,
    /// List the GOB objects and NPCs for the currently loaded block,
    /// including the per-object `research_function` (the script fired
    /// by an "Examine" action). The complement of [`Self::GetSceneTriggers`]
    /// — between the two an agent has every plot-pushing surface in
    /// the current block.
    GetSceneObjects,
    /// Read a (windowed) slice of the AngelScript shared globals.
    /// Story-plot flags live here; diffing this between actions is
    /// the canonical "did the plot advance?" signal.
    GetScriptGlobals(ScriptGlobalsParams),
    /// Fire an EVF trigger by name as if the leader had walked into
    /// it: routes through the same `set_function_by_name2` path the
    /// engine uses on a real trigger collision.
    ///
    /// Accepts both the legacy `{name}` body and the richer
    /// [`FireTriggerParams`] shape with optional `wait_until_idle` /
    /// `collect_trace` / `timeout_ms` fields. The two are
    /// JSON-compatible thanks to `#[serde(default)]` on the new
    /// fields.
    FireSceneTrigger(FireTriggerParams),
    /// Fire a GOB entry's `research_function` as if the player had
    /// pressed "Examine" on it. Returns `bad_request {no_handler}`
    /// when the entry has no examine callback.
    InteractObject(NameParams),
    /// Start capturing the AngelScript VM execution trace into the
    /// agent-server ring buffer. Idempotent — re-calling while
    /// already capturing keeps the existing buffer.
    TraceStart(TraceStartParams),
    /// Stop capturing. Already-buffered events remain drainable via
    /// [`Self::TraceDrain`] until they are evicted or the buffer is
    /// reset by another [`Self::TraceStart`].
    TraceStop,
    /// Read a windowed slice of buffered trace events with
    /// `seq > after_seq`. Mirrors the [`LogTail`](Self::LogTail)
    /// pattern: the response carries a `next_seq` cursor and a
    /// `dropped` flag that warns when records were evicted before
    /// the caller polled.
    TraceDrain(TraceDrainParams),
    /// Buffer a choice index for the script dialog. The selection
    /// dialog consumes the buffered input while polling for an answer,
    /// not when the script reads the result.
    ChooseDialog(DialogChooseParams),
    /// Buffer a `(scene, block)` destination for the next
    /// `giShowWorldMap` continuation tick. Surfaced via
    /// `/v1/state.world_map_open`; while open, the script is
    /// suspended in a `Yield` and will not idle until a choice is
    /// supplied. Consumed on the next continuation tick.
    ChooseWorldMap(WorldMapChooseParams),
    /// Snapshot every `radiance::perf` metric tracked on the game
    /// thread (timings, counters, gauges). Returned as a flat
    /// `Vec<{name, kind, …}>`; the agent then diffs successive
    /// snapshots to derive per-window rates. Always callable even
    /// when `OPENPAL3_PERF` is disabled at boot (returns an empty
    /// list in that case so callers don't have to special-case
    /// the disabled path).
    GetPerfMetrics,

    /// Start a fresh story playthrough (New Game) — replaces the active
    /// director with the PAL4 story director. Handled by the app-lifetime
    /// dispatcher (which owns the `SceneManager`); works from the start
    /// menu or as a restart from story.
    EnterNewGame,

    /// Internal "fresh-boot from save slot" intent. Like
    /// [`Self::EnterNewGame`] but boots directly into save `slot`.
    ///
    /// No longer has a dedicated HTTP route: `POST /v1/load`
    /// ([`Self::LoadSlot`]) maps onto this intent automatically when it
    /// is issued at the start menu. Retained as a variant so the
    /// per-game dispatchers can express the fresh-boot path internally.
    EnterLoadGame(SlotParams),

    /// Quit the application.
    ExitGame,

    /// Enable / disable the free-fly debug camera. While enabled the
    /// plot is frozen (the script VM and scripted camera stop
    /// advancing) so the scene can be inspected and the camera posed
    /// arbitrarily. Generic across games; currently dispatched only by
    /// PAL5.
    SetDebugCamera(DebugCameraParams),

    /// Place the scene camera at an absolute eye position looking at an
    /// absolute target point. Stable only while the debug camera is
    /// enabled (plot frozen); otherwise scripted camera commands may
    /// overwrite the pose on the next frame. Generic across games;
    /// currently dispatched only by PAL5.
    SetCamera(CameraPoseParams),

    /// PAL3: open or close the in-game character-status (状态) menu
    /// overlay. Lets an automation driver pop the menu (for screenshots
    /// / assertions) without forging a synthetic avatar click. Requires
    /// an active adventure director with the player in control.
    SetStatusMenu(StatusMenuParams),

    /// Inspect live combat state (active phase, combatants, ATB, settlement).
    GetCombatState,

    /// Start a PAL4 combat encounter directly from automation.
    StartCombat(CombatStartParams),

    /// Issue a combat command (`attack`/`magic`/`stunt`/`item`/`defend`/`flee`/`auto`/`quick`/`dismiss`).
    CombatAction(CombatActionParams),
}

/// Top-level agent response. Mirrors [`AgentCommand`] roughly but with
/// payload variants that carry returned data.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", content = "data", rename_all = "snake_case")]
#[non_exhaustive]
pub enum AgentResponse {
    /// Generic acknowledgement with no payload.
    Ok,
    /// State snapshot reply.
    State(StateSnapshot),
    UiInspection(serde_json::Value),
    ActorPoses(ActorPosesSnapshot),
    /// Log-tail reply.
    Log(LogTailResponse),
    /// Screenshot reply: PNG bytes encoded as base64.
    Screenshot(ScreenshotResponse),
    /// Result of [`AgentCommand::ScriptEval`].
    Script(ScriptEvalResponse),
    /// Snapshot reply for [`AgentCommand::GetSceneTriggers`].
    SceneTriggers(SceneTriggersResponse),
    /// Snapshot reply for [`AgentCommand::GetSceneObjects`].
    SceneObjects(SceneObjectsResponse),
    /// Snapshot reply for [`AgentCommand::GetScriptGlobals`].
    ScriptGlobals(ScriptGlobalsResponse),
    /// Reply for [`AgentCommand::FireSceneTrigger`] when the caller
    /// asked for `wait_until_idle` / `collect_trace`. Legacy plain
    /// fire-and-return calls still resolve to [`Self::Ok`].
    FireTrigger(FireTriggerResponse),
    /// Snapshot reply for [`AgentCommand::TraceDrain`].
    TraceDrain(TraceDrainResponse),
    /// Snapshot reply for [`AgentCommand::GetPerfMetrics`].
    PerfMetrics(PerfMetricsResponse),
    /// Snapshot reply for [`AgentCommand::GetCombatState`].
    CombatState(serde_json::Value),
    /// Operation failed.
    Error(AgentError),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum UiHighlightParams {
    Set {
        layer: String,
        id: u32,
        #[serde(default)]
        tree_index: Option<usize>,
    },
    Clear,
}

/// Parameters for `POST /v1/combat/start`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CombatStartParams {
    #[serde(default)]
    pub scene: Option<String>,
    #[serde(default)]
    pub monsters: Vec<i32>,
    #[serde(default)]
    pub bgm: Option<String>,
    #[serde(default)]
    pub allow_flee: Option<bool>,
    #[serde(default)]
    pub auto_fight: Option<bool>,
    #[serde(default)]
    pub seed: Option<u64>,
}

/// Parameters for `POST /v1/combat/command`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CombatActionParams {
    /// One of `"attack"`, `"magic"`, `"stunt"`, `"item"`, `"defend"`,
    /// `"flee"`, `"auto"`, `"quick"`, `"dismiss"`.
    pub action: String,
    #[serde(default)]
    pub actor_id: Option<u32>,
    #[serde(default)]
    pub target_id: Option<u32>,
    /// Magic ID, Stunt ID, or Property/Item ID for `"magic"` / `"stunt"` / `"item"`.
    #[serde(default)]
    pub id: Option<i32>,
}

/// Single key event with edge semantics.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct KeyInputParams {
    /// Key name. Case-insensitive; e.g. `"F"`, `"Up"`, `"Space"`. The
    /// list of recognized names is `radiance::input::Key` minus
    /// `Unknown`.
    pub key: String,
    pub action: KeyAction,
}

/// What to do with the synthetic key for the next frame.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum KeyAction {
    /// Begin a hold: future frames see `is_down = true` until [`Up`].
    Down,
    /// End a hold: clears `is_down`.
    Up,
    /// One-frame tap: emits `pressed` for the next frame and `released`
    /// the frame after.
    Tap,
}

/// Axis push (e.g. left stick).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AxisInputParams {
    /// Axis name (e.g. `"LeftStickX"`).
    pub axis: String,
    /// Value in the canonical [-1.0, 1.0] range.
    pub value: f32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MouseInputParams {
    pub action: MouseAction,
    #[serde(default)]
    pub button: MouseButton,
    /// Absolute screenshot-pixel position; x/y must be supplied together.
    pub x: Option<f32>,
    pub y: Option<f32>,
    #[serde(default)]
    pub delta_x: f32,
    #[serde(default)]
    pub delta_y: f32,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum MouseAction {
    Move,
    Down,
    Up,
    Click,
    Scroll,
    Reset,
}

#[derive(Debug, Default, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum MouseButton {
    #[default]
    Left,
    Right,
    Middle,
    Extra1,
    Extra2,
}

/// Absolute teleport for the given player slot (`0..PLAYER_COUNT`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TeleportParams {
    pub player: i32,
    pub pos: [f32; 3],
}

/// Toggle for the free-fly debug camera (plot freeze).
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct DebugCameraParams {
    pub enabled: bool,
}

/// Absolute camera pose: eye position + look-at target point, both in
/// world space.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct CameraPoseParams {
    /// Camera eye position `[x, y, z]`.
    pub eye: [f32; 3],
    /// World-space point the camera looks at `[x, y, z]`.
    pub target: [f32; 3],
}

/// Fixed-step tick request.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StepTimeParams {
    /// Number of frames to advance.
    pub frames: u32,
    /// Per-frame delta in seconds. `None` defaults to 1/60.
    #[serde(default)]
    pub dt: Option<f32>,
}

/// `fast_forward` toggle.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct FastForwardParams {
    pub on: bool,
}

/// `set_status_menu` toggle. PAL3-specific: open/close the in-game
/// character-status (状态) menu overlay.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct StatusMenuParams {
    pub open: bool,
}

/// Slot index. Matches the existing `Pal4PersistentState::save` shape.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct SlotParams {
    pub slot: i32,
}

/// Log-tail query.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct LogTailParams {
    /// Return only records with `seq > after_seq`. Defaults to 0.
    #[serde(default)]
    pub after_seq: u64,
    /// Hard cap on returned records. Defaults to 256.
    #[serde(default)]
    pub n: Option<usize>,
}

/// Log-tail reply.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LogTailResponse {
    /// One past the last returned `seq` (== monotonic sink counter).
    /// Clients pass this back as the next `after_seq`.
    pub next_seq: u64,
    /// Set when the sink wrapped past unread records; clients should
    /// surface a "log records dropped" warning if true.
    pub dropped: bool,
    pub records: Vec<LogRecordPayload>,
}

/// JSON shape of a single buffered log record.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LogRecordPayload {
    pub seq: u64,
    /// ISO-8601 timestamp (UTC). Optional because we don't pull a
    /// `time` crate just for the agent server — the `transport` layer
    /// fills this in when available.
    #[serde(default)]
    pub ts: Option<String>,
    /// `"error" | "warn" | "info" | "debug" | "trace"`.
    pub level: String,
    pub target: String,
    pub msg: String,
}

/// Screenshot payload.
///
/// The raw RGBA bytes are carried through serde-skipped fields so the
/// dispatcher can hand them to the transport thread without paying for
/// JSON serialization of a large `Vec<u8>`. The transport detects this
/// variant and emits a binary `image/png` response directly.
///
/// JSON consumers (tests, generic clients) still see the metadata stub
/// — `width`, `height`, and an `encoded: false` marker indicating that
/// the bytes were stripped during serialization.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ScreenshotResponse {
    pub width: u32,
    pub height: u32,
    /// `true` when the payload would have carried image bytes (the
    /// transport will have already emitted them in a separate binary
    /// response). Always `false` over the wire because the bytes
    /// themselves are not part of the JSON.
    #[serde(default)]
    pub encoded: bool,
    /// Raw RGBA8 pixels in row-major order. Skipped during
    /// serialization — see the struct docs.
    #[serde(skip)]
    pub rgba: Vec<u8>,
}

/// Whitelisted script invocation.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScriptEvalParams {
    /// Function name, e.g. `"giAddMoney"`. Must match the
    /// session's allow-list.
    pub function: String,
    /// Literal positional arguments. Each value must be a JSON
    /// `number` or `string`; the session adapter converts to the
    /// AngelScript stack types.
    #[serde(default)]
    pub args: Vec<serde_json::Value>,
}

/// Script invocation reply: the function name and any returned value
/// (the legacy `gi*` ABI has at most one return).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScriptEvalResponse {
    pub function: String,
    #[serde(default)]
    pub result: Option<serde_json::Value>,
}

/// State snapshot returned by `/v1/state`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct StateSnapshot {
    /// Monotonic frame counter. May advance while simulation is paused.
    pub frame: u64,
    pub scene: String,
    pub block: String,
    pub leader: i32,
    pub leader_pos: [f32; 3],
    pub party: Vec<PartyMember>,
    pub money: i32,
    pub quest_percentage: i32,
    pub dialog: DialogSnapshot,
    pub fast_forward: bool,
    pub paused: bool,
    /// Fixed steps still queued, when reported by the active game.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_steps: Option<u32>,
    /// `None` when no script is currently executing.
    pub current_script_fn: Option<String>,
    /// `true` while the AngelScript VM has a call on its stack
    /// (typically a cutscene / event handler). Stays `true` across
    /// `Yield` waits where [`Self::current_script_fn`] may not be
    /// observable. External drivers should treat `script_running` as
    /// the authoritative "engine is busy with a scripted sequence"
    /// signal.
    #[serde(default)]
    pub script_running: bool,
    /// `true` while a `play_movie()` call is driving the video
    /// player. Set independently of `script_running` so agents can
    /// distinguish "movie cutscene" from "scripted dialogue".
    #[serde(default)]
    pub movie_playing: bool,
    pub fps: f32,
    pub dt: f32,
    /// Player inventory as `{id, count}` pairs, sorted by `id`
    /// for deterministic rendering. Empty `Vec` is the canonical
    /// "no items" state, not a missing field.
    #[serde(default)]
    pub inventory: Vec<InventoryEntry>,
    /// `true` while a `giShowWorldMap` continuation is waiting for
    /// a destination pick. When `true`, `script_running` will also
    /// be `true` (the VM is suspended in the Yield) — fire
    /// [`AgentCommand::ChooseWorldMap`] to unblock. While the map
    /// is open the engine accepts no other trigger fires until the
    /// continuation completes.
    #[serde(default)]
    pub world_map_open: bool,
    /// PAL4 gameplay menu: 0=status, 1=inventory, 2=equipment; None=closed.
    #[serde(default)]
    pub menu_tab: Option<i32>,
    /// `true` while the free-fly debug camera is enabled (plot frozen).
    #[serde(default)]
    pub debug_camera: bool,
    /// Current camera eye position `[x, y, z]` in world space.
    #[serde(default)]
    pub camera_eye: [f32; 3],
    /// Current camera look-at target `[x, y, z]` in world space.
    #[serde(default)]
    pub camera_target: [f32; 3],
    /// PAL4 leader's last leap-volume contact/exit result; not a takeoff signal.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub leap_zone_contact: Option<bool>,
}

/// Actor pose evidence captured on one paused game-thread frame.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActorPosesSnapshot {
    pub frame: u64,
    pub scene: String,
    pub actors: Vec<ActorPose>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shushan_recovery_replay: Option<ShushanRecoveryReplay>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub shushan_recovery_particles: Vec<ShushanRecoveryParticle>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub shushan_map_sprites: Vec<ShushanMapSpriteSource>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub shushan_map_rigids: Vec<ShushanMapRigidSource>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub shushan_skin_packets: Vec<ShushanSkinPacket>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ShushanSkinPacket {
    pub actor_id: i32,
    pub role_id: i32,
    pub lead_atomic: usize,
    pub flags: u32,
    pub point: [f32; 3],
    pub distance: f32,
    pub immediate_atomics: Vec<usize>,
    pub replay_atomics: Vec<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ShushanMapRigidSource {
    pub record_index: usize,
    pub node_id: u32,
    pub role_id: u32,
    pub loaded: bool,
    pub meshes: Vec<ShushanMapRigidMesh>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ShushanMapRigidMesh {
    pub frame_origin: [f32; 3],
    pub sphere: Option<RigidSortSphere>,
    pub distance: Option<f32>,
    pub main_transparent_draws: Vec<CapturedBucketDraw>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ShushanMapSpriteSource {
    pub record_index: usize,
    pub attachment_index: usize,
    pub node_id: u32,
    pub role_id: u32,
    pub particle_id: u32,
    pub appends: Option<bool>,
    pub emitter: Option<ShushanMapSprite>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ShushanMapSprite {
    pub origin: [f32; 3],
    pub live_particles: usize,
    pub visible: bool,
    pub distance: Option<f32>,
    pub main_transparent_draws: Vec<usize>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub main_draws: Vec<ShushanParticleDraw>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cull_sample: Option<ShushanParticleCullSample>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ShushanRecoveryParticle {
    pub particle_id: u16,
    pub origin: [f32; 3],
    pub visible: bool,
    pub emitting: bool,
    pub live_particles: usize,
    pub main_draws: Vec<ShushanParticleDraw>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cull_sample: Option<ShushanParticleCullSample>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ShushanParticleCullSample {
    pub world_bounds: ([f32; 3], [f32; 3]),
    pub intersects_main_frustum: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ShushanParticleDraw {
    pub bucket: String,
    pub bucket_index: usize,
    pub index_count: u32,
    pub material_blend: String,
    pub material_depth: String,
    pub material_cull: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ShushanRecoveryReplay {
    pub eye: [f32; 3],
    pub arrivals: Vec<ShushanRecoveryArrival>,
    pub replay: Vec<usize>,
    pub main_transparent_survivors: Vec<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ShushanRecoveryArrival {
    pub model_id: u16,
    pub atomic_index: usize,
    pub world_center: [f32; 3],
    pub distance: f32,
    pub flags: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub main_transparent_draws: Vec<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActorPose {
    pub kind: String,
    pub id: i32,
    pub model_id: Option<i32>,
    pub animation_id: Option<i32>,
    pub animation_state: Option<String>,
    pub animation_tick: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pose_structure: Option<ActorPoseStructure>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pose_work: Option<ActorPoseWork>,
    pub root: PoseNode,
    pub bones: Vec<PoseNode>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skin_clumps: Vec<ActorSkinClump>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ActorPoseStructure {
    pub frame_driven: bool,
    pub compact_ticks: bool,
    pub compact_publication: bool,
    pub mirrored_frames: usize,
    pub mirrored_frames_with_dependents: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ActorPoseWork {
    pub capture_id: u64,
    pub tick_calls: u64,
    pub tick_ns: u64,
    pub publication_calls: u64,
    pub publication_ns: u64,
    #[serde(default)]
    pub projectile_socket_reads: u64,
    #[serde(default)]
    pub light_anchor_reads: u64,
    #[serde(default)]
    pub palette_refresh_calls: u64,
    #[serde(default)]
    pub palette_refresh_ns: u64,
    #[serde(default)]
    pub palette_all_hit_calls: u64,
    #[serde(default)]
    pub palette_all_hit_ns: u64,
    #[serde(default)]
    pub palette_all_hit_joint_visits: u64,
    #[serde(default)]
    pub palette_joint_visits: u64,
    #[serde(default)]
    pub palette_matrices_built: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActorSkinClump {
    pub dff_clump_index: usize,
    pub atomics: Vec<ActorSkinAtomic>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub placement_inputs: Option<SkinClumpPlacementInputs>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SkinClumpPlacementInputs {
    pub container_local: Option<[[f32; 4]; 4]>,
    /// Whether the container is the captured actor itself; null if unavailable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub container_is_actor: Option<bool>,
    pub modelling_root: Option<SkinClumpRootInputs>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SkinClumpRootInputs {
    pub frame_index: usize,
    pub authored_local: [[f32; 4]; 4],
    pub current_local: Option<[[f32; 4]; 4]>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActorSkinAtomic {
    pub has_skin_geometry: bool,
    pub authored_flags: u32,
    #[serde(default)]
    pub authored_secondary_flags: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_material_matfx: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SkinDrawSource {
    /// Index into this actor's `skin_clumps`, not the DFF's clump ordinal.
    pub clump_instance: usize,
    pub atomic_index: usize,
    pub frame_index: u32,
    pub geometry_index: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CapturedBucketDraw {
    pub bucket_index: usize,
    pub object_index: usize,
    /// Camera-distance input before sort policy, not the complete sort key.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub camera_distance_sq: Option<f32>,
    /// Candidate AABB for this bucket, when available. Not a packet sort point.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub world_bounds: Option<([f32; 3], [f32; 3])>,
    /// Whether a deferred mirror row came from the mirror-only staging list.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mirror_only: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CapturedPlanarDraw {
    pub draw_index: usize,
    pub object_index: usize,
    pub list: String,
    pub index_count: u32,
    pub material_blend: String,
    pub material_depth: String,
    pub split_tail: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RigidSortSphere {
    pub local_center: [f32; 3],
    pub world_center: [f32; 3],
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<RigidAtomicSource>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RigidAtomicSource {
    pub clump_index: usize,
    pub atomic_index: usize,
    pub frame_index: u32,
    pub geometry_index: u32,
    pub authored_flags: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub authored_secondary_flags: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PoseNode {
    pub name: String,
    pub visible: bool,
    pub enabled: bool,
    pub world: [[f32; 4]; 4],
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skin_source: Option<SkinDrawSource>,
    /// Mesh sphere transformed before frustum admission, not a queued submission.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rigid_sort_sphere: Option<RigidSortSphere>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub main_opaque_draws: Vec<CapturedBucketDraw>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub main_cutout_draws: Vec<CapturedBucketDraw>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub main_transparent_draws: Vec<CapturedBucketDraw>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mirror_deferred_skin_draws: Vec<CapturedBucketDraw>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub planar_mirror_draws: Vec<CapturedPlanarDraw>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub in_other_mirror_bucket: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub in_shadow_bucket: bool,
    pub children: Vec<PoseNode>,
}

/// One inventory line item in [`StateSnapshot::inventory`].
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
pub struct InventoryEntry {
    /// Equipment / item ID — the same value the script-side
    /// `giAddEquip` / `giHasEquip` family of sysfns operate on.
    pub id: i32,
    /// Number of copies held. Always `> 0`; entries with `0` count
    /// are pruned at snapshot time.
    pub count: i32,
}

/// Per-party-member subset of [`StateSnapshot`].
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PartyMember {
    /// Slot index (0..PLAYER_COUNT).
    pub slot: usize,
    pub level: i32,
    pub hp: i32,
    pub max_hp: i32,
    pub mp: i32,
    pub max_mp: i32,
    pub in_team: bool,
}

/// Current dialog state.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DialogSnapshot {
    pub open: bool,
    pub text: String,
    /// `"left"`, `"right"`, or `""` when no avatar.
    pub avatar: String,
    /// Items queued for the next select-dialog (`giSelectDialogAddItem`).
    /// Empty `Vec` is the canonical "no choices available" state.
    /// The planner picks one via `POST /v1/dialog/choose {index}`.
    #[serde(default)]
    pub choices: Vec<String>,
}

/// Error envelope. Used both as a JSON body and to choose the HTTP
/// status code in `transport`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentError {
    pub kind: AgentErrorKind,
    pub message: String,
}

/// Coarse error category.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AgentErrorKind {
    /// Bad payload (parse error, unknown key name, …). Maps to HTTP 400.
    BadRequest,
    /// Valid command but rejected because of game state (e.g. step
    /// while running). Maps to HTTP 409.
    Conflict,
    /// Feature explicitly not implemented for the active session
    /// (e.g. screenshot in headless mode). Maps to HTTP 501.
    NotImplemented,
    /// Authorization rejected. Maps to HTTP 401.
    Unauthorized,
    /// Anything else. Maps to HTTP 500.
    Internal,
}

/// Generic `{ "name": "…" }` payload used by direct-fire commands
/// (kept for backward compatibility / [`AgentCommand::InteractObject`]).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NameParams {
    pub name: String,
}

/// Default wait (ms) applied to `fire_trigger { wait_until_idle }`
/// when the caller doesn't pass `timeout_ms`.
pub const DEFAULT_FIRE_TIMEOUT_MS: u64 = 5_000;

/// Hard cap (ms) on `fire_trigger { wait_until_idle, timeout_ms }`.
/// PAL4 cutscenes routinely chain dozens of `giPlayerDoAction` /
/// `giPlayerEndAction` pairs and can exceed two minutes of game clock
/// even with fast-forward, so the cap is deliberately generous. The
/// transport derives its per-request HTTP reply timeout from the same
/// number (see `transport::reply_timeout_for`), which is why the
/// constant lives here rather than in the game-side director.
pub const MAX_FIRE_TIMEOUT_MS: u64 = 180_000;

/// Body shape accepted by `POST /v1/scene/fire_trigger`. Strict
/// superset of [`NameParams`]: a JSON `{ "name": "X" }` body parses
/// into this with the new fields defaulted, so older clients still
/// work unchanged.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FireTriggerParams {
    pub name: String,
    /// When `true`, the director defers the response until the VM
    /// becomes idle (`script_running == false` for the
    /// `idle_settle_frames` window) or until `timeout_ms` elapses.
    /// Solves the gdiff race described in `generated/issues.md` A1
    /// — the planner can read globals / scene state in the reply
    /// frame and know the fire has fully settled.
    #[serde(default)]
    pub wait_until_idle: bool,
    /// When `true` (and `wait_until_idle` is set), the response also
    /// carries the trace-ring cursor range produced by the fire so
    /// callers can drain just this fire's events.
    #[serde(default)]
    pub collect_trace: bool,
    /// Maximum wait when `wait_until_idle` is set. Defaults to
    /// [`DEFAULT_FIRE_TIMEOUT_MS`]; capped at [`MAX_FIRE_TIMEOUT_MS`]
    /// server-side.
    #[serde(default)]
    pub timeout_ms: Option<u64>,
}

impl FireTriggerParams {
    /// Effective game-side settle deadline for this fire, clamped to
    /// [`MAX_FIRE_TIMEOUT_MS`]. Returns `None` when the caller didn't
    /// ask to wait (legacy fire-and-return).
    pub fn settle_timeout_ms(&self) -> Option<u64> {
        if !self.wait_until_idle {
            return None;
        }
        Some(
            self.timeout_ms
                .unwrap_or(DEFAULT_FIRE_TIMEOUT_MS)
                .min(MAX_FIRE_TIMEOUT_MS),
        )
    }
}

impl From<NameParams> for FireTriggerParams {
    fn from(p: NameParams) -> Self {
        Self {
            name: p.name,
            wait_until_idle: false,
            collect_trace: false,
            timeout_ms: None,
        }
    }
}

/// Reply for [`AgentCommand::FireSceneTrigger`] with
/// `wait_until_idle = true`. The legacy plain-fire path still
/// returns [`AgentResponse::Ok`].
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct FireTriggerResponse {
    /// The name that was fired (echoed for client correlation).
    pub name: String,
    /// `true` when the VM became idle on its own within the
    /// timeout; `false` when the timeout elapsed and the fire is
    /// still in progress (the response is still safe to read — it
    /// just means the trace may grow further).
    pub settled: bool,
    /// Lowest trace-ring `seq` produced by this fire (the cursor
    /// the planner should pass as `after_seq` to
    /// `/v1/script/trace/drain` to read only this fire's events).
    /// `None` when `collect_trace` was not requested or no trace
    /// sink was capturing.
    #[serde(default)]
    pub trace_seq_start: Option<u64>,
    /// Highest trace-ring `seq` produced so far (exclusive upper
    /// bound). `None` under the same conditions as
    /// [`Self::trace_seq_start`].
    #[serde(default)]
    pub trace_seq_end: Option<u64>,
    /// Number of game-thread frames the dispatcher waited before
    /// returning. Useful for diagnosing long-running fires.
    pub waited_frames: u32,
    /// Name of the script function the VM is currently executing,
    /// or `None` if idle.
    #[serde(default)]
    pub current_script_fn: Option<String>,
}

/// Optional window over the global-variable array.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
pub struct ScriptGlobalsParams {
    /// First index to include (default 0).
    #[serde(default)]
    pub start: usize,
    /// Hard cap on returned slots. `None` returns everything from
    /// `start` to the end.
    #[serde(default)]
    pub limit: Option<usize>,
}

/// One EVF trigger.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TriggerEntry {
    /// EVF-side trigger name (e.g. `"ev01"`).
    pub name: String,
    /// Script function fired on collision.
    pub function: String,
    /// World-space centroid (mean of the vertex centers).
    pub center: [f32; 3],
    /// World-space half-extents derived from the vertex AABB.
    pub half_size: [f32; 3],
    /// `"box"` for 8-vertex triggers, `"plane"` for 4-vertex, `"other"`
    /// for the few EVF entries the engine itself skips. Agents
    /// should generally ignore `"other"` triggers — the live engine
    /// doesn't build collision for them.
    pub shape: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SceneTriggersResponse {
    pub scene: String,
    pub block: String,
    pub triggers: Vec<TriggerEntry>,
}

/// One NPC entry (loaded from `*.npc`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NpcEntry {
    /// Logical NPC name (the key scripts pass to `giSetNpcVisible`).
    pub name: String,
    /// Live world-space position of the NPC entity. Reflects script
    /// teleports / animations rather than the load-time position.
    pub position: [f32; 3],
    /// `true` while the entity is visible (live, not just default).
    pub visible: bool,
    /// Talk handler from `npcInfo.npc` (`script_function`), or empty
    /// when the NPC can't be talked to. Fire it with
    /// `POST /v1/object/interact`.
    #[serde(default)]
    pub talk_function: String,
}

/// One GOB object entry.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ObjectEntry {
    /// Logical object name (the key scripts pass to
    /// `giSetObjectVisible`).
    pub name: String,
    /// Coarse object kind (`generic`/`action`/`get_item`/…) from
    /// `GobObjectType::name`, or `"unknown"`.
    pub kind: String,
    /// Live world-space position of the object entity.
    pub position: [f32; 3],
    /// `true` while the entity is currently visible.
    pub visible: bool,
    /// Native activation, independent of rendering visibility.
    pub active: bool,
    /// Script function called on "Examine", or empty string if the
    /// entry has no interaction handler.
    pub research_function: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SceneObjectsResponse {
    pub scene: String,
    pub block: String,
    pub npcs: Vec<NpcEntry>,
    pub objects: Vec<ObjectEntry>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ScriptGlobalsResponse {
    /// Total length of the underlying global array (independent of
    /// `start`/`limit` window). Lets clients detect a size change
    /// (e.g. after a module reload).
    pub len: usize,
    /// Index of the first returned slot.
    pub start: usize,
    /// Returned slots; `globals[i]` corresponds to global index
    /// `start + i`.
    pub globals: Vec<u32>,
    /// Name-keyed globals, used by games whose script VM has a named
    /// global table rather than PAL3/PAL4's flat index array (the
    /// SWD5 family's Lua 5.0 VM). Sorted by `name` and windowed by
    /// the same `start` / `limit` parameters as [`Self::globals`].
    ///
    /// Games that populate [`Self::globals`] leave this empty and
    /// vice-versa; the field is `#[serde(default)]` so existing
    /// index-based clients are unaffected.
    #[serde(default)]
    pub named: Vec<NamedGlobal>,
}

/// One name-keyed script global in [`ScriptGlobalsResponse::named`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NamedGlobal {
    /// Global variable name as it appears in the script's global table.
    pub name: String,
    /// Marshalled value. Numbers, strings and booleans round-trip as
    /// the corresponding JSON types; `nil` becomes `null`. Values the
    /// bridge refuses to walk (functions, tables, userdata) are
    /// reported as a type-tag string such as `"<function>"`.
    pub value: serde_json::Value,
}

impl AgentError {
    pub fn bad_request(msg: impl Into<String>) -> Self {
        Self {
            kind: AgentErrorKind::BadRequest,
            message: msg.into(),
        }
    }

    pub fn conflict(msg: impl Into<String>) -> Self {
        Self {
            kind: AgentErrorKind::Conflict,
            message: msg.into(),
        }
    }

    pub fn not_implemented(msg: impl Into<String>) -> Self {
        Self {
            kind: AgentErrorKind::NotImplemented,
            message: msg.into(),
        }
    }

    pub fn unauthorized(msg: impl Into<String>) -> Self {
        Self {
            kind: AgentErrorKind::Unauthorized,
            message: msg.into(),
        }
    }

    pub fn internal(msg: impl Into<String>) -> Self {
        Self {
            kind: AgentErrorKind::Internal,
            message: msg.into(),
        }
    }
}

impl AgentResponse {
    pub fn err(err: AgentError) -> Self {
        Self::Error(err)
    }
}

// ---- trace types --------------------------------------------------------
//
// Mirrors the VM-side `TraceEvent` from
// `yaobow/shared/src/scripting/angelscript/trace.rs`. The agent_server
// crate intentionally redefines them here (rather than depending on
// `shared`) so the protocol stays free of game-specific code.

/// Parameters for [`AgentCommand::TraceStart`].
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
pub struct TraceStartParams {
    /// Ring-buffer capacity (max retained events). `None` keeps the
    /// adapter's default (typically 65_536).
    #[serde(default)]
    pub capacity: Option<usize>,
    /// When `true`, reset the buffer + sequence counter at start.
    /// Default `true` — the common use case is "begin a fresh
    /// capture window".
    #[serde(default = "default_reset_on_start")]
    pub reset: bool,
}

fn default_reset_on_start() -> bool {
    true
}

/// Parameters for [`AgentCommand::TraceDrain`].
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
pub struct TraceDrainParams {
    /// Return only events with `seq > after_seq`. Defaults to 0.
    #[serde(default)]
    pub after_seq: u64,
    /// Cap on returned events. Defaults to 1024 server-side.
    #[serde(default)]
    pub n: Option<usize>,
}

/// Response payload for [`AgentCommand::TraceDrain`].
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TraceDrainResponse {
    /// Cursor for the next call (highest `seq` issued + 1).
    pub next_seq: u64,
    /// `true` when the ring evicted records the caller hadn't
    /// observed yet — the planner should resync (e.g. by widening
    /// its `after_seq` window or restarting capture).
    pub dropped: bool,
    /// `true` while the underlying VM sink is actively recording.
    pub capturing: bool,
    pub events: Vec<TraceEventPayload>,
}

/// One trace event in transit.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TraceEventPayload {
    /// Monotonic sequence assigned by the VM at emission time.
    pub seq: u64,
    pub kind: TraceEventKindPayload,
}

/// Payload-side mirror of the VM `TraceEventKind`. Serde uses an
/// internally-tagged shape (`{"type": "...", ...}`) so JSON readers
/// can dispatch on `type` without external tags getting in the way
/// of typed clients.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum TraceEventKindPayload {
    FnEnter {
        name: String,
        function_index: u32,
        depth: u32,
    },
    FnExit {
        name: String,
        depth: u32,
    },
    Branch {
        fn_name: String,
        pc: u32,
        branch: TraceBranchKind,
        operand: i32,
        offset: i32,
        taken: bool,
    },
    CallSys {
        fn_name: String,
        pc: u32,
        sysfn_index: u32,
        sysfn_name: String,
        sp_before: u32,
        sp_after: u32,
        r1_after: u32,
    },
    GlobalRead {
        fn_name: String,
        pc: u32,
        scope: TraceGlobalScope,
        slot: u32,
        value: u32,
    },
    GlobalWrite {
        fn_name: String,
        pc: u32,
        scope: TraceGlobalScope,
        slot: u32,
        value: u32,
    },
    Suspend {
        fn_name: String,
        pc: u32,
    },
}

/// Wire form of the VM `BranchKind`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TraceBranchKind {
    Jz,
    Jnz,
    JsJgez,
    JnsJlz,
    JpJlez,
    JnpJgz,
}

/// Wire form of the VM `GlobalScope`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TraceGlobalScope {
    /// Shared "plot-flag" global (the array exposed via
    /// [`AgentCommand::GetScriptGlobals`]).
    Shared,
    /// Module-local global. PAL4 scripts almost never touch these
    /// — observed writes here are an RE signal worth surfacing.
    Module,
}

/// Parameters for [`AgentCommand::ChooseDialog`].
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct DialogChooseParams {
    /// 1-based choice index. Pass `1` to pick the first item even
    /// though `giSelectDialogGetLastSelect` reports it as `0`.
    pub index: i32,
}

/// Parameters for [`AgentCommand::ChooseWorldMap`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorldMapChooseParams {
    /// Destination scene name (case-sensitive, e.g. `"M02"`,
    /// `"Q01"`). Mirrors the first argument to `giArenaLoad`.
    pub scene: String,
    /// Destination block name (e.g. `"1"`, `"N01"`). Mirrors the
    /// second argument to `giArenaLoad`.
    pub block: String,
}

/// Snapshot of `radiance::perf` registry, returned by
/// [`AgentCommand::GetPerfMetrics`].
///
/// `enabled = false` ⇒ the engine was launched without
/// `OPENPAL3_PERF=1` (or equivalent). All recorded `metrics` will
/// be empty in that case so callers can detect "instrumentation
/// inactive" vs "no metrics recorded yet".
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PerfMetricsResponse {
    /// `true` if `radiance::perf::enabled()` is `true` on the game
    /// thread (i.e. the `OPENPAL3_PERF` env var was set at boot).
    pub enabled: bool,
    /// One entry per metric name currently tracked. Sorted
    /// alphabetically by name to make diffs trivial for callers.
    pub metrics: Vec<PerfMetric>,
}

/// One metric in [`PerfMetricsResponse::metrics`]. Discriminated by
/// `kind` so a single JSON envelope can carry timings, counters, and
/// gauges without a wrapper-per-kind explosion on the wire.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PerfMetric {
    /// `radiance::perf::time()` / `radiance::perf::timer()` output.
    /// `avg_ns` is `total_ns / calls`; `max_ns` is the worst single
    /// call observed since boot.
    Timing {
        name: String,
        calls: u64,
        avg_ns: u64,
        max_ns: u64,
    },
    /// `radiance::perf::count()` output. `frame` is the count
    /// accumulated since the last `perf::flush_frame()` (resets
    /// every `OPENPAL3_PERF_INTERVAL` frames when configured),
    /// `total` is the lifetime sum.
    Counter {
        name: String,
        frame: u64,
        total: u64,
    },
    /// `radiance::perf::gauge()` output. `last` is the most recent
    /// recorded value; `max` is the highest value seen since boot.
    Gauge { name: String, last: u64, max: u64 },
}
