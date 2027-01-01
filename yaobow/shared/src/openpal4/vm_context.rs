use std::{
    cell::{Cell, OnceCell, Ref, RefCell, RefMut},
    collections::HashMap,
    rc::{Rc, Weak},
};

use crosscom::ComRc;
use fileformats::pal4::cam::CameraDataFile;
use radiance::{
    audio::{AudioEngine, AudioMemorySource, AudioSourceState},
    comdef::{IArmatureComponentExt, IEntity, IEntityExt, ISceneExt, ISceneManager},
    input::{InputEngine, Key, MouseButton},
    math::{Mat44, Transform, Vec3},
    radiance::UiManager,
    rendering::{ComponentFactory, VideoPlayer},
    utils::{act_drop::ActDrop, interp_value::InterpValue},
};

use crate::compat::rw::{animation::RenderWareArmatureExt, deferred::RwDeferredEntityExt};
use crate::scripting::angelscript::{ScriptModule, ScriptVm};
use crate::ui::dialog_box::{AvatarPosition, DialogBox};

/// Dependency-free dialog snapshot used by external observers
/// (debug overlays, the agent server). Avoids forcing every reader of
/// `Pal4VmContext` to import imgui-tied dialog types.
#[derive(Debug, Clone)]
pub struct DialogStateSnapshot {
    pub open: bool,
    pub text: String,
    pub avatar: DialogAvatarSide,
}

/// Multiplier applied to the per-frame movement / rotation tween dt
/// when `Pal4VmContext::fast_forward()` is true. The value is large
/// enough that the per-frame step always exceeds the remaining
/// distance / angle so the snap-to-target paths inside
/// `update_moving_entities_` / `update_rotating_entities` fire on
/// the first tick after `npc_to` / `player_walk_to` enqueues the
/// move — making wait-for-motion script continuations
/// (`npc_end_move`, `player_end_move`, `player_set_dir { sync = 1 }`,
/// …) effectively zero-cost under fast-forward.
pub(crate) const MOTION_FAST_FORWARD_SCALE: f32 = 1_000.0;

/// Normalize a BGM track name into the bare stem expected by
/// [`AssetLoader::load_music`] (which appends `.smp`).
///
/// PAL4's `Music.csb` passes names like `P10.mp3` to
/// `giBGMConfigSetMusic`, while the on-disk tracks are lowercase
/// `gamedata/Music/p10.smp`. Strip any extension and lowercase; names
/// that are already bare (`p10`, `p01-1`) pass through unchanged.
pub(crate) fn normalize_track_name(name: &str) -> String {
    let stem = match name.rfind('.') {
        Some(dot) => &name[..dot],
        None => name,
    };
    stem.to_ascii_lowercase()
}

fn bgm_fade_enabled(seconds: f32) -> bool {
    seconds.is_finite() && seconds > 0.1
}

#[derive(Default)]
struct ScriptSounds {
    current: Option<Box<dyn AudioMemorySource>>,
    detached: Vec<Box<dyn AudioMemorySource>>,
    tracked: HashMap<i32, Box<dyn AudioMemorySource>>,
    next_id: i32,
}

impl ScriptSounds {
    fn play(
        &mut self,
        source: anyhow::Result<Box<dyn AudioMemorySource>>,
        times: i32,
    ) -> anyhow::Result<i32> {
        if times >= 0 {
            // Even a failed ordinary Play overwrites the stop target without stopping it.
            self.detached.extend(self.current.take());
        }
        let mut source = source?;
        source.restart_with_count(times.max(0) as u32);
        if times >= 0 {
            self.current = Some(source);
            Ok(-1)
        } else {
            let id = self.next_id;
            self.next_id = id.wrapping_add(1);
            self.tracked.insert(id, source);
            Ok(id)
        }
    }

    fn stop(&mut self) {
        if let Some(mut source) = self.current.take() {
            source.stop();
        }
    }

    fn stop_id(&mut self, id: i32) {
        if id >= 0 {
            if let Some(mut source) = self.tracked.remove(&id) {
                source.stop();
            }
        }
    }

    fn update(&mut self) {
        fn live(source: &mut Box<dyn AudioMemorySource>) -> bool {
            source.update();
            source.state() != AudioSourceState::Stopped
        }
        if self.current.as_mut().is_some_and(|source| !live(source)) {
            self.current = None;
        }
        self.detached.retain_mut(live);
        // An expired native ID is a no-op; reclaim its voice without recycling the ID.
        self.tracked.retain(|_, source| live(source));
    }
}

pub(super) struct BgmVoice {
    source: Box<dyn AudioMemorySource>,
    gain: f32,
    gain_per_second: f32,
    has_script_handoff_callback: bool,
    handoff: Option<(std::time::Duration, f32)>,
}

impl BgmVoice {
    pub(super) fn new(mut source: Box<dyn AudioMemorySource>, looping: bool, fade_in: f32) -> Self {
        let fading = bgm_fade_enabled(fade_in);
        let gain = if fading { 0. } else { 1. };
        source.set_gain(gain);
        source.play(looping);
        Self {
            source,
            gain,
            gain_per_second: if fading { fade_in.recip() } else { 0. },
            has_script_handoff_callback: false,
            handoff: None,
        }
    }

    fn handoff_due(&self) -> bool {
        // Retail polls even when the cursor is paused, but not during a fade
        // or after the stream reaches its terminal status.
        self.gain_per_second == 0.
            && self.source.state() != AudioSourceState::Stopped
            && self.handoff.is_some_and(|(duration, lead)| {
                self.source
                    .mixed_pass_position()
                    .is_some_and(|position| Self::handoff_lead_reached(duration, position, lead))
            })
    }

    pub(super) fn fade_out(&mut self, seconds: f32) -> bool {
        if !bgm_fade_enabled(seconds) || self.gain == 0. {
            self.stop();
            return false;
        }
        self.gain_per_second = -self.gain / seconds;
        true
    }

    fn handoff_lead_reached(
        duration: std::time::Duration,
        position: std::time::Duration,
        lead: f32,
    ) -> bool {
        let remaining_ms = duration.as_millis().saturating_sub(position.as_millis());
        // Retail multiplies integer milliseconds by binary32 0.001 in x87
        // precision before comparing, without rounding the product to f32.
        (remaining_ms as f64 * f64::from(0.001_f32)) < f64::from(lead)
    }

    pub(super) fn stop(&mut self) {
        self.source.stop();
    }

    pub(super) fn update(&mut self, delta_sec: f32) -> bool {
        self.source.update();
        if self.source.state() == AudioSourceState::Stopped {
            return false;
        }
        if self.gain_per_second == 0. || !delta_sec.is_finite() || delta_sec <= 0. {
            return true;
        }
        self.gain = (self.gain + delta_sec * self.gain_per_second).clamp(0., 1.);
        self.source.set_gain(self.gain);
        if self.gain_per_second < 0. && self.gain == 0. {
            self.source.stop();
            return false;
        }
        if self.gain_per_second > 0. && self.gain == 1. {
            self.gain_per_second = 0.;
        }
        true
    }
}

/// Which side the dialog avatar portrait is currently anchored to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DialogAvatarSide {
    Left,
    Right,
}

/// Per-slot party snapshot used by `Pal4VmContext::party_snapshot`.
#[derive(Debug, Clone, Default)]
pub struct PartySnapshot {
    pub slot: usize,
    pub level: i32,
    pub hp: i32,
    pub max_hp: i32,
    pub mp: i32,
    pub max_mp: i32,
    pub in_team: bool,
}

use super::{
    actor::{
        IPal4ActorAnimationControllerExt, Pal4ActorAnimation, Pal4ActorAnimationConfig,
        Pal4ActorAnimationController,
    },
    asset_loader::AssetLoader,
    combat::eft_player::{EftCameraPose, EftCombatPlayer},
    comdef::IPal4ActorAnimationController,
    effect_particles::eft_length_from_squared,
    game_context::Pal4GameContext,
    npc_navigation::{NpcFloor, NpcRoute, RouteUpdate},
    scene::{
        Pal4Scene, SceneInteraction, actor_animation_controller, object_armature,
        play_object_script_action,
    },
    session::Pal4Session,
    states::persistent_state::Pal4PersistentState,
};

pub struct Pal4VmContext {
    pub(crate) loader: Rc<AssetLoader>,
    pub(crate) scene_manager: ComRc<ISceneManager>,
    pub(crate) ui: Rc<UiManager>,
    pub(crate) input: Rc<RefCell<dyn InputEngine>>,
    /// Shared handle to the live `Pal4Scene`. The authoritative owner
    /// is [`OpenPAL4Director`](super::director::OpenPAL4Director) — it
    /// constructs the `Rc<RefCell<Pal4Scene>>` and hands clones to
    /// `Pal4VmContext` (for script syscalls) and to
    /// [`Pal4TransitionDirector`](super::transition::Pal4TransitionDirector)
    /// (so scene swaps overwrite the same cell). Borrowing rules: each
    /// syscall takes one short-lived `borrow()`/`borrow_mut()` —
    /// `Pal4Scene` methods that return values return owned
    /// `ComRc<IEntity>` clones, so the scene borrow can drop before
    /// follow-up entity operations.
    pub(crate) scene: Rc<RefCell<Pal4Scene>>,
    pub(crate) dialog_box: DialogBox,
    pub(super) trade: Option<super::trade::TradeWindow>,
    pub(super) puzzle: Option<super::puzzle::PuzzleWindow>,
    pub(super) puzzle_result: bool,
    field_pet_requested: bool,
    field_fast_effect_owner: Option<*const std::ffi::c_void>,

    component_factory: Rc<dyn ComponentFactory>,
    pub(crate) audio_engine: Rc<dyn AudioEngine>,
    video_player: Box<VideoPlayer>,
    final_movie: Option<super::final_movie::FinalMovieWaiter>,
    /// The BGM manager owns one current handle; retired streams can finish fading.
    bgm_source: Option<BgmVoice>,
    bgm_fading_out: Vec<BgmVoice>,
    /// Normalized name (see [`normalize_track_name`]) of the track the
    /// `bgm_source` is currently playing, or `None` when silent. Used to
    /// keep BGM seamless across block loads: if the scene's default
    /// track resolves to the same name that is already playing, the
    /// source is left untouched instead of being torn down and
    /// restarted.
    bgm_current: Option<String>,
    /// True while an explicit script-driven track (`giScriptMusicPlay`)
    /// owns the BGM channel (`pal4_dump.exe` `BGMManager+0x34 == 2`).
    script_music_active: bool,
    /// Deferred stop policy for script music (`pal4_dump.exe` `BGMManager+0x38`):
    /// Policy zero persists across block loads; any nonzero policy retires there.
    /// Only policy one also admits the native near-end callback.
    script_music_stop_policy: i32,
    script_music_deferred_fade: f32,
    /// Most recent baseline track chosen by `giBGMConfigSetMusic` for
    /// the current block (normalized). Recorded even when a script
    /// track is overriding it so `giScriptMusicStop(0, _)` can resume it.
    bgm_baseline_track: Option<String>,
    /// Cached, lazily-loaded `gamedata/script/Music.csb` module (global,
    /// shared by every scene).
    music_module: Option<Rc<RefCell<ScriptModule>>>,
    script_sounds: ScriptSounds,
    /// Non-script 2D effects, including ambient emitters.
    sound_sources: HashMap<i32, Box<dyn AudioMemorySource>>,
    sound_id: i32,
    actdrop: ActDrop,
    script_flash: ScriptFlashLayer,
    pub(super) cg_effect: super::cg_effect::CgEffect,
    /// Active voice line. Same lifetime contract as `bgm_source` —
    /// dropping the handle stops the voice immediately, so
    /// fast-forwarding through a dialog run can't stack voice samples.
    voice_source: Option<Box<dyn AudioMemorySource>>,
    // Field arena entry reselects the same logical MainCamera, even though
    // each CoreScene supplies a new render camera.
    main_camera_clip: super::scene::FieldCameraClip,
    camera_data: Option<CameraDataFile>,
    camera_run: Option<CameraRun>,
    camera_queue: Option<CameraQueue>,
    camera_run_generation: u64,
    object_camera: Option<ObjectCameraTask>,
    traversal_controller: Option<TraversalRun>,
    field_effects: Option<EftCombatPlayer>,
    field_foot_visuals_enabled: bool,
    scene_manual_camera_locked: bool,
    pending_task_scripts: Vec<String>,

    /// Plot fast-forward toggle, driven by the PAL4 debug overlay.
    /// `Cell` so the `&self` script continuations (giWait / giTalk /
    /// camera waits) can read it while the director writes it via
    /// `set_fast_forward` once per frame.
    fast_forward: Cell<bool>,

    /// Shared per-player walk/run targets. Authoritative owner is
    /// [`OpenPAL4Director`](super::director::OpenPAL4Director) —
    /// `Pal4VmContext` holds a clone of the cell so syscall setters
    /// can register/observe targets. The director's per-frame tick
    /// drains the map, advances each entity, and writes the
    /// continuing entries back.
    moving_entities: Rc<RefCell<HashMap<ActorId, MovingEntity>>>,
    current_player_movements: Vec<CurrentPlayerMovement>,
    npc_flights: HashMap<String, NpcFlight>,
    end_move_waiters: Vec<EndMoveWaiter>,
    object_action_waits: HashMap<String, Weak<Cell<bool>>>,
    retained_object_cycle_tasks: HashMap<String, ComRc<IEntity>>,
    actor_action_waits: HashMap<(bool, String), Weak<Cell<bool>>>,
    npc_floor_diameter: Option<f32>,
    /// Shared per-actor yaw-rotation targets. Same ownership model as
    /// [`moving_entities`].
    rotating_entities: Rc<RefCell<HashMap<RotationKey, RotatingEntity>>>,

    /// Shared handle to the playthrough session — the single source of
    /// truth for **durable** game state (scene/block/leader/player_locked,
    /// money, party, inventory, story globals, save/load) **and** for
    /// **transient cross-frame coordination** channels (`world_map_*`,
    /// `pending_dialog_choice`, `pending_scene_load`,
    /// `deferred_load_*`) that the agent dispatcher, loading-overlay
    /// driver, and VM all need to touch — see
    /// [`Pal4SessionTransient`](super::session::Pal4SessionTransient).
    ///
    /// Owned at app lifetime by `Pal4Service` and cloned into the
    /// active director's context, so the session survives mode
    /// switches and is reachable from app-lifetime code (the agent
    /// dispatcher). Accessors below hand out `Ref`/`RefMut` guards
    /// over it.
    session: Rc<RefCell<Pal4Session>>,
    pub(crate) active_reward: Option<ComRc<IEntity>>,

    /// Periodic block script registered by `giTimeScript(period, fn)`
    /// and cleared by `giTimeScriptTerminate` / a scene change. The
    /// period is in seconds; stock callbacks include resets of inactive
    /// numbered item GOBs.
    time_script: Option<TimeScript>,
    actor_blends: Vec<ActorBlend>,
    gob_scales: Vec<GobScaleTask>,
    pub(super) object_blends: Vec<super::object_blend::ObjectBlend>,
    pub(super) research_fades: Vec<super::object_blend::ResearchFade>,
    pub(super) obstacle_damage: super::obstacle::ObstacleDamageState,
    pub(super) obstacle_damage_labels: Vec<super::obstacle::ObstacleDamageLabel>,
    obstacle_damage_font: OnceCell<Option<super::combat::ui::CombatChromeAtlas>>,
}

#[derive(Clone, Copy)]
pub(super) enum ScriptFlashColor {
    Black,
    White,
    Red,
}

impl ScriptFlashColor {
    fn rgb(self) -> [f32; 3] {
        match self {
            Self::Black => [0.; 3],
            Self::White => [1.; 3],
            Self::Red => [229. / 255., 10. / 255., 10. / 255.],
        }
    }
}

#[derive(Default)]
struct ScriptFlashLayer {
    active: Option<ScriptFlash>,
    hidden_alpha: Option<u8>,
}

impl ScriptFlashLayer {
    fn finished(&self, actdrop: &ActDrop) -> bool {
        self.active.is_none() && actdrop.is_finished()
    }

    fn start(
        &mut self,
        actdrop: &mut ActDrop,
        duration: f32,
        out: bool,
        keep: i32,
        color: ScriptFlashColor,
    ) -> bool {
        if !self.finished(actdrop) {
            return false;
        }
        if !duration.is_finite() {
            log::warn!("Ignoring PAL4 screen flash with non-finite duration: {duration}");
            return false;
        }
        // Admission shows the previous sample, even if the old fade hid it.
        if let Some(alpha) = self.hidden_alpha.take() {
            let opacity = f32::from(alpha) / 255.;
            actdrop.set_darkness(InterpValue::new(opacity, opacity, 0.));
        }
        actdrop.set_color(color.rgb());
        self.active = Some(ScriptFlash {
            duration,
            elapsed: 0.,
            out,
            hold: out && keep as u8 != 0,
            color,
        });
        true
    }

    fn advance(&mut self, actdrop: &mut ActDrop, delta_sec: f32, fast_forward: bool) {
        let Some(flash) = self.active.as_mut() else {
            actdrop.advance(delta_sec);
            return;
        };
        let (alpha, finished) = flash.advance(delta_sec, fast_forward);
        let visible = !finished || flash.hold;
        let opacity = if visible { f32::from(alpha) / 255. } else { 0. };
        actdrop.set_darkness(InterpValue::new(opacity, opacity, 0.));
        actdrop.set_color(flash.color.rgb());
        if finished {
            self.hidden_alpha = (!visible).then_some(alpha);
            self.active = None;
        }
    }
}

struct ScriptFlash {
    duration: f32,
    elapsed: f32,
    out: bool,
    hold: bool,
    color: ScriptFlashColor,
}

impl ScriptFlash {
    fn advance(&mut self, delta_sec: f32, fast_forward: bool) -> (u8, bool) {
        self.elapsed += delta_sec;
        let finished = fast_forward || self.elapsed >= self.duration;
        let alpha = if self.duration == 0. {
            0
        } else {
            let t = if finished {
                1.
            } else {
                self.elapsed / self.duration
            };
            let (start, end) = if self.out { (0., 255.) } else { (255., 0.) };
            ((1. - t as f64) * start + t as f64 * end) as u8
        };
        (alpha, finished)
    }
}

struct ActorBlend {
    entity: ComRc<IEntity>,
    model: Option<super::object_blend::Model>,
    duration: f32,
    elapsed: f32,
    visible: bool,
    completed: Rc<Cell<bool>>,
}

impl ActorBlend {
    fn schedule(
        pending: &mut Vec<Self>,
        scene: &mut Pal4Scene,
        entity: ComRc<IEntity>,
        duration: f32,
        visible: bool,
        fast_forward: bool,
    ) -> Rc<Cell<bool>> {
        let mut blend = Self::new(entity, duration, visible);
        let completed = blend.completed.clone();
        blend.start(scene);
        if !duration.is_finite() || fast_forward {
            blend.finish(scene);
        } else {
            // These native tasks have no replacement key, even on the same actor.
            pending.push(blend);
        }
        completed
    }

    fn new(entity: ComRc<IEntity>, duration: f32, visible: bool) -> Self {
        let model = super::object_blend::Model::new_clump(&entity);
        Self {
            entity,
            model,
            duration,
            elapsed: 0.,
            visible,
            completed: Rc::new(Cell::new(false)),
        }
    }

    fn publish_alpha(&mut self, alpha: u8) {
        if self.model.as_ref().is_some_and(|model| !model.color(alpha)) {
            log::warn!("Actor blend '{}' lost renderer support", self.entity.name());
            self.model = None;
        }
    }

    fn start(&mut self, scene: &mut Pal4Scene) {
        if self.visible {
            scene.set_actor_visible_with_removal(&self.entity, true);
            scene.restart_npc_behavior(&self.entity);
            Pal4Scene::start_monster_idle(&self.entity, true);
            scene.rebind_monster_placement(&self.entity);
        }
        self.publish_alpha(if self.visible { 0 } else { 255 });
    }

    fn finish(&mut self, scene: &mut Pal4Scene) {
        self.publish_alpha(255);
        if !self.visible {
            scene.set_actor_visible_with_removal(&self.entity, false);
        }
        self.completed.set(true);
    }

    fn advance(&mut self, scene: &mut Pal4Scene, delta_sec: f32) -> bool {
        if !delta_sec.is_finite() || delta_sec < 0. {
            return false;
        }
        let elapsed = f64::from(self.elapsed) + f64::from(delta_sec);
        self.elapsed = elapsed as f32;
        if elapsed >= f64::from(self.duration) {
            self.finish(scene);
            true
        } else {
            self.publish_alpha(super::object_blend::linear_blend_alpha(
                elapsed,
                self.duration,
                !self.visible,
            ));
            false
        }
    }
}

impl Drop for ActorBlend {
    fn drop(&mut self) {
        self.completed.set(true);
    }
}

struct GobScaleTask {
    object: ComRc<IEntity>,
    from: Vec3,
    target: f32,
    duration: f32,
    elapsed: f32,
    completed: Rc<Cell<bool>>,
}

fn gob_scale_model_loaded(object: &ComRc<IEntity>) -> bool {
    object.get_rendering_component().is_some()
        || object.children().iter().any(gob_scale_model_loaded)
}

impl GobScaleTask {
    fn basis_lengths(mat: &Mat44) -> Vec3 {
        let length = |i: usize| Vec3::new(mat[0][i], mat[1][i], mat[2][i]).norm();
        Vec3::new(length(0), length(1), length(2))
    }

    fn usable_basis(scale: &Vec3) -> bool {
        [scale.x, scale.y, scale.z]
            .into_iter()
            .all(|s| s.is_finite() && s > 0.)
    }

    fn advance(&mut self, dt: f32, publish: bool) -> bool {
        let done = super::native_math::advance_linear_clock(&mut self.elapsed, self.duration, dt);
        if !publish {
            return done;
        }
        let scale = super::native_math::linear_interpolate(
            self.from,
            Vec3::new(self.target, self.target, self.target),
            self.elapsed / self.duration,
        );
        let transform = self.object.transform();
        let mut transform = transform.borrow_mut();
        let current = Self::basis_lengths(transform.matrix());
        if !Self::usable_basis(&current) {
            log::warn!("giGOBScale: '{}' lost its scale basis", self.object.name());
            return true;
        }
        transform.scale_local(&Vec3::new(
            scale.x / current.x,
            scale.y / current.y,
            scale.z / current.z,
        ));
        drop(transform);
        self.object
            .inner::<radiance::scene::CoreEntity>()
            .mark_deferred_frame();
        done
    }
}

impl Drop for GobScaleTask {
    fn drop(&mut self) {
        self.completed.set(true);
    }
}

/// Registration for a periodic block script (`giTimeScript`).
struct TimeScript {
    function: String,
    period_sec: f32,
    elapsed_sec: f32,
}

fn world_script_dispatch_allowed(controller_inactive: bool, script_present: bool) -> bool {
    !controller_inactive || !script_present
}

impl TimeScript {
    fn advance(
        &mut self,
        delta_sec: f32,
        controller_inactive: bool,
        script_present: bool,
    ) -> Option<String> {
        // Native stores the rounded accumulator but compares the unrounded sum.
        let elapsed = f64::from(self.elapsed_sec) + f64::from(delta_sec);
        self.elapsed_sec = elapsed as f32;
        if elapsed >= f64::from(self.period_sec) {
            self.elapsed_sec = 0.;
            world_script_dispatch_allowed(controller_inactive, script_present)
                .then(|| self.function.clone())
        } else {
            None
        }
    }
}

impl ScriptVm<Pal4VmContext> {
    pub(crate) fn queue_pending_scene_events(&mut self) {
        let (scene_name, module, pending) = {
            let scene = self.vm_context.scene.borrow();
            let (Some(module), Some(game)) = (&scene.module, &scene.game_context) else {
                return;
            };
            let pending = game
                .inner::<super::game_context::Pal4GameContext>()
                .take_pending_events();
            if pending.is_empty() {
                return;
            }
            (scene.scene_name.clone(), module.clone(), pending)
        };
        for function in pending {
            if !self.queue_scene_event(&scene_name, module.clone(), &function) {
                log::warn!("PAL4 scene event {scene_name}[{function}] could not be prepared");
            }
        }
    }

    pub(crate) fn publish_active_scene_events(&self) {
        let scene = self.vm_context.scene.borrow();
        if let Some(game) = &scene.game_context {
            game.inner::<super::game_context::Pal4GameContext>()
                .set_active_events(self.active_scene_events(&scene.scene_name));
        }
    }

    pub(crate) fn update_world(&mut self, delta_sec: f32, task_dt: f32, script_present: bool) {
        let _timer = radiance::perf::timer("pal4.app_context.update_total_ns");
        let app = self.vm_context_mut();
        // The adventure callback scans shared playback before the ordered GOB pass.
        app.tick_camera_run(delta_sec);
        let quake_sampled = app.sample_camera_quake(delta_sec);
        let world_dt = app.begin_world_update(delta_sec);
        if let Some(world_dt) = world_dt {
            app.tick_gob_scales(task_dt);
            self.tick_world_gobs(world_dt, delta_sec, task_dt, script_present);
            let app = self.vm_context_mut();
            app.scene
                .borrow_mut()
                .tick_npc_pedestrians(world_dt, &mut app.npc_floor_diameter);
            app.tick_scripted_npc_walks(world_dt);
        }
        let app = self.vm_context_mut();
        app.finish_world_update(delta_sec, world_dt.is_some());
        if quake_sampled {
            app.publish_camera_quake_sample();
        }
        // Retail (`pal4_dump.exe` `0x00422aa0`, `0x00426ebd`, `0x0043e614`)
        // places the 3D audio listener at `camera_controller + 0x74` (the
        // camera target / look-at point), not the camera eye.
        let listener_target = app.camera_target();
        app.scene
            .borrow()
            .scene
            .camera_mut()
            .set_audio_listener_position(Some(listener_target));
        // The scene's EFT manager runs after the GOB updates (0x519930 -> 0x5199a8).
        app.tick_world_effects(delta_sec);
        if let Some(world_dt) = world_dt {
            app.tick_research_fades(world_dt);
        }
        app.scene.borrow().publish_party_collision_gates();
        // The native GUI pulse follows the field update, including the EFT
        // manager. A timeout hides the window now but settles on the next poll.
        app.session.borrow_mut().advance_poetry(delta_sec);
        app.session
            .borrow()
            .repeat_touch()
            .borrow_mut()
            .advance_window(delta_sec);
    }

    pub(crate) fn start_gob_task_script(
        &mut self,
        module: Rc<RefCell<ScriptModule>>,
        function: &str,
        script_present: bool,
    ) -> bool {
        if !world_script_dispatch_allowed(
            self.vm_context().player_controller_inactive(),
            script_present || !self.is_idle(),
        ) {
            // A denied task completes without launching its callback.
            return true;
        }
        self.start_task_script(module, function)
    }

    pub(super) fn execute_field_interaction(&mut self, action: SceneInteraction) -> Option<String> {
        match action {
            SceneInteraction::GenericExamine(entity, function) => {
                self.touch_generic_gob(&entity, &function);
                None
            }
            SceneInteraction::TasklessObstacleExamine(entity) => {
                if let Some(component) = super::scene::object_component(&entity) {
                    let component =
                        component.inner::<super::object_component::Pal4ObjectComponent>();
                    if component.active.get() && component.research_enabled.get() {
                        self.touch_taskless_obstacle(&entity, component);
                    }
                }
                None
            }
            _ => self.vm_context_mut().execute_scene_interaction(action),
        }
    }

    pub(crate) fn touch_named_gob(&mut self, name: &str) -> bool {
        use super::{object_component::Pal4ObjectComponent, scene::object_component};
        use fileformats::pal4::gob::GobObjectType;

        let entity = self.vm_context.scene.borrow().get_object(name);
        if let Some(entity) = entity
            && let Some(component) = object_component(&entity)
        {
            let component = component.inner::<Pal4ObjectComponent>();
            if component.object_type() == GobObjectType::GENERIC {
                return self.touch_generic_gob(&entity, &component.research_function());
            }
            if component.supports_taskless_obstacle_touch() {
                return self.touch_taskless_obstacle(&entity, component);
            }
        }
        self.vm_context_mut().touch_object_motion(name)
    }

    fn touch_taskless_obstacle(
        &mut self,
        entity: &ComRc<IEntity>,
        component: &super::object_component::Pal4ObjectComponent,
    ) -> bool {
        let Some(obstacle) = &component.obstacle else {
            return false;
        };
        if !obstacle.borrow().has_remaining_research() {
            return false;
        }
        // A reserved callback suppresses only dispatch, not obstacle settlement.
        self.dispatch_gob_research(entity, &component.research_function(), "obstacle");
        if obstacle.borrow_mut().settle_taskless_touch() {
            self.finish_gob_research(entity, component);
        }
        true
    }

    fn touch_generic_gob(&mut self, entity: &ComRc<IEntity>, function: &str) -> bool {
        use super::{object_component::Pal4ObjectComponent, scene::object_component};

        let Some(component) = object_component(entity) else {
            return false;
        };
        let component = component.inner::<Pal4ObjectComponent>();
        if !component.has_remaining_research()
            || !self.dispatch_gob_research(entity, function, "generic")
        {
            return false;
        }
        if component.settle_generic_research() {
            self.finish_gob_research(entity, component);
        }
        true
    }

    fn dispatch_gob_research(
        &mut self,
        entity: &ComRc<IEntity>,
        function: &str,
        kind: &str,
    ) -> bool {
        if function.is_empty() {
            return true;
        }
        let (scene, module) = {
            let scene = self.vm_context.scene.borrow();
            (scene.scene_name.clone(), scene.module.clone())
        };
        if self.scene_script_key_reserved(&scene, function) {
            return false;
        }
        if !module.is_some_and(|module| self.queue_gob_examine(&scene, module, function)) {
            log::warn!(
                "PAL4 {kind} GOB '{}': could not start '{scene}[{function}]'",
                entity.name()
            );
        }
        true
    }

    pub(super) fn finish_gob_research(
        &mut self,
        entity: &ComRc<IEntity>,
        component: &super::object_component::Pal4ObjectComponent,
    ) {
        let app = self.vm_context_mut();
        if component.research_auto_disappears() {
            app.queue_research_fade(entity, component.active.get());
        }
        if component.minimap_marker() != 0 {
            app.scene.borrow().refresh_authored_minimap_icons();
        }
    }
}

impl Pal4VmContext {
    pub fn new(
        component_factory: Rc<dyn ComponentFactory>,
        loader: Rc<AssetLoader>,
        scene_manager: ComRc<ISceneManager>,
        ui: Rc<UiManager>,
        input: Rc<RefCell<dyn InputEngine>>,
        audio_engine: Rc<dyn AudioEngine>,
        session: Rc<RefCell<Pal4Session>>,
        scene: Rc<RefCell<Pal4Scene>>,
        moving_entities: Rc<RefCell<HashMap<ActorId, MovingEntity>>>,
        rotating_entities: Rc<RefCell<HashMap<RotationKey, RotatingEntity>>>,
    ) -> Self {
        let catalog = loader
            .gameplay_catalog()
            .expect("Cannot load PAL4 gameplay catalog");
        session
            .borrow_mut()
            .install_catalog(catalog)
            .expect("Cannot initialize PAL4 gameplay state");
        // Scene/block/leader/player_locked are owned solely by the
        // session (single source of truth, shared by Rc handle). A
        // fresh session already starts control-locked via
        // `Pal4PersistentState::new`, and a loaded save carries its own
        // lock state; nothing to seed here.
        Self {
            loader,
            scene_manager,
            ui: ui.clone(),
            input,
            component_factory: component_factory.clone(),
            audio_engine,
            video_player: component_factory.create_video_player(),
            final_movie: None,
            bgm_source: None,
            bgm_fading_out: Vec::new(),
            bgm_current: None,
            field_pet_requested: false,
            field_fast_effect_owner: None,
            script_music_active: false,
            script_music_stop_policy: 0,
            script_music_deferred_fade: 0.,
            bgm_baseline_track: None,
            music_module: None,
            script_sounds: ScriptSounds::default(),
            sound_sources: HashMap::new(),
            sound_id: 0,
            actdrop: ActDrop::new(),
            script_flash: ScriptFlashLayer::default(),
            cg_effect: Default::default(),
            voice_source: None,
            main_camera_clip: Default::default(),
            camera_data: None,
            camera_run: None,
            camera_queue: None,
            camera_run_generation: 0,
            object_camera: None,
            traversal_controller: None,
            field_effects: None,
            field_foot_visuals_enabled: true,
            scene_manual_camera_locked: false,
            pending_task_scripts: Vec::new(),
            scene,
            dialog_box: DialogBox::new(ui),
            trade: None,
            puzzle: None,
            puzzle_result: true,
            fast_forward: Cell::new(false),
            moving_entities,
            current_player_movements: Vec::new(),
            npc_flights: HashMap::new(),
            end_move_waiters: Vec::new(),
            object_action_waits: HashMap::new(),
            retained_object_cycle_tasks: HashMap::new(),
            actor_action_waits: HashMap::new(),
            npc_floor_diameter: None,
            rotating_entities,
            session,
            active_reward: None,
            time_script: None,
            actor_blends: Vec::new(),
            gob_scales: Vec::new(),
            object_blends: vec![],
            research_fades: vec![],
            obstacle_damage: super::obstacle::ObstacleDamageState::default(),
            obstacle_damage_labels: Vec::new(),
            obstacle_damage_font: OnceCell::new(),
        }
    }

    fn begin_world_update(&mut self, delta_sec: f32) -> Option<f32> {
        let notice_dt = if self.fast_forward() {
            delta_sec * MOTION_FAST_FORWARD_SCALE
        } else {
            delta_sec
        };
        self.session.borrow_mut().advance_hint_notice(notice_dt);
        self.tick_object_reward();
        if self.session.borrow().menu_tab().is_some() {
            return None;
        }
        self.tick_object_blends(notice_dt);
        let mut scene = self.scene.borrow_mut();
        self.actor_blends.retain_mut(|blend| {
            if !blend.advance(&mut scene, notice_dt) {
                return true;
            }
            if !blend.visible && blend.entity.has_tag(super::scene::TAG_NPC) {
                detach_npc_ground_motion(&mut self.moving_entities.borrow_mut(), &blend.entity);
            }
            false
        });
        drop(scene);
        let leader = self.session.borrow().state().leader();
        self.scene.borrow().prepare_platform_rider(leader);
        self.tick_object_motions(notice_dt);
        Some(notice_dt)
    }

    pub(super) fn start_gob_scale(
        &mut self,
        name: &str,
        target: f32,
        duration: f32,
    ) -> Option<Rc<Cell<bool>>> {
        if !target.is_finite() || target <= 0. || !duration.is_finite() || duration <= 0. {
            log::warn!("giGOBScale: unsupported scale or duration for '{name}'");
            return None;
        }
        let scene = self.scene.borrow();
        let Some(object) = scene.get_object(name) else {
            log::warn!("giGOBScale: missing object '{name}'");
            return None;
        };
        if !scene.object_active(name) {
            log::debug!("giGOBScale: object '{name}' is not registered");
            return None;
        }
        let from = GobScaleTask::basis_lengths(object.transform().borrow().matrix());
        if !GobScaleTask::usable_basis(&from) {
            log::warn!("giGOBScale: '{name}' has no usable scale basis");
            return None;
        }
        let completed = Rc::new(Cell::new(false));
        self.gob_scales.push(GobScaleTask {
            object,
            from,
            target,
            duration,
            elapsed: 0.,
            completed: completed.clone(),
        });
        Some(completed)
    }

    fn tick_gob_scales(&mut self, dt: f32) {
        if dt.is_finite() && dt > 0. {
            let scene = self.scene.borrow();
            self.gob_scales.retain_mut(|task| {
                scene
                    .get_object(&task.object.name())
                    .is_some_and(|object| object.ptr_value() == task.object.ptr_value())
                    && !task.advance(dt, gob_scale_model_loaded(&task.object))
            });
        }
    }

    pub(super) fn start_repeat_touch(&mut self, mode: super::repeat_touch::Mode) {
        use super::repeat_touch::Mode;
        use radiance::components::mesh::skinned_mesh::AnimationState;

        let session = self.session.borrow();
        let mut touch = session.repeat_touch().borrow_mut();
        if touch.busy() {
            return;
        }
        if touch.art(mode).is_none()
            && let Some(cache) = session.texture_cache()
        {
            touch.set_art(
                mode,
                super::native_ui::NativeLayout(
                    crate::loaders::cegui::ui_layout_handle::UiLayoutHandle::try_create(
                        self.loader.vfs(),
                        mode.layout_path(),
                        cache,
                    ),
                ),
                self.loader.vfs(),
            );
        }
        touch.start(mode);
        let actor = self.scene.borrow().get_player(session.state().leader());
        if let Some(armature) = object_armature(&actor)
            && armature.animation_state() == AnimationState::Playing
        {
            touch.freeze(armature);
        }
        drop(touch);
        drop(session);
        self.scene.borrow_mut().interrupt_field_monster_pursuit();
        if mode == Mode::Click {
            use super::obstacle::ObstacleEffectSpec;
            {
                let mut session = self.session.borrow_mut();
                let leader = session.state().leader();
                let player = session.state_mut().player_mut(leader);
                self.obstacle_damage.trigger(
                    ObstacleEffectSpec {
                        eff_type: 2,
                        eff_time: 30.,
                        eff_duration: 2.,
                        eff_hurt: 7.,
                    },
                    &mut player.hp,
                    player.max_hp,
                );
            }
            let scene = self.scene.borrow();
            scene.stop_repeat_touch_effect();
            scene.start_repeat_touch_effect(&self.loader, self.leader_pos(), "H_212", -1);
            drop(scene);
            self.play_repeat_touch_sound("WA30");
        }
    }

    fn tick_repeat_touch(&mut self, dt: f32) {
        use super::repeat_touch::{Mode, Outcome};

        let (expired, outcome) = {
            let session = self.session.borrow();
            let mut touch = session.repeat_touch().borrow_mut();
            let expired = touch.advance_slow(dt);
            let outcome = if let Some(mode) = touch.mode() {
                let input = self.input.borrow();
                let mouse = input.get_mouse_button_state(MouseButton::Left);
                let enter = input.get_key_state(Key::Enter);
                touch.poll(
                    if mode == Mode::Click {
                        enter.released()
                    } else {
                        enter.pressed()
                    },
                    mouse.pressed(),
                    mouse.released(),
                )
            } else {
                touch.poll(false, false, false)
            };
            (expired, outcome)
        };
        let leader = self.session.borrow().state().leader();
        self.scene
            .borrow()
            .settle_repeat_touch_effect(leader, expired, outcome.is_some());
        self.sync_field_fast_effect(expired);
        let sound = match outcome {
            None => return,
            Some(Outcome::ClickClosed) => {
                self.obstacle_damage.clear();
                "WA31"
            }
            Some(Outcome::Success) => "WA32",
            Some(Outcome::Damage) => {
                {
                    let mut session = self.session.borrow_mut();
                    let leader = session.state().leader();
                    let player = session.state_mut().player_mut(leader);
                    super::obstacle::apply_obstacle_damage(&mut player.hp, player.max_hp, 25.);
                }
                self.scene.borrow().start_repeat_touch_effect(
                    &self.loader,
                    self.leader_pos(),
                    "H_188",
                    1,
                );
                return;
            }
            Some(Outcome::TimedWalk) => {
                self.session
                    .borrow()
                    .repeat_touch()
                    .borrow_mut()
                    .start_slow();
                self.scene.borrow().start_repeat_touch_effect(
                    &self.loader,
                    self.leader_pos(),
                    "H_189",
                    -1,
                );
                "WA29"
            }
        };
        self.play_repeat_touch_sound(sound);
    }

    fn play_repeat_touch_sound(&mut self, sound: &str) {
        if let Err(error) = self.play_sound(sound) {
            log::warn!("Could not play PAL4 repeat-touch sound {sound}: {error:#}");
        }
    }

    fn sync_field_fast_effect(&mut self, restore: bool) {
        use super::session::FieldLocomotion;

        let session = self.session.borrow();
        if session.repeat_touch().borrow().slowed() {
            return;
        }
        let scene = self.scene.borrow();
        let owner = (session.field_locomotion() == FieldLocomotion::Fast)
            .then(|| scene.get_player(session.state().leader()));
        let key = owner.as_ref().map(ComRc::ptr_value);
        if restore || key != self.field_fast_effect_owner {
            self.field_fast_effect_owner = key;
            scene.select_fast_mode_effect(&self.loader, owner.as_ref());
        }
    }

    fn finish_world_update(&mut self, delta_sec: f32, advance_world: bool) {
        use super::{object_component::Pal4ObjectComponent, scene::object_component};
        use fileformats::pal4::gob::GobObjectType;

        if advance_world {
            self.tick_traversal_controller(delta_sec);
            let locomotion = self.session.borrow().effective_field_locomotion();
            let mut scene = self.scene.borrow_mut();
            let skip_late_carry = scene.platform_rider.borrow().as_ref().is_some_and(|ride| {
                object_component(ride.platform()).is_some_and(|component| {
                    let object = component.inner::<Pal4ObjectComponent>();
                    // An empty FLOAT machine cannot carry a pre-GOB script movement.
                    object.ordered_float_motion().is_some()
                        || (object.object_type() == GobObjectType::FLOAT
                            && object.traversal.is_none())
                })
            });
            if !skip_late_carry {
                scene.carry_platform_rider();
            }
            scene.update_field_pet(delta_sec, locomotion);
            drop(scene);
            self.tick_repeat_touch(delta_sec);
        }
        self.update_bgm(delta_sec);
        self.bgm_fading_out
            .retain_mut(|source| source.update(delta_sec));
        self.script_sounds.update();
        for source in self.sound_sources.values_mut() {
            source.update();
        }
        if let Some(source) = self.voice_source.as_mut() {
            source.update();
        }
        radiance::perf::gauge(
            "pal4.app_context.moving_entities",
            self.moving_entities.borrow().len() as u64,
        );
        radiance::perf::gauge(
            "pal4.app_context.rotating_entities",
            self.rotating_entities.borrow().len() as u64,
        );
        self.advance_actdrop(delta_sec);
    }

    fn tick_world_effects(&mut self, delta_sec: f32) {
        let session = self.session.borrow();
        if session.field_save_active() {
            return;
        }
        let scene = self.scene.borrow();
        let requests = scene.game_context.as_ref().map_or_else(Vec::new, |game| {
            game.inner::<super::game_context::Pal4GameContext>()
                .foot_visuals
                .borrow_mut()
                .take_pending()
        });
        if self
            .component_factory
            .supports_program(&crate::programs::PAL4_EFFECT_PROGRAM)
            && !requests.is_empty()
        {
            let effects = self
                .field_effects
                .get_or_insert_with(|| EftCombatPlayer::new_field(scene.scene.clone()));
            for request in requests {
                if !effects.play_field_foot_effect(
                    request.name,
                    request.origin,
                    request.rotation,
                    &scene.scene,
                    &self.loader,
                ) {
                    log::warn!(
                        "PAL4 field foot effect {} could not be loaded",
                        request.name
                    );
                }
            }
        }
        if let Some(effects) = &mut self.field_effects {
            let camera = scene.scene.camera();
            let view = camera.transform();
            let matrix = view.matrix();
            let right = Vec3::new(matrix[0][0], matrix[1][0], matrix[2][0]);
            let up = Vec3::new(matrix[0][1], matrix[1][1], matrix[2][1]);
            effects.update_with_camera(delta_sec, right, up, Some(EftCameraPose::from_view(view)));
        }
        scene.advance_field_effects(delta_sec, &session);
    }

    pub(super) fn play_obstacle_effect(
        &mut self,
        tag: &str,
        name: &str,
        entity: &ComRc<IEntity>,
        looping: bool,
    ) {
        let scene = self.scene.borrow().scene.clone();
        let effects = self
            .field_effects
            .get_or_insert_with(|| EftCombatPlayer::new_field(scene.clone()));
        if !effects.play_field_obstacle_effect(
            tag,
            name,
            &entity.transform().borrow(),
            looping,
            &scene,
            &self.loader,
        ) {
            log::warn!(
                "PAL4 obstacle '{}' could not load effect '{name}'",
                entity.name()
            );
        }
    }

    pub(super) fn update_obstacle_effect(&mut self, tag: &str, entity: &ComRc<IEntity>) -> bool {
        self.field_effects.as_mut().is_some_and(|effects| {
            effects.update_field_obstacle_effect(tag, &entity.transform().borrow())
        })
    }

    pub(super) fn sync_lava_move_effects(
        &mut self,
        entity: &ComRc<IEntity>,
        obstacle: &mut super::obstacle::ObjectObstacle,
    ) {
        self.scene
            .borrow()
            .sync_lava_move_effects(&self.loader, entity, obstacle);
    }

    pub(super) fn drain_obstacle_effect(&mut self, tag: &str) {
        if let Some(effects) = &mut self.field_effects {
            effects.drain_tag(tag);
        }
    }

    pub(super) fn start_indexed_player_turn(
        &mut self,
        player: i32,
        target_deg: f32,
    ) -> Option<Rc<Cell<bool>>> {
        let (slot, entity) = indexed_facing_player(&self.scene.borrow(), player)?;
        self.submit_indexed_player_turn(slot, entity, target_deg)
    }

    fn submit_indexed_player_turn(
        &mut self,
        slot: usize,
        entity: ComRc<IEntity>,
        target_deg: f32,
    ) -> Option<Rc<Cell<bool>>> {
        let (turn, active) = RotatingEntity::explicit_yaw_turn(entity, target_deg);
        let done = turn.yaw_arc.as_ref()?.done.clone();
        if active {
            turn.play_yaw_arc_animation(true);
            self.scene.borrow().clear_field_weapons(slot);
        }
        let previous = self
            .rotating_entities
            .borrow_mut()
            .insert(RotationKey::Player(slot), turn);
        if let Some(previous) = previous
            && previous.facing.is_some()
        {
            previous.blend_turn_to_idle();
        }
        Some(done)
    }

    pub(super) fn turn_current_player_to_gob(&mut self, name: &str) -> Option<Rc<Cell<bool>>> {
        let player = self.map_player(-1);
        let scene = self.scene.borrow();
        let Some(entity) = scene.try_get_player(player) else {
            log::warn!("giPlayerCurrentFaceToGOB: no actor in leader slot {player}");
            return None;
        };
        let Some(gob) = scene.get_object(name) else {
            log::warn!("giPlayerCurrentFaceToGOB: unknown GOB {name:?}");
            return None;
        };
        let offset = Vec3::sub(
            &gob.transform().borrow().position(),
            &entity.transform().borrow().position(),
        );
        let turn = RotatingEntity::toward_gob(entity, offset);
        let task = turn.yaw_arc.as_ref()?;
        let done = task.done.clone();
        if task.arc.span > 0. {
            turn.play_yaw_arc_animation(true);
            scene.clear_field_weapons(player);
        }
        drop(scene);
        let previous = self
            .rotating_entities
            .borrow_mut()
            .insert(RotationKey::Player(player), turn);
        if let Some(previous) = previous
            && previous.facing.is_some()
        {
            previous.blend_turn_to_idle();
        }
        Some(done)
    }

    pub(super) fn npc_rotate_to(&mut self, name: &str, target_deg: f32) -> Option<Rc<Cell<bool>>> {
        let entity = self.scene.borrow().get_npc(name)?;
        self.submit_npc_yaw_turn(name, entity, target_deg)
    }

    fn submit_npc_yaw_turn(
        &mut self,
        name: &str,
        entity: ComRc<IEntity>,
        target_deg: f32,
    ) -> Option<Rc<Cell<bool>>> {
        let turn = RotatingEntity::npc_set_dir(entity, target_deg);
        let done = turn.yaw_arc.as_ref()?.done.clone();
        if turn.has_active_npc_turn()
            && let Some(controller) = actor_animation_controller(&turn.entity)
            && let Err(error) = controller
                .inner::<Pal4ActorAnimationController>()
                .play_script_facing_turn()
        {
            log::warn!("PAL4 NPC turn: {name:?} could not select C02 or Z02: {error:#}");
        }
        if let Some(previous) = self.npc_flights.remove(name) {
            previous.interrupt();
        }
        let previous = self
            .rotating_entities
            .borrow_mut()
            .insert(RotationKey::Npc(name.to_string()), turn);
        if let Some(previous) = previous
            && (previous.facing.is_some() || previous.has_active_npc_turn())
        {
            previous.blend_turn_to_idle();
        }
        Some(done)
    }

    pub(super) fn run_gob_to_party_field_claim(
        &mut self,
        confirmed_raster: Option<(u32, u32)>,
        dt_sec: f32,
    ) -> Option<SceneInteraction> {
        if self.active_reward.is_some()
            || self.session.borrow().camera_input_blocked()
            || self.session.borrow().repeat_touch_open()
            || self.item_activation_running()
            || self.is_player_locked()
        {
            return None;
        }

        let (primary_down, examine_down, escape_down, client_cursor) = {
            let input = self.input.borrow();
            let primary = input
                .get_mouse_button_state(radiance::input::MouseButton::Left)
                .is_down();
            let examine = input.get_key_state(radiance::input::Key::F).is_down()
                || input
                    .get_key_state(radiance::input::Key::GamePadEast)
                    .is_down();
            let escape = input.get_key_state(radiance::input::Key::Escape).is_down();
            let cursor = input.get_client_cursor_pos();
            (primary, examine, escape, cursor)
        };
        let dt_ms = if dt_sec.is_finite() && dt_sec > 0.0 {
            (dt_sec * 1000.0).round() as u32
        } else {
            0
        };

        let leader = self.session.borrow().state().leader();
        let scene = self.scene.borrow();
        let game_com = scene.game_context.as_ref()?;
        let game = game_com.inner::<super::game_context::Pal4GameContext>();
        let decision = {
            let mut claim = game.field_claim.borrow_mut();
            claim
                .reducer
                .sample(primary_down, examine_down, escape_down, dt_ms);
            let examine_claim = claim.reducer.examine.is_fresh_claim();
            claim.resolve_tick(|| {
                scene.build_field_pick_snapshot(
                    leader,
                    confirmed_raster,
                    client_cursor,
                    examine_claim,
                )
            })
        };

        match decision {
            super::field_picker::FieldClaimDecision::Claimed(action) => match action {
                super::field_picker::ClaimedAction::Actor { function, .. } => {
                    Some(match function {
                        Some(func) if !func.is_empty() => SceneInteraction::Script(func),
                        _ => SceneInteraction::NpcWithoutCallback,
                    })
                }
                super::field_picker::ClaimedAction::Gob { entity } => {
                    scene.gob_interaction_for_entity(&entity)
                }
                super::field_picker::ClaimedAction::Evf { function, .. } => Some(function.map_or(
                    SceneInteraction::EvfWithoutCallback,
                    SceneInteraction::Script,
                )),
            },
            _ => None,
        }
    }

    pub(super) fn select_scene_interaction(&self) -> Option<SceneInteraction> {
        if self.active_reward.is_some()
            || self.session.borrow().camera_input_blocked()
            || self.session.borrow().repeat_touch_open()
            || self.item_activation_running()
        {
            return None;
        }
        let leader = self.session.borrow().state().leader();
        self.scene
            .borrow()
            .test_interaction(self.input.clone(), leader)
    }

    fn execute_scene_interaction(&mut self, interaction: SceneInteraction) -> Option<String> {
        match interaction {
            SceneInteraction::Quake(entity) => {
                self.start_object_quake(&entity);
                None
            }
            SceneInteraction::ItemActivation(entity) => {
                self.start_item_activation(&entity);
                None
            }
            SceneInteraction::Traversal(entity) => {
                self.start_traversal_controller(&entity);
                None
            }
            SceneInteraction::Camera(entity) => {
                self.start_object_camera(&entity);
                None
            }
            SceneInteraction::FieldSave => {
                self.session.borrow().request_field_save();
                None
            }
            SceneInteraction::NpcWithoutCallback | SceneInteraction::EvfWithoutCallback => None,
            SceneInteraction::Script(function) => Some(function),
            SceneInteraction::GenericExamine(..)
            | SceneInteraction::TasklessObstacleExamine(..) => {
                unreachable!("GOB examine requires its VM")
            }
            SceneInteraction::Reward(entity) => {
                self.start_object_reward(entity);
                None
            }
            SceneInteraction::Switch(entity) => {
                self.start_object_switch(&entity);
                None
            }
        }
    }

    /// Registers the periodic block script (`giTimeScript`). The original
    /// binding stores the authored period in seconds without a minimum.
    ///
    /// Dispatch remains opt-in via `YAOBOW_PAL4_TIME_SCRIPT=1` until
    /// the stock callback families have been validated.
    pub fn set_time_script(&mut self, period_sec: f32, function: &str) {
        if !Self::time_scripts_enabled() {
            log::debug!(
                "giTimeScript('{}'): periodic block scripts are disabled \
                 (set YAOBOW_PAL4_TIME_SCRIPT=1 to enable)",
                function
            );
            return;
        }

        self.time_script = Some(TimeScript {
            function: function.to_string(),
            period_sec,
            elapsed_sec: 0.,
        });
    }

    fn time_scripts_enabled() -> bool {
        static FLAG: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        *FLAG.get_or_init(|| {
            std::env::var("YAOBOW_PAL4_TIME_SCRIPT")
                .map(|v| !v.is_empty() && v != "0")
                .unwrap_or(false)
        })
    }

    /// Cancels the periodic block script (`giTimeScriptTerminate`, or
    /// a scene/block change — the incoming block init re-registers its
    /// own).
    pub fn clear_time_script(&mut self) {
        self.time_script = None;
    }

    pub(crate) fn poll_time_script(
        &mut self,
        delta_sec: f32,
        script_present: bool,
    ) -> Option<String> {
        let controller_inactive = self.player_controller_inactive();
        self.time_script
            .as_mut()?
            .advance(delta_sec, controller_inactive, script_present)
    }

    pub fn set_actdrop(&mut self, darkness: InterpValue<f32>) {
        self.script_flash = ScriptFlashLayer::default();
        self.actdrop.set_darkness(darkness);
    }

    pub(super) fn start_script_flash(
        &mut self,
        duration: f32,
        out: bool,
        keep: i32,
        color: ScriptFlashColor,
    ) -> bool {
        self.script_flash
            .start(&mut self.actdrop, duration, out, keep, color)
    }

    pub(super) fn script_flash_finished(&self) -> bool {
        self.script_flash.finished(&self.actdrop)
    }

    fn advance_actdrop(&mut self, delta_sec: f32) {
        let fast_forward = self.fast_forward();
        self.script_flash
            .advance(&mut self.actdrop, delta_sec, fast_forward);
    }

    pub(crate) fn blend_player(
        &mut self,
        player: i32,
        duration: f32,
        visible: bool,
    ) -> Option<Rc<Cell<bool>>> {
        let entity = usize::try_from(player)
            .ok()
            .and_then(|slot| self.scene.borrow().try_get_player(slot));
        let Some(entity) = entity else {
            log::warn!("PAL4 player blend: invalid party slot {player}");
            return None;
        };
        Some(self.blend_actor(entity, duration, visible))
    }

    pub(crate) fn blend_npc(
        &mut self,
        name: &str,
        duration: f32,
        visible: bool,
    ) -> Option<Rc<Cell<bool>>> {
        let entity = self.scene.borrow().get_npc(name)?;
        if visible {
            detach_npc_ground_motion(&mut self.moving_entities.borrow_mut(), &entity);
        }
        let completed = self.blend_actor(entity.clone(), duration, visible);
        if !visible && completed.get() {
            detach_npc_ground_motion(&mut self.moving_entities.borrow_mut(), &entity);
        }
        Some(completed)
    }

    pub(super) fn blend_monster(
        &mut self,
        name: &str,
        duration: f32,
        visible: bool,
    ) -> Option<Rc<Cell<bool>>> {
        let entity = self.scene.borrow().script_monster_actor(name)?;
        Some(self.blend_actor(entity, duration, visible))
    }

    fn blend_actor(
        &mut self,
        entity: ComRc<IEntity>,
        duration: f32,
        visible: bool,
    ) -> Rc<Cell<bool>> {
        let fast_forward = self.fast_forward();
        ActorBlend::schedule(
            &mut self.actor_blends,
            &mut self.scene.borrow_mut(),
            entity,
            duration,
            visible,
            fast_forward,
        )
    }

    pub fn get_actdrop(&self) -> &ActDrop {
        &self.actdrop
    }

    pub fn set_leader(&mut self, leader: i32) {
        let leader = leader as usize;
        let (previous, in_team) = {
            let mut session = self.session.borrow_mut();
            let state = session.state_mut();
            let previous = state.leader();
            let in_team = state.player(leader).is_some_and(|player| player.in_team);
            state.set_leader(leader);
            (previous, in_team)
        };
        self.enable_player(leader, true);
        // Route the (single) per-scene actor controller to the new
        // leader's entity. Without this, the previous leader's
        // controller would keep ticking floor/wall raycasts against
        // its own (now hidden) entity — manifesting as "invisible
        // walls" or "phasing through walls" after a leader switch.
        self.scene
            .borrow_mut()
            .set_active_leader(previous, leader, in_team);
        if let Some(game) = self.scene.borrow().game_context.as_ref() {
            game.inner::<super::game_context::Pal4GameContext>()
                .on_set_leader_invalidation();
        }
        if self.field_pet_requested && (previous != leader || !self.scene.borrow().has_field_pet())
        {
            self.refresh_field_pet(leader);
        }
    }

    pub(super) fn set_field_pet_visible(&mut self, requested: bool) {
        self.field_pet_requested = requested;
        let leader = self.session.borrow().state().leader();
        self.refresh_field_pet(leader);
    }

    fn refresh_field_pet(&self, leader: usize) {
        if let Err(error) = self.scene.borrow_mut().refresh_field_pet(
            &self.loader,
            self.field_pet_requested,
            leader,
        ) {
            log::warn!("Could not refresh the PAL4 field pet: {error:#}");
        }
    }

    pub(super) fn set_script_leader(&mut self, leader: i32) {
        let old_leader = self.persistent_state().leader();
        if !(0..super::states::persistent_state::PLAYER_COUNT as i32).contains(&leader) {
            log::warn!("PAL4 giPlayerSetLeader: invalid player slot {leader}");
            return;
        }
        if old_leader == leader as usize {
            return;
        }
        {
            let mut state = self.persistent_state_mut();
            let slot = leader as usize;
            if !state.player(slot).is_some_and(|player| player.in_team) {
                state.set_leader(slot);
                return;
            }
        }
        let follow = self.persistent_state().camera_follows_player(old_leader);
        self.set_leader(leader);
        self.persistent_state_mut().set_camera_auto_seek(follow);

        // Retail rebinds MainCamera, not the camera currently owned by a shot.
        if self.camera_running() || self.object_camera_running() {
            return;
        }
        self.seek_camera_to_leader();
        let player = self.scene.borrow().get_player(leader as usize);
        self.correct_main_camera_yaw(&player, self.leader_camera_target());
    }

    pub(super) fn flush_tail_y_angle(&self) {
        // Retail corrects MainCamera even when a different wrapper is selected.
        // The port has no separate MainCamera pose while a shot owns the view.
        if self.camera_running() || self.object_camera_running() {
            return;
        }
        let (leader, target) = {
            let state = self.persistent_state();
            (state.leader(), state.camera_target())
        };
        let Some(target) = target else {
            return;
        };
        let player = {
            let scene = self.scene.borrow();
            if scene.actor_controller().is_none() {
                return;
            }
            scene.try_get_player(leader)
        };
        if let Some(player) = player {
            self.correct_main_camera_yaw(&player, target);
        }
    }

    fn correct_main_camera_yaw(&self, player: &ComRc<IEntity>, target: Vec3) {
        let Some(scene) = self.scene_manager.scene() else {
            return;
        };
        let mut camera = scene.camera_mut();
        apply_main_camera_yaw_correction(
            camera.transform_mut(),
            target,
            &player.transform().borrow(),
            &mut self.persistent_state_mut(),
        );
    }

    pub fn switch_leader_in_scene(&mut self, new_leader: usize) {
        if new_leader >= super::states::persistent_state::PLAYER_COUNT {
            return;
        }
        let mut old_pos_mat = None;
        for slot in 0..super::states::persistent_state::PLAYER_COUNT {
            if slot == new_leader {
                continue;
            }
            let scene = self.scene.borrow();
            let entity = scene.get_player(slot);
            if entity.visible() {
                let tr = entity.transform();
                let t = tr.borrow();
                old_pos_mat = Some((slot, t.position(), *t.matrix()));
                break;
            }
        }
        if let Some((old_slot, pos, mat)) = old_pos_mat {
            self.enable_player(old_slot, false);
            let scene = self.scene.borrow();
            let next = scene.get_player(new_leader);
            let tr = next.transform();
            let mut t = tr.borrow_mut();
            t.set_matrix(mat);
            t.set_position(&pos);
        }
        self.set_leader(new_leader as i32);
    }

    pub fn set_player_pos(&mut self, player: i32, pos: &Vec3) {
        let player = self.map_player(player);

        // NOTE: do *not* force the player visible here. Positioning and
        // visibility are independent in the original ABI: cutscenes
        // routinely hide the leader (`giPlayerCurrentSetVisible(0)`),
        // then park his entity somewhere out of the way with
        // `giPlayerCurrentSetPos` while a scripted stand-in NPC plays
        // the scene. Re-enabling here made the hidden leader pop back
        // in — visible as a duplicate protagonist during e.g. Q03/XN03Y.
        // The leader is made visible on block entry instead, by
        // `swap_pal4_scene` -> `set_leader`.
        let entity = self.scene.borrow().get_player(player);
        entity.transform().borrow_mut().set_position(pos);
        super::field_order::mark_holder_write(&entity);
    }

    pub(super) fn set_script_player_pos(&mut self, player: Option<usize>, pos: &Vec3) {
        let slot = player.unwrap_or_else(|| self.leader());
        let scene = self.scene.borrow();
        let Some(entity) = scene.try_get_player(slot) else {
            log::warn!("PAL4 scripted player position: invalid party slot {slot}");
            return;
        };
        let controller = actor_animation_controller(&entity);
        let published_pos = {
            let transform = entity.transform();
            let mut transform = transform.borrow_mut();
            if controller.is_some() {
                transform.set_position(pos);
                super::field_order::mark_holder_write(&entity);
            }
            transform.position()
        };
        if let Some(game) = &scene.game_context {
            game.inner::<super::game_context::Pal4GameContext>()
                .refresh_script_position_surface(slot, published_pos);
        }
        if let Some(controller) = controller
            && let Err(error) = controller
                .inner::<Pal4ActorAnimationController>()
                .play_script_position_idle()
        {
            log::warn!("PAL4 scripted player position: slot {slot} has no usable C01: {error:#}");
        }
        let key = ActorId::Player(slot);
        let mut moving = self.moving_entities.borrow_mut();
        if moving.get_mut(&key).is_some_and(|movement| {
            movement.entity.ptr_value() == entity.ptr_value()
                && movement.interrupt_player_route_key(player.is_none())
        }) {
            moving.remove(&key);
        }
    }

    pub fn random_player_pos(&mut self, player: i32, min_dist: f32, max_dist: f32) {
        if !min_dist.is_finite() || !max_dist.is_finite() {
            return;
        }
        let player_idx = self.map_player(player);
        let (base_pos, world_com) = {
            let scene = self.scene.borrow();
            let pos = scene.get_player(player_idx).transform().borrow().position();
            (pos, scene.scene.collision_world())
        };
        let world = world_com.inner::<radiance::components::collision::CollisionWorldComponent>();
        let random = self.loader.crt_random();
        for _ in 0..100 {
            let candidate = random.player_position_candidate(base_pos, min_dist, max_dist);
            let ray_start = Vec3::new(candidate.x, candidate.y + 100.0, candidate.z);
            if let Some(depth) = world.cast_aa_ny(&ray_start) {
                if depth <= 200.0 {
                    let landed = Vec3::new(ray_start.x, ray_start.y - depth, ray_start.z);
                    self.set_player_pos(player, &landed);
                    return;
                }
            }
        }
    }

    pub(super) fn random_current_player_pos(&self, min_dist: f32, max_dist: f32) {
        if !min_dist.is_finite() || !max_dist.is_finite() {
            log::warn!("giPlayerCurrentRandomPosition: non-finite distance");
            return;
        }
        let leader = self.leader();
        let scene = self.scene.borrow();
        let Some(player) = scene.try_get_player(leader) else {
            log::warn!("giPlayerCurrentRandomPosition: invalid leader slot {leader}");
            return;
        };
        let transform = player.transform();
        let base = transform.borrow().position();
        let game = scene
            .game_context
            .as_ref()
            .map(|game| game.inner::<super::game_context::Pal4GameContext>());
        let random = self.loader.crt_random();
        for _ in 0..100 {
            let candidate = random.player_position_candidate(base, min_dist, max_dist);
            let blocked = scene.random_placement_blocked(candidate);
            let support = game.and_then(|game| game.random_placement_support(leader, candidate));
            if let (false, Some(position), Some(game)) = (blocked, support, game) {
                game.publish_random_placement(&player, position);
                return;
            }
        }
    }

    pub fn enable_player(&mut self, player: usize, enable: bool) {
        let player = self.scene.borrow().get_player(player);
        player.set_visible(enable);
        player.set_enabled(enable);
    }

    pub fn enable_object(&mut self, object: &str, enable: bool) {
        use super::{object_component::Pal4ObjectComponent, scene::object_component};

        let scene = self.scene.borrow();
        let entity = scene.enable_object(object, enable);
        if let Some(object) = entity {
            if object_component(&object).is_none_or(|component| {
                component.inner::<Pal4ObjectComponent>().minimap_marker() == 0
            }) {
                scene.refresh_authored_minimap_icons();
            }
            drop(scene);
            self.persist_pickup_reward(&object);
            self.persist_object_motion(&object);
            self.persist_fixed_platform(&object);
            self.persist_traversal_controller(&object);
            self.persist_static_activation(&object);
            self.persist_effect_activation(&object);
            self.persist_flag_activation(&object);
            self.persist_timer_activation(&object);
            self.persist_model_activation(&object);
        } else if scene.set_sound_gob_active(object, enable) {
            scene.refresh_authored_minimap_icons();
        }
    }

    pub(crate) fn activate_object(&self, name: &str, active: bool) -> bool {
        let entity = self.scene.borrow().activate_object(name, active);
        let Some(entity) = entity else {
            return false;
        };
        self.persist_object_motion(&entity);
        self.persist_static_activation(&entity);
        self.persist_effect_activation(&entity);
        self.persist_flag_activation(&entity);
        self.persist_timer_activation(&entity);
        self.persist_model_activation(&entity);
        true
    }

    pub fn get_player_pos(&mut self, player: i32) -> Vec3 {
        let player = self.map_player(player);

        self.scene
            .borrow()
            .get_player(player)
            .transform()
            .borrow()
            .position()
    }

    pub(super) fn player_to(
        &mut self,
        player: usize,
        target: &Vec3,
        run: bool,
    ) -> Option<Rc<Cell<bool>>> {
        self.start_player_tween(player, target, run, false, false)
    }

    pub(super) fn player_back_to(
        &mut self,
        player: usize,
        target: &Vec3,
    ) -> Option<Rc<Cell<bool>>> {
        self.start_player_tween(player, target, false, true, false)
    }

    pub(super) fn current_player_walk_to(&mut self, target: &Vec3) -> Option<Rc<Cell<bool>>> {
        self.start_player_tween(self.leader(), target, false, false, true)
    }

    fn start_player_tween(
        &mut self,
        player: usize,
        target: &Vec3,
        run: bool,
        reverse_facing: bool,
        current_player_key: bool,
    ) -> Option<Rc<Cell<bool>>> {
        let scene = self.scene.borrow();
        let entity = scene.try_get_player(player)?;
        if scene.game_context.is_some() && scene.npc_floor.is_none() {
            log::warn!("PAL4 scripted party move: no floor navigation for slot {player}");
            return None;
        }

        let mut moving_entity =
            MovingEntity::player_tween(entity.clone(), *target, run, reverse_facing);
        let done = Rc::new(Cell::new(false));
        if let Some(floor) = &scene.npc_floor {
            let Some(radius) = scene
                .game_context
                .as_ref()
                .map(|game| game.inner::<Pal4GameContext>().player_diameters()[player] * 0.5)
                .filter(|radius| radius.is_finite() && *radius > 0.)
            else {
                log::warn!("PAL4 scripted party move: missing navigation radius for slot {player}");
                return None;
            };
            let start = entity.transform().borrow().position();
            if !moving_entity.route_player(floor, start, radius, run) {
                retire_player_route_after_rejection(
                    &mut self.moving_entities.borrow_mut(),
                    player,
                    &entity,
                    floor,
                    *target,
                );
                log::warn!(
                    "PAL4 scripted party move: no floor route for slot {player} to {target:?}"
                );
                return None;
            }
            if let Some(route) = &mut moving_entity.player_route {
                route.waits[usize::from(current_player_key)] = Some(ActorTaskWait(done.clone()));
            }
        } else {
            moving_entity.move_wait = Some(ActorTaskWait(done.clone()));
        }

        let animation = if run {
            Pal4ActorAnimation::Run
        } else {
            Pal4ActorAnimation::Walk
        };

        scene.start_script_player_motion(player, animation);
        install_player_movement(
            &mut self.moving_entities.borrow_mut(),
            player,
            moving_entity,
        );
        Some(done)
    }

    pub(super) fn start_current_player_movement(
        &mut self,
        duration: f32,
        target: Vec3,
    ) -> Option<Rc<Cell<bool>>> {
        let player = self.map_player(-1);
        let scene = self.scene.borrow();
        let actor = scene.try_get_player(player)?;
        if !actor.visible() {
            return None;
        }
        let Some(controller) = actor_animation_controller(&actor) else {
            log::debug!("giPlayerCurrentMovement: party slot {player} has no actor controller");
            return None;
        };
        if let Err(error) = controller
            .inner::<Pal4ActorAnimationController>()
            .prepare_timed_player_move()
        {
            log::warn!(
                "giPlayerCurrentMovement: could not select C01 for slot {player}: {error:#}"
            );
        }
        if !duration.is_finite() || duration <= 0.0 {
            log::warn!("giPlayerCurrentMovement: invalid duration {duration}");
            return None;
        }
        if ![target.x, target.y, target.z]
            .into_iter()
            .all(f32::is_finite)
        {
            log::warn!("giPlayerCurrentMovement: non-finite target {target:?}");
            return None;
        }
        let start = actor.transform().borrow().position();
        let position = TimedActorPosition::new(start, target, duration);
        let done = position.done.clone();
        self.current_player_movements
            .push(CurrentPlayerMovement { actor, position });
        Some(done)
    }

    pub(super) fn tick_timed_actor_positions(&mut self, delta_sec: f32) {
        self.current_player_movements
            .retain_mut(|movement| movement.tick(delta_sec));
        self.npc_flights.retain(|_, flight| flight.tick(delta_sec));
    }

    pub(super) fn start_npc_flight(&mut self, name: &str, target: Vec3) -> Option<Rc<Cell<bool>>> {
        let Some(entity) = self.scene.borrow().get_npc(name) else {
            log::debug!("giNPCFlyTo: no NPC named {name:?}");
            return None;
        };
        let flight = NpcFlight::start(entity, target)?;
        let done = flight.position.done.clone();
        // The incoming host selects C02 and facing before replacing the old task.
        if let Some(previous) = self.npc_flights.insert(name.to_string(), flight) {
            previous.interrupt();
        }
        if let Some(previous) = self
            .rotating_entities
            .borrow_mut()
            .remove(&RotationKey::Npc(name.to_string()))
            && let Some(controller) = actor_animation_controller(&previous.entity)
            && let Err(error) = controller
                .inner::<Pal4ActorAnimationController>()
                .blend_script_turn_to_idle()
        {
            log::warn!("giNPCFlyTo: NPC {name:?} could not blend to idle: {error:#}");
        }
        Some(done)
    }

    pub(super) fn set_script_player_visible(&self, slot: usize, visible: bool) {
        set_script_player_visibility(
            &self.scene.borrow(),
            &mut self.moving_entities.borrow_mut(),
            slot,
            visible,
        );
    }

    pub(super) fn start_player_end_move(&mut self, player: Option<i32>) -> Option<Rc<Cell<bool>>> {
        let slot = player.map_or_else(|| self.map_player(-1), |id| id as usize);
        let scene = self.scene.borrow();
        let Some(entity) = scene.try_get_player(slot) else {
            log::warn!("PAL4 EndMove: invalid party slot {slot}");
            return None;
        };
        scene.clear_field_weapons(slot);
        drop(scene);
        Some(self.start_end_move(ActorId::Player(slot), entity, player.is_none()))
    }

    pub(super) fn start_npc_end_move(&mut self, name: String) -> Option<Rc<Cell<bool>>> {
        let Some(entity) = self.scene.borrow().get_npc(&name) else {
            log::debug!("giNpcEndMove: no NPC named {name:?}");
            return None;
        };
        Some(self.start_end_move(ActorId::Npc(name), entity, false))
    }

    fn start_end_move(
        &mut self,
        actor: ActorId,
        entity: ComRc<IEntity>,
        current_player: bool,
    ) -> Rc<Cell<bool>> {
        EndMoveWaiter::schedule(
            &mut self.end_move_waiters,
            &mut self.moving_entities.borrow_mut(),
            actor,
            entity,
            current_player,
        )
    }

    pub(super) fn has_end_move_waiter(&self, actor: &ActorId, entity: &ComRc<IEntity>) -> bool {
        self.end_move_waiters
            .iter()
            .any(|waiter| &waiter.actor == actor && waiter.entity.ptr_value() == entity.ptr_value())
    }

    pub(super) fn tick_end_move_waiters(&mut self) {
        let moving = self.moving_entities.borrow();
        self.end_move_waiters.retain(|waiter| {
            waiter.poll(&moving, |entity| {
                if let Some(controller) = actor_animation_controller(entity)
                    && let Err(error) = controller
                        .inner::<Pal4ActorAnimationController>()
                        .play_end_move_idle()
                {
                    log::warn!(
                        "PAL4 EndMove: {:?} could not select C01 or Z01: {error:#}",
                        waiter.actor
                    );
                }
            })
        });
    }

    pub(super) fn set_player_costume(&mut self, slot: i32, alternate: bool) {
        let slot = slot as usize;
        let (outgoing, incoming) = {
            let mut scene = self.scene.borrow_mut();
            match scene.reload_player_costume(&self.loader, slot, alternate) {
                Ok(Some(outgoing)) => (outgoing, scene.get_player(slot)),
                Ok(None) => return,
                Err(error) => {
                    log::warn!("Could not reload PAL4 player costume in slot {slot}: {error:#}");
                    return;
                }
            }
        };
        {
            let mut moving = self.moving_entities.borrow_mut();
            let key = ActorId::Player(slot);
            // Retail clears the ground route when removing the actor for reload.
            if moving
                .get(&key)
                .is_some_and(|movement| movement.entity.ptr_value() == outgoing.ptr_value())
            {
                moving.remove(&key);
            }
        }
        for blend in &mut self.actor_blends {
            if blend.entity.ptr_value() == outgoing.ptr_value() {
                blend.entity = incoming.clone();
                blend.model = super::object_blend::Model::new_clump(&incoming);
                blend.publish_alpha(super::object_blend::linear_blend_alpha(
                    f64::from(blend.elapsed),
                    blend.duration,
                    !blend.visible,
                ));
            }
        }
        if self.field_pet_requested && self.session.borrow().state().leader() == slot {
            self.refresh_field_pet(slot);
        }
    }

    pub(super) fn set_script_npc_visible(&mut self, name: &str, visible: bool) {
        let scene = self.scene.borrow();
        if let Some(npc) = scene.get_npc(name) {
            detach_npc_ground_motion(&mut self.moving_entities.borrow_mut(), &npc);
            scene.set_script_actor_visible(&npc, visible);
        }
    }

    pub(super) fn delete_script_npc(&mut self, name: &str) {
        let Some(npc) = self.scene.borrow_mut().delete_script_npc(name) else {
            return;
        };
        self.moving_entities
            .borrow_mut()
            .remove(&ActorId::Npc(name.to_string()));
        if let Some(flight) = self.npc_flights.remove(name) {
            flight.position.done.set(true);
        }
        self.end_move_waiters.retain(|waiter| {
            if matches!(&waiter.actor, ActorId::Npc(npc) if npc == name) {
                waiter.done.set(true);
                false
            } else {
                true
            }
        });
        self.actor_blends
            .retain(|blend| blend.entity.ptr_value() != npc.ptr_value());
    }

    pub(super) fn start_npc_ground_move(
        &self,
        name: &str,
        target: Vec3,
        motion: ScriptNpcGroundMotion,
    ) -> Option<Rc<Cell<bool>>> {
        let host = motion.host();
        let scene = self.scene.borrow();
        let Some(entity) = scene.get_npc(name) else {
            log::debug!("{host}: no NPC named {name:?}");
            return None;
        };
        let Some((floor, controller)) = scene
            .npc_floor
            .as_ref()
            .zip(actor_animation_controller(&entity))
        else {
            log::warn!("{host}: NPC {name:?} requires a model and floor navigation");
            return None;
        };
        if scene.game_context.is_none() {
            log::warn!("{host}: no scene context for NPC {name:?}");
            return None;
        }
        let controller = controller.inner::<Pal4ActorAnimationController>();
        let (model, loader) = controller.model_asset();
        let Some((_, radius)) = loader.actor_local_sphere(model) else {
            log::warn!("{host}: no navigation radius for NPC {name:?}");
            return None;
        };
        let start = entity.transform().borrow().position();
        let key = ActorId::Npc(name.to_string());
        let mut moving = self.moving_entities.borrow_mut();
        let Some(route) = floor.route(start, target, radius) else {
            log::warn!("{host}: NPC {name:?} has no floor route to {target:?}");
            retire_npc_ground_move_after_rejection(&mut moving, &key, &entity, floor, target);
            return None;
        };
        let (primary, animation) = match motion {
            ScriptNpcGroundMotion::Run => ("C03", Pal4ActorAnimation::Run),
            ScriptNpcGroundMotion::Walk | ScriptNpcGroundMotion::Back => {
                ("C02", Pal4ActorAnimation::Walk)
            }
        };
        if let Err(error) = controller.play_script_ground_move(primary, animation) {
            log::warn!("{host}: NPC {name:?} could not select {primary} or Z02: {error:#}");
        }
        Some(schedule_npc_ground_move(
            &mut moving,
            key,
            entity,
            target,
            floor.clone(),
            route,
            motion,
        ))
    }

    pub(super) fn npc_walk_to(&mut self, name: &str, target: &Vec3) -> Option<Rc<Cell<bool>>> {
        let scene = self.scene.borrow();
        let Some(entity) = scene.get_npc(name) else {
            log::debug!("giNpcWalkTo: no NPC named {name:?}");
            return None;
        };
        if scene.game_context.is_some() && scene.npc_floor.is_none() {
            log::warn!("giNpcWalkTo: no floor navigation for NPC {name:?}");
            return None;
        }
        let controller = actor_animation_controller(&entity);
        let actor = ActorId::Npc(name.to_string());
        let start = entity.transform().borrow().position();
        let authored = scene.has_npc_pedestrian(&entity);
        let mut npc_walk = Some(NpcWalkPhase::Queued(authored.then_some(start)));
        if let Some(floor) = &scene.npc_floor
            && scene.game_context.is_some()
            && let Some(controller) = &controller
        {
            let (model, loader) = controller
                .inner::<Pal4ActorAnimationController>()
                .model_asset();
            if let Some((_, radius)) = loader.actor_local_sphere(model) {
                let Some(route) = floor.route(start, *target, radius) else {
                    log::warn!("PAL4 NPC WalkTo: no floor route for {name:?} to {target:?}");
                    retire_npc_ground_move_after_rejection(
                        &mut self.moving_entities.borrow_mut(),
                        &actor,
                        &entity,
                        floor,
                        *target,
                    );
                    return None;
                };
                npc_walk = Some(NpcWalkPhase::Routed(floor.clone(), route));
            }
        }
        if let Some(controller) = controller
            && let Err(error) = controller
                .inner::<Pal4ActorAnimationController>()
                .play_script_ground_move("C02", Pal4ActorAnimation::Walk)
        {
            log::warn!("giNpcWalkTo: NPC {name:?} could not select C02 or Z02: {error:#}");
        }
        drop(scene);

        let mut moving = self.moving_entities.borrow_mut();
        if moving
            .get(&actor)
            .is_some_and(|previous| previous.entity.ptr_value() == entity.ptr_value())
            && let Some(NpcWalkPhase::Routed(floor, route)) = npc_walk
        {
            return Some(schedule_npc_ground_move(
                &mut moving,
                actor,
                entity,
                *target,
                floor,
                route,
                ScriptNpcGroundMotion::Walk,
            ));
        }

        let done = Rc::new(Cell::new(false));
        let moving_entity = MovingEntity {
            entity,
            target: target.clone(),
            tween_speed: 75.,
            reverse_facing: false,
            npc_walk,
            npc_ground: None,
            cancelled: false,
            move_wait: Some(ActorTaskWait(done.clone())),
            player_route: None,
        };

        moving.insert(actor, moving_entity);
        Some(done)
    }

    pub(super) fn poll_npc_ground_moves(&mut self) {
        self.moving_entities
            .borrow_mut()
            .retain(|_, movement| movement.poll_npc_ground_move());
    }

    fn tick_scripted_npc_walks(&mut self, dt: f32) {
        let mut finished = Vec::new();
        let scene = self.scene.borrow();
        self.moving_entities.borrow_mut().retain(|actor, movement| {
            let ActorId::Npc(name) = actor else {
                return true;
            };
            let Some(phase) = movement.npc_walk.take() else {
                return true;
            };
            if let NpcWalkPhase::Routed(floor, _) = &phase
                && scene
                    .npc_floor
                    .as_ref()
                    .is_none_or(|current| !Rc::ptr_eq(current, floor))
            {
                return false;
            }
            if !movement.entity.enabled() {
                movement.npc_walk = Some(phase);
                return true;
            }
            // The route's first update selects its waypoint; a later update
            // clears the active flag after the destination has been published.
            movement.npc_walk = Some(match phase {
                NpcWalkPhase::Queued(position) => NpcWalkPhase::Moving(position),
                NpcWalkPhase::Moving(position) if dt > 0. => {
                    let start =
                        position.unwrap_or_else(|| movement.entity.transform().borrow().position());
                    match movement.step_from(45. * dt, start) {
                        Some(next) => NpcWalkPhase::Moving(position.map(|_| next)),
                        None => NpcWalkPhase::Arrived,
                    }
                }
                NpcWalkPhase::Moving(position) => NpcWalkPhase::Moving(position),
                NpcWalkPhase::Interrupted => NpcWalkPhase::Interrupted,
                NpcWalkPhase::Routed(floor, mut route) => {
                    let Some(game) = &scene.game_context else {
                        let host = movement
                            .npc_ground
                            .as_ref()
                            .map_or("giNpcWalkTo", |task| task.motion.host());
                        log::warn!("{host}: lost BSP context for {name:?}");
                        return false;
                    };
                    let game = game.inner::<Pal4GameContext>();
                    let speed = movement
                        .npc_ground
                        .as_ref()
                        .map_or(45., |task| task.motion.speed());
                    match route.update(&floor, speed * dt, |a, b| game.npc_bsp_clear(a, b)) {
                        RouteUpdate::Active => NpcWalkPhase::Routed(floor, route),
                        RouteUpdate::Moved { position, heading } => {
                            movement.publish_route_step(position, heading);
                            NpcWalkPhase::Routed(floor, route)
                        }
                        RouteUpdate::Finished if movement.npc_ground.is_some() => {
                            NpcWalkPhase::Arrived
                        }
                        RouteUpdate::Finished => {
                            finished.push((name.clone(), movement.entity.clone()));
                            return false;
                        }
                    }
                }
                NpcWalkPhase::Arrived if movement.npc_ground.is_some() => NpcWalkPhase::Arrived,
                NpcWalkPhase::Arrived => {
                    finished.push((name.clone(), movement.entity.clone()));
                    return false;
                }
            });
            true
        });
        drop(scene);
        for (name, entity) in finished {
            if !self.has_end_move_waiter(&ActorId::Npc(name.clone()), &entity)
                && let Some(controller) = actor_animation_controller(&entity)
                && let Err(error) = controller
                    .inner::<Pal4ActorAnimationController>()
                    .play_script_ground_idle()
            {
                log::warn!("giNpcWalkTo: NPC {name:?} could not select C01 or Z01: {error:#}");
            }
        }
    }

    pub fn npc_moving(&mut self, name: &str) -> bool {
        self.moving_entities
            .borrow()
            .contains_key(&ActorId::Npc(name.to_string()))
    }

    pub fn player_lookat(&mut self, player: i32, target: &Vec3) {
        let player = self.map_player(player);

        self.scene
            .borrow()
            .get_player(player)
            .transform()
            .borrow_mut()
            .look_at(target);
    }

    pub(super) fn start_player_facing_player(
        &mut self,
        source: i32,
        target: i32,
    ) -> Option<Rc<Cell<bool>>> {
        let (slot, actor, target) = indexed_facing_party(&self.scene.borrow(), source, target)?;
        Some(self.start_facing_turn(RotationKey::Player(slot), actor, target, Some(slot)))
    }

    pub(super) fn start_player_facing_current_player(
        &mut self,
        source: i32,
    ) -> Option<Rc<Cell<bool>>> {
        let (slot, actor, target) = {
            let scene = self.scene.borrow();
            let (slot, actor) = indexed_facing_player(&scene, source)?;
            (slot, actor, scene.try_get_player(self.leader())?)
        };
        let offset = Vec3::sub(
            &target.transform().borrow().position(),
            &actor.transform().borrow().position(),
        );
        self.submit_indexed_player_turn(slot, actor, gob_facing_yaw(offset))
    }

    pub(super) fn start_player_facing_npc(
        &mut self,
        player: i32,
        name: &str,
    ) -> Option<Rc<Cell<bool>>> {
        let (slot, actor, target) = indexed_facing_actors(&self.scene.borrow(), player, name)?;
        Some(self.start_facing_turn(RotationKey::Player(slot), actor, target, Some(slot)))
    }

    pub(super) fn start_npc_facing_player(
        &mut self,
        name: &str,
        player: i32,
    ) -> Option<Rc<Cell<bool>>> {
        let (_, target, actor) = indexed_facing_actors(&self.scene.borrow(), player, name)?;
        Some(self.start_facing_turn(RotationKey::Npc(name.to_string()), actor, target, None))
    }

    pub(super) fn start_current_player_facing_npc(&mut self, name: &str) -> Option<Rc<Cell<bool>>> {
        let player = self.map_player(-1);
        let (actor, target) = {
            let scene = self.scene.borrow();
            (scene.try_get_player(player)?, scene.get_npc(name)?)
        };
        Some(self.start_facing_turn(
            RotationKey::NamedPlayer(name.to_string()),
            actor,
            target,
            Some(player),
        ))
    }

    pub(super) fn start_npc_facing_current_player(&mut self, name: &str) -> Option<Rc<Cell<bool>>> {
        let player = self.map_player(-1);
        let (actor, target) = {
            let scene = self.scene.borrow();
            (scene.get_npc(name)?, scene.try_get_player(player)?)
        };
        Some(self.start_facing_turn(RotationKey::Npc(name.to_string()), actor, target, None))
    }

    pub(super) fn start_npc_facing_npc(
        &mut self,
        source: &str,
        target: &str,
    ) -> Option<Rc<Cell<bool>>> {
        let (actor, target) = {
            let scene = self.scene.borrow();
            (scene.get_npc(source)?, scene.get_npc(target)?)
        };
        Some(self.start_facing_turn(RotationKey::Npc(source.to_string()), actor, target, None))
    }

    fn start_facing_turn(
        &mut self,
        key: RotationKey,
        actor: ComRc<IEntity>,
        target: ComRc<IEntity>,
        player: Option<usize>,
    ) -> Rc<Cell<bool>> {
        let offset = Vec3::sub(
            &target.transform().borrow().position(),
            &actor.transform().borrow().position(),
        );
        let (turn, done) = RotatingEntity::facing(actor, gob_facing_yaw(offset));
        self.submit_facing_turn(key, turn, player);
        done
    }

    pub(super) fn npc_reset_dir(&mut self, name: &str) -> Option<Rc<Cell<bool>>> {
        let Some((actor, yaw)) = self.scene.borrow().npc_reset_facing(name) else {
            log::debug!("giNpcResetDir: no live NPC and authored facing pair for {name:?}");
            return None;
        };
        self.submit_npc_yaw_turn(name, actor, yaw)
    }

    fn submit_facing_turn(
        &mut self,
        key: RotationKey,
        turn: RotatingEntity,
        player: Option<usize>,
    ) {
        if turn.will_turn() {
            if let Some(controller) = actor_animation_controller(&turn.entity)
                && let Err(error) = controller
                    .inner::<Pal4ActorAnimationController>()
                    .play_script_facing_turn()
            {
                log::warn!("PAL4 facing turn: cannot select a turn clip: {error:#}");
            }
            if let Some(slot) = player {
                self.scene.borrow().clear_field_weapons(slot);
            }
        }
        if let RotationKey::Npc(name) = &key
            && let Some(previous) = self.npc_flights.remove(name)
        {
            previous.interrupt();
        }
        if let Some(previous) = self.rotating_entities.borrow_mut().insert(key, turn) {
            previous.blend_turn_to_idle();
        }
    }

    pub fn npc_pos(&self, name: &str) -> Option<Vec3> {
        self.scene
            .borrow()
            .get_npc(name)
            .map(|e| e.transform().borrow().position())
    }

    pub fn npc_set_pos(&mut self, name: &str, pos: &Vec3) {
        if let Some(entity) = self.scene.borrow().get_npc(name) {
            entity.transform().borrow_mut().set_position(pos);
        }
    }

    pub(super) fn set_script_npc_position(&self, name: &str, position: &Vec3) {
        set_script_npc_position(&self.scene.borrow(), &self.moving_entities, name, position);
    }

    pub fn npc_set_ang(&mut self, name: &str, ang: f32) {
        if let Some(entity) = self.scene.borrow().get_npc(name) {
            entity
                .transform()
                .borrow_mut()
                .clear_rotation()
                .rotate_axis_angle_local(&Vec3::UP, ang.to_radians());
        }
    }

    pub(super) fn set_script_npc_angle(&mut self, name: &str, yaw: f32) {
        let Some(entity) = self.scene.borrow().get_npc(name) else {
            log::debug!("giNpcSetAng: no NPC named {name:?}");
            return;
        };
        if !yaw.is_finite() {
            log::warn!("giNpcSetAng: nonfinite yaw for NPC {name:?}");
            return;
        }
        if actor_animation_controller(&entity).is_some() {
            publish_script_absolute_yaw(&mut entity.transform().borrow_mut(), yaw);
            super::field_order::mark_holder_write(&entity);
        }
        if let Some(flight) = self.npc_flights.remove(name) {
            flight.interrupt();
        }
        let previous = self
            .rotating_entities
            .borrow_mut()
            .remove(&RotationKey::Npc(name.to_string()));
        if let Some(previous) = previous {
            previous.play_yaw_arc_animation(false);
        }
    }

    /// Resolve the position of either a player slot (0-3, or -1 for the
    /// current leader) or — used by the few script functions that lump
    /// player/npc anchors together — fall back to `(0,0,0)`.
    pub fn camera_position(&self) -> Vec3 {
        self.scene_manager
            .scene()
            .map(|s| s.camera().transform().position())
            .unwrap_or_else(|| Vec3::new(0.0, 0.0, 0.0))
    }

    fn camera_target(&self) -> Vec3 {
        self.persistent_state()
            .camera_target()
            .unwrap_or_else(|| self.leader_pos())
    }

    pub fn camera_distance(&self) -> f32 {
        self.camera_transform()
            .map(|transform| Vec3::sub(&transform.position(), &self.camera_target()).norm())
            .unwrap_or(0.)
    }

    pub fn adjust_camera_distance(&mut self, delta: f32, keep_target: bool) {
        let Some(scene) = self.scene_manager.scene() else {
            return;
        };
        let leader = self.leader_pos();
        let mut camera = scene.camera_mut();
        adjust_camera_distance(
            camera.transform_mut(),
            &mut self.persistent_state_mut(),
            leader,
            delta,
            keep_target,
        );
    }

    pub fn sync_camera_render_settings(&self) {
        let session = self.session.borrow();
        let scene = self.scene.borrow();
        scene.sync_camera_clip_distance(session.state().camera_clip_distance());
        scene
            .scene
            .set_camera_distance_opt_enabled(session.camera_dist_opt_enabled());
    }

    pub(super) fn set_camera_dist_opt_enabled(&self, enabled: bool) {
        self.session.borrow().set_camera_dist_opt_enabled(enabled);
        self.scene
            .borrow()
            .scene
            .set_camera_distance_opt_enabled(enabled);
    }

    pub fn adjust_camera_ypr(&mut self, yaw: f32, pitch: f32, roll: f32, keep_target: bool) {
        self.apply_camera_yprd(yaw, pitch, roll, None, keep_target);
    }

    pub fn adjust_camera_yprd(
        &mut self,
        yaw: f32,
        pitch: f32,
        roll: f32,
        delta_dist: f32,
        keep_target: bool,
    ) {
        self.apply_camera_yprd(yaw, pitch, roll, Some(delta_dist), keep_target);
    }

    fn apply_camera_yprd(
        &mut self,
        yaw: f32,
        pitch: f32,
        roll: f32,
        delta_dist: Option<f32>,
        keep_target: bool,
    ) {
        let Some(scene) = self.scene_manager.scene() else {
            return;
        };
        let leader = self.leader_pos();
        let mut camera = scene.camera_mut();
        let roll = adjust_camera_yprd(
            camera.transform_mut(),
            &mut self.persistent_state_mut(),
            leader,
            yaw,
            pitch,
            roll,
            delta_dist,
            keep_target,
        );
        if let Some(roll) = roll {
            self.set_scripted_shot_roll(roll);
        }
    }

    fn set_scripted_shot_roll(&mut self, roll: f32) {
        if let Some(current) = self
            .camera_run
            .as_mut()
            .and_then(|run| run.orbit.as_mut())
            .and_then(|orbit| orbit.scripted_roll.as_mut())
        {
            *current = roll;
        }
    }

    /// Native PAL4 camera angles in degrees (`[0, 360)`): `Vec3 { x: pitch, y: yaw, z: roll }`.
    pub fn camera_euler_deg(&self) -> Vec3 {
        self.scene_manager
            .scene()
            .map(|s| {
                let (yaw, pitch, roll) = camera_ypr_deg(s.camera().transform());
                Vec3::new(pitch, yaw, roll)
            })
            .unwrap_or_else(|| Vec3::new(0.0, 0.0, 0.0))
    }

    /// Full camera transform (position + orientation) of the active
    /// scene, or `None` when no scene is loaded. Used by save-load to
    /// snapshot the exact view.
    pub fn camera_transform(&self) -> Option<Transform> {
        self.scene_manager
            .scene()
            .map(|s| s.camera().transform().clone())
    }

    /// Restore the active scene camera to `transform`. No-op when no
    /// scene is loaded. The gameplay camera is static between cinematic
    /// camera runs, so this faithfully reinstates a saved view.
    pub fn set_camera_transform(&mut self, transform: &Transform) {
        self.cancel_object_camera();
        self.camera_run = None;
        self.camera_queue = None;
        self.session.borrow().reset_camera_obstruction();
        self.persistent_state_mut().set_camera_target(None);
        if let Some(scene) = self.scene_manager.scene() {
            scene
                .camera_mut()
                .transform_mut()
                .set_matrix(transform.matrix().clone());
        }
    }

    /// Recenter the live view without replacing its framing or camera playback.
    pub fn seek_camera_to_leader(&mut self) {
        let target = self.leader_camera_target();
        let previous = self.persistent_state().camera_target();
        if let (Some(scene), Some(previous)) = (self.scene_manager.scene(), previous) {
            let mut camera = scene.camera_mut();
            let transform = camera.transform_mut();
            if camera_forward_faces_target(transform, previous) {
                let offset = Vec3::sub(&transform.position(), &previous);
                transform.set_position(&Vec3::add(&target, &offset));
                self.persistent_state_mut().set_camera_target(Some(target));
                return;
            }
        }
        self.seek_camera_to(target);
    }

    pub fn set_camera_mode(&mut self, mode: i32, auto_seek: bool) {
        let (mode, selected) = {
            let mut session = self.session.borrow_mut();
            let selected = session.select_camera_mode(mode);
            (session.state().camera_mode().unwrap_or(0), selected)
        };
        if selected {
            self.set_scripted_shot_roll(0.);
        }
        if matches!(mode, 0 | 5) && self.scene_manager.scene().is_some() {
            let leader = self.persistent_state().leader();
            let player = self.scene.borrow().get_player(leader);
            let frame = player.transform();
            let mut state = self.persistent_state_mut();
            let [rotation, height, distance] = state.camera_orbit();
            let correction = camera_player_yaw_correction(rotation, &frame.borrow());
            state.set_camera_orbit(rotation + correction, height, distance);
        }
        let target = if mode == 0 || mode == 5 || auto_seek {
            self.leader_camera_target()
        } else {
            Vec3::new(0., 0., 0.)
        };
        self.seek_camera_to(target);
        self.persistent_state_mut().set_camera_auto_seek(auto_seek);
    }

    fn seek_camera_to(&mut self, target: Vec3) {
        self.session.borrow().reset_camera_obstruction();
        let [rotation, height, distance] = self.persistent_state().camera_orbit();
        let cr = rotation.cos();
        let sr = rotation.sin();
        let cam = Vec3::new(
            distance * (cr + sr) + target.x,
            height + target.y,
            distance * (cr - sr) + target.z,
        );
        self.persistent_state_mut().set_camera_target(Some(target));
        if let Some(scene) = self.scene_manager.scene() {
            let mut camera = scene.camera_mut();
            let t = camera.transform_mut();
            t.set_position(&cam);
            t.look_at(&target);
        }
    }

    pub fn lock_player(&mut self, lock: bool) {
        self.session
            .borrow_mut()
            .state_mut()
            .set_player_locked(lock);
        if let Some(game) = self.scene.borrow().game_context.as_ref() {
            game.inner::<super::game_context::Pal4GameContext>()
                .on_lock_player_invalidation();
        }
        if let Some(ctrl) = self.scene.borrow().actor_controller() {
            ctrl.lock_control(lock);
        }
    }

    /// Whether player input control is currently locked (e.g. during a
    /// scripted cutscene). Snapshotted by save-load so a restored game
    /// resumes with the same controllability.
    pub fn is_player_locked(&self) -> bool {
        self.session.borrow().state().player_locked()
            || self.trade.as_ref().is_some_and(|window| !window.closed())
            || self.puzzle_open()
    }

    pub(super) fn puzzle_open(&self) -> bool {
        self.puzzle.as_ref().is_some_and(|window| !window.closed())
    }

    pub(crate) fn player_controller_inactive(&self) -> bool {
        let session = self.session.borrow();
        self.is_player_locked() || session.camera_input_blocked()
    }

    pub(super) fn set_leap_override(&self, enabled: bool) {
        let leader = self.map_player(-1);
        if let Some(game) = &self.scene.borrow().game_context {
            game.inner::<super::game_context::Pal4GameContext>().leaps[leader]
                .borrow_mut()
                .override_enabled = enabled;
        }
    }

    pub(super) fn leap_hud_state(&self) -> super::leap_hud::LeapHudState {
        let scene = self.scene.borrow();
        let Some(game) = scene.game_context.as_ref() else {
            return Default::default();
        };
        let game = game.inner::<super::game_context::Pal4GameContext>();
        let leader = self.map_player(-1);
        let (grounded, charge) = game.leaps[leader].borrow().hud_preview();
        let hint = if grounded && game.leap_zone_contact(leader) {
            self.player_head_anchor(&scene, leader)
                .and_then(|anchor| super::leap_hud::project_hint(&scene.scene.camera(), anchor))
        } else {
            None
        };
        super::leap_hud::LeapHudState { hint, charge }
    }

    fn player_head_anchor(&self, scene: &Pal4Scene, player_id: usize) -> Option<Vec3> {
        let metadata = scene.get_player_metadata(player_id);
        let (_, max) = self.loader.actor_local_bounds(metadata.actor_name())?;
        let player = scene.get_player(player_id);
        Some(Vec3::new(
            player.position_x(),
            player.position_y() + max.y + 20.,
            player.position_z(),
        ))
    }

    pub(super) fn record_obstacle_damage_label(&mut self, leader: usize, damage: i32) {
        if damage <= 0 {
            return;
        }
        let scene = self.scene.borrow();
        if let Some(anchor) = self
            .player_head_anchor(&scene, leader)
            .and_then(|point| super::leap_hud::project_field_point(&scene.scene.camera(), point))
        {
            self.obstacle_damage_labels
                .push(super::obstacle::ObstacleDamageLabel::new(damage, anchor));
        }
    }

    pub(super) fn draw_obstacle_damage_labels(&self, ui: &ComRc<radiance::comdef::IUiHost>) {
        if self.obstacle_damage_labels.is_empty() {
            return;
        }
        let Some(cache) = self.session.borrow().texture_cache() else {
            return;
        };
        let Some(font) = self.obstacle_damage_font.get_or_init(|| {
            super::combat::ui::CombatChromeAtlas::load_role_damage_font(self.loader.vfs(), &cache)
        }) else {
            return;
        };
        let viewport = (ui.display_size_x() as f32, ui.display_size_y() as f32);
        if viewport.0 <= 0. || viewport.1 <= 0. {
            return;
        }
        for label in &self.obstacle_damage_labels {
            let center = (
                label.anchor[0] * viewport.0,
                (label.anchor[1] - label.rise / 600.) * viewport.1,
            );
            font.draw_role_damage_number(ui, label.damage, center, viewport, label.scale());
        }
    }

    pub(super) fn reset_leap(&mut self) {
        let reset = self.scene.borrow().game_context.as_ref().and_then(|game| {
            game.inner::<super::game_context::Pal4GameContext>()
                .reset_bound_leap()
        });
        if let Some((leader, origin)) = reset {
            self.set_player_pos(leader as i32, &origin);
            self.player_play_animation(leader as i32, Pal4ActorAnimation::Idle);
        }
    }

    pub(super) fn set_indexed_player_ang(&mut self, player: i32, yaw: f32) {
        set_script_indexed_player_angle(&self.scene.borrow(), &self.rotating_entities, player, yaw);
    }

    pub(super) fn set_current_player_ang(&mut self, yaw: f32) {
        let leader = self.leader();
        let Some(entity) = self.scene.borrow().try_get_player(leader) else {
            log::debug!("giPlayerCurrentSetAng: invalid leader slot {leader}");
            return;
        };
        let key = RotationKey::NamedPlayer(entity.name());
        set_script_player_angle(&entity, &self.rotating_entities, key, yaw);
    }

    pub(super) fn player_do_action(
        &mut self,
        player: i32,
        action: &str,
        flag: i32,
    ) -> Option<ComRc<IEntity>> {
        let player = self.map_player(player);
        let scene = self.scene.borrow();
        let actor = scene.try_get_player(player)?;
        let controller = actor_animation_controller(&actor)?;
        let inner = controller.inner::<Pal4ActorAnimationController>();
        let result = inner.play_script_action(action, flag);
        scene.update_action_weapons(&self.loader, &self.session.borrow(), player, action);
        if let Err(error) = result {
            let (model, _) = inner.model_asset();
            log::warn!("player_do_action: cannot load action '{action}' for '{model}': {error:#}");
            if !error
                .downcast_ref::<std::io::Error>()
                .is_some_and(|e| e.kind() == std::io::ErrorKind::NotFound)
                || !inner.rearm_retained_script_action(flag)
            {
                return None;
            }
        }
        Some(actor)
    }

    pub fn player_play_animation(&mut self, player: i32, animation: Pal4ActorAnimation) {
        let player = self.map_player(player);
        if let Some(controller) = self.scene.borrow().get_player_controller(player) {
            controller.play(animation, Pal4ActorAnimationConfig::Looping);
        }
    }

    pub fn npc_play_animation(&mut self, name: &str, animation: Pal4ActorAnimation) {
        self.scene
            .borrow()
            .get_npc_controller(name)
            .map(|controller| controller.play(animation, Pal4ActorAnimationConfig::Looping));
    }

    pub(super) fn npc_do_action(
        &self,
        name: &str,
        action: &str,
        flag: i32,
    ) -> Option<(ComRc<IEntity>, ComRc<IPal4ActorAnimationController>)> {
        let scene = self.scene.borrow();
        let npc = scene.get_npc(name)?;
        let controller = actor_animation_controller(&npc)?;
        let inner = controller.inner::<Pal4ActorAnimationController>();
        if let Err(error) = inner.play_script_action(action, flag) {
            let (model, _) = inner.model_asset();
            log::error!("npc_do_action: cannot load action '{action}' for '{model}': {error:#}");
            if !error
                .downcast_ref::<std::io::Error>()
                .is_some_and(|e| e.kind() == std::io::ErrorKind::NotFound)
                || !inner.rearm_retained_script_action(flag)
            {
                controller.play_default();
                return None;
            }
        }
        Some((npc, controller))
    }

    /// Script-driven game-object animation (`giObjectDoAction`).
    ///
    /// Mirrors native `0x5e5e30` / `0x5e6060`:
    /// - `play_times > 0`: play `play_times` complete cycles, then snap
    ///   back to frame `0.0` and stop/pause.
    /// - `play_times == -1`: play 1 cycle and hold on the final keyframe.
    /// - `play_times == 0` (or `< -1`): loop indefinitely.
    ///
    /// Returns the submitted object when the clip started on an armature.
    pub(super) fn object_do_action(
        &mut self,
        object: &str,
        action_file: &str,
        play_times: i32,
    ) -> Option<ComRc<IEntity>> {
        let entity = self.scene.borrow().get_object(object);
        let Some(entity) = entity else {
            log::warn!("giObjectDoAction: unknown object '{}'", object);
            return None;
        };

        let Some((folder, model)) = super::scene::script_object_action_source(&entity) else {
            log::debug!("giObjectDoAction: object '{object}' is not an ACTION GOB");
            return None;
        };

        if !play_object_script_action(
            &entity,
            &self.loader,
            &folder,
            &model,
            action_file,
            play_times,
        ) {
            return None;
        }
        if object_armature(&entity).is_some_and(|armature| {
            armature
                .inner::<radiance::components::mesh::armature::ArmatureComponent>()
                .has_renderware_retained_cycle_task()
        }) {
            self.retained_object_cycle_tasks
                .insert(object.to_string(), entity.clone());
        } else {
            self.retained_object_cycle_tasks.remove(object);
        }
        Some(entity)
    }

    pub(super) fn poll_retained_object_cycle_tasks(&mut self) {
        if self.retained_object_cycle_tasks.is_empty() {
            return;
        }
        let scene = self.scene.borrow();
        self.retained_object_cycle_tasks.retain(|name, entity| {
            scene
                .get_object(name)
                .is_some_and(|current| current.ptr_value() == entity.ptr_value())
                && object_armature(entity).is_some_and(|armature| {
                    armature
                        .inner::<radiance::components::mesh::armature::ArmatureComponent>()
                        .poll_renderware_retained_cycle_task()
                })
        });
    }

    pub(super) fn object_act_completed(entity: &ComRc<IEntity>) -> bool {
        let Some(armature) = object_armature(entity) else {
            return true;
        };
        let clock = armature.inner::<radiance::components::mesh::skinned_mesh::ArmatureComponent>();
        if let Some(completed) = clock.renderware_object_script_completed() {
            return completed;
        }
        if !entity.enabled() || clock.animation_looping() {
            return true;
        }
        armature.animation_state()
            != radiance::components::mesh::skinned_mesh::AnimationState::Playing
    }

    pub(super) fn object_action_owner_removed(&self, entity: &ComRc<IEntity>) -> bool {
        !entity.enabled()
            && self
                .scene
                .borrow()
                .get_object(&entity.name())
                .is_none_or(|current| current.ptr_value() != entity.ptr_value())
    }

    pub(super) fn replace_object_action_wait(
        &mut self,
        object: String,
        sync: bool,
    ) -> Option<Rc<Cell<bool>>> {
        replace_script_action_wait(&mut self.object_action_waits, object, sync)
    }

    pub(super) fn replace_actor_action_wait(
        &mut self,
        actor: &ComRc<IEntity>,
        npc: bool,
        sync: i32,
    ) -> Option<Rc<Cell<bool>>> {
        replace_script_action_wait(
            &mut self.actor_action_waits,
            (npc, actor.name()),
            sync as u8 != 0,
        )
    }

    pub(super) fn npc_unhold_script_action(&self, name: &str) {
        if let Some(controller) = self.scene.borrow().get_npc_controller(name) {
            controller
                .inner::<Pal4ActorAnimationController>()
                .unhold_standalone_script_action();
        }
    }

    pub fn npc_unhold_act(&mut self, name: &str) {
        if let Some(controller) = self.scene.borrow().get_npc_controller(name) {
            controller.unhold();
        }
    }

    pub(super) fn player_unhold_script_action(&self, player: i32) {
        let player = self.map_player(player);
        if let Some(controller) = self.scene.borrow().get_player_controller(player) {
            controller
                .inner::<Pal4ActorAnimationController>()
                .unhold_standalone_script_action();
        }
    }

    pub fn player_unhold_act(&mut self, player: i32) {
        let player = self.map_player(player);
        if let Some(controller) = self.scene.borrow().get_player_controller(player) {
            controller.unhold();
        }
    }

    pub fn player_act_completed(&mut self, player: i32) -> bool {
        let player = self.map_player(player);
        let scene = self.scene.borrow();

        // Disabled actors don't advance their armature clock.
        let completed = !scene.get_player(player).enabled()
            || scene
                .get_player_controller(player)
                .is_none_or(|controller| controller.animation_completed());
        if completed {
            scene.clear_field_weapons(player);
        }
        completed
    }

    pub fn player_set_direction(&mut self, player: i32, direction: f32) {
        let player = self.map_player(player);
        self.scene
            .borrow()
            .get_player(player)
            .transform()
            .borrow_mut()
            .clear_rotation()
            .rotate_axis_angle_local(&Vec3::UP, direction * std::f32::consts::PI / 180.0);
    }

    /// Neutral, dependency-free snapshot of the currently displayed
    /// dialog. Consumed by the agent-server adapter (and any future
    /// debug UI) without forcing every reader to import the imgui
    /// `DialogBox` type. The `text` field is the **markup-stripped**
    /// visible form (PAL4 `<colour>` / `<dcN>` tags removed), so
    /// `/v1/state.dialog.text` consumers don't need to parse the raw
    /// CEGUI markup themselves.
    pub fn dialog_snapshot(&self) -> DialogStateSnapshot {
        DialogStateSnapshot {
            open: self.dialog_box.is_active(),
            text: self.dialog_box.text().to_string(),
            avatar: match self.dialog_box.avatar_position() {
                AvatarPosition::Left => DialogAvatarSide::Left,
                AvatarPosition::Right => DialogAvatarSide::Right,
            },
        }
    }

    /// `&self`-safe accessor for the currently playing movie state.
    /// Returns `true` while a `play_movie()` script call has the video
    /// player in `Playing`/`Paused`, `false` once it has stopped (or no
    /// movie has been played yet). Surfaced through the agent
    /// `/v1/state` snapshot so external drivers can wait on movies.
    pub fn movie_playing(&self) -> bool {
        use radiance::video::VideoStreamState;
        self.video_player.get_state() != VideoStreamState::Stopped
    }

    /// Per-slot party snapshot (level/HP/MP/in-team). Returned in
    /// `slot`-ascending order so consumers can index by position.
    pub fn party_snapshot(&self) -> Vec<PartySnapshot> {
        let mut out = Vec::with_capacity(crate::openpal4::states::persistent_state::PLAYER_COUNT);
        for slot in 0..crate::openpal4::states::persistent_state::PLAYER_COUNT {
            let p = self
                .session
                .borrow()
                .state()
                .player(slot)
                .cloned()
                .unwrap_or_default();
            out.push(PartySnapshot {
                slot,
                level: p.level,
                hp: p.hp,
                max_hp: p.max_hp,
                mp: p.mp,
                max_mp: p.max_mp,
                in_team: p.in_team,
            });
        }
        out
    }

    /// Snapshot of the player's inventory as `(equipment_id, count)`
    /// pairs. Sorted by `equipment_id` for deterministic client
    /// rendering; an empty `Vec` here is the canonical "no items"
    /// state, not an error.
    pub fn inventory_snapshot(&self) -> Vec<(i32, i32)> {
        let mut out: Vec<(i32, i32)> = self
            .session
            .borrow()
            .state()
            .inventory_iter()
            .map(|(id, count)| (*id, *count))
            .collect();
        out.sort_by_key(|(id, _)| *id);
        out
    }

    pub fn scene_name(&self) -> Ref<'_, str> {
        Ref::map(self.session.borrow(), |s| s.state().scene_name())
    }

    pub fn block_name(&self) -> Ref<'_, str> {
        Ref::map(self.session.borrow(), |s| s.state().block_name())
    }

    pub fn leader(&self) -> usize {
        self.session.borrow().state().leader()
    }

    /// Shared, read-only view of the durable persistent state. Returns a
    /// `Ref` guard over the shared session; keep it to a single
    /// statement so it drops before any later `*_mut` borrow (the
    /// `RefCell` enforces this at runtime).
    pub fn persistent_state(&self) -> Ref<'_, Pal4PersistentState> {
        Ref::map(self.session.borrow(), |s| s.state())
    }

    /// Mutable view of the durable persistent state. Returns a `RefMut`
    /// guard; `&self` (not `&mut self`) because the `RefCell` mediates
    /// exclusivity. Must not be held across another borrow of the
    /// session.
    pub fn persistent_state_mut(&self) -> RefMut<'_, Pal4PersistentState> {
        RefMut::map(self.session.borrow_mut(), |s| s.state_mut())
    }

    /// Overwrite the entire persistent state (used when loading a save
    /// slot / `giNewGame`). Caller is responsible for any follow-up
    /// scene reload / leader restore.
    pub fn set_persistent_state(&self, state: Pal4PersistentState) {
        self.session.borrow_mut().replace_state(state);
    }

    /// Clone the shared session handle (app-lifetime owner: `Pal4Service`).
    pub fn session_handle(&self) -> Rc<RefCell<Pal4Session>> {
        self.session.clone()
    }

    /// Borrow the playthrough [`Pal4Session`] — the mode-agnostic owner
    /// of the durable game state and its save/load policy.
    pub fn session(&self) -> Ref<'_, Pal4Session> {
        self.session.borrow()
    }

    /// Mutable borrow of the playthrough [`Pal4Session`]. The director's
    /// save/load orchestration drives `Pal4Session::save_runtime` /
    /// `Pal4Session::load_slot` through this.
    pub fn session_mut(&self) -> RefMut<'_, Pal4Session> {
        self.session.borrow_mut()
    }

    /// Forward the PAL4 debug overlay's BSP-visibility toggle to the
    /// current `Pal4Scene`. The director calls this each frame with
    /// the script-supplied flag, so scene reloads pick up the latest
    /// state without extra wiring.
    pub fn set_bsp_visible(&mut self, visible: bool) {
        self.scene.borrow().set_bsp_visible(visible);
    }

    /// Same idea as [`Pal4VmContext::set_bsp_visible`] but for the
    /// floor + wall nav-mesh overlay geometry.
    pub fn set_nav_mesh_visible(&mut self, visible: bool) {
        self.scene.borrow().set_nav_mesh_visible(visible);
    }

    /// Push the PAL4 debug overlay's plot fast-forward toggle. The
    /// director fans this in each frame; the script wait/dialog/camera
    /// continuations read it via [`Pal4VmContext::fast_forward`] to
    /// short-circuit to completion.
    pub fn set_fast_forward(&mut self, fast_forward: bool) {
        self.fast_forward.set(fast_forward);
    }

    /// `&self`-safe read of the plot fast-forward toggle, used from
    /// inside the script global-function continuations (which only
    /// borrow `app_context` immutably).
    pub fn fast_forward(&self) -> bool {
        self.fast_forward.get()
    }

    /// `&self`-safe leader position lookup for diagnostics overlays.
    /// Returns `Vec3::new(0.0, 0.0, 0.0)` while the scene hasn't been
    /// loaded (e.g. before the first `load_scene` call).
    pub fn leader_pos(&self) -> Vec3 {
        let leader = self.session.borrow().state().leader();
        // `Pal4Scene::get_player` is `&self`. On an empty scene the
        // helper still returns the placeholder entity slot, whose
        // transform reports the identity translation — fine for the
        // debug overlay to render zeros.
        self.scene
            .borrow()
            .get_player(leader)
            .transform()
            .borrow()
            .position()
    }

    fn leader_camera_target(&self) -> Vec3 {
        let leader = self.persistent_state().leader();
        let diameter = self.scene.borrow().player_interaction_diameters[leader];
        super::game_context::field_camera_target(self.leader_pos(), diameter)
    }

    /// Leader facing direction in degrees, matching the convention of
    /// `player_set_direction` (yaw about world-up). Used by save-load
    /// to restore the exact orientation the player was standing in.
    pub fn leader_direction(&self) -> f32 {
        yaw_from_transform(
            &self
                .scene
                .borrow()
                .get_player(self.session.borrow().state().leader()),
        )
    }

    pub fn start_play_movie(&mut self, name: &str) -> Option<(u32, u32)> {
        let reader = self.loader.load_video(name).unwrap();
        self.video_player.play(
            self.component_factory.clone(),
            self.audio_engine.clone(),
            reader,
            radiance::video::Codec::Bik,
            false,
        )
    }

    pub fn video_player(&mut self) -> &mut VideoPlayer {
        &mut self.video_player
    }

    pub(super) fn start_final_movie(&mut self, name: &str) -> Rc<()> {
        self.video_player.stop();
        let size = match self.loader.load_video(name) {
            Ok(reader) => {
                let size = self
                    .video_player
                    .play(
                        self.component_factory.clone(),
                        self.audio_engine.clone(),
                        reader,
                        radiance::video::Codec::Bik,
                        false,
                    )
                    .filter(|&(width, height)| width != 0 && height != 0);
                if size.is_none() {
                    log::warn!("PAL4 final movie '{name}' has no playable video stream");
                }
                size
            }
            Err(error) => {
                log::warn!("Cannot open PAL4 final movie '{name}': {error:#}");
                None
            }
        };
        self.final_movie = None;
        let wait = Rc::new(());
        self.final_movie = Some(super::final_movie::FinalMovieWaiter::new(
            &wait,
            self.loader.audio_mix(),
            size,
        ));
        wait
    }

    pub(super) fn final_movie_pending(&self) -> bool {
        self.final_movie.is_some()
    }

    pub(super) fn poll_final_movie(&mut self) -> bool {
        use super::final_movie::Poll;
        use radiance::video::VideoStreamState;

        let Some(waiter) = self.final_movie.as_mut() else {
            return false;
        };
        let escape = self.input.borrow().get_key_state(Key::Escape).pressed();
        let eof =
            waiter.texture.is_some() && self.video_player.get_state() == VideoStreamState::Stopped;
        let unfinished = waiter.size.is_some() && self.video_player.has_unfinished_frame();
        match waiter.poll(eof, unfinished, escape.then_some(Key::Escape)) {
            Poll::Pending => {
                if let Some(size) = waiter.size {
                    waiter.texture = crate::utils::play_movie(
                        self.ui.ui(),
                        &mut self.video_player,
                        waiter.texture,
                        size,
                        false,
                    );
                    if waiter.texture.is_some()
                        && self.video_player.get_state() == VideoStreamState::Stopped
                    {
                        waiter.close(&mut self.video_player);
                    }
                }
            }
            Poll::Close => waiter.close(&mut self.video_player),
            Poll::Cancel => {
                self.video_player.stop();
                self.finish_final_movie();
            }
            Poll::Finish => self.finish_final_movie(),
        }
        true
    }

    fn finish_final_movie(&mut self) {
        self.final_movie = None;
        self.set_actdrop(InterpValue::new(0., 0., 0.));
        self.session().request_final_movie_logo();
    }

    pub fn play_bgm(&mut self, name: &str) -> anyhow::Result<()> {
        self.stop_bgm();
        self.start_bgm(name, true, 0., false)
    }

    fn start_bgm(
        &mut self,
        name: &str,
        looping: bool,
        fade_in: f32,
        has_script_handoff_callback: bool,
    ) -> anyhow::Result<()> {
        let normalized = normalize_track_name(name);
        let data = match self.loader.load_music(&normalized) {
            Ok(data) => data,
            Err(error) => {
                // Retain the request for scripted Resume if no other voice owns the name.
                if self.bgm_source.is_none() {
                    self.bgm_current = Some(normalized);
                }
                return Err(error);
            }
        };
        let mut source = radiance::audio::create_mixed_source(
            self.audio_engine.as_ref(),
            &self.loader.audio_mix(),
            radiance::audio::AudioChannel::Music,
        );
        source.set_data(data, radiance::audio::Codec::Mp3);
        let mut voice = BgmVoice::new(source, looping, fade_in);
        voice.has_script_handoff_callback = has_script_handoff_callback;
        self.bgm_source = Some(voice);
        self.bgm_current = Some(normalized);
        Ok(())
    }

    fn fade_out_bgm(&mut self, seconds: f32) {
        if let Some(mut voice) = self.bgm_source.take()
            && voice.fade_out(seconds)
        {
            self.bgm_fading_out.push(voice);
        }
        self.bgm_current = None;
    }

    pub fn stop_bgm(&mut self) {
        self.fade_out_bgm(0.);
        self.stop_bgm_fade_tails();
    }

    fn stop_bgm_fade_tails(&mut self) {
        for mut voice in self.bgm_fading_out.drain(..) {
            voice.source.stop();
        }
    }

    pub fn play_script_bgm(
        &mut self,
        name: &str,
        mode: i32,
        fade_in: f32,
        deferred_fade: f32,
    ) -> anyhow::Result<()> {
        self.script_music_deferred_fade = deferred_fade;
        if name.is_empty() {
            return Ok(());
        }
        self.script_music_active = true;
        self.script_music_stop_policy = mode;
        self.fade_out_bgm(1.);
        self.start_bgm(name, mode != 1, fade_in, true)
    }

    pub fn stop_script_bgm(&mut self, flag: i32, fade: f32) {
        match flag {
            0 => {
                if self.script_music_active {
                    self.fade_out_bgm(fade);
                }
                if let Some(baseline) = self.bgm_baseline_track.clone() {
                    self.script_music_active = false;
                    if self.bgm_current.as_deref() != Some(baseline.as_str()) {
                        self.start_baseline_bgm(&baseline);
                    }
                }
            }
            1 | 2 => {
                self.script_music_stop_policy = flag;
                self.script_music_deferred_fade = fade;
                if flag == 1 {
                    self.arm_script_bgm_handoff(fade);
                }
            }
            _ => {}
        }
    }

    fn arm_script_bgm_handoff(&mut self, lead: f32) {
        let (Some(track), Some(voice)) = (&self.bgm_current, &mut self.bgm_source) else {
            return;
        };
        if !voice.has_script_handoff_callback || voice.source.state() == AudioSourceState::Stopped {
            return;
        }
        if let Some((_, armed_lead)) = voice.handoff.as_mut() {
            *armed_lead = lead;
            return;
        }
        // Scan a separate decoder, leaving the playing decoder and its queue
        // untouched. The first pass can be near its end before refill sees EOF.
        match self
            .loader
            .load_music(track)
            .and_then(radiance::audio::mp3_decoded_duration)
        {
            Ok(duration) => voice.handoff = Some((duration, lead)),
            Err(error) => log::warn!("Cannot arm PAL4 music handoff for '{track}': {error:#}"),
        }
    }

    fn update_bgm(&mut self, delta_sec: f32) {
        let Some(voice) = self.bgm_source.as_mut() else {
            return;
        };
        let steady = voice.gain_per_second == 0.;
        if voice.update(delta_sec)
            && steady
            && self.script_music_active
            && self.script_music_stop_policy == 1
            && voice.handoff_due()
        {
            self.script_music_active = false;
            self.fade_out_bgm(self.script_music_deferred_fade);
            if let Some(baseline) = self.bgm_baseline_track.clone() {
                self.start_baseline_bgm(&baseline);
            }
        }
    }

    fn start_baseline_bgm(&mut self, baseline: &str) {
        if let Err(error) = self.start_bgm(baseline, true, 3., false) {
            log::error!("Failed to resume baseline bgm '{baseline}': {error:#}");
        }
    }

    /// Stop arena/baseline BGM (`giArenaMusicStop`, `pal4_dump.exe`
    /// `0x513f80`). No-op while script music owns the channel.
    pub fn stop_arena_bgm(&mut self, fade_out: f32) {
        if self.script_music_active {
            return;
        }
        self.fade_out_bgm(fade_out);
    }

    /// Reset script-music ownership when starting a new game or loading a
    /// save so a previous session's script track never suppresses the new
    /// block's baseline BGM.
    pub fn reset_script_music_state(&mut self) {
        self.stop_bgm_fade_tails();
        self.script_music_active = false;
        self.script_music_stop_policy = 0;
        self.script_music_deferred_fade = 0.;
        self.bgm_baseline_track = None;
    }

    pub(super) fn configure_bgm_baseline(&mut self, name: &str) {
        self.bgm_baseline_track = (!name.is_empty()).then(|| normalize_track_name(name));
    }

    /// Compare against the effective gameplay block, not the terrain block.
    pub fn bgm_is_in_area(&self, area: &str) -> bool {
        area.eq_ignore_ascii_case(self.session.borrow().state().gameplay_block_name())
    }

    /// Answer `giIsNightTime()` (`pal4_dump.exe` `0x5d7040`): retail takes
    /// the last character of the current block name and compares it against
    /// `"y"` (`0x8bad2c`, e.g. `q01y`, `q09y` = night; `Q01` = day).
    pub fn is_night_time(&self) -> bool {
        is_night_block(self.session.borrow().state().gameplay_block_name())
    }

    pub(super) fn start_new_game(&mut self) -> anyhow::Result<()> {
        self.session_mut().new_game()?;
        self.clear_obstacle_status();
        self.reset_script_music_state();
        Ok(())
    }

    fn clear_obstacle_status(&mut self) {
        self.obstacle_damage.clear();
        self.obstacle_damage_labels.clear();
        if let Some(game) = self.scene.borrow().game_context.as_ref() {
            game.inner::<super::game_context::Pal4GameContext>()
                .clear_obstacle_slow();
        }
    }

    pub(super) fn control_mode(&self) -> i32 {
        i32::from(!self.field_foot_visuals_enabled)
    }

    pub(super) fn set_control_mode(&mut self, mode: i32) {
        self.field_foot_visuals_enabled = mode != 1;
        self.sync_field_control_mode();
    }

    fn sync_field_control_mode(&self) {
        if let Some(game) = self.scene.borrow().game_context.as_ref() {
            game.inner::<super::game_context::Pal4GameContext>()
                .foot_visuals
                .borrow_mut()
                .set_control_mode(self.control_mode());
        }
    }

    fn sync_scene_manual_camera_lock(&self) {
        if let Some(game) = self.scene.borrow().game_context.as_ref() {
            game.inner::<super::game_context::Pal4GameContext>()
                .set_manual_camera_locked(self.scene_manual_camera_locked);
        }
    }

    /// Record that a new block has just loaded: reset the script-music
    /// ownership (a fresh block re-establishes the baseline) and arm the
    /// scene's `<SCENE>_MUSIC` config function to run at the next idle
    /// VM frame. The currently-playing track is intentionally left
    /// alone so the upcoming re-evaluation can keep it seamless when it
    /// resolves to the same track.
    pub fn note_block_loaded(&mut self, scene_name: &str) {
        discard_block_npc_motion(&mut self.moving_entities.borrow_mut());
        self.end_move_waiters.retain(|waiter| {
            if matches!(&waiter.actor, ActorId::Npc(_)) {
                waiter.done.set(true);
                false
            } else {
                true
            }
        });
        for (_, flight) in self.npc_flights.drain() {
            flight.position.done.set(true);
        }
        self.main_camera_clip.project(&self.scene.borrow());
        self.field_fast_effect_owner = None;
        if let Some(mut effects) = self.field_effects.take() {
            effects.release_group();
        }
        {
            let session = self.session.borrow();
            session.clear_minimap_updates();
            session.setup_field_minimap(self.loader.vfs());
            let block_name = session.state().block_name();
            if let Some(enabled) = session.catalog().scene_foot_visuals(scene_name, block_name) {
                self.field_foot_visuals_enabled = enabled;
            }
            if session.catalog().has_scene_types() {
                // Retail gates keyboard yaw and Ctrl-peek on the cached Pal4db.Scene
                // row at palGameArena+0x108: missing row or TYPE == 1 (interior) locks both.
                self.scene_manual_camera_locked = session
                    .catalog()
                    .scene_type(scene_name, block_name)
                    .is_none_or(|ty| ty == 1);
            }
        }
        self.sync_field_control_mode();
        self.sync_scene_manual_camera_lock();
        self.session
            .borrow()
            .repeat_touch()
            .replace(Default::default());
        self.persistent_state_mut().set_camera_quake(None);
        self.cancel_traversal_controller();
        self.cancel_object_camera();
        self.camera_run = None;
        self.camera_queue = None;
        self.camera_data = None;
        if self.scene.borrow().waiting_for_arena_ready {
            self.session.borrow_mut().select_camera_mode(0);
            self.seek_camera_to(Vec3::new_zeros());
        } else {
            self.persistent_state_mut().set_camera_target(None);
        }
        self.actor_blends.clear();
        self.gob_scales.clear();
        self.object_blends.clear();
        self.research_fades.clear();
        self.clear_obstacle_status();
        if self.actdrop.color() == [1.; 3] {
            self.set_actdrop(InterpValue::new(0., 0., 0.));
        }
        // Ordinary enable resets controllers; restore their saved cursors afterward.
        self.restore_model_activations();
        self.restore_object_rewards();
        self.restore_object_motions();
        self.restore_fixed_platforms();
        self.restore_static_activations();
        self.restore_effect_activations();
        self.restore_flag_activations();
        self.restore_timer_activations();
        self.restore_object_quakes();
        self.restore_item_callback_visibility();
        self.restore_traversal_controllers();
        self.scene.borrow().finish_cold_field_clumps();
        self.scene.borrow().refresh_authored_minimap_icons();
        // Retail `BGMManager` (`pal4_dump.exe` `0x513a80`) evaluates
        // `Music.csb::<SCENE>_MUSIC` synchronously on block load so
        // `bgm_baseline_track` is populated even while an opening cutscene
        // script is running, and preserves active script music when
        // `stop_policy == 0`.
        let baseline = self.evaluate_scene_music(scene_name);
        self.apply_scene_music_selection(baseline);
    }

    fn apply_scene_music_selection(&mut self, baseline: Option<String>) {
        let baseline = baseline.map(|track| normalize_track_name(&track));
        self.bgm_baseline_track = baseline.clone();
        let fade = if self.script_music_active {
            if self.script_music_stop_policy == 0 {
                return;
            }
            self.script_music_active = false;
            self.script_music_stop_policy = 0;
            // With a fade already scheduled, native block selection retimes
            // that same current stream to one second even if no baseline is selected.
            if bgm_fade_enabled(self.script_music_deferred_fade) {
                1.
            } else {
                self.script_music_deferred_fade
            }
        } else {
            if baseline.is_some() && baseline == self.bgm_current {
                return;
            }
            1.
        };
        self.fade_out_bgm(fade);
        if let Some(track) = baseline {
            self.start_baseline_bgm(&track);
        }
    }

    /// Synchronously evaluate `<SCENE>_MUSIC` in `gamedata/script/Music.csb`
    /// on a scratch AngelScript VM (`pal4_dump.exe` `0x513a80`). Returns the
    /// track passed to `giBGMConfigSetMusic`, if any.
    fn evaluate_scene_music(&mut self, scene_name: &str) -> Option<String> {
        if scene_name.is_empty() {
            return None;
        }
        if self.music_module.is_none() {
            match self.loader.load_music_module() {
                Ok(module) => self.music_module = Some(module),
                Err(e) => {
                    log::warn!("evaluate_scene_music: failed to load Music.csb: {:#}", e);
                    return None;
                }
            }
        }
        let module = self.music_module.clone()?;
        evaluate_scene_music_from_module(
            module,
            scene_name,
            self.session.borrow().state().gameplay_block_name(),
            self.loader.crt_random(),
        )
    }

    pub fn pause_bgm(&mut self) {
        if let Some(voice) = self.bgm_source.as_mut() {
            voice.source.pause();
        }
    }

    pub fn resume_bgm(&mut self) {
        if let Some(voice) = self.bgm_source.as_mut() {
            voice.source.resume();
        }
    }

    pub(super) fn resume_script_bgm(&mut self) {
        if self
            .bgm_source
            .as_ref()
            .is_some_and(|voice| voice.source.state() != AudioSourceState::Stopped)
        {
            self.resume_bgm();
        } else if let Some(track) = self.bgm_current.clone()
            && let Err(error) = self.start_bgm(&track, true, 0., false)
        {
            log::error!("Failed to restart PAL4 music '{track}': {error:#}");
        }
    }

    pub(super) fn play_script_sound(&mut self, name: &str, times: i32) -> anyhow::Result<i32> {
        let source = self.load_sound_source(name, radiance::audio::Codec::Wav);
        self.script_sounds.play(source, times)
    }

    pub(super) fn stop_script_sound(&mut self) {
        self.script_sounds.stop();
    }

    pub(super) fn stop_script_sound_id(&mut self, id: i32) {
        self.script_sounds.stop_id(id);
    }

    pub fn play_sound(&mut self, name: &str) -> anyhow::Result<i32> {
        self.play_sound_ex(name, false)
    }

    /// Play a WAV into `sound_sources`, optionally as a seamless native
    /// loop (used by looping ambient SOUND emitters). Returns the slot id.
    pub fn play_sound_ex(&mut self, name: &str, looping: bool) -> anyhow::Result<i32> {
        // Reclaim slots whose WAV has finished playing on its own so
        // ambient SOUND emitters that fire every few seconds don't
        // grow `sound_sources` unboundedly. (Looping sources never
        // report `Stopped`, so they survive this prune.)
        self.sound_sources
            .retain(|_, s| s.state() != AudioSourceState::Stopped);

        let id = self.find_next_sound_id();
        let source = self.play_sound_internal(name, radiance::audio::Codec::Wav, looping)?;
        self.sound_sources.insert(id, source);
        Ok(id)
    }

    pub fn stop_sound(&mut self, id: i32) {
        if let Some(mut source) = self.sound_sources.remove(&id) {
            source.stop();
        }
    }

    pub fn stop_all_sounds(&mut self) {
        self.stop_object_motion_sounds();
        for (_, mut source) in self.sound_sources.drain() {
            source.stop();
        }
    }

    pub fn play_voice(&mut self, name: &str) -> anyhow::Result<()> {
        self.stop_voice();

        let source = self.play_sound_internal(name, radiance::audio::Codec::Mp3, false)?;
        self.voice_source = Some(source);
        Ok(())
    }

    pub fn stop_voice(&mut self) {
        if let Some(mut source) = self.voice_source.take() {
            source.stop();
        }
    }

    pub fn prepare_camera(&mut self, name: &str) -> anyhow::Result<()> {
        self.clear_camera_playback();
        let data = self.loader.load_camera_data(
            name,
            self.session.borrow().state().scene_name(),
            self.session.borrow().state().block_name(),
        )?;
        self.camera_data = Some(data);
        Ok(())
    }

    pub fn run_camera(&mut self, name: &str) {
        self.start_camera_run(name);
    }

    pub(crate) fn take_pending_task_scripts(&mut self) -> Vec<String> {
        std::mem::take(&mut self.pending_task_scripts)
    }

    pub(crate) fn queue_task_script(&mut self, script: String) {
        self.pending_task_scripts.push(script);
    }

    fn prepare_traversal_controller(&self, entity: &ComRc<IEntity>) -> bool {
        use super::{object_component::Pal4ObjectComponent, scene::object_component};
        let Some(component) = object_component(entity) else {
            return false;
        };
        let component = component.inner::<Pal4ObjectComponent>();
        let Some(controller) = &component.traversal else {
            return false;
        };
        let mut controller = controller.borrow_mut();
        if !controller.render_ready || !component.platform.get() {
            return false;
        }
        let scene = self.scene.borrow();
        let target = scene.get_object(&controller.target_name);
        if !target
            .as_ref()
            .is_some_and(super::mechanisms::activation_target)
        {
            return false;
        }
        if let Some(linked_name) = controller.linked_name() {
            let Some(linked) = scene.get_object(linked_name) else {
                return false;
            };
            if !linked.enabled() {
                return false;
            }
            let Some(linked_component) = object_component(&linked) else {
                return false;
            };
            let linked_component = linked_component.inner::<Pal4ObjectComponent>();
            let Some(motion) = linked_component.motion.as_ref() else {
                return false;
            };
            let motion = motion.borrow();
            let (Some(wall_targets), Some(flat_sounds)) =
                (motion.flat_targets(), motion.flat_sounds())
            else {
                return false;
            };
            if !linked_component.platform.get()
                || !linked_component.active.get()
                || !motion.render_ready
                || !wall_targets.iter().all(|name| {
                    scene
                        .get_object(name)
                        .as_ref()
                        .is_some_and(super::mechanisms::activation_target)
                })
                || !flat_sounds
                    .into_iter()
                    .all(|sound| self.loader.load_sound(sound, "wav").is_ok())
            {
                return false;
            }
        }
        if let Some(script_name) = controller.script_name() {
            let Some(module) = scene.module.as_ref() else {
                return false;
            };
            if !module
                .borrow()
                .functions
                .iter()
                .any(|f| f.name == script_name && f.param_types.is_empty())
            {
                return false;
            }
        }
        drop(scene);
        let session = self.session.borrow();
        let Ok(data) = self.loader.load_camera_data(
            &controller.camera_name,
            session.state().scene_name(),
            session.state().block_name(),
        ) else {
            return false;
        };
        let Some(spec) = object_camera_target(&data) else {
            return false;
        };
        if self
            .loader
            .load_sound(&controller.sound_name, "wav")
            .is_err()
        {
            return false;
        }
        controller.bind_camera(spec);
        true
    }

    pub(crate) fn start_traversal_controller(&mut self, entity: &ComRc<IEntity>) -> bool {
        use super::{object_component::Pal4ObjectComponent, scene::object_component};
        if self.traversal_controller.is_some() && !self.object_camera_running() {
            self.cancel_traversal_controller();
        }
        if self.object_camera_running()
            || self.camera_running()
            || !entity.enabled()
            || !entity.visible()
            || self.session.borrow().player_input_blocked()
            || !self.prepare_traversal_controller(entity)
        {
            return false;
        }
        let component = object_component(entity).unwrap();
        let component = component.inner::<Pal4ObjectComponent>();
        if !component.active.get() {
            return false;
        }
        let mut controller = component.traversal.as_ref().unwrap().borrow_mut();
        let (target, duration) = controller.camera_spec().unwrap();
        if self.orbit_camera_run(target, duration).is_none() || !controller.start() {
            return false;
        }
        self.session.borrow().bind_camera_input(&controller.input);
        self.traversal_controller = Some(TraversalRun {
            owner: entity.clone(),
            key: self.reward_key(entity),
        });
        drop(controller);
        self.persist_traversal_controller(entity);
        log::debug!("PAL4 traversal started: {}", entity.name());
        true
    }

    fn cancel_traversal_controller(&mut self) {
        if let Some(run) = self.traversal_controller.take() {
            if let Some(component) = super::scene::object_component(&run.owner) {
                let component = component.inner::<super::object_component::Pal4ObjectComponent>();
                if let Some(controller) = &component.traversal {
                    let mut controller = controller.borrow_mut();
                    controller.cancel();
                    let progress = controller.snapshot(&run.owner, component.active.get());
                    self.persistent_state_mut()
                        .set_traversal_controller(run.key.clone(), progress);
                }
            }
        }
    }

    fn start_traversal_sound(&mut self, entity: &ComRc<IEntity>) {
        let component = super::scene::object_component(entity).unwrap();
        let mut controller = component
            .inner::<super::object_component::Pal4ObjectComponent>()
            .traversal
            .as_ref()
            .unwrap()
            .borrow_mut();
        if controller.sound_ready() && controller.sound_source.is_none() {
            match self.play_sound_internal(
                &controller.sound_name,
                radiance::audio::Codec::Wav,
                controller.sound_looping,
            ) {
                Ok(source) => controller.sound_source = Some(source),
                Err(error) => log::warn!("PAL4 traversal sound: {error:#}"),
            }
        }
    }

    fn tick_traversal_controller(&mut self, delta: f32) {
        use super::{
            object_component::Pal4ObjectComponent, scene::object_component,
            traversal_controller::TraversalEvent,
        };
        let Some(entity) = self
            .traversal_controller
            .as_ref()
            .map(|run| run.owner.clone())
        else {
            return;
        };
        let Some(component) = object_component(&entity) else {
            self.cancel_traversal_controller();
            return;
        };
        let component = component.inner::<Pal4ObjectComponent>();
        let controller = component.traversal.as_ref().unwrap();
        if !entity.enabled() || !component.active.get() || !controller.borrow().running() {
            self.cancel_traversal_controller();
            self.persist_traversal_controller(&entity);
            return;
        }
        let linked_running = controller
            .borrow()
            .linked_name()
            .is_some_and(|name| self.object_motion_running(name));
        let events = controller
            .borrow_mut()
            .advance(&entity, delta, linked_running);
        for event in events {
            match event {
                TraversalEvent::Lock => {
                    self.persistent_state_mut().set_camera_auto_seek(false);
                    if let Some(actor) = self.scene.borrow().actor_controller() {
                        actor.lock_control(true);
                        if !self.persistent_state().player_locked() {
                            actor.lock_control(false);
                        }
                    }
                }
                TraversalEvent::Sound => self.start_traversal_sound(&entity),
                TraversalEvent::Camera => {
                    let (target, duration) = controller.borrow().camera_spec().unwrap();
                    let Some(run) = self.orbit_camera_run(target, duration) else {
                        self.cancel_traversal_controller();
                        break;
                    };
                    controller.borrow_mut().capture_camera(run.orbit.unwrap());
                }
                TraversalEvent::CameraPose(eye, target) => {
                    if let Some(scene) = self.scene_manager.scene() {
                        scene
                            .camera_mut()
                            .transform_mut()
                            .set_position(&eye)
                            .look_at(&target);
                    }
                    self.persistent_state_mut().set_camera_target(Some(target));
                }
                TraversalEvent::TouchOther(linked_name) => {
                    if !self.start_flat_motion(&linked_name) {
                        self.cancel_traversal_controller();
                        break;
                    }
                    log::debug!(
                        "PAL4 traversal triggered linked platform: {} -> {}",
                        entity.name(),
                        linked_name
                    );
                }
                TraversalEvent::Activate => {
                    let target = controller.borrow().target_name.clone();
                    if !self.activate_object(&target, true) {
                        self.cancel_traversal_controller();
                        break;
                    }
                    log::debug!("PAL4 traversal activated: {} -> {}", entity.name(), target);
                }
                TraversalEvent::Seek => {
                    let mode = self.persistent_state().camera_mode().unwrap_or(0);
                    self.session.borrow_mut().select_camera_mode(mode);
                    self.seek_camera_to(self.leader_camera_target());
                }
                TraversalEvent::Script(script_name) => {
                    self.pending_task_scripts.push(script_name);
                }
                TraversalEvent::Unlock => {
                    self.persistent_state_mut().set_camera_auto_seek(true);
                }
            }
        }
        self.persist_traversal_controller(&entity);
        if !controller.borrow().running() {
            self.traversal_controller = None;
        }
    }

    pub(crate) fn persist_traversal_controller(&self, entity: &ComRc<IEntity>) {
        let Some(component) = super::scene::object_component(entity) else {
            return;
        };
        let component = component.inner::<super::object_component::Pal4ObjectComponent>();
        let Some(controller) = &component.traversal else {
            return;
        };
        let controller = controller.borrow();
        if !controller.render_ready || !component.platform.get() {
            return;
        }
        let progress = controller.snapshot(entity, component.active.get());
        let key = self.reward_key(entity);
        self.session
            .borrow_mut()
            .state_mut()
            .set_traversal_controller(key, progress);
    }

    fn restore_traversal_controllers(&mut self) {
        use super::{object_component::Pal4ObjectComponent, scene::object_component};
        let entities = self.scene.borrow().object_entities();
        for entity in entities {
            let saved = self
                .persistent_state()
                .traversal_controller(&self.reward_key(&entity))
                .cloned();
            let Some(saved) = saved else { continue };
            if (saved.running() && self.traversal_controller.is_some())
                || !self.prepare_traversal_controller(&entity)
            {
                continue;
            }
            let component = object_component(&entity).unwrap();
            let component = component.inner::<Pal4ObjectComponent>();
            let mut controller = component.traversal.as_ref().unwrap().borrow_mut();
            if !controller.restore(&entity, saved) {
                continue;
            }
            component.active.set(controller.active());
            self.scene.borrow().clear_platform_rider_for(&entity);
            if controller.running() {
                self.session.borrow().bind_camera_input(&controller.input);
                self.traversal_controller = Some(TraversalRun {
                    owner: entity.clone(),
                    key: self.reward_key(&entity),
                });
            }
            drop(controller);
            self.start_traversal_sound(&entity);
        }
    }

    pub(crate) fn start_object_camera(&mut self, entity: &ComRc<IEntity>) -> bool {
        use super::{object_component::Pal4ObjectComponent, scene::object_component};
        if self.object_camera.is_some()
            || self.traversal_controller.is_some()
            || !entity.enabled()
            || self.session.borrow().menu_tab().is_some()
        {
            return false;
        }
        let Some(component) = object_component(entity) else {
            return false;
        };
        let component = component.inner::<Pal4ObjectComponent>();
        let Some(program) = &component.camera else {
            return false;
        };
        if !component.active.get() || !program.available() {
            return false;
        }
        let data = {
            let session = self.session.borrow();
            self.loader.load_camera_data(
                &program.filename,
                session.state().scene_name(),
                session.state().block_name(),
            )
        };
        let Ok(data) = data else {
            log::warn!("PAL4 object camera asset unavailable: {}", program.filename);
            return false;
        };
        let Some((target, duration)) = object_camera_target(&data) else {
            return false;
        };
        if self.orbit_camera_run(target, duration).is_none() {
            return false;
        }
        let Some(active) = program.begin() else {
            return false;
        };
        let input = Rc::new(Cell::new(false));
        self.session.borrow().bind_camera_input(&input);
        self.object_camera = Some(ObjectCameraTask {
            owner: entity.clone(),
            active,
            input,
            auto_seek: program.auto_seek,
            pending_catalog: Some(data),
            generation: None,
            saved_collision: None,
        });
        true
    }

    pub(crate) fn object_camera_running(&self) -> bool {
        self.object_camera.is_some()
            || self.traversal_controller.as_ref().is_some_and(|run| {
                super::scene::object_component(&run.owner).is_some_and(|component| {
                    component
                        .inner::<super::object_component::Pal4ObjectComponent>()
                        .traversal
                        .as_ref()
                        .is_some_and(|controller| controller.borrow().running())
                })
            })
    }

    fn restore_object_camera_collision(&self, task: &ObjectCameraTask) {
        if let Some(enabled) = task.saved_collision {
            self.session
                .borrow()
                .restore_owned_camera_collision(&task.input, enabled);
        }
    }

    fn cancel_object_camera(&mut self) {
        if let Some(task) = self.object_camera.take() {
            self.restore_object_camera_collision(&task);
        }
    }

    pub(crate) fn tick_object_camera(&mut self, owner: &ComRc<IEntity>) {
        let Some(mut task) = self
            .object_camera
            .take_if(|task| task.owner.ptr_value() == owner.ptr_value())
        else {
            return;
        };
        let component = super::scene::object_component(&task.owner);
        let program = component.as_ref().and_then(|component| {
            let component = component.inner::<super::object_component::Pal4ObjectComponent>();
            component.camera.as_ref().filter(|_| component.active.get())
        });
        let Some(program) = program.filter(|_| task.active.get() && task.owner.enabled()) else {
            if task.generation == Some(self.camera_run_generation) {
                self.camera_run = None;
                self.camera_queue = None;
            }
            self.restore_object_camera_collision(&task);
            return;
        };
        if task.generation.is_some() {
            // Task 11 polls the shared playback queue, including replacement shots.
            if self.camera_run.is_none() && self.camera_queue.is_none() {
                program.finish_task();
                self.restore_object_camera_collision(&task);
                if task.auto_seek {
                    let mode = self.persistent_state().camera_mode().unwrap_or(0);
                    self.session.borrow_mut().select_camera_mode(mode);
                    self.seek_camera_to(self.leader_camera_target());
                }
                return;
            }
            self.object_camera = Some(task);
            return;
        }
        let Some(catalog) = task.pending_catalog.take() else {
            return;
        };
        self.camera_data = Some(catalog);
        self.replace_camera_run(None);
        self.camera_queue = Some(CameraQueue::new([0].into()));
        task.generation = Some(self.camera_run_generation);
        task.input.set(true);
        {
            let session = self.session.borrow();
            task.saved_collision = Some(session.camera_collide_enabled());
            session.set_camera_collide_enabled(false);
        }
        self.object_camera = Some(task);
    }

    fn orbit_camera_run(
        &self,
        target: fileformats::pal4::cam::CameraOrbitTarget,
        duration: f32,
    ) -> Option<CameraRun> {
        self.anchored_camera_run(target, duration, false, false)
    }

    fn anchored_camera_run(
        &self,
        target: fileformats::pal4::cam::CameraOrbitTarget,
        duration: f32,
        eye_anchored: bool,
        allow_roll: bool,
    ) -> Option<CameraRun> {
        let transform = self.camera_transform()?;
        let matches_target = |target| {
            camera_faces_target(&transform, target)
                || (allow_roll && camera_forward_faces_target(&transform, target))
        };
        let look_at = self
            .persistent_state()
            .camera_target()
            .filter(|target| matches_target(*target))
            .or_else(|| {
                let leader = self.leader_pos();
                matches_target(leader).then_some(leader)
            })?;
        let mut orbit =
            CameraOrbit::with_anchor(transform.position(), look_at, target, eye_anchored)?;
        orbit.scripted_roll = allow_roll.then_some(0.);
        if !camera_faces_target(&transform, look_at) {
            let (yaw, pitch, roll) = camera_ypr_deg(&transform);
            let (basis, _) = camera_matrix_from_ypr(yaw, pitch, roll, transform.position());
            if roll == 0.
                || !(0..3).all(|row| {
                    (0..3).all(|col| {
                        (transform.matrix()[row][col] - basis[row][col]).abs() <= Transform::EPS
                    })
                })
            {
                return None;
            }
            // Delta angles come from the view vectors; the interpolation baseline is Euler.
            orbit.start_yaw = yaw;
            orbit.start_pitch = pitch;
            orbit.scripted_roll = Some(roll);
        }
        Some(CameraRun {
            waypoints: Vec::new(),
            segment_lengths: Vec::new(),
            total_length: 0.,
            look_at,
            elapsed: 0.,
            duration,
            orbit: Some(orbit),
        })
    }

    fn replace_camera_run(&mut self, run: Option<CameraRun>) {
        self.cancel_traversal_controller();
        self.camera_queue = None;
        self.camera_run_generation = self.camera_run_generation.wrapping_add(1);
        self.camera_run = run;
    }

    fn clear_camera_playback(&mut self) {
        self.camera_queue = None;
        self.camera_run_generation = self.camera_run_generation.wrapping_add(1);
        self.camera_run = None;
        if let Some(run) = &self.traversal_controller
            && let Some(component) = super::scene::object_component(&run.owner)
            && let Some(controller) = &component
                .inner::<super::object_component::Pal4ObjectComponent>()
                .traversal
        {
            controller.borrow_mut().finish_camera_playback();
            self.persist_traversal_controller(&run.owner);
        }
    }

    pub fn start_camera_circle(&mut self) -> bool {
        let Some(queue) = self.camera_data.as_ref().and_then(CameraQueue::circle) else {
            return false;
        };
        self.replace_camera_run(None);
        self.camera_queue = Some(queue);
        true
    }

    /// Arm one named shot without changing playback if the name is missing.
    pub fn start_camera_run(&mut self, name: &str) -> bool {
        let index = self.camera_data.as_ref().and_then(|data| {
            data.entries()
                .iter()
                .position(|entry| entry.name_bytes() == name.as_bytes())
        });
        let Some(index) = index else {
            log::warn!("Requested camera data '{}' not found", name);
            return false;
        };
        self.replace_camera_run(None);
        self.camera_queue = Some(CameraQueue::new([index].into()));
        true
    }

    fn start_camera_record(&mut self, index: usize) {
        let camera_data = &self.camera_data.as_ref().unwrap().entries()[index];
        let name = String::from_utf8_lossy(camera_data.name_bytes());
        if self
            .object_camera
            .as_ref()
            .is_some_and(|task| task.generation == Some(self.camera_run_generation))
        {
            self.camera_run = camera_data
                .orbit_target()
                .and_then(|target| self.orbit_camera_run(target, camera_data.duration()));
            if self.camera_run.is_none() {
                log::warn!("PAL4 object camera '{name}' could not start its orbit");
            }
            return;
        }
        if camera_data.is_instant() {
            let Some(pose) = camera_data.instant_pose() else {
                log::warn!("Camera data '{}' has an invalid instant pose", name);
                return;
            };
            if let Some(scene) = self.scene_manager.scene() {
                let mut camera = scene.camera_mut();
                let transform = camera.transform_mut();
                let (matrix, target) = instant_camera_frame(transform.position(), pose);
                transform.set_matrix(matrix);
                self.persistent_state_mut().set_camera_target(Some(target));
            }
            return;
        }
        let look_at_arr = camera_data.get_look_at();
        let look_at = Vec3::new(look_at_arr[0], look_at_arr[1], look_at_arr[2]);
        let raw_duration = camera_data.duration();
        if let Some(run) = camera_data
            .orbit_target()
            .and_then(|target| self.anchored_camera_run(target, raw_duration, false, true))
            .or_else(|| {
                camera_data
                    .eye_orbit_target()
                    .and_then(|target| self.anchored_camera_run(target, raw_duration, true, true))
            })
        {
            self.camera_run = Some(run);
            return;
        }
        let mut keyframes: Vec<Vec3> = camera_data
            .keyframes()
            .into_iter()
            .map(|k| Vec3::new(k[0], k[1], k[2]))
            .collect();

        let snap_to = |ctx: &mut Pal4VmContext, pos: Vec3| {
            if let Some(scene) = ctx.scene_manager.scene() {
                scene
                    .camera_mut()
                    .transform_mut()
                    .set_position(&pos)
                    .look_at(&look_at);
            }
            ctx.persistent_state_mut().set_camera_target(Some(look_at));
        };

        if keyframes.is_empty()
            || !raw_duration.is_finite()
            || ![look_at.x, look_at.y, look_at.z]
                .into_iter()
                .chain(keyframes.iter().flat_map(|v| [v.x, v.y, v.z]))
                .all(f32::is_finite)
        {
            log::warn!("Camera data '{}' has no usable keyframes or timing", name);
            return;
        }

        if raw_duration <= 0.0 {
            snap_to(self, *keyframes.last().unwrap());
            return;
        }

        // PAL4 cam entries often record only the destination keyframe; in that
        // case treat the camera's current position as the implicit start.
        if keyframes.len() < 2 {
            let current_pos = self
                .scene_manager
                .scene()
                .map(|s| s.camera_mut().transform_mut().position())
                .unwrap_or_else(|| Vec3::new(0.0, 0.0, 0.0));
            keyframes.insert(0, current_pos);
        }

        // Build per-segment arc lengths along the polyline.
        let mut segment_lengths = Vec::with_capacity(keyframes.len() - 1);
        let mut total_length = 0.0_f32;
        for w in keyframes.windows(2) {
            let len = Vec3::sub(&w[1], &w[0]).norm();
            segment_lengths.push(len);
            total_length += len;
        }

        let duration = raw_duration;

        log::debug!(
            "start_camera_run: name={} keyframes={} total_len={:.2} duration={:.2}s instant={} debug_fields={:?}",
            name,
            keyframes.len(),
            total_length,
            duration,
            camera_data.is_instant(),
            camera_data.debug_fields()
        );

        // Snap look-at to target immediately and place the camera at the
        // start of the polyline so the lerp animates visibly.
        if let Some(scene) = self.scene_manager.scene() {
            scene
                .camera_mut()
                .transform_mut()
                .set_position(&keyframes[0])
                .look_at(&look_at);
        }

        self.persistent_state_mut().set_camera_target(Some(look_at));
        let run = CameraRun {
            waypoints: keyframes,
            segment_lengths,
            total_length,
            look_at,
            elapsed: 0.0,
            duration,
            orbit: None,
        };
        self.camera_run = Some(run);
    }

    pub fn camera_running(&self) -> bool {
        self.camera_run.is_some()
            || self.camera_queue.is_some()
            || self.traversal_controller.as_ref().is_some_and(|run| {
                super::scene::object_component(&run.owner).is_some_and(|component| {
                    component
                        .inner::<super::object_component::Pal4ObjectComponent>()
                        .traversal
                        .as_ref()
                        .is_some_and(|controller| controller.borrow().camera_running())
                })
            })
    }

    fn tick_camera_run(&mut self, delta_sec: f32) {
        if !delta_sec.is_finite() || delta_sec < 0. {
            return;
        }
        let Some(mut queue) = self.camera_queue.take() else {
            self.tick_camera_shot(delta_sec);
            return;
        };
        queue.elapsed += delta_sec;
        match queue.phase {
            CameraQueuePhase::Playing => {
                self.tick_camera_shot(delta_sec);
                if self.camera_run.is_none() {
                    queue.phase = CameraQueuePhase::Finished(queue.elapsed);
                }
            }
            CameraQueuePhase::Finished(_) if queue.pending.is_empty() => return,
            // Mode 1 waits for time strictly after the predecessor's finish scan.
            CameraQueuePhase::Finished(at) if queue.elapsed <= at => {}
            CameraQueuePhase::Pending | CameraQueuePhase::Finished(_) => {
                let index = queue.pending.pop_front().unwrap();
                self.start_camera_record(index);
                queue.phase = CameraQueuePhase::Playing;
            }
        }
        self.camera_queue = Some(queue);
    }

    fn tick_camera_shot(&mut self, delta_sec: f32) {
        let Some(run) = self.camera_run.as_mut() else {
            return;
        };
        let Some(((position, look_at), finished)) = run.advance(delta_sec) else {
            return;
        };

        if let Some(scene) = self.scene_manager.scene() {
            let mut camera = scene.camera_mut();
            let transform = camera.transform_mut();
            if let Some((orbit, roll)) = run.orbit.as_ref().and_then(|orbit| {
                orbit
                    .scripted_roll
                    .filter(|&roll| roll != 0.)
                    .map(|roll| (orbit, roll))
            }) {
                let (yaw, pitch) = orbit.angles_at(run.elapsed / run.duration);
                transform.set_matrix(camera_matrix_from_ypr(yaw, pitch, roll, position).0);
            } else {
                transform.set_position(&position).look_at(&look_at);
            }
        }
        self.session
            .borrow_mut()
            .state_mut()
            .set_camera_target(Some(look_at));

        if finished {
            self.camera_run = None;
        }
    }

    pub fn set_portrait(&mut self, name: &str, left: bool) {
        let image = self.loader.load_portrait(name);
        self.dialog_box.set_avatar(
            image,
            if left {
                AvatarPosition::Left
            } else {
                AvatarPosition::Right
            },
        );
    }

    fn find_next_sound_id(&mut self) -> i32 {
        while self.sound_sources.contains_key(&self.sound_id) {
            self.sound_id += 1;
            if self.sound_id == 10000 {
                self.sound_id = 0;
            }
        }

        self.sound_id
    }

    pub(crate) fn play_sound_internal(
        &mut self,
        name: &str,
        codec: radiance::audio::Codec,
        looping: bool,
    ) -> anyhow::Result<Box<dyn AudioMemorySource>> {
        let mut source = self.load_sound_source(name, codec)?;
        source.play(looping);
        Ok(source)
    }

    fn load_sound_source(
        &self,
        name: &str,
        codec: radiance::audio::Codec,
    ) -> anyhow::Result<Box<dyn AudioMemorySource>> {
        let ext = if codec == radiance::audio::Codec::Mp3 {
            "mp3"
        } else {
            "wav"
        };

        let data = self.loader.load_sound(name, ext)?;
        let mut source = radiance::audio::create_mixed_source(
            self.audio_engine.as_ref(),
            &self.loader.audio_mix(),
            radiance::audio::AudioChannel::Sound,
        );
        source.set_data(data, codec);

        Ok(source)
    }

    #[inline]
    fn map_player(&self, player: i32) -> usize {
        if player == -1 {
            self.session.borrow().state().leader()
        } else {
            player as usize
        }
    }
}

fn replace_script_action_wait<K: Eq + std::hash::Hash>(
    waits: &mut HashMap<K, Weak<Cell<bool>>>,
    key: K,
    sync: bool,
) -> Option<Rc<Cell<bool>>> {
    if let Some(previous) = waits.remove(&key).and_then(|wait| wait.upgrade()) {
        previous.set(true);
    }
    if !sync {
        return None;
    }
    waits.retain(|_, wait| wait.strong_count() != 0);
    let interrupted = Rc::new(Cell::new(false));
    waits.insert(key, Rc::downgrade(&interrupted));
    Some(interrupted)
}

#[derive(Debug, Clone, Hash, PartialEq, Eq)]
pub enum ActorId {
    Player(usize),
    Npc(String),
}

struct EndMoveWaiter {
    actor: ActorId,
    entity: ComRc<IEntity>,
    current_player: bool,
    done: Rc<Cell<bool>>,
}

impl EndMoveWaiter {
    fn schedule(
        waiters: &mut Vec<Self>,
        moving: &mut HashMap<ActorId, MovingEntity>,
        actor: ActorId,
        entity: ComRc<IEntity>,
        current_player: bool,
    ) -> Rc<Cell<bool>> {
        if let Some(index) = waiters.iter().position(|waiter| {
            waiter.current_player == current_player
                && if current_player {
                    waiter.entity.name() == entity.name()
                } else {
                    waiter.actor == actor
                }
        }) {
            // Only replacement of the same native key resets the ground controller.
            let previous = waiters.remove(index);
            previous.done.set(true);
            if moving
                .get(&previous.actor)
                .is_some_and(|movement| movement.entity.ptr_value() == previous.entity.ptr_value())
            {
                moving.remove(&previous.actor);
            }
        }
        let done = Rc::new(Cell::new(false));
        waiters.push(Self {
            actor,
            entity,
            current_player,
            done: done.clone(),
        });
        done
    }

    fn poll(
        &self,
        moving: &HashMap<ActorId, MovingEntity>,
        select_idle: impl FnOnce(&ComRc<IEntity>),
    ) -> bool {
        if moving.get(&self.actor).is_some_and(|movement| {
            !movement.cancelled && movement.entity.ptr_value() == self.entity.ptr_value()
        }) {
            return true;
        }
        select_idle(&self.entity);
        self.done.set(true);
        false
    }
}

fn discard_block_npc_motion(moving: &mut HashMap<ActorId, MovingEntity>) {
    moving.retain(|actor, _| matches!(actor, ActorId::Player(_)));
}

fn set_script_player_visibility(
    scene: &Pal4Scene,
    moving: &mut HashMap<ActorId, MovingEntity>,
    slot: usize,
    visible: bool,
) {
    // Both native bindings detach first, even when showing an already-visible actor.
    if let Some(motion) = moving.get_mut(&ActorId::Player(slot)) {
        motion.cancelled = true;
    }
    scene.set_script_player_visible(slot, visible);
}

fn set_script_indexed_player_angle(
    scene: &Pal4Scene,
    rotating: &RefCell<HashMap<RotationKey, RotatingEntity>>,
    player: i32,
    yaw: f32,
) {
    let Some((slot, entity)) = indexed_facing_player(scene, player) else {
        return;
    };
    set_script_player_angle(&entity, rotating, RotationKey::Player(slot), yaw);
}

fn set_script_player_angle(
    entity: &ComRc<IEntity>,
    rotating: &RefCell<HashMap<RotationKey, RotatingEntity>>,
    key: RotationKey,
    yaw: f32,
) {
    if !yaw.is_finite() {
        log::warn!("PAL4 player angle: nonfinite yaw for {key:?}");
        return;
    }
    if actor_animation_controller(entity).is_some() {
        publish_script_absolute_yaw(&mut entity.transform().borrow_mut(), yaw);
        super::field_order::mark_holder_write(entity);
    }

    // The already-completed native task replaces this key even without a model.
    let previous = rotating.borrow_mut().remove(&key);
    if let Some(previous) = previous {
        previous.blend_turn_to_idle();
    }
}

fn set_script_npc_position(
    scene: &Pal4Scene,
    moving: &RefCell<HashMap<ActorId, MovingEntity>>,
    name: &str,
    position: &Vec3,
) {
    let Some(entity) = scene.get_npc(name) else {
        log::debug!("giNpcSetPos: no NPC named {name:?}");
        return;
    };
    if let Some(controller) = actor_animation_controller(&entity) {
        entity.transform().borrow_mut().set_position(position);
        super::field_order::mark_holder_write(&entity);
        if let Err(error) = controller
            .inner::<Pal4ActorAnimationController>()
            .play_script_ground_idle()
        {
            log::warn!("giNpcSetPos: NPC {name:?} could not select C01 or Z01: {error:#}");
        }
    }
    moving.borrow_mut().remove(&ActorId::Npc(name.to_string()));
}

#[derive(Clone, Copy)]
pub(super) enum ScriptNpcGroundMotion {
    Walk,
    Run,
    Back,
}

impl ScriptNpcGroundMotion {
    fn host(self) -> &'static str {
        match self {
            Self::Walk => "giNpcWalkTo",
            Self::Run => "giNpcRunTo",
            Self::Back => "giNpcBackTo",
        }
    }

    fn speed(self) -> f32 {
        match self {
            Self::Run => 140.,
            Self::Walk | Self::Back => 45.,
        }
    }
}

fn schedule_npc_ground_move(
    moving: &mut HashMap<ActorId, MovingEntity>,
    key: ActorId,
    entity: ComRc<IEntity>,
    target: Vec3,
    floor: Rc<NpcFloor>,
    route: NpcRoute,
    motion: ScriptNpcGroundMotion,
) -> Rc<Cell<bool>> {
    // Retail installs the route before retiring the old keyed task, which
    // stops the newly installed route if both tasks refer to the same actor.
    let phase = if moving
        .get(&key)
        .is_some_and(|m| m.entity.ptr_value() == entity.ptr_value())
    {
        NpcWalkPhase::Arrived
    } else {
        NpcWalkPhase::Routed(floor, route)
    };
    let done = Rc::new(Cell::new(false));
    moving.insert(
        key,
        MovingEntity {
            entity,
            target,
            tween_speed: if matches!(motion, ScriptNpcGroundMotion::Run) {
                150.
            } else {
                75.
            },
            reverse_facing: false,
            npc_walk: Some(phase),
            npc_ground: Some(NpcGroundTask {
                motion,
                done: done.clone(),
            }),
            cancelled: false,
            move_wait: None,
            player_route: None,
        },
    );
    done
}

fn finish_npc_ground_move(entity: &ComRc<IEntity>, motion: ScriptNpcGroundMotion) {
    if let Some(controller) = actor_animation_controller(entity)
        && let Err(error) = controller
            .inner::<Pal4ActorAnimationController>()
            .play_script_ground_idle()
    {
        log::warn!(
            "{}: NPC {:?} could not select C01 or Z01: {error:#}",
            motion.host(),
            entity.name()
        );
    }
}

struct NpcGroundTask {
    motion: ScriptNpcGroundMotion,
    done: Rc<Cell<bool>>,
}

impl Drop for NpcGroundTask {
    fn drop(&mut self) {
        self.done.set(true);
    }
}

enum NpcWalkPhase {
    Queued(Option<Vec3>),
    Moving(Option<Vec3>),
    Arrived,
    Interrupted,
    Routed(Rc<NpcFloor>, NpcRoute),
}

fn retire_npc_ground_move_after_rejection(
    moving: &mut HashMap<ActorId, MovingEntity>,
    key: &ActorId,
    actor: &ComRc<IEntity>,
    floor: &NpcFloor,
    goal: Vec3,
) {
    if floor.can_project(goal)
        && let Some(previous) = moving.get_mut(key)
        && previous.entity.ptr_value() == actor.ptr_value()
    {
        previous.npc_walk = Some(NpcWalkPhase::Interrupted);
    }
}

struct CurrentPlayerMovement {
    actor: ComRc<IEntity>,
    position: TimedActorPosition,
}

impl CurrentPlayerMovement {
    fn tick(&mut self, delta_sec: f32) -> bool {
        let position = self.position.advance(delta_sec);
        self.actor.transform().borrow_mut().set_position(&position);
        super::field_order::mark_holder_write(&self.actor);
        !self.position.done.get()
    }
}

struct TimedActorPosition {
    start: Vec3,
    target: Vec3,
    duration: f32,
    elapsed: f32,
    done: Rc<Cell<bool>>,
}

impl TimedActorPosition {
    fn new(start: Vec3, target: Vec3, duration: f32) -> Self {
        Self {
            start,
            target,
            duration,
            elapsed: 0.0,
            done: Rc::new(Cell::new(false)),
        }
    }

    fn advance(&mut self, delta_sec: f32) -> Vec3 {
        let elapsed = f64::from(self.elapsed) + f64::from(delta_sec);
        if elapsed >= f64::from(self.duration) {
            self.elapsed = self.duration;
            self.done.set(true);
            return self.target;
        }
        self.elapsed = elapsed as f32;
        // Retail stores the fraction as f32, but rounds each weighted sum only on publication.
        let t = f64::from(self.elapsed / self.duration);
        let interpolate =
            |start, target| ((1. - t) * f64::from(start) + t * f64::from(target)) as f32;
        Vec3::new(
            interpolate(self.start.x, self.target.x),
            interpolate(self.start.y, self.target.y),
            interpolate(self.start.z, self.target.z),
        )
    }
}

struct NpcFlight {
    entity: ComRc<IEntity>,
    position: TimedActorPosition,
}

impl NpcFlight {
    fn start(entity: ComRc<IEntity>, target: Vec3) -> Option<Self> {
        let transform = entity.transform();
        let start = transform.borrow().position();
        let offset = Vec3::sub(&target, &start);
        let length = super::native_math::vector_length(offset);
        if !length.is_finite() {
            log::warn!(
                "giNPCFlyTo: NPC {:?} has a non-finite flight path",
                entity.name()
            );
            return None;
        }
        Self::select_clip(&entity, true);
        transform
            .borrow_mut()
            .clear_rotation()
            .rotate_axis_angle_local(&Vec3::UP, direction_yaw(offset, length).to_radians());
        super::field_order::mark_holder_write(&entity);
        Some(Self {
            entity,
            position: TimedActorPosition::new(start, target, length / 69.0),
        })
    }

    fn tick(&mut self, delta_sec: f32) -> bool {
        // Zero-distance flight still submits a task, but its first tick writes no XYZ.
        if self.position.duration == 0.0 {
            self.position.done.set(true);
            return false;
        }
        let position = self.position.advance(delta_sec);
        self.entity.transform().borrow_mut().set_position(&position);
        super::field_order::mark_holder_write(&self.entity);
        !self.position.done.get()
    }

    fn interrupt(self) {
        self.position.done.set(true);
        Self::select_clip(&self.entity, false);
    }

    fn select_clip(entity: &ComRc<IEntity>, flying: bool) {
        if let Some(controller) = actor_animation_controller(entity)
            && let Err(error) = controller
                .inner::<Pal4ActorAnimationController>()
                .play_npc_flight_clip(flying)
        {
            log::warn!(
                "giNPCFlyTo: NPC {:?} could not select flight clip: {error:#}",
                entity.name()
            );
        }
    }
}

pub struct MovingEntity {
    pub(crate) entity: ComRc<IEntity>,
    pub(crate) target: Vec3,
    tween_speed: f32,
    reverse_facing: bool,
    npc_walk: Option<NpcWalkPhase>,
    npc_ground: Option<NpcGroundTask>,
    cancelled: bool,
    move_wait: Option<ActorTaskWait>,
    player_route: Option<PlayerFloorRoute>,
}

struct PlayerFloorRoute {
    floor: Rc<NpcFloor>,
    route: NpcRoute,
    arrived: bool,
    // Indexed and current-player tasks poll the same actor route.
    waits: [Option<ActorTaskWait>; 2],
}

fn detach_npc_ground_motion(moving: &mut HashMap<ActorId, MovingEntity>, actor: &ComRc<IEntity>) {
    let key = ActorId::Npc(actor.name());
    if moving
        .get(&key)
        .is_some_and(|entry| entry.entity.ptr_value() == actor.ptr_value())
    {
        moving.remove(&key);
    }
}

fn retire_player_route_after_rejection(
    moving: &mut HashMap<ActorId, MovingEntity>,
    player: usize,
    actor: &ComRc<IEntity>,
    floor: &NpcFloor,
    goal: Vec3,
) {
    // A projection miss never reaches the actor's route controller.
    if floor.can_project(goal)
        && let Some(previous) = moving.get_mut(&ActorId::Player(player))
        && previous.entity.ptr_value() == actor.ptr_value()
        && let Some(route) = &mut previous.player_route
    {
        route.arrived = true;
    }
}

fn install_player_movement(
    moving: &mut HashMap<ActorId, MovingEntity>,
    player: usize,
    mut next: MovingEntity,
) {
    let key = ActorId::Player(player);
    if let Some(route) = &mut next.player_route
        && let Some(previous) = moving.get_mut(&key)
        && previous.entity.ptr_value() == next.entity.ptr_value()
        && let Some(old_route) = &mut previous.player_route
    {
        for (incoming, old) in route.waits.iter_mut().zip(&mut old_route.waits) {
            if incoming.is_none() {
                *incoming = old.take();
            } else if old.is_some() {
                // The old task with this key interrupts the newly installed route.
                route.arrived = true;
            }
        }
    }
    moving.insert(key, next);
}

struct ActorTaskWait(Rc<Cell<bool>>);

impl Drop for ActorTaskWait {
    fn drop(&mut self) {
        self.0.set(true);
    }
}

impl MovingEntity {
    fn interrupt_player_route_key(&mut self, current_player_key: bool) -> bool {
        if let Some(route) = &mut self.player_route
            && route.waits[usize::from(current_player_key)]
                .take()
                .is_some()
        {
            route.arrived = true;
            return route.waits.iter().all(Option::is_none);
        }
        false
    }

    fn poll_npc_ground_move(&self) -> bool {
        let motion = self.npc_ground.as_ref().map(|task| task.motion);
        if matches!(self.npc_walk, Some(NpcWalkPhase::Interrupted))
            || (motion.is_some() && matches!(self.npc_walk, Some(NpcWalkPhase::Arrived)))
        {
            finish_npc_ground_move(&self.entity, motion.unwrap_or(ScriptNpcGroundMotion::Walk));
            false
        } else {
            true
        }
    }

    fn route_player(&mut self, floor: &Rc<NpcFloor>, start: Vec3, radius: f32, run: bool) -> bool {
        let Some(route) = floor.route(start, self.target, radius) else {
            return false;
        };
        self.player_route = Some(PlayerFloorRoute {
            floor: floor.clone(),
            route,
            arrived: false,
            waits: [None, None],
        });
        self.tween_speed = if run { 140. } else { 45. };
        true
    }

    pub(super) fn advance_director_move(&mut self, dt: f32, scene: &Pal4Scene) -> bool {
        if self.cancelled {
            return true;
        }
        let Some(PlayerFloorRoute {
            floor,
            route,
            arrived,
            ..
        }) = &mut self.player_route
        else {
            return self.step(self.tween_speed * dt);
        };
        if *arrived
            || scene
                .npc_floor
                .as_ref()
                .is_none_or(|current| !Rc::ptr_eq(current, floor))
        {
            return true;
        }
        let game = scene
            .game_context
            .as_ref()
            .map(|game| game.inner::<Pal4GameContext>());
        match route.update(floor, self.tween_speed * dt, |from, to| {
            game.is_none_or(|game| game.npc_bsp_clear(from, to))
        }) {
            RouteUpdate::Active => false,
            RouteUpdate::Moved { position, heading } => {
                let heading = if self.reverse_facing {
                    Vec3::new(-heading.x, 0., -heading.z)
                } else {
                    heading
                };
                super::npc_behavior::publish_pose(&self.entity, position, heading);
                false
            }
            RouteUpdate::Finished => {
                // Native task polling sees the inactive route on the following tick.
                *arrived = true;
                false
            }
        }
    }

    fn player_tween(entity: ComRc<IEntity>, target: Vec3, run: bool, reverse_facing: bool) -> Self {
        Self {
            entity,
            target,
            tween_speed: if run { 140. } else { 75. },
            reverse_facing,
            npc_walk: None,
            npc_ground: None,
            cancelled: false,
            move_wait: None,
            player_route: None,
        }
    }

    fn publish_route_step(&self, position: Vec3, heading: Vec3) {
        let heading = if self
            .npc_ground
            .as_ref()
            .is_some_and(|task| matches!(task.motion, ScriptNpcGroundMotion::Back))
        {
            Vec3::new(-heading.x, 0., -heading.z)
        } else {
            heading
        };
        super::npc_behavior::publish_pose(&self.entity, position, heading);
    }

    pub(super) fn ticks_in_world(&self) -> bool {
        self.npc_walk.is_some()
    }

    pub(super) fn tween_speed(&self) -> f32 {
        self.tween_speed
    }

    pub(super) fn step(&self, moving_distance: f32) -> bool {
        let pos = self.entity.transform().borrow().position();
        self.step_from(moving_distance, pos).is_none()
    }

    fn step_from(&self, moving_distance: f32, pos: Vec3) -> Option<Vec3> {
        if self.cancelled {
            return None;
        }
        let transform = self.entity.transform();
        let mut transform = transform.borrow_mut();
        let diff = Vec3::sub(&self.target, &pos);
        if diff.norm() < moving_distance {
            transform.set_position(&self.target);
            return None;
        }
        let direction = Vec3::normalized(&diff);
        let new_pos = Vec3::add(&pos, &Vec3::scalar_mul(moving_distance, &direction));
        let look_at = if self.reverse_facing {
            // Reflect the ordinary look-at point, not the movement step.
            Vec3::new(
                new_pos.x + (new_pos.x - pos.x),
                new_pos.y,
                new_pos.z + (new_pos.z - pos.z),
            )
        } else {
            Vec3::new(pos.x, new_pos.y, pos.z)
        };
        transform.set_position(&new_pos).look_at(&look_at);
        Some(new_pos)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum RotationKey {
    Player(usize),
    Npc(String),
    NamedPlayer(String),
}

fn indexed_facing_actors(
    scene: &Pal4Scene,
    player: i32,
    name: &str,
) -> Option<(usize, ComRc<IEntity>, ComRc<IEntity>)> {
    let (slot, actor) = indexed_facing_player(scene, player)?;
    let Some(npc) = scene.get_npc(name) else {
        log::debug!("PAL4 indexed facing: no NPC named {name:?}");
        return None;
    };
    Some((slot, actor, npc))
}

fn indexed_facing_party(
    scene: &Pal4Scene,
    source: i32,
    target: i32,
) -> Option<(usize, ComRc<IEntity>, ComRc<IEntity>)> {
    let (slot, actor) = indexed_facing_player(scene, source)?;
    let (_, target) = indexed_facing_player(scene, target)?;
    Some((slot, actor, target))
}

fn indexed_facing_player(scene: &Pal4Scene, player: i32) -> Option<(usize, ComRc<IEntity>)> {
    let Some((slot, actor)) = usize::try_from(player)
        .ok()
        .and_then(|slot| scene.try_get_player(slot).map(|actor| (slot, actor)))
    else {
        log::debug!("PAL4 indexed facing: invalid party slot {player}");
        return None;
    };
    Some((slot, actor))
}

struct FacingTurn {
    arc: FacingArc,
    done: Rc<Cell<bool>>,
}

struct FacingArc {
    start_deg: f32,
    delta_deg: f32,
    span: f32,
    elapsed: f32,
}

impl FacingArc {
    fn new(start_deg: f32, target_deg: f32) -> Self {
        let raw_delta = f64::from(target_deg) - f64::from(start_deg);
        Self::with_alignment(
            start_deg,
            raw_delta,
            raw_delta.abs() <= f64::from(0.005_f32),
        )
    }

    fn with_alignment(start_deg: f32, raw_delta: f64, aligned: bool) -> Self {
        let delta_deg = if raw_delta.abs() > 180. {
            (raw_delta - 360.0_f64.copysign(raw_delta)) as f32
        } else {
            raw_delta as f32
        };
        Self::with_delta(start_deg, delta_deg, aligned)
    }

    fn with_delta(start_deg: f32, delta_deg: f32, aligned: bool) -> Self {
        let span = if aligned {
            0.
        } else {
            (f64::from(delta_deg.abs()) / 21.) as f32
        };
        Self {
            start_deg,
            delta_deg,
            span,
            elapsed: 0.,
        }
    }

    fn from_explicit_yaw(start_deg: f32, target_deg: f32) -> (Self, bool) {
        let raw_delta = f64::from(target_deg) - f64::from(start_deg);
        let aligned = raw_delta.abs() < f64::from(0.005_f32);
        // Only endpoints on opposite sides of 180 can wrap. The descending
        // branch compares the displacement after storing it as f32.
        let delta = if start_deg < 180. && target_deg > 180. && raw_delta > 180. {
            raw_delta - 360.
        } else if start_deg > 180. && target_deg < 180. && -(raw_delta as f32) > 180. {
            raw_delta + 360.
        } else {
            raw_delta
        };
        (Self::with_delta(start_deg, delta as f32, aligned), !aligned)
    }

    fn step(&mut self, delta_sec: f32) -> Option<(f32, bool)> {
        if self.span == 0. {
            return None;
        }
        // The native task uses the same rate for the span divisor and the clock.
        let elapsed = f64::from(self.elapsed) + 21. * f64::from(delta_sec);
        let finished = elapsed >= f64::from(self.span);
        self.elapsed = (elapsed as f32).min(self.span);
        let yaw = f64::from(self.start_deg)
            + f64::from(self.elapsed) / f64::from(self.span) * f64::from(self.delta_deg);
        Some((yaw as f32, finished))
    }
}

impl Drop for FacingTurn {
    fn drop(&mut self) {
        self.done.set(true);
    }
}

pub struct RotatingEntity {
    pub(crate) entity: ComRc<IEntity>,
    pub(crate) current_deg: f32,
    yaw_arc: Option<FacingTurn>,
    active_npc_turn: bool,
    yaw_basis: ScriptYawBasis,
    facing: Option<FacingTurn>,
}

impl RotatingEntity {
    fn explicit_yaw_turn(entity: ComRc<IEntity>, target_deg: f32) -> (Self, bool) {
        let basis = ScriptYawBasis::from_transform(&entity.transform().borrow());
        let (arc, active) = FacingArc::from_explicit_yaw(basis.yaw.rem_euclid(360.), target_deg);
        (Self::with_yaw_arc(entity, arc, basis), active)
    }

    fn npc_set_dir(entity: ComRc<IEntity>, target_deg: f32) -> Self {
        let (mut turn, active) = Self::explicit_yaw_turn(entity, target_deg);
        turn.active_npc_turn = active;
        turn
    }

    fn toward_gob(entity: ComRc<IEntity>, offset: Vec3) -> Self {
        let basis = ScriptYawBasis::from_transform(&entity.transform().borrow());
        let target_deg = gob_facing_yaw(offset);
        let arc = FacingArc::new(basis.yaw.rem_euclid(360.), target_deg);
        Self::with_yaw_arc(entity, arc, basis)
    }

    fn with_yaw_arc(entity: ComRc<IEntity>, arc: FacingArc, yaw_basis: ScriptYawBasis) -> Self {
        Self {
            entity,
            current_deg: arc.start_deg,
            yaw_arc: Some(FacingTurn {
                arc,
                done: Rc::new(Cell::new(false)),
            }),
            active_npc_turn: false,
            yaw_basis,
            facing: None,
        }
    }

    fn play_yaw_arc_animation(&self, turning: bool) {
        if let Some(controller) = actor_animation_controller(&self.entity) {
            controller
                .inner::<Pal4ActorAnimationController>()
                .play_yaw_arc_animation(turning);
        }
    }

    pub(super) fn tick_yaw_arc(&mut self, delta_sec: f32) -> Option<bool> {
        let turn = self.yaw_arc.as_mut()?;
        let Some((yaw, finished)) = turn.arc.step(delta_sec) else {
            return Some(true);
        };
        if finished {
            if self.has_active_npc_turn() {
                self.blend_turn_to_idle();
            } else {
                self.play_yaw_arc_animation(false);
            }
        }
        self.current_deg = yaw;
        self.publish_yaw();
        Some(finished)
    }

    fn facing(entity: ComRc<IEntity>, target_deg: f32) -> (Self, Rc<Cell<bool>>) {
        let yaw_basis = ScriptYawBasis::from_transform(&entity.transform().borrow());
        let arc = FacingArc::new(yaw_basis.yaw.rem_euclid(360.), target_deg);
        let done = Rc::new(Cell::new(false));
        let turn = Self {
            entity,
            current_deg: arc.start_deg,
            yaw_arc: None,
            active_npc_turn: false,
            yaw_basis,
            facing: Some(FacingTurn {
                arc,
                done: done.clone(),
            }),
        };
        (turn, done)
    }

    fn will_turn(&self) -> bool {
        self.facing.as_ref().is_some_and(|turn| turn.arc.span != 0.)
    }

    fn has_active_npc_turn(&self) -> bool {
        self.active_npc_turn
    }

    fn blend_turn_to_idle(&self) {
        if let Some(controller) = actor_animation_controller(&self.entity)
            && let Err(error) = controller
                .inner::<Pal4ActorAnimationController>()
                .blend_script_turn_to_idle()
        {
            log::warn!("PAL4 facing turn: cannot blend to idle: {error:#}");
        }
    }

    pub(super) fn tick_facing(&mut self, delta_sec: f32) -> Option<bool> {
        let turn = self.facing.as_mut()?;
        let Some((yaw, finished)) = turn.arc.step(delta_sec) else {
            return Some(true);
        };
        self.current_deg = yaw;
        if finished {
            self.blend_turn_to_idle();
        }
        self.publish_yaw();
        Some(finished)
    }

    fn publish_yaw(&self) {
        self.yaw_basis
            .publish(&mut self.entity.transform().borrow_mut(), self.current_deg);
    }
}

fn gob_facing_yaw(offset: Vec3) -> f32 {
    direction_yaw(offset, eft_length_from_squared(offset.norm2()))
}

fn direction_yaw(offset: Vec3, length: f32) -> f32 {
    // The native turn uses the full 3D direction and RenderWare's acos polynomial.
    let inv_length = 1.0 / (length + f32::EPSILON);
    let z = (offset.z * inv_length).clamp(-1.0, 1.0);
    let a = z.abs();
    let theta =
        (((-0.018729299 * a + 0.074261) * a - 0.2121144) * a + 1.5707288) * (1.0 - a).sqrt();
    let angle = if z < 0.0 {
        std::f32::consts::PI - theta
    } else {
        theta
    }
    .to_degrees();
    if offset.x < 0.0 { 360.0 - angle } else { angle }
}

fn object_camera_target(
    data: &CameraDataFile,
) -> Option<(fileformats::pal4::cam::CameraOrbitTarget, f32)> {
    let [record] = data.entries() else {
        return None;
    };
    Some((record.orbit_target()?, record.duration()))
}

struct TraversalRun {
    owner: ComRc<IEntity>,
    key: String,
}

impl Drop for TraversalRun {
    fn drop(&mut self) {
        if let Some(component) = super::scene::object_component(&self.owner) {
            if let Some(controller) = &component
                .inner::<super::object_component::Pal4ObjectComponent>()
                .traversal
            {
                controller.borrow_mut().cancel();
            }
        }
    }
}

struct ObjectCameraTask {
    owner: ComRc<IEntity>,
    active: Rc<Cell<bool>>,
    input: Rc<Cell<bool>>,
    auto_seek: bool,
    pending_catalog: Option<CameraDataFile>,
    generation: Option<u64>,
    saved_collision: Option<bool>,
}

impl Drop for ObjectCameraTask {
    fn drop(&mut self) {
        self.active.set(false);
        self.input.set(false);
    }
}

struct CameraQueue {
    pending: std::collections::VecDeque<usize>,
    elapsed: f32,
    phase: CameraQueuePhase,
}

enum CameraQueuePhase {
    Pending,
    Playing,
    Finished(f32),
}

impl CameraQueue {
    fn new(pending: std::collections::VecDeque<usize>) -> Self {
        Self {
            pending,
            elapsed: 0.,
            phase: CameraQueuePhase::Pending,
        }
    }

    fn circle(data: &CameraDataFile) -> Option<Self> {
        let mut catalog = std::collections::BTreeMap::new();
        for (index, entry) in data.entries().iter().enumerate() {
            catalog.entry(entry.name_bytes()).or_insert(index);
        }
        (!catalog.is_empty()).then(|| Self::new(catalog.into_values().collect()))
    }
}

struct CameraRun {
    waypoints: Vec<Vec3>,
    segment_lengths: Vec<f32>,
    total_length: f32,
    look_at: Vec3,
    elapsed: f32,
    duration: f32,
    orbit: Option<CameraOrbit>,
}

impl CameraRun {
    fn advance(&mut self, delta_sec: f32) -> Option<((Vec3, Vec3), bool)> {
        if !delta_sec.is_finite() || delta_sec < 0. {
            return None;
        }
        // Retail compares the x87 sum before rounding it into the elapsed field.
        let elapsed = f64::from(self.elapsed) + f64::from(delta_sec);
        let finished = elapsed >= f64::from(self.duration);
        let scripted_orbit = self
            .orbit
            .as_ref()
            .is_some_and(|orbit| orbit.scripted_roll.is_some());
        if delta_sec == 0. && !finished && !scripted_orbit {
            return None;
        }
        self.elapsed = if finished {
            self.duration
        } else {
            elapsed as f32
        };
        if let Some(orbit) = &self.orbit {
            return Some((
                orbit.pose((self.elapsed / self.duration).clamp(0., 1.)),
                finished,
            ));
        }
        let last = *self.waypoints.last()?;
        let position = if self.elapsed >= self.duration || self.total_length <= 0.0 {
            last
        } else {
            let target_len = (self.elapsed / self.duration) * self.total_length;
            let mut acc = 0.0_f32;
            let mut pos = last;
            for (i, seg_len) in self.segment_lengths.iter().enumerate() {
                if target_len <= acc + *seg_len || i == self.segment_lengths.len() - 1 {
                    let local = if *seg_len > 0.0 {
                        ((target_len - acc) / *seg_len).clamp(0.0, 1.0)
                    } else {
                        0.0
                    };
                    let a = self.waypoints[i];
                    let b = self.waypoints[i + 1];
                    pos = Vec3::new(
                        a.x + (b.x - a.x) * local,
                        a.y + (b.y - a.y) * local,
                        a.z + (b.z - a.z) * local,
                    );
                    break;
                }
                acc += *seg_len;
            }
            pos
        };
        Some(((position, self.look_at), finished))
    }
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub(super) struct CameraOrbit {
    #[serde(alias = "start_look_at")]
    start_anchor: Vec3,
    #[serde(alias = "target_look_at")]
    target_anchor: Vec3,
    #[serde(default)]
    eye_anchored: bool,
    start_yaw: f32,
    yaw_delta: f32,
    start_pitch: f32,
    pitch_delta: f32,
    #[serde(skip)]
    scripted_roll: Option<f32>,
    start_distance: f32,
    target_distance: f32,
}

impl CameraOrbit {
    pub(super) fn new(
        eye: Vec3,
        look_at: Vec3,
        target: fileformats::pal4::cam::CameraOrbitTarget,
    ) -> Option<Self> {
        Self::with_anchor(eye, look_at, target, false)
    }

    fn with_anchor(
        eye: Vec3,
        look_at: Vec3,
        target: fileformats::pal4::cam::CameraOrbitTarget,
        eye_anchored: bool,
    ) -> Option<Self> {
        let vector = |v: [f32; 3]| Vec3::new(v[0], v[1], v[2]);
        let angles = |offset: Vec3| {
            let horizontal = offset.x.hypot(offset.z);
            let distance = horizontal.hypot(offset.y);
            if !distance.is_finite() || horizontal <= Transform::EPS {
                return None;
            }
            Some((
                (-offset.x).atan2(-offset.z).to_degrees(),
                offset.y.atan2(horizontal).to_degrees(),
                distance,
            ))
        };
        let (start_yaw, start_pitch, start_distance) = angles(Vec3::sub(&eye, &look_at))?;
        let (target_yaw, target_pitch, _) = angles(Vec3::sub(
            &vector(target.cached_eye),
            &vector(target.cached_look_at),
        ))?;
        Some(Self {
            start_anchor: if eye_anchored { eye } else { look_at },
            target_anchor: vector(if eye_anchored {
                target.cached_eye
            } else {
                target.look_at
            }),
            eye_anchored,
            start_yaw,
            yaw_delta: wrap_deg(target_yaw - start_yaw),
            start_pitch,
            pitch_delta: wrap_deg(target_pitch - start_pitch),
            scripted_roll: None,
            start_distance,
            target_distance: target.distance,
        })
    }

    pub(super) fn valid(&self) -> bool {
        [
            self.start_anchor.x,
            self.start_anchor.y,
            self.start_anchor.z,
            self.target_anchor.x,
            self.target_anchor.y,
            self.target_anchor.z,
            self.start_yaw,
            self.yaw_delta,
            self.start_pitch,
            self.pitch_delta,
            self.start_distance,
            self.target_distance,
        ]
        .into_iter()
        .all(f32::is_finite)
            && self.start_distance > 0.
            && self.target_distance > 0.
            && self.yaw_delta.abs() <= 180.
            && self.pitch_delta.abs() <= 180.
    }

    fn angles_at(&self, amount: f32) -> (f32, f32) {
        (
            self.start_yaw + self.yaw_delta * amount,
            self.start_pitch + self.pitch_delta * amount,
        )
    }

    pub(super) fn pose(&self, amount: f32) -> (Vec3, Vec3) {
        let lerp = |a: f32, b: f32| a + (b - a) * amount;
        let anchor = Vec3::new(
            lerp(self.start_anchor.x, self.target_anchor.x),
            lerp(self.start_anchor.y, self.target_anchor.y),
            lerp(self.start_anchor.z, self.target_anchor.z),
        );
        let (yaw, pitch) = self.angles_at(amount);
        let (yaw, pitch) = (yaw.to_radians(), pitch.to_radians());
        let distance = lerp(self.start_distance, self.target_distance).clamp(5., 45000.);
        let (sin_roll, cos_roll) = self.scripted_roll.unwrap_or(0.).to_radians().sin_cos();
        let x = -yaw.sin() * pitch.cos();
        let y = pitch.sin();
        let offset = Vec3::new(
            (x * cos_roll - y * sin_roll) * distance,
            (x * sin_roll + y * cos_roll) * distance,
            -yaw.cos() * pitch.cos() * distance,
        );
        if self.eye_anchored {
            (anchor, Vec3::sub(&anchor, &offset))
        } else {
            (Vec3::add(&anchor, &offset), anchor)
        }
    }
}

fn adjust_camera_distance(
    transform: &mut Transform,
    state: &mut Pal4PersistentState,
    leader: Vec3,
    delta: f32,
    keep_target: bool,
) -> bool {
    let target = state.camera_target().unwrap_or(leader);
    let eye = transform.position();
    let offset = Vec3::sub(&eye, &target);
    let distance = offset.norm();
    if !delta.is_finite() || !distance.is_finite() || distance <= Transform::EPS {
        return false;
    }
    let scale = (distance + delta).clamp(5., 45000.) / distance;
    let offset = Vec3::new(offset.x * scale, offset.y * scale, offset.z * scale);
    let (eye, target) = if keep_target {
        (
            Vec3::new(
                target.x + offset.x,
                target.y + offset.y,
                target.z + offset.z,
            ),
            target,
        )
    } else {
        (
            eye,
            Vec3::new(eye.x - offset.x, eye.y - offset.y, eye.z - offset.z),
        )
    };
    if ![eye.x, eye.y, eye.z, target.x, target.y, target.z]
        .into_iter()
        .all(f32::is_finite)
    {
        return false;
    }
    let horizontal = offset.x.hypot(offset.z);
    let rotation = if horizontal > Transform::EPS {
        offset.x.atan2(offset.z) - std::f32::consts::FRAC_PI_4
    } else {
        state.camera_orbit()[0]
    };
    transform.set_position(&eye);
    state.set_camera_target(Some(target));
    state.set_camera_orbit(
        rotation.rem_euclid(std::f32::consts::TAU),
        offset.y,
        horizontal / std::f32::consts::SQRT_2,
    );
    true
}

fn normalize_camera_angle_deg(deg: f32) -> f32 {
    let wrapped = deg.rem_euclid(360.);
    if !wrapped.is_finite() || wrapped >= 360. || wrapped.abs() <= 1e-5 {
        0.
    } else {
        wrapped
    }
}

fn camera_player_yaw_correction(orbit_rotation: f32, player_frame: &Transform) -> f32 {
    let m = player_frame.matrix();
    let [right, up, at] = [0, 1, 2].map(|i| Vec3::new(m[0][i], m[1][i], m[2][i]));
    let inverse_rows = [
        Vec3::cross(&up, &at),
        Vec3::cross(&at, &right),
        Vec3::cross(&right, &up),
    ];
    let det = Vec3::dot(&right, &inverse_rows[0]);
    if !det.is_finite() || det == 0. {
        return 0.;
    }

    // Retail inverts the player frame, normalizes its basis, then combines it
    // with the camera's yaw-only matrix (no camera pitch or roll).
    let mut inverse = Mat44::new_identity();
    let [x, y, z] = inverse_rows;
    for (i, col) in [
        Vec3::new(x.x, y.x, z.x),
        Vec3::new(x.y, y.y, z.y),
        Vec3::new(x.z, y.z, z.z),
    ]
    .into_iter()
    .enumerate()
    {
        let col = Vec3::normalized(&col);
        inverse[0][i] = col.x * det.signum();
        inverse[1][i] = col.y * det.signum();
        inverse[2][i] = col.z * det.signum();
    }
    let mut yaw = Transform::new();
    yaw.rotate_axis_angle_local(&Vec3::UP, 225_f32.to_radians() + orbit_rotation);
    let relative = Mat44::multiplied(&inverse, yaw.matrix());
    let skew = Vec3::new(
        relative[2][1] - relative[1][2],
        relative[0][2] - relative[2][0],
        relative[1][0] - relative[0][1],
    );
    let sin_twice = skew.norm();
    let cos_twice = relative[0][0] + relative[1][1] + relative[2][2] - 1.;
    let angle = sin_twice.atan2(cos_twice);
    let axis_y = if sin_twice <= 0.01 && cos_twice <= 0. {
        // The skew vector loses its sign at a half turn. Retail reconstructs
        // the axis from the largest diagonal and uses its Y sign instead.
        if relative[0][0] > relative[1][1] && relative[0][0] > relative[2][2] {
            relative[0][1] + relative[1][0]
        } else if relative[1][1] > relative[2][2] {
            1.
        } else {
            relative[1][2] + relative[2][1]
        }
    } else {
        skew.y
    };
    if axis_y > 0. {
        -angle
    } else if axis_y < 0. {
        angle
    } else {
        0.
    }
}

fn apply_main_camera_yaw_correction(
    transform: &mut Transform,
    target: Vec3,
    player_frame: &Transform,
    state: &mut Pal4PersistentState,
) {
    let (yaw, _, _) = camera_ypr_deg(transform);
    let correction = camera_player_yaw_correction((yaw - 225.).to_radians(), player_frame);
    if correction != 0.
        && let Some((offset, _)) =
            turn_target_camera_yaw(transform, target, correction.to_degrees())
    {
        let [_, height, distance] = state.camera_orbit();
        // Turning a shortened live boom must not shorten the requested orbit.
        let rotation = offset.x.atan2(offset.z) - std::f32::consts::FRAC_PI_4;
        state.set_camera_orbit(rotation.rem_euclid(std::f32::consts::TAU), height, distance);
    }
}

/// Decompose a Radiance camera transform into native PAL4 `(yaw, pitch, roll)` in `[0, 360)` degrees.
/// Native `0x5e93b0` builds the RenderWare camera basis via `RwMatrixRotate(X, pitch)` followed by
/// post-concatenated `(Y, yaw)` and `(Z, roll)`, which transposes to `R(Z, roll) * R(Y, yaw) * R(X, pitch)`
/// in column-vector form with Radiance camera columns `(-right_rw, up_rw, -at_rw)`.
fn camera_ypr_deg(transform: &Transform) -> (f32, f32, f32) {
    let m = transform.matrix();
    let unit_col = |col: usize, sign: f32| {
        let v = Vec3::new(sign * m[0][col], sign * m[1][col], sign * m[2][col]);
        let len = v.norm();
        if len.is_finite() && len > Transform::EPS {
            Vec3::new(v.x / len, v.y / len, v.z / len)
        } else {
            v
        }
    };
    let c0 = unit_col(0, -1.);
    let c1 = unit_col(1, 1.);
    let c2 = unit_col(2, -1.);
    let cy = c0.x.hypot(c0.y);
    let (yaw, pitch, roll) = if cy > 1e-5 {
        let branch1 = ((-c0.z).atan2(cy), c1.z.atan2(c2.z), c0.y.atan2(c0.x));
        let branch2 = (
            (-c0.z).atan2(-cy),
            (-c1.z).atan2(-c2.z),
            (-c0.y).atan2(-c0.x),
        );
        let roll_diff = branch2.2.abs() - branch1.2.abs();
        if roll_diff < -1e-5 || (roll_diff.abs() <= 1e-5 && branch2.1.abs() < branch1.1.abs()) {
            branch2
        } else {
            branch1
        }
    } else if c0.z < 0. {
        (std::f32::consts::FRAC_PI_2, c1.x.atan2(c1.y), 0.)
    } else {
        (-std::f32::consts::FRAC_PI_2, (-c1.x).atan2(c1.y), 0.)
    };
    (
        normalize_camera_angle_deg(yaw.to_degrees()),
        normalize_camera_angle_deg(pitch.to_degrees()),
        normalize_camera_angle_deg(roll.to_degrees()),
    )
}

fn camera_matrix_from_ypr(
    yaw_deg: f32,
    pitch_deg: f32,
    roll_deg: f32,
    eye: Vec3,
) -> (radiance::math::Mat44, Vec3) {
    let mut rw = Transform::new();
    rw.rotate_axis_angle_local(&Vec3::BACK, roll_deg.to_radians())
        .rotate_axis_angle_local(&Vec3::UP, yaw_deg.to_radians())
        .rotate_axis_angle_local(&Vec3::EAST, pitch_deg.to_radians());
    let m = rw.matrix();
    let at_rw = Vec3::new(m[0][2], m[1][2], m[2][2]);
    let mut out = radiance::math::Mat44::new_identity();
    for row in 0..3 {
        out[row][0] = -m[row][0];
        out[row][1] = m[row][1];
        out[row][2] = -m[row][2];
    }
    out[0][3] = eye.x;
    out[1][3] = eye.y;
    out[2][3] = eye.z;
    (out, at_rw)
}

fn instant_camera_frame(
    current_eye: Vec3,
    pose: fileformats::pal4::cam::CameraInstantPose,
) -> (Mat44, Vec3) {
    let [pitch, yaw, roll] = pose.pitch_yaw_roll;
    let (mut matrix, at) = camera_matrix_from_ypr(yaw, pitch, roll, current_eye);
    let offset = Vec3::scalar_mul(pose.distance.clamp(5., 45000.), &at);
    let target = if pose.keep_target {
        let target = Vec3::from(pose.look_at);
        let eye = Vec3::sub(&target, &offset);
        matrix[0][3] = eye.x;
        matrix[1][3] = eye.y;
        matrix[2][3] = eye.z;
        target
    } else {
        Vec3::add(&current_eye, &offset)
    };
    (matrix, target)
}

fn adjust_camera_yprd(
    transform: &mut Transform,
    state: &mut Pal4PersistentState,
    leader: Vec3,
    delta_yaw: f32,
    delta_pitch: f32,
    delta_roll: f32,
    delta_dist: Option<f32>,
    keep_target: bool,
) -> Option<f32> {
    if ![delta_yaw, delta_pitch, delta_roll]
        .into_iter()
        .all(f32::is_finite)
        || delta_dist.is_some_and(|d| !d.is_finite())
    {
        return None;
    }
    let target = state.camera_target().unwrap_or(leader);
    let eye = transform.position();
    let distance = Vec3::sub(&eye, &target).norm();
    if !distance.is_finite() || distance <= Transform::EPS {
        return None;
    }
    let (cur_yaw, cur_pitch, cur_roll) = camera_ypr_deg(transform);
    let yaw = normalize_camera_angle_deg(cur_yaw + delta_yaw);
    let pitch = normalize_camera_angle_deg(cur_pitch + delta_pitch);
    let roll = normalize_camera_angle_deg(cur_roll + delta_roll);
    let new_distance = match delta_dist {
        Some(delta) => (distance + delta).clamp(5., 45000.),
        None => distance,
    };
    let (_, at_rw) = camera_matrix_from_ypr(yaw, pitch, roll, eye);
    let (new_eye, new_target) = if keep_target {
        (
            Vec3::new(
                target.x - at_rw.x * new_distance,
                target.y - at_rw.y * new_distance,
                target.z - at_rw.z * new_distance,
            ),
            target,
        )
    } else {
        (
            eye,
            Vec3::new(
                eye.x + at_rw.x * new_distance,
                eye.y + at_rw.y * new_distance,
                eye.z + at_rw.z * new_distance,
            ),
        )
    };
    if ![
        new_eye.x,
        new_eye.y,
        new_eye.z,
        new_target.x,
        new_target.y,
        new_target.z,
    ]
    .into_iter()
    .all(f32::is_finite)
    {
        return None;
    }
    let (matrix, _) = camera_matrix_from_ypr(yaw, pitch, roll, new_eye);
    let offset = Vec3::sub(&new_eye, &new_target);
    let horizontal = offset.x.hypot(offset.z);
    let rotation = if horizontal > Transform::EPS {
        offset.x.atan2(offset.z) - std::f32::consts::FRAC_PI_4
    } else {
        state.camera_orbit()[0]
    };
    transform.set_matrix(matrix);
    state.set_camera_target(Some(new_target));
    state.set_camera_orbit(
        rotation.rem_euclid(std::f32::consts::TAU),
        offset.y,
        horizontal / std::f32::consts::SQRT_2,
    );
    Some(roll)
}

fn camera_forward_faces_target(transform: &Transform, target: Vec3) -> bool {
    let offset = Vec3::sub(&target, &transform.position());
    let distance = offset.norm();
    if !distance.is_finite() || distance <= Transform::EPS {
        return false;
    }
    let m = transform.matrix();
    let forward = Vec3::new(-m[0][2], -m[1][2], -m[2][2]);
    Vec3::sub(&Vec3::scalar_mul(distance.recip(), &offset), &forward).norm() <= Transform::EPS
}

pub(super) fn camera_faces_target(transform: &Transform, target: Vec3) -> bool {
    if Vec3::sub(&transform.position(), &target).norm() <= Transform::EPS {
        return false;
    }
    let mut expected = Transform::new();
    expected
        .set_position(&transform.position())
        .look_at(&target);
    (0..3).all(|row| {
        (0..3).all(|column| {
            (transform.matrix()[row][column] - expected.matrix()[row][column]).abs()
                <= Transform::EPS
        })
    })
}

pub(super) fn turn_target_camera_yaw(
    transform: &mut Transform,
    target: Vec3,
    delta_degrees: f32,
) -> Option<(Vec3, f32)> {
    if !camera_faces_target(transform, target) {
        return turn_rolled_camera_yaw(transform, target, delta_degrees)
            .map(|offset| (offset, offset.x.hypot(offset.z)));
    }
    let offset = Vec3::sub(&transform.position(), &target);
    let horizontal = offset.x.hypot(offset.z);
    if !horizontal.is_finite() || horizontal <= Transform::EPS {
        return None;
    }
    let (sin, cos) = delta_degrees.to_radians().sin_cos();
    let rotated = Vec3::new(
        cos * offset.x + sin * offset.z,
        offset.y,
        -sin * offset.x + cos * offset.z,
    );
    transform
        .set_position(&Vec3::add(&target, &rotated))
        .look_at(&target);
    Some((rotated, horizontal))
}

fn turn_rolled_camera_yaw(
    transform: &mut Transform,
    target: Vec3,
    delta_degrees: f32,
) -> Option<Vec3> {
    let m = transform.matrix();
    // At the Euler singularity the matrix cannot distinguish authored pitch from roll.
    if m[0][0].hypot(m[1][0]) <= 1e-5 || !camera_forward_faces_target(transform, target) {
        return None;
    }
    let eye = transform.position();
    let (yaw, pitch, roll) = camera_ypr_deg(transform);
    let (original, _) = camera_matrix_from_ypr(yaw, pitch, roll, eye);
    if !(0..3)
        .all(|row| (0..3).all(|col| (m[row][col] - original[row][col]).abs() <= Transform::EPS))
    {
        return None;
    }
    let yaw = normalize_camera_angle_deg(yaw + delta_degrees);
    let (mut matrix, at) = camera_matrix_from_ypr(yaw, pitch, roll, eye);
    let offset = Vec3::scalar_mul(-Vec3::sub(&eye, &target).norm(), &at);
    let eye = Vec3::add(&target, &offset);
    matrix[0][3] = eye.x;
    matrix[1][3] = eye.y;
    matrix[2][3] = eye.z;
    transform.set_matrix(matrix);
    Some(offset)
}

/// Wrap an angular delta in degrees into the (-180, 180] range so we always
/// rotate via the shortest arc.
pub(crate) fn wrap_deg(mut d: f32) -> f32 {
    while d > 180.0 {
        d -= 360.0;
    }
    while d <= -180.0 {
        d += 360.0;
    }
    d
}

pub(super) fn publish_script_absolute_yaw(transform: &mut Transform, yaw: f32) {
    ScriptYawBasis::from_transform(transform).publish(transform, yaw);
}

struct ScriptYawBasis {
    yaw: f32,
    pitch: f32,
    roll: f32,
    scale: Vec3,
}

impl ScriptYawBasis {
    fn from_transform(transform: &Transform) -> Self {
        let mat = transform.matrix();
        let right = Vec3::new(mat[0][0], mat[1][0], mat[2][0]);
        let up = Vec3::new(mat[0][1], mat[1][1], mat[2][1]);
        let forward = Vec3::new(mat[0][2], mat[1][2], mat[2][2]);
        let scale = Vec3::new(right.norm(), up.norm(), forward.norm());
        let up = Vec3::normalized(&up);
        let forward = Vec3::normalized(&forward);
        // Recover X and Z from Rz * Ry * Rx, choosing the upright branch
        // because a matrix alone cannot distinguish the two Euler triples.
        let branch = if forward.z < 0. { -1. } else { 1. };
        let yaw = if scale.x > Transform::EPS {
            (-right.z).atan2(branch * right.x.hypot(right.y))
        } else {
            forward.x.atan2(forward.z)
        }
        .to_degrees();
        let (pitch, roll) = if up.z.hypot(forward.z) < Transform::EPS {
            ((-forward.y).atan2(up.y), 0.)
        } else {
            (
                (up.z * branch).atan2(forward.z * branch),
                (right.y * branch).atan2(right.x * branch),
            )
        };
        Self {
            yaw,
            pitch,
            roll,
            scale,
        }
    }

    fn publish(&self, transform: &mut Transform, yaw: f32) {
        let yaw = if yaw < 0. {
            yaw % 360. + 360.
        } else if yaw > 360. {
            yaw % 360.
        } else {
            yaw
        };
        transform
            .clear_rotation()
            .rotate_axis_angle_local(&Vec3::BACK, self.roll)
            .rotate_axis_angle_local(&Vec3::UP, yaw.to_radians())
            .rotate_axis_angle_local(&Vec3::EAST, self.pitch)
            .scale_local(&self.scale);
    }
}

/// Recover the yaw (degrees) that `look_at(pos + (sin yaw, 0, cos yaw))`
/// would produce, by reading the forward column of the transform matrix.
/// `Transform::euler()` does NOT return yaw in `.y` — its Y component is
/// the X-axis rotation in this codebase's decomposition.
fn yaw_from_transform(entity: &ComRc<IEntity>) -> f32 {
    let t = entity.transform();
    let m = t.borrow();
    let mat = m.matrix();
    let fx = mat[0][2];
    let fz = mat[2][2];
    fx.atan2(fz).to_degrees()
}

fn is_night_block(block: &str) -> bool {
    block
        .as_bytes()
        .last()
        .is_some_and(|b| b.eq_ignore_ascii_case(&b'y'))
}

fn evaluate_scene_music_from_module(
    module: Rc<RefCell<ScriptModule>>,
    scene_name: &str,
    block_name: &str,
    random: Rc<super::random::Pal4CrtRandom>,
) -> Option<String> {
    let fn_name = format!("{}_MUSIC", scene_name.to_uppercase());
    let exists = module
        .borrow()
        .functions
        .iter()
        .any(|f| f.name.as_str() == fn_name);
    if !exists {
        log::debug!("no '{fn_name}' in Music.csb");
        return None;
    }

    let chosen = Rc::new(RefCell::new(None::<String>));
    let block_cmp = block_name.to_string();
    let is_night_time = is_night_block(block_name);
    let fn_label = fn_name.clone();

    use crate::scripting::angelscript::{
        GlobalFunctionState, ScriptGlobalContext, ScriptGlobalFunction,
    };
    let native = super::scripting::create_context();
    let mut gctx = ScriptGlobalContext::<()>::new();
    for function in native.functions().iter().skip(gctx.functions().len()) {
        let chosen_set = chosen.clone();
        let block_cmp = block_cmp.clone();
        let random = random.clone();
        let fn_label = fn_label.clone();
        gctx.register_function(ScriptGlobalFunction::new(
            &function.name,
            Box::new(move |name: &str, vm: &mut ScriptVm<()>| {
                match name {
                    "giBGMConfigSetMusic" => {
                        crate::as_params!(vm, file_str: i32);
                        if let Some(track) = vm
                            .resolve_object_index(file_str as u32)
                            .and_then(|obj| vm.get_object(obj))
                        {
                            *chosen_set.borrow_mut() = (!track.is_empty()).then(|| track.clone());
                        }
                    }
                    "giBGMConfigIsInArea" => {
                        crate::as_params!(vm, area_str: i32);
                        let matches = vm
                            .resolve_object_index(area_str as u32)
                            .and_then(|obj| vm.get_object(obj))
                            .is_some_and(|area| block_cmp.eq_ignore_ascii_case(area));
                        vm.set_ret_value(i32::from(matches));
                    }
                    "giIsNightTime" => {
                        vm.set_ret_value(i32::from(is_night_time));
                    }
                    "giGetRandnum" => {
                        crate::as_params!(vm, min: i32, max: i32);
                        vm.set_ret_value(random.script_integer(min, max));
                    }
                    other => {
                        log::warn!("Music.csb {} ignored syscall: {}", fn_label, other);
                    }
                }
                GlobalFunctionState::Completed
            }),
        ));
    }

    let mut vm = ScriptVm::new_idle(Rc::new(RefCell::new(gctx)), ());
    vm.set_function_by_name2(module, &fn_name);
    for _ in 0..256 {
        if vm.is_idle() {
            break;
        }
        vm.execute(0.0);
    }

    chosen.borrow().clone()
}

#[cfg(test)]
mod tests {
    use super::{
        IEntityExt, InputEngine, Rc, RefCell, TimeScript, UiManager, Vec3, gob_facing_yaw,
        normalize_track_name,
    };

    #[test]
    fn npc_ground_waiter_tracks_its_task_across_run_and_back_replacement() {
        use super::{
            ActorId, NpcFloor, NpcWalkPhase, Rc, ScriptNpcGroundMotion, schedule_npc_ground_move,
        };
        use radiance::scene::CoreEntity;
        use std::collections::HashMap;

        let start = Vec3::new(1., 0., 1.);
        let goal = Vec3::new(2., 0., 2.);
        let floor = Rc::new(
            NpcFloor::from_triangles(vec![[
                Vec3::new(0., 0., 0.),
                Vec3::new(0., 0., 10.),
                Vec3::new(10., 0., 0.),
            ]])
            .unwrap(),
        );
        let key = ActorId::Npc("MN004".into());
        let first_actor = CoreEntity::create("MN004".into(), true);
        let replacement = CoreEntity::create("MN004".into(), true);
        let mut moving = HashMap::new();
        let mut submit = |actor, motion| {
            let route = floor.route(start, goal, 0.).unwrap();
            let task = schedule_npc_ground_move(
                &mut moving,
                key.clone(),
                actor,
                goal,
                floor.clone(),
                route,
                motion,
            );
            let stopped = matches!(moving[&key].npc_walk, Some(NpcWalkPhase::Arrived));
            (task, stopped)
        };
        let (first, stopped) = submit(first_actor.clone(), ScriptNpcGroundMotion::Run);
        assert!(!stopped && !first.get());
        let (second, stopped) = submit(first_actor, ScriptNpcGroundMotion::Back);
        assert!(stopped && first.get() && !second.get());
        let (third, stopped) = submit(replacement, ScriptNpcGroundMotion::Back);
        assert!(!stopped && second.get() && !third.get());
        moving.remove(&key);
        assert!(third.get());
    }

    #[test]
    #[ignore = "requires original PAL4 M18/1 floor; set PAL4_ASSET_ROOT"]
    fn npc_run_stock_m18_route_projects_the_script_destination() {
        use super::NpcFloor;
        use crate::openpal4::npc_navigation::RouteUpdate;

        let root = std::path::PathBuf::from(std::env::var_os("PAL4_ASSET_ROOT").unwrap());
        let bytes =
            std::fs::read(root.join("gamedata/scenedata/scenedata/M18/1/1_floor.dff")).unwrap();
        let floor = NpcFloor::from_clumps(&fileformats::rwbs::read_dff(&bytes).unwrap()).unwrap();
        let start = Vec3::new(1323.4556, 24.663849, -568.1366);
        let goal = Vec3::new(1392.5776, 23.7657, -592.1538);
        let mut route = floor.route(start, goal, 25.).unwrap();
        let mut position = start;
        for _ in 0..120 {
            match route.update(&floor, 140. / 60., |_, _| true) {
                RouteUpdate::Moved { position: next, .. } => position = next,
                RouteUpdate::Active => {}
                RouteUpdate::Finished => {
                    let expected = Vec3::new(goal.x, 23.752264, goal.z);
                    assert!(
                        Vec3::sub(&position, &expected).norm() < 0.001,
                        "{position:?}"
                    );
                    return;
                }
            }
        }
        panic!("M18 run did not finish");
    }

    #[test]
    #[ignore = "requires original PAL4 M06/4 and M13/1 floors; set PAL4_ASSET_ROOT"]
    fn npc_back_to_stock_routes_project_xyz_and_reverse_only_facing() {
        use super::{
            ActorId, NpcFloor, NpcWalkPhase, Rc, ScriptNpcGroundMotion, schedule_npc_ground_move,
        };
        use crate::openpal4::{
            npc_behavior::{actor_heading, publish_pose},
            npc_navigation::RouteUpdate,
        };
        use radiance::scene::CoreEntity;
        use std::collections::HashMap;

        let root = std::path::PathBuf::from(std::env::var_os("PAL4_ASSET_ROOT").unwrap());
        for (file, name, start, goal, projected_y) in [
            (
                "M06/4/4_floor.dff",
                "MN001",
                Vec3::new(-493.94293, 0.2, -461.09485),
                Vec3::new(-493.1699, 0.2, -409.5665),
                0.2,
            ),
            (
                "M13/1/1_floor.dff",
                "SN007",
                Vec3::new(3321.4883, 1.0797, 1115.2018),
                Vec3::new(3307.6147, 1.0797, 1104.3617),
                1.0797272,
            ),
        ] {
            let bytes =
                std::fs::read(root.join("gamedata/scenedata/scenedata").join(file)).unwrap();
            let floor = Rc::new(
                NpcFloor::from_clumps(&fileformats::rwbs::read_dff(&bytes).unwrap()).unwrap(),
            );
            let actor = CoreEntity::create(name.into(), true);
            let control = CoreEntity::create(name.into(), true);
            let key = ActorId::Npc(name.into());
            let mut moving = HashMap::new();
            let motion = ScriptNpcGroundMotion::Back;
            schedule_npc_ground_move(
                &mut moving,
                key.clone(),
                actor.clone(),
                goal,
                floor.clone(),
                floor.route(start, goal, 0.).unwrap(),
                motion,
            );
            let movement = moving.get_mut(&key).unwrap();
            let Some(NpcWalkPhase::Routed(_, mut route)) = movement.npc_walk.take() else {
                panic!("{name}: route was not scheduled");
            };
            let mut completed = false;
            let mut first_position = None;
            let mut checked_speed = false;
            for _ in 0..120 {
                match route.update(&floor, motion.speed() / 60., |_, _| true) {
                    RouteUpdate::Moved { position, heading } => {
                        if !checked_speed {
                            if let Some(previous) = first_position {
                                let distance = Vec3::sub(&position, &previous).norm();
                                assert!((distance - 0.75).abs() < 0.01, "{name}: {distance}");
                                checked_speed = true;
                            } else {
                                first_position = Some(position);
                            }
                        }
                        movement.publish_route_step(position, heading);
                        publish_pose(&control, position, heading);
                        let actual = actor.transform();
                        let actual = actual.borrow();
                        assert_eq!(Vec3::sub(&actual.position(), &position).norm(), 0.);
                        let opposite = Vec3::add(
                            &actor_heading(&actual),
                            &actor_heading(&control.transform().borrow()),
                        );
                        assert!(opposite.norm() < 0.001, "{name}: {opposite:?}");
                    }
                    RouteUpdate::Active => {}
                    RouteUpdate::Finished => {
                        completed = true;
                        break;
                    }
                }
            }
            assert!(
                completed && checked_speed,
                "{name}: incomplete route samples"
            );
            let expected = Vec3::new(goal.x, projected_y, goal.z);
            let position = actor.transform().borrow().position();
            assert!(
                (position.y - projected_y).abs() < 0.00002,
                "{name}: {position:?}"
            );
            assert!(
                Vec3::sub(&position, &expected).norm() < 0.001,
                "{name}: {position:?}"
            );
        }
    }

    #[test]
    #[ignore = "requires original PAL4 actors; set PAL4_ASSET_ROOT"]
    fn npc_set_pos_publishes_xyz_and_only_replaces_resolved_npc_ground_motion() {
        use super::{ActorId, MovingEntity, Pal4Scene, set_script_npc_position};
        use crate::openpal4::{object_blend::tests::eft_fixture_loader, scene::TAG_NPC};
        use radiance::scene::CoreEntity;
        use std::{cell::RefCell, collections::HashMap};

        let archive = std::path::PathBuf::from(std::env::var_os("PAL4_ASSET_ROOT").unwrap())
            .join("gamedata/PALActor.cpk");
        let loader = eft_fixture_loader(mini_fs::MiniFs::new(false).mount(
            "/gamedata/PALActor",
            packfs::cpk::CpkFs::new(archive).unwrap(),
        ));
        let scene = Pal4Scene::new_empty();
        let actor = loader.load_actor("MN001", "101", None).unwrap();
        let model_less = CoreEntity::create("model-less".into(), true);
        actor.add_tag(TAG_NPC);
        model_less.add_tag(TAG_NPC);
        scene.scene.add_entity(actor.clone());
        scene.scene.add_entity(model_less.clone());
        let active = ActorId::Npc("MN001".into());
        let no_model = ActorId::Npc("model-less".into());
        let absent = ActorId::Npc("missing".into());
        let party = ActorId::Player(0);
        let motion = |entity| MovingEntity {
            entity,
            target: Vec3::new(100., 0., 0.),
            tween_speed: 75.,
            reverse_facing: false,
            npc_walk: None,
            npc_ground: None,
            cancelled: false,
            move_wait: None,
            player_route: None,
        };
        let moving = RefCell::new(HashMap::from([
            (active.clone(), motion(actor.clone())),
            (no_model.clone(), motion(model_less.clone())),
            (
                absent.clone(),
                motion(CoreEntity::create("missing".into(), true)),
            ),
            (party.clone(), motion(scene.get_player(0))),
        ]));
        let target = Vec3::new(-1465.3842, -401.6392, 97.5191);
        set_script_npc_position(&scene, &moving, "missing", &target);
        assert!(moving.borrow().contains_key(&absent));
        set_script_npc_position(&scene, &moving, "model-less", &target);
        assert_eq!(model_less.transform().borrow().position().norm(), 0.);
        assert!(!moving.borrow().contains_key(&no_model));
        set_script_npc_position(&scene, &moving, "MN001", &target);
        let actual = actor.transform().borrow().position();
        assert_eq!(
            [actual.x, actual.y, actual.z],
            [target.x, target.y, target.z]
        );
        assert!(!moving.borrow().contains_key(&active));
        assert!(moving.borrow().contains_key(&absent));
        assert!(moving.borrow().contains_key(&party));
    }

    #[test]
    #[ignore = "requires original PAL4 gameplay database; set PAL4_ASSET_ROOT"]
    fn npc_set_ang_skips_model_less_pose_but_retires_the_turn() {
        use super::*;
        use crate::openpal4::scene::TAG_NPC;

        let mut vm = headless_stock_test_vm();
        let context = vm.vm_context_mut();
        let actor = radiance::scene::CoreEntity::create("MN001".into(), true);
        actor.add_tag(TAG_NPC);
        context.scene.borrow().scene.add_entity(actor.clone());
        let key = RotationKey::Npc(actor.name());
        let (turn, active) = RotatingEntity::explicit_yaw_turn(actor.clone(), 120.);
        assert!(active);
        context
            .rotating_entities
            .borrow_mut()
            .insert(key.clone(), turn);
        let pose = *actor.transform().borrow().matrix();

        context.set_script_npc_angle("MN001", 90.);
        assert_eq!(actor.transform().borrow().matrix().floats(), pose.floats());
        assert!(!context.rotating_entities.borrow().contains_key(&key));
    }

    #[test]
    #[ignore = "requires original PAL4 actors and gameplay database; set PAL4_ASSET_ROOT"]
    fn npc_set_rot_uses_exact_npc_compass_tokens_and_retires_the_turn() {
        use super::*;
        use crate::{
            openpal4::{scene::TAG_NPC, scripting},
            scripting::angelscript::GlobalFunctionState,
        };

        let mut vm = headless_stock_test_vm();
        let actor = vm
            .vm_context
            .loader
            .load_actor("MN001", "101", None)
            .unwrap();
        actor.add_tag(TAG_NPC);
        vm.vm_context.scene.borrow().scene.add_entity(actor.clone());
        let key = RotationKey::Npc(actor.name());
        let bindings = scripting::create_context();
        let host = bindings
            .functions()
            .iter()
            .position(|binding| binding.name == "giNpcSetRot")
            .unwrap();
        let name = vm.push_object(actor.name().into());
        for (token, expected) in [
            ("N", 0_f32),
            ("WN", 45.),
            ("W", 90.),
            ("WS", 135.),
            ("S", 180.),
            ("ES", 225.),
            ("E", 270.),
            ("EN", 315.),
            ("NW", 0.),
            ("wn", 0.),
            ("WN ", 0.),
            ("135", 0.),
        ] {
            actor
                .transform()
                .borrow_mut()
                .clear_rotation()
                .rotate_axis_angle_local(&Vec3::UP, 27_f32.to_radians());
            let (turn, active) = RotatingEntity::explicit_yaw_turn(actor.clone(), 120.);
            assert!(active);
            vm.vm_context
                .rotating_entities
                .borrow_mut()
                .insert(key.clone(), turn);
            let direction = vm.push_object(token.into());
            vm.stack_push(direction as u32);
            vm.stack_push(name as u32);
            assert!(matches!(
                bindings.call_function(&mut vm, host),
                GlobalFunctionState::Completed
            ));
            let transform = actor.transform();
            let transform = transform.borrow();
            let (sin, cos) = expected.to_radians().sin_cos();
            assert!((transform.matrix()[0][2] - sin).abs() < 0.00001, "{token}");
            assert!((transform.matrix()[2][2] - cos).abs() < 0.00001, "{token}");
            assert!(!vm.vm_context.rotating_entities.borrow().contains_key(&key));
        }
    }

    #[test]
    fn npc_set_ang_preserves_tilt_scale_and_position_when_replacing_yaw() {
        use super::{Transform, publish_script_absolute_yaw};

        let pose = |yaw: f32| {
            let mut transform = Transform::new();
            transform
                .set_position(&Vec3::new(23., 4., -12.))
                .rotate_axis_angle_local(&Vec3::BACK, 23_f32.to_radians())
                .rotate_axis_angle_local(&Vec3::UP, yaw.to_radians())
                .rotate_axis_angle_local(&Vec3::EAST, 17_f32.to_radians())
                .scale_local(&Vec3::new(1.2, 2., 0.5));
            transform
        };
        for (input, expected) in [(268., 268.), (96., 96.), (-30., 330.), (720., 0.)] {
            let mut actor = pose(250.);
            publish_script_absolute_yaw(&mut actor, input);
            for (actual, expected) in actor
                .matrix()
                .floats()
                .iter()
                .flatten()
                .zip(pose(expected).matrix().floats().iter().flatten())
            {
                assert!((actual - expected).abs() < 0.00001, "yaw {input}");
            }
        }
    }

    #[test]
    fn indexed_set_ang_gates_pose_but_retires_only_the_matching_turn() {
        use super::*;
        use crate::openpal4::object_blend::tests::eft_fixture_loader;
        use radiance::{
            comdef::{IArmatureComponent, IComponent},
            components::mesh::armature::ArmatureComponent,
        };

        let scene = Pal4Scene::new_empty();
        let actor = scene.get_player(1);
        actor.set_enabled(false);
        actor.set_visible(false);
        let pose = |yaw: f32| {
            let mut transform = Transform::new();
            transform
                .set_position(&Vec3::new(23., 4., -12.))
                .rotate_axis_angle_local(&Vec3::BACK, 21_f32.to_radians())
                .rotate_axis_angle_local(&Vec3::UP, yaw.to_radians())
                .rotate_axis_angle_local(&Vec3::EAST, 13_f32.to_radians());
            transform
        };
        *actor.transform().borrow_mut() = pose(7.);
        let (matching, done) = RotatingEntity::facing(actor.clone(), 180.);
        let (unrelated, other_done) = RotatingEntity::facing(actor.clone(), 270.);
        let (other_slot, slot_done) = RotatingEntity::facing(scene.get_player(0), 90.);
        let rotations = RefCell::new(HashMap::from([
            (RotationKey::Player(1), matching),
            (RotationKey::Player(0), other_slot),
            (RotationKey::NamedPlayer("other".into()), unrelated),
        ]));
        for invalid in [-1, 4] {
            set_script_indexed_player_angle(&scene, &rotations, invalid, 24.);
        }
        assert_eq!(rotations.borrow().len(), 3);
        assert!(!done.get());

        set_script_indexed_player_angle(&scene, &rotations, 1, 24.);
        assert_eq!(
            actor.transform().borrow().matrix().floats(),
            pose(7.).matrix().floats()
        );
        assert!(done.get());
        assert!(!other_done.get());
        assert_eq!(rotations.borrow().len(), 2);

        let armature = ComRc::<IArmatureComponent>::from_object(
            ArmatureComponent::new_frame_driven(actor.clone(), Vec::new()),
        );
        let loader = eft_fixture_loader(mini_fs::MiniFs::new(false));
        let controller = Pal4ActorAnimationController::create("test".into(), loader, armature);
        actor.add_component(
            IPal4ActorAnimationController::uuid(),
            controller.query_interface::<IComponent>().unwrap(),
        );
        set_script_indexed_player_angle(&scene, &rotations, 1, 24.);
        let expected = pose(24.);
        let transform = actor.transform();
        for (actual, expected) in transform
            .borrow()
            .matrix()
            .floats()
            .iter()
            .flatten()
            .zip(expected.matrix().floats().iter().flatten())
        {
            assert!((actual - expected).abs() < 0.00001);
        }
        assert!(!actor.enabled());
        assert!(!actor.visible());
        assert!(!other_done.get());
        assert!(!slot_done.get());
    }

    #[test]
    #[ignore = "requires original PAL4 gameplay database and actor assets; set PAL4_ASSET_ROOT"]
    fn current_set_ang_preserves_pose_and_retires_the_named_turn_only() {
        use super::*;
        use crate::{openpal4::scripting, scripting::angelscript::GlobalFunctionState};

        let mut vm = headless_stock_test_vm();
        vm.vm_context.session.borrow_mut().state_mut().set_leader(2);
        let bindings = scripting::create_context();
        let slot = bindings
            .functions()
            .iter()
            .position(|binding| binding.name == "giPlayerCurrentSetAng")
            .unwrap();
        let pose = |yaw: f32| {
            let mut transform = Transform::new();
            transform
                .rotate_axis_angle_local(&Vec3::BACK, 21_f32.to_radians())
                .rotate_axis_angle_local(&Vec3::UP, yaw.to_radians())
                .rotate_axis_angle_local(&Vec3::EAST, 13_f32.to_radians())
                .scale_local(&Vec3::new(2., 3., 4.))
                .set_position(&Vec3::new(11., 22., 33.));
            transform
        };
        for modeled in [false, true] {
            let actor = if modeled {
                vm.vm_context
                    .loader
                    .load_actor("member2", "103", None)
                    .unwrap()
            } else {
                radiance::scene::CoreEntity::create("member2".into(), false)
            };
            actor.set_visible(false);
            *actor.transform().borrow_mut() = pose(7.);
            vm.vm_context
                .scene
                .borrow()
                .replace_player_for_test(2, actor.clone());
            let indexed = vm.vm_context.start_indexed_player_turn(2, 90.).unwrap();
            let (turn, named) = RotatingEntity::facing(actor.clone(), 180.);
            vm.vm_context
                .rotating_entities
                .borrow_mut()
                .insert(RotationKey::NamedPlayer("member2".into()), turn);

            vm.stack_push(92_f32);
            assert!(matches!(
                bindings.call_function(&mut vm, slot),
                GlobalFunctionState::Completed
            ));
            assert!(named.get());
            assert!(!indexed.get());
            assert!(!actor.visible());
            let expected = pose(if modeled { 92. } else { 7. });
            for (actual, expected) in actor
                .transform()
                .borrow()
                .matrix()
                .floats()
                .iter()
                .flatten()
                .zip(expected.matrix().floats().iter().flatten())
            {
                assert!((actual - expected).abs() < 0.001);
            }
        }
    }

    #[test]
    #[ignore = "requires original PAL4 gameplay database and actor assets; set PAL4_ASSET_ROOT"]
    fn player_set_rot_uses_exact_compass_tokens_and_retires_only_the_source_turn() {
        use super::*;
        use crate::{openpal4::scripting, scripting::angelscript::GlobalFunctionState};

        let mut vm = headless_stock_test_vm();
        let actor = vm
            .vm_context
            .loader
            .load_actor("player", "103", None)
            .unwrap();
        vm.vm_context
            .scene
            .borrow()
            .replace_player_for_test(2, actor.clone());
        let other = vm.vm_context.start_indexed_player_turn(0, 90.).unwrap();
        let bindings = scripting::create_context();
        let slot = bindings
            .functions()
            .iter()
            .position(|binding| binding.name == "giPlayerSetRot")
            .unwrap();
        for (direction, yaw) in [
            ("N", 0.),
            ("NW", 45.),
            ("W", 90.),
            ("SW", 135.),
            ("S", 180.),
            ("SE", 225.),
            ("E", 270.),
            ("NE", 315.),
            ("ne", 0.),
            ("NE ", 0.),
            ("", 0.),
        ] {
            let turn = vm.vm_context.start_indexed_player_turn(2, 123.).unwrap();
            let direction = vm.push_object(direction.into());
            vm.stack_push(direction as i32);
            vm.stack_push(2_i32);
            assert!(matches!(
                bindings.call_function(&mut vm, slot),
                GlobalFunctionState::Completed
            ));
            assert!(turn.get());
            assert!(!other.get());
            assert!((yaw_from_transform(&actor).rem_euclid(360.) - yaw).abs() < 0.001);
        }
    }

    #[test]
    fn indexed_set_dir_follows_m09_turn_samples_and_preserves_aligned_pose() {
        use super::{Pal4Scene, RotatingEntity, indexed_facing_player};

        let scene = Pal4Scene::new_empty();
        for invalid in [-1, 4] {
            assert!(indexed_facing_player(&scene, invalid).is_none());
        }
        let (slot, player) = indexed_facing_player(&scene, 0).unwrap();
        assert_eq!(slot, 0);
        let (mut turn, active) = RotatingEntity::explicit_yaw_turn(player.clone(), 157.);
        assert!(active);
        for (yaw, done) in [(44.1, false), (88.2, false), (132.3, false), (157., true)] {
            assert_eq!(turn.tick_yaw_arc(0.1), Some(done));
            assert!((turn.current_deg - yaw).abs() < 0.001);
        }

        let before = *player.transform().borrow().matrix();
        let (mut aligned, active) = RotatingEntity::explicit_yaw_turn(player.clone(), 157.004);
        assert!(!active);
        assert_eq!(aligned.tick_yaw_arc(0.1), Some(true));
        assert_eq!(
            player.transform().borrow().matrix().floats(),
            before.floats()
        );
    }

    #[test]
    fn indexed_set_dir_preserves_tilt_during_a_full_turn_from_the_180_boundary() {
        use super::*;

        let scene = Pal4Scene::new_empty();
        let (slot, player) = indexed_facing_player(&scene, 2).unwrap();
        assert_eq!(slot, 2);
        let pose = |yaw: f32| {
            let mut transform = Transform::new();
            transform
                .rotate_axis_angle_local(&Vec3::BACK, (-18_f32).to_radians())
                .rotate_axis_angle_local(&Vec3::UP, yaw.rem_euclid(360.).to_radians())
                .rotate_axis_angle_local(&Vec3::EAST, 12_f32.to_radians())
                .scale_local(&Vec3::new(2., 3., 4.))
                .set_position(&Vec3::new(10., 20., 30.));
            transform
        };
        player
            .transform()
            .borrow_mut()
            .set_matrix(*pose(180.).matrix());

        let (mut turn, active) = RotatingEntity::explicit_yaw_turn(player.clone(), 540.);
        assert!(active);
        for poll in 1..=9 {
            assert_eq!(turn.tick_yaw_arc(0.1), Some(poll == 9));
            let yaw = (180. + 44.1 * poll as f32).min(540.);
            assert!((turn.current_deg - yaw).abs() < 0.001);
            let transform = player.transform();
            for (actual, expected) in transform
                .borrow()
                .matrix()
                .floats()
                .iter()
                .flatten()
                .zip(pose(yaw).matrix().floats().iter().flatten())
            {
                assert!((actual - expected).abs() < 0.001);
            }
        }
    }

    #[test]
    fn npc_set_dir_uses_native_arc_selection_and_timing() {
        use super::*;
        use radiance::scene::CoreEntity;

        for (start, target, first, last, polls) in [
            (0_f32, 180., 44.1, 180., 5),
            (180., 0., 135.9, 0., 5),
            (350., 10., 370., 370., 1),
            (10., 350., -10., -10., 1),
            (0., 181., -44.1, -179., 5),
            (0., -360., -44.1, -360., 9),
            (0., 540., 44.1, 180., 5),
            (180., 540., 224.1, 540., 9),
            (180., 269., 224.1, 269., 3),
        ] {
            let actor = CoreEntity::create("NPC".into(), true);
            actor
                .transform()
                .borrow_mut()
                .rotate_axis_angle_local(&Vec3::UP, start.to_radians());
            let mut turn = RotatingEntity::npc_set_dir(actor, target);
            for poll in 1..=polls {
                assert_eq!(turn.tick_yaw_arc(0.1), Some(poll == polls));
                if poll == 1 {
                    assert!((turn.current_deg - first).abs() < 0.001);
                }
            }
            assert!((turn.current_deg - last).abs() < 0.001);
        }

        let actor = CoreEntity::create("NPC".into(), true);
        let mut equivalent = RotatingEntity::npc_set_dir(actor.clone(), 360.);
        assert!(equivalent.has_active_npc_turn());
        let done = equivalent.yaw_arc.as_ref().unwrap().done.clone();
        let before = *actor.transform().borrow().matrix();
        assert_eq!(equivalent.tick_yaw_arc(0.1), Some(true));
        assert_eq!(
            actor.transform().borrow().matrix().floats(),
            before.floats()
        );
        assert!(!done.get());
        drop(equivalent);
        assert!(done.get());
    }

    #[test]
    fn npc_set_dir_preserves_tilt_and_scale_across_an_upright_yaw_singularity() {
        use super::*;
        use radiance::scene::CoreEntity;

        let actor = CoreEntity::create("tilted NPC".into(), true);
        let translation = Vec3::new(10., 20., 30.);
        let pose = |yaw: f32| {
            let mut transform = Transform::new();
            transform
                .rotate_axis_angle_local(&Vec3::BACK, (-18_f32).to_radians())
                .rotate_axis_angle_local(&Vec3::UP, yaw.to_radians())
                .rotate_axis_angle_local(&Vec3::EAST, 12_f32.to_radians())
                .scale_local(&Vec3::new(2., 3., 4.))
                .set_position(&translation);
            transform
        };
        actor
            .transform()
            .borrow_mut()
            .set_matrix(*pose(15.).matrix());
        let mut turn = RotatingEntity::npc_set_dir(actor.clone(), 120.);
        for yaw in [60., 90., 120.] {
            turn.current_deg = yaw;
            turn.publish_yaw();
            let transform = actor.transform();
            for (actual, expected) in transform
                .borrow()
                .matrix()
                .floats()
                .iter()
                .flatten()
                .zip(pose(yaw).matrix().floats().iter().flatten())
            {
                assert!((actual - expected).abs() < 0.001);
            }
        }
    }

    #[test]
    #[ignore = "requires original PAL4 actor animations; set PAL4_ASSET_ROOT"]
    fn npc_set_dir_completion_blends_captured_actor_to_named_idle() {
        use super::*;
        use crate::openpal4::object_blend::tests::eft_fixture_loader;

        let root = std::path::PathBuf::from(std::env::var_os("PAL4_ASSET_ROOT").unwrap());
        let loader = eft_fixture_loader(mini_fs::MiniFs::new(false).mount(
            "/gamedata/PALActor",
            packfs::cpk::CpkFs::new(root.join("gamedata/PALActor.cpk")).unwrap(),
        ));
        let actor = loader.load_actor("turner", "401", None).unwrap();
        let controller = actor_animation_controller(&actor).unwrap();
        let controller = controller.inner::<Pal4ActorAnimationController>();
        controller.play_script_facing_turn().unwrap(); // This model only has Z02.
        let mut turn = RotatingEntity::npc_set_dir(actor.clone(), 90.);
        let done = turn.yaw_arc.as_ref().unwrap().done.clone();
        assert_eq!(turn.tick_yaw_arc(1.), Some(true));
        assert_eq!(controller.current(), Pal4ActorAnimation::Idle);
        assert!(!done.get());
        assert!((yaw_from_transform(&actor) - 90.).abs() < 0.001);
        drop(turn);
        assert!(done.get());
    }

    #[test]
    fn npc_set_dir_replacement_releases_only_the_original_wait() {
        use super::*;
        use radiance::scene::CoreEntity;

        let actor = CoreEntity::create("MN001".into(), true);
        let first = RotatingEntity::npc_set_dir(actor.clone(), 90.);
        let second = RotatingEntity::npc_set_dir(actor, 180.);
        let first_done = first.yaw_arc.as_ref().unwrap().done.clone();
        let second_done = second.yaw_arc.as_ref().unwrap().done.clone();
        let key = RotationKey::Npc("MN001".into());
        let mut turns = HashMap::from([(key.clone(), first)]);
        assert!(!first_done.get());
        drop(turns.insert(key.clone(), second));
        assert!(first_done.get() && !second_done.get());
        drop(turns.remove(&key));
        assert!(second_done.get());
    }

    #[test]
    fn npc_set_dir_distinguishes_aligned_tasks_from_active_turns() {
        use super::RotatingEntity;
        use radiance::scene::CoreEntity;

        let npc = CoreEntity::create("MN001".into(), true);
        for (target, aligned) in [(0., true), (-0.004, true), (0.005, false), (360., false)] {
            assert_eq!(
                !RotatingEntity::npc_set_dir(npc.clone(), target).has_active_npc_turn(),
                aligned
            );
        }
        npc.transform()
            .borrow_mut()
            .rotate_axis_angle_local(&Vec3::UP, 267_f32.to_radians());
        assert!(!RotatingEntity::npc_set_dir(npc.clone(), 267.004).has_active_npc_turn());
        assert!(RotatingEntity::npc_set_dir(npc, 267.006).has_active_npc_turn());
    }

    fn script_sound_source(
        audio: &radiance::audio::SoftwareAudioEngine,
    ) -> Box<dyn radiance::audio::AudioMemorySource> {
        use radiance::audio::{AudioEngine, Codec};

        let mut source = audio.create_source();
        let mut wav = b"RIFF\x28\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\x40\x1f\0\0\x80\x3e\0\0\x02\0\x10\0data\x04\0\0\0".to_vec();
        wav.extend([0, 16, 0, 16]);
        source.set_data(wav, Codec::Wav);
        source
    }

    #[test]
    fn script_sound_passes_finite_counts_and_loops_zero_or_negative_counts() {
        use super::ScriptSounds;
        use radiance::audio::SoftwareAudioEngine;

        for (times, audible_samples, id) in [
            (1, 4, -1),
            (2, 8, -1),
            (3, 12, -1),
            (0, 24, -1),
            (-7, 24, 0),
        ] {
            let audio = SoftwareAudioEngine::new_headless(8000);
            let mut sounds = ScriptSounds::default();
            assert_eq!(
                sounds.play(Ok(script_sound_source(&audio)), times).unwrap(),
                id
            );
            let mut samples = [0.; 24];
            audio.mixer().render_stereo_f32(&mut samples);
            assert!(samples[..audible_samples].iter().all(|&s| s == 0.125));
            assert!(samples[audible_samples..].iter().all(|&s| s == 0.));
            sounds.update();
            assert_eq!(sounds.current.is_some(), times == 0);
        }
    }

    #[test]
    fn script_sound_stops_only_the_addressed_voice_and_does_not_recycle_ids() {
        use super::ScriptSounds;
        use radiance::audio::{AudioEngine, SoftwareAudioEngine};

        let audio = SoftwareAudioEngine::new_headless(8000);
        let source = || Ok(script_sound_source(&audio));
        let mut unrelated = script_sound_source(&audio);
        unrelated.play(true);
        let sample = || {
            audio.update(0.);
            let mut stereo = [0.; 2];
            audio.mixer().render_stereo_f32(&mut stereo);
            stereo[0]
        };

        let mut sounds = ScriptSounds::default();
        assert_eq!(sounds.play(source(), 0).unwrap(), -1);
        assert_eq!(sounds.play(source(), 0).unwrap(), -1);
        assert_eq!(sounds.play(source(), -1).unwrap(), 0);
        assert_eq!(sample(), 0.5);
        sounds.stop_id(-1);
        sounds.stop_id(99);
        sounds.stop();
        assert_eq!(sample(), 0.375);

        assert!(
            sounds
                .play(Err(anyhow::anyhow!("missing WAV")), -1)
                .is_err()
        );
        assert_eq!(sounds.play(source(), -1).unwrap(), 1);
        sounds.stop_id(0);
        sounds.stop_id(0);
        assert_eq!(sample(), 0.375);

        sounds.tracked.get_mut(&1).unwrap().stop();
        sounds.update();
        sounds.stop_id(1);
        assert_eq!(sample(), 0.25);
        assert_eq!(sounds.play(source(), -1).unwrap(), 2);
        sounds.stop_id(2);

        assert_eq!(sounds.play(source(), 0).unwrap(), -1);
        assert!(sounds.play(Err(anyhow::anyhow!("missing WAV")), 1).is_err());
        sounds.stop();
        assert_eq!(sample(), 0.375);
    }

    #[test]
    fn script_music_fades_current_and_retiring_voices_independently() {
        use super::BgmVoice;
        use radiance::audio::{AudioEngine, Codec, SoftwareAudioEngine};

        let audio = SoftwareAudioEngine::new_headless(8000);
        let start = |looping, fade_in| {
            let mut source = audio.create_source();
            let mut wav = b"RIFF\x34\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\x40\x1f\0\0\x80\x3e\0\0\x02\0\x10\0data\x10\0\0\0".to_vec();
            wav.extend([0, 32].repeat(8));
            source.set_data(wav, Codec::Wav);
            BgmVoice::new(source, looping, fade_in)
        };
        let sample = || {
            let mut stereo = [0.; 2];
            audio.mixer().render_stereo_f32(&mut stereo);
            stereo[0]
        };
        let mut outgoing = start(true, 0.1);
        assert_eq!(sample(), 0.25, "fade is disabled at the cutoff");
        assert!(outgoing.fade_out(1.));
        let mut incoming = start(true, 2.5);
        assert_eq!(sample(), 0.25);
        assert!(incoming.update(0.5));
        assert!(outgoing.update(0.5));
        assert!((sample() - 0.175).abs() < 0.0001);
        assert!(incoming.update(0.5));
        assert!(!outgoing.update(0.5));
        assert!((sample() - 0.1).abs() < 0.0001);
        assert!(!incoming.fade_out(0.1));
        assert_eq!(sample(), 0.);
    }

    #[test]
    fn script_music_voice_plays_a_one_shot_without_restarting() {
        use super::BgmVoice;
        use radiance::audio::{AudioEngine, Codec, SoftwareAudioEngine};

        let audio = SoftwareAudioEngine::new_headless(8000);
        let mut source = audio.create_source();
        let mut wav = b"RIFF\x28\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\x40\x1f\0\0\x80\x3e\0\0\x02\0\x10\0data\x04\0\0\0".to_vec();
        wav.extend([0, 32, 0, 32]);
        source.set_data(wav, Codec::Wav);
        let mut voice = BgmVoice::new(source, false, 0.);
        voice.handoff = Some((std::time::Duration::from_micros(250), 2.5));
        assert!(voice.handoff_due());
        let mut samples = [0.; 16];
        audio.mixer().render_stereo_f32(&mut samples[..4]);
        assert!(!voice.handoff_due(), "terminal status takes precedence");
        audio.mixer().render_stereo_f32(&mut samples[4..]);
        assert_eq!(&samples[..4], &[0.25; 4]);
        assert_eq!(&samples[4..], &[0.; 12]);
        assert!(!voice.update(0.1));
    }

    #[test]
    fn script_music_handoff_uses_the_retail_millisecond_gate_after_fade_in() {
        use super::BgmVoice;
        use radiance::audio::{
            AudioChannel, AudioEngine, Codec, SoftwareAudioEngine, mixed_source,
        };
        use std::{sync::Arc, time::Duration};

        let audio = SoftwareAudioEngine::new_headless(8000);
        let mut source = audio.create_source();
        let mut wav = b"RIFF\0\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\x40\x1f\0\0\x80\x3e\0\0\x02\0\x10\0data\0\0\0\0".to_vec();
        wav[4..8].copy_from_slice(&48_036_u32.to_le_bytes());
        wav[40..44].copy_from_slice(&48_000_u32.to_le_bytes());
        wav.resize(48_044, 0);
        source.set_data(wav, Codec::Wav);
        let source = mixed_source(source, Arc::default(), AudioChannel::Music);
        let mut voice = BgmVoice::new(source, true, 1.);
        voice.handoff = Some((Duration::from_secs(3), 2.5));
        audio.mixer().render_stereo_f32(&mut [0.; 4000 * 2]);
        assert!(voice.update(1.));
        voice.source.pause();
        assert!(!voice.handoff_due(), "2,500 ms remaining");
        voice.source.resume();
        audio.mixer().render_stereo_f32(&mut [0.; 8 * 2]);
        voice.source.pause();
        assert!(voice.handoff_due(), "paused with 2,499 ms remaining");
        voice.source.resume();
        assert!(voice.handoff_due(), "2,499 ms remaining");
        assert!(voice.fade_out(2.5));
        assert!(!voice.handoff_due());
    }

    #[test]
    #[ignore = "requires original PAL4 p56.smp; set PAL4_ASSET_ROOT"]
    fn script_music_decodes_stock_p56_duration() {
        use common::store_ext::StoreExt2;
        use radiance::audio::{AudioEngine, Codec, SoftwareAudioEngine, mp3_decoded_duration};
        use std::time::Duration;

        let vfs = packfs::init_virtual_fs(&std::env::var("PAL4_ASSET_ROOT").unwrap(), None);
        let data =
            crate::loaders::smp::load_smp(vfs.read_to_end("/gamedata/Music/p56.smp").unwrap())
                .unwrap();
        let duration = mp3_decoded_duration(data.clone()).unwrap();
        let pass_frames = 3_776_256;
        assert_eq!(
            duration,
            Duration::from_secs_f64(pass_frames as f64 / 44100.)
        );
        let audio = SoftwareAudioEngine::new_headless(44100);
        let mut source = audio.create_source();
        source.set_data(data, Codec::Mp3);
        source.play(true);
        let render = |mut frames: usize| {
            let mut buffer = [0.; 4096 * 2];
            while frames != 0 {
                audio.update(0.);
                let count = frames.min(4096);
                audio.mixer().render_stereo_f32(&mut buffer[..count * 2]);
                frames -= count;
            }
        };
        for _ in 0..2 {
            render(pass_frames - 1);
            let at_end = source.mixed_pass_position().unwrap();
            assert!(duration.abs_diff(at_end) < Duration::from_micros(25));
            render(1);
        }
        render(1);
        assert!(source.mixed_pass_position().unwrap() < Duration::from_micros(25));
    }

    #[test]
    fn current_player_movement_writes_linear_xyz_and_clamps_an_overrun() {
        use super::TimedActorPosition;

        let mut movement = TimedActorPosition::new(
            Vec3::new(10.0, 20.0, 30.0),
            Vec3::new(40.0, 50.0, 60.0),
            3.0,
        );
        let done = movement.done.clone();

        let half = movement.advance(1.5);
        assert_eq!([half.x, half.y, half.z], [25.0, 35.0, 45.0]);
        assert!(!done.get());

        let end = movement.advance(2.0);
        assert_eq!([end.x, end.y, end.z], [40.0, 50.0, 60.0]);
        assert!(done.get());
    }

    #[test]
    fn timed_actor_position_matches_retail_coordinate_rounding() {
        use super::TimedActorPosition;

        let mut movement = TimedActorPosition::new(
            Vec3::new(1234.5678, -99.1234, 730.125),
            Vec3::new(-789.125, 211.2468, -731.625),
            1.,
        );
        let sample = movement.advance(0.13);
        assert_eq!(
            [sample.x.to_bits(), sample.y.to_bits(), sample.z.to_bits()],
            [0x4472df36, 0xc26b19e1, 0x4407063e]
        );
        assert!(!movement.done.get());
    }

    #[test]
    fn current_player_movement_compares_before_rounding_elapsed() {
        use super::TimedActorPosition;

        let mut movement =
            TimedActorPosition::new(Vec3::new_zeros(), Vec3::new(1.0, 2.0, 3.0), 1.0);
        movement.elapsed = 1.0_f32.next_down();

        movement.advance(f32::EPSILON * 0.375);
        assert_eq!(movement.elapsed, 1.0);
        assert!(!movement.done.get());
        movement.advance(f32::EPSILON);
        assert!(movement.done.get());
    }

    #[test]
    fn npc_flight_uses_native_speed_and_full_vector_facing() {
        use super::{NpcFlight, yaw_from_transform};
        use radiance::scene::CoreEntity;

        let npc = CoreEntity::create("test NPC".into(), true);
        let target = Vec3::new(-30.0, 60.0, 20.0);
        let mut flight = NpcFlight::start(npc.clone(), target).unwrap();
        assert_eq!(flight.position.duration, 1.0144928);
        assert!((yaw_from_transform(&npc).rem_euclid(360.0) - 286.60168).abs() < 0.0001);
        assert!(flight.tick(flight.position.duration * 0.5));
        let halfway = npc.transform().borrow().position();
        assert_eq!([halfway.x, halfway.y, halfway.z], [-15.0, 30.0, 10.0]);
        assert!(!flight.tick(flight.position.duration));
        let end = npc.transform().borrow().position();
        assert_eq!([end.x, end.y, end.z], [-30.0, 60.0, 20.0]);
    }

    #[test]
    fn npc_flight_zero_distance_finishes_without_publishing_position() {
        use super::NpcFlight;
        use radiance::scene::CoreEntity;

        let npc = CoreEntity::create("test NPC".into(), true);
        let mut flight = NpcFlight::start(npc.clone(), Vec3::new_zeros()).unwrap();
        assert!(!flight.position.done.get());
        npc.transform()
            .borrow_mut()
            .set_position(&Vec3::new(1.0, 2.0, 3.0));
        assert!(!flight.tick(0.25));
        let position = npc.transform().borrow().position();
        assert_eq!([position.x, position.y, position.z], [1.0, 2.0, 3.0]);
    }

    #[test]
    #[ignore = "requires original PAL4 actor animations; set PAL4_ASSET_ROOT"]
    fn stock_npc_flight_keeps_c02_on_arrival_and_selects_c01_on_interruption() {
        use super::{
            IPal4ActorAnimationControllerExt, NpcFlight, Pal4ActorAnimation,
            actor_animation_controller,
        };
        use crate::openpal4::object_blend::tests::eft_fixture_loader;

        let actors = std::path::PathBuf::from(std::env::var_os("PAL4_ASSET_ROOT").unwrap())
            .join("gamedata/PALActor");
        let loader = eft_fixture_loader(
            mini_fs::MiniFs::new(false).mount("/gamedata/PALActor", mini_fs::LocalFs::new(&actors)),
        );
        let npc = loader.load_actor("test NPC", "101", None).unwrap();
        let controller = actor_animation_controller(&npc).unwrap();
        let mut arrival = NpcFlight::start(npc.clone(), Vec3::new(0.0, 0.0, 69.0)).unwrap();
        assert_eq!(controller.current(), Pal4ActorAnimation::Walk);
        assert!(!arrival.tick(2.0));
        assert_eq!(controller.current(), Pal4ActorAnimation::Walk);

        let old = NpcFlight::start(npc.clone(), Vec3::new(0.0, 0.0, 0.0)).unwrap();
        let old_done = old.position.done.clone();
        let replacement = NpcFlight::start(npc, Vec3::new(0.0, 0.0, 138.0)).unwrap();
        old.interrupt();
        assert!(old_done.get());
        assert!(!replacement.position.done.get());
        assert_eq!(controller.current(), Pal4ActorAnimation::Idle);
    }

    #[test]
    fn rejected_npc_walk_only_interrupts_the_old_wait_after_goal_projection() {
        use super::*;
        use radiance::scene::CoreEntity;

        let floor = NpcFloor::from_triangles(vec![[
            Vec3::new(0., 0., 0.),
            Vec3::new(0., 0., 100.),
            Vec3::new(100., 0., 0.),
        ]])
        .unwrap();
        let actor = CoreEntity::create("walker".into(), true);
        let key = ActorId::Npc("walker".into());
        let done = Rc::new(Cell::new(false));
        let goal = Vec3::new(20., 0., 20.);
        let mut entry = MovingEntity::player_tween(actor.clone(), goal, false, false);
        entry.npc_walk = Some(NpcWalkPhase::Moving(None));
        entry.move_wait = Some(ActorTaskWait(done.clone()));
        let mut moving = HashMap::from([(key.clone(), entry)]);

        let missing = Vec3::new(f32::NAN, 0., 0.);
        retire_npc_ground_move_after_rejection(&mut moving, &key, &actor, &floor, missing);
        moving.retain(|_, entry| entry.poll_npc_ground_move());
        assert!(!done.get());

        let replacement = CoreEntity::create("walker".into(), true);
        retire_npc_ground_move_after_rejection(&mut moving, &key, &replacement, &floor, goal);
        moving.retain(|_, entry| entry.poll_npc_ground_move());
        assert!(!done.get());

        retire_npc_ground_move_after_rejection(&mut moving, &key, &actor, &floor, goal);
        assert!(!done.get());
        moving.retain(|_, entry| entry.poll_npc_ground_move());
        assert!(done.get() && moving.is_empty());
    }

    #[test]
    fn end_move_waits_for_ground_controller_and_only_same_key_replaces_it() {
        use super::{ActorId, EndMoveWaiter, HashMap, MovingEntity};
        use radiance::scene::CoreEntity;

        let player = ActorId::Player(1);
        let other = ActorId::Player(2);
        let motion = || MovingEntity {
            entity: CoreEntity::create("player".into(), true),
            target: Vec3::new(100.0, 0.0, 0.0),
            tween_speed: 75.,
            reverse_facing: false,
            npc_walk: None,
            npc_ground: None,
            cancelled: false,
            move_wait: None,
            player_route: None,
        };
        let mut moving = HashMap::from([(player.clone(), motion()), (other.clone(), motion())]);
        let owner = moving[&player].entity.clone();
        let mut waiters = Vec::new();
        let current = EndMoveWaiter::schedule(
            &mut waiters,
            &mut moving,
            player.clone(),
            owner.clone(),
            true,
        );
        let indexed = EndMoveWaiter::schedule(
            &mut waiters,
            &mut moving,
            player.clone(),
            owner.clone(),
            false,
        );
        assert!(waiters[0].poll(&moving, |_| panic!("must not select idle while moving")));
        assert!(!current.get() && !indexed.get());

        let replacement = EndMoveWaiter::schedule(
            &mut waiters,
            &mut moving,
            player.clone(),
            owner.clone(),
            true,
        );
        assert!(current.get());
        assert!(!indexed.get() && !replacement.get());
        assert!(!moving.contains_key(&player) && moving.contains_key(&other));
        let mut idle = Vec::new();
        moving.insert(player, motion());
        waiters.retain(|task| task.poll(&moving, |actor| idle.push(actor.ptr_value())));
        assert_eq!(idle, [owner.ptr_value(); 2]);
        assert!(waiters.is_empty() && indexed.get() && replacement.get());
    }

    #[test]
    #[ignore = "requires original PAL4 actor animations; set PAL4_ASSET_ROOT"]
    fn stock_end_move_selects_c01_or_z01_when_idle() {
        use super::{Pal4ActorAnimation, Pal4ActorAnimationController, actor_animation_controller};
        use crate::openpal4::object_blend::tests::eft_fixture_loader;

        let actors = std::path::PathBuf::from(std::env::var_os("PAL4_ASSET_ROOT").unwrap())
            .join("gamedata/PALActor");
        let loader = eft_fixture_loader(
            mini_fs::MiniFs::new(false).mount("/gamedata/PALActor", mini_fs::LocalFs::new(&actors)),
        );
        assert!(loader.load_animation("401", "C01").is_err());
        for (model, action) in [("101", "C02"), ("401", "Z02")] {
            let actor = loader.load_actor("test actor", model, None).unwrap();
            let controller = actor_animation_controller(&actor).unwrap();
            let inner = controller.inner::<Pal4ActorAnimationController>();
            inner.play_script_action(action, 0).unwrap();
            assert_ne!(inner.current(), Pal4ActorAnimation::Idle);
            inner.play_end_move_idle().unwrap();
            assert_eq!(inner.current(), Pal4ActorAnimation::Idle);
        }
    }

    #[test]
    fn indexed_run_to_advances_at_140_and_snaps_to_its_target() {
        use super::MovingEntity;
        use radiance::scene::CoreEntity;

        let target = Vec3::new(160., 0., 0.);
        let run = MovingEntity::player_tween(
            CoreEntity::create("player".into(), true),
            target,
            true,
            false,
        );
        assert!(!run.step(run.tween_speed() * 0.5));
        assert!((run.entity.transform().borrow().position().x - 70.).abs() < 1e-5);
        assert!(run.step(run.tween_speed()));
        assert_eq!(run.entity.transform().borrow().position().x, target.x);
    }

    #[test]
    #[ignore = "requires original PAL4 actors; set PAL4_ASSET_ROOT"]
    fn timed_current_player_move_rejects_hidden_actor_and_does_not_follow_slot_replacement() {
        use super::*;
        use crate::openpal4::object_blend::tests::eft_fixture_loader;
        use radiance::scene::CoreEntity;

        struct NoInput;
        impl InputEngine for NoInput {
            fn get_key_state(&self, _: radiance::input::Key) -> radiance::input::KeyState {
                Default::default()
            }
            fn get_axis_state(&self, _: radiance::input::Axis) -> radiance::input::AxisState {
                Default::default()
            }
        }
        let mut vm = stock_test_vm(
            Rc::new(UiManager::new_headless()),
            Rc::new(RefCell::new(NoInput)),
        );
        let root = std::path::PathBuf::from(std::env::var_os("PAL4_ASSET_ROOT").unwrap());
        let loader = eft_fixture_loader(mini_fs::MiniFs::new(false).mount(
            "/gamedata/PALActor",
            packfs::cpk::CpkFs::new(root.join("gamedata/PALActor.cpk")).unwrap(),
        ));
        let actor = loader.load_actor("submitted", "101", None).unwrap();
        let replacement = CoreEntity::create("replacement".into(), true);
        let ctx = vm.vm_context_mut();
        let slot = ctx.leader();
        ctx.scene
            .borrow()
            .replace_player_for_test(slot, actor.clone());
        let target = Vec3::new(40., 50., 60.);
        actor.set_visible(false);
        assert!(ctx.start_current_player_movement(3., target).is_none());
        actor.set_visible(true);
        let done = ctx.start_current_player_movement(3., target).unwrap();
        ctx.scene
            .borrow()
            .replace_player_for_test(slot, replacement.clone());
        ctx.tick_timed_actor_positions(1.5);
        assert!(!done.get());
        assert_eq!(actor.transform().borrow().position().x, 20.);
        assert_eq!(replacement.transform().borrow().position().norm2(), 0.);
        ctx.tick_timed_actor_positions(2.);
        assert!(done.get());
        assert_eq!(
            Vec3::sub(&actor.transform().borrow().position(), &target).norm2(),
            0.
        );
    }

    #[test]
    #[ignore = "requires original Q06/QN05 floor; set PAL4_ASSET_ROOT"]
    fn stock_q06_player_back_to_matches_native_floor_replay() {
        use super::*;
        use crate::openpal4::object_blend::tests::eft_fixture_loader;
        use radiance::scene::CoreEntity;

        let root = std::path::PathBuf::from(std::env::var_os("PAL4_ASSET_ROOT").unwrap());
        let loader = eft_fixture_loader(mini_fs::MiniFs::new(false).mount(
            "/gamedata/scenedata",
            packfs::cpk::CpkFs::new(root.join("gamedata/scenedata.cpk")).unwrap(),
        ));
        let (_, floor) = loader.load_scene_floor_with_navigation("Q06", "QN05");
        let floor = Rc::new(floor.unwrap());
        let mut scene = Pal4Scene::new_empty();
        scene.npc_floor = Some(floor.clone());
        let start = Vec3::new(
            f32::from_bits(0x426d_3c85),
            f32::from_bits(0x3f2e_48e9),
            f32::from_bits(0x418c_1412),
        );
        let target = Vec3::new(
            f32::from_bits(0x4283_e1be),
            f32::from_bits(0x3f2e_48e9),
            f32::from_bits(0x413b_f27c),
        );
        let actor = CoreEntity::create("player".into(), true);
        actor.set_position(start.x, start.y, start.z);
        let mut walk = MovingEntity::player_tween(actor.clone(), target, false, true);
        assert!(walk.route_player(&floor, start, 25., false));
        let mut cancelled = MovingEntity::player_tween(actor.clone(), target, false, false);
        assert!(cancelled.route_player(&floor, start, 25., false));
        cancelled.cancelled = true;
        assert!(cancelled.advance_director_move(1. / 60., &scene));
        assert_eq!(actor.transform().borrow().position().x, start.x);
        let mut first = None;
        let completion = (1..60)
            .find(|_| {
                let done = walk.advance_director_move(1. / 60., &scene);
                let pose = actor.transform().borrow().position();
                if Vec3::sub(&pose, &start).norm() > 0. && first.is_none() {
                    first = Some(pose);
                }
                done
            })
            .unwrap();
        assert_eq!(completion, 15);
        assert!(
            Vec3::sub(&first.unwrap(), &Vec3::new(59.87521, 0.68081284, 17.017845)).norm() < 0.001
        );
        assert!(
            Vec3::sub(
                &actor.transform().borrow().position(),
                &Vec3::new(65.9409, 0.68081284, 11.7467)
            )
            .norm()
                < 0.001
        );
    }

    #[test]
    fn scripted_player_route_projects_goal_and_rejects_disconnected_floor() {
        use super::*;
        use radiance::scene::CoreEntity;

        let island = |x| {
            let a = Vec3::new(x, 0., 0.);
            let b = Vec3::new(x, 0., 100.);
            let c = Vec3::new(x + 100., 50., 100.);
            let d = Vec3::new(x + 100., 50., 0.);
            [[a, b, c], [a, c, d]]
        };
        let mut scene = Pal4Scene::new_empty();
        let floor = Rc::new(NpcFloor::from_triangles([island(0.), island(400.)].concat()).unwrap());
        scene.npc_floor = Some(floor.clone());
        let start = Vec3::new(10., 5., 35.);
        let actor = CoreEntity::create("player".into(), true);
        actor.set_position(start.x, start.y, start.z);
        let target = Vec3::new(
            f32::from_bits(0x4283_e1be),
            f32::from_bits(0x3f2e_48e9),
            f32::from_bits(0x413b_f27c),
        );
        let mut walk = MovingEntity::player_tween(actor.clone(), target, false, true);
        assert!(walk.route_player(&floor, start, 25., false));
        assert_eq!(walk.tween_speed(), 45.);
        assert!(!walk.advance_director_move(1. / 60., &scene));
        assert_eq!(actor.transform().borrow().position().x, start.x);
        let completion = (2..180)
            .find(|_| walk.advance_director_move(1. / 60., &scene))
            .expect("route must complete");
        assert_eq!(completion, 92);
        let projected = Vec3::new(target.x, target.x * 0.5, target.z);
        assert!(Vec3::sub(&actor.transform().borrow().position(), &projected).norm() < 0.001);
        assert!(actor.transform().borrow().matrix()[0][2] < 0.);

        let mut run = MovingEntity::player_tween(actor, Vec3::new(475., 5., 35.), true, false);
        assert!(!run.route_player(&floor, projected, 25., true));

        let owner = run.entity.clone();
        let mut pending = HashMap::new();
        let routed = |entity, current_player_key| {
            let mut entry = MovingEntity::player_tween(entity, target, false, false);
            assert!(entry.route_player(&floor, start, 25., false));
            let done = Rc::new(Cell::new(false));
            entry.player_route.as_mut().unwrap().waits[usize::from(current_player_key)] =
                Some(ActorTaskWait(done.clone()));
            (entry, done)
        };
        let (indexed, indexed_done) = routed(owner.clone(), false);
        install_player_movement(&mut pending, 0, indexed);
        retire_player_route_after_rejection(
            &mut pending,
            0,
            &owner,
            &floor,
            Vec3::new(f32::NAN, 0., 0.),
        );
        assert!(
            !pending[&ActorId::Player(0)]
                .player_route
                .as_ref()
                .unwrap()
                .arrived
        );
        let (current, current_done) = routed(owner.clone(), true);
        install_player_movement(&mut pending, 0, current);
        assert!(!indexed_done.get() && !current_done.get());
        assert!(
            !pending
                .get_mut(&ActorId::Player(0))
                .unwrap()
                .advance_director_move(1. / 60., &scene)
        );
        let (same_key, same_key_done) = routed(owner, false);
        install_player_movement(&mut pending, 0, same_key);
        assert!(indexed_done.get() && !current_done.get() && !same_key_done.get());
        assert!(
            pending
                .get_mut(&ActorId::Player(0))
                .unwrap()
                .advance_director_move(1. / 60., &scene)
        );
        drop(pending.remove(&ActorId::Player(0)));
        assert!(current_done.get() && same_key_done.get());
        let replacement = CoreEntity::create("new player".into(), true);
        let replacement_owner = replacement.clone();
        let (replacement, replacement_done) = routed(replacement, true);
        install_player_movement(&mut pending, 0, replacement);
        assert!(
            !pending
                .get_mut(&ActorId::Player(0))
                .unwrap()
                .advance_director_move(1. / 60., &scene)
        );
        retire_player_route_after_rejection(
            &mut pending,
            0,
            &replacement_owner,
            &floor,
            Vec3::new(475., 5., 35.),
        );
        assert!(!replacement_done.get());
        assert!(
            pending
                .get_mut(&ActorId::Player(0))
                .unwrap()
                .advance_director_move(1. / 60., &scene)
        );
        drop(pending.remove(&ActorId::Player(0)));
        assert!(replacement_done.get());

        let teleport_owner = CoreEntity::create("teleport".into(), true);
        let (indexed, indexed_done) = routed(teleport_owner.clone(), false);
        install_player_movement(&mut pending, 0, indexed);
        assert!(
            !pending
                .get_mut(&ActorId::Player(0))
                .unwrap()
                .interrupt_player_route_key(true)
        );
        assert!(!indexed_done.get());
        let (current, current_done) = routed(teleport_owner.clone(), true);
        install_player_movement(&mut pending, 0, current);
        teleport_owner.set_position(25., 12.5, 50.);
        let movement = pending.get_mut(&ActorId::Player(0)).unwrap();
        assert!(!movement.interrupt_player_route_key(true));
        assert!(current_done.get() && !indexed_done.get());
        assert!(movement.advance_director_move(1. / 60., &scene));
        assert_eq!(teleport_owner.transform().borrow().position().x, 25.);
        drop(pending.remove(&ActorId::Player(0)));
        assert!(indexed_done.get());
    }

    #[test]
    #[ignore = "requires original PAL4 actors and gameplay database; set PAL4_ASSET_ROOT"]
    fn player_position_only_model_gate_does_not_skip_movement_replacement() {
        use super::*;
        use radiance::scene::CoreEntity;

        let mut vm = headless_stock_test_vm();
        let context = vm.vm_context_mut();
        let slot = context.leader();
        let start = Vec3::new(10., 0., 10.);
        let target = Vec3::new(25., 0., 25.);
        let requested = Vec3::new(30., 15., 40.);
        let floor = Rc::new(
            NpcFloor::from_triangles(vec![[
                Vec3::new_zeros(),
                Vec3::new(0., 0., 100.),
                Vec3::new(100., 0., 0.),
            ]])
            .unwrap(),
        );
        for (loaded, who) in [
            (false, Some(slot)),
            (false, None),
            (true, Some(slot)),
            (true, None),
        ] {
            let actor = if loaded {
                context.loader.load_actor("player", "101", None).unwrap()
            } else {
                CoreEntity::create("player placeholder".into(), true)
            };
            actor.transform().borrow_mut().set_position(&start);
            context
                .scene
                .borrow()
                .replace_player_for_test(slot, actor.clone());
            let mut movement = MovingEntity::player_tween(actor.clone(), target, false, false);
            assert!(movement.route_player(&floor, start, 25., false));
            let done = Rc::new(Cell::new(false));
            movement.player_route.as_mut().unwrap().waits[usize::from(who.is_none())] =
                Some(ActorTaskWait(done.clone()));
            context
                .moving_entities
                .borrow_mut()
                .insert(ActorId::Player(slot), movement);

            context.set_script_player_pos(who, &requested);
            let expected = if loaded { requested } else { start };
            assert_eq!(
                Vec3::sub(&actor.transform().borrow().position(), &expected).norm(),
                0.
            );
            assert!(done.get());
            assert!(
                !context
                    .moving_entities
                    .borrow()
                    .contains_key(&ActorId::Player(slot))
            );
        }
    }

    #[test]
    #[ignore = "requires original PAL4 actors and gameplay database; set PAL4_ASSET_ROOT"]
    fn stock_player_costume_change_retires_only_the_reloaded_players_route() {
        use super::*;

        let mut vm = headless_stock_test_vm();
        let context = vm.vm_context_mut();
        let floor = Rc::new(
            NpcFloor::from_triangles(vec![[
                Vec3::new_zeros(),
                Vec3::new(0., 0., 100.),
                Vec3::new(100., 0., 0.),
            ]])
            .unwrap(),
        );
        let start = Vec3::new(10., 0., 10.);
        let target = Vec3::new(25., 0., 25.);
        let mut waiters = Vec::new();
        for (slot, model) in [(0, "101"), (1, "103")] {
            let actor = context.loader.load_actor("player", model, None).unwrap();
            actor.transform().borrow_mut().set_position(&start);
            context
                .scene
                .borrow()
                .replace_player_for_test(slot, actor.clone());
            let mut movement = MovingEntity::player_tween(actor, target, false, false);
            assert!(movement.route_player(&floor, start, 25., false));
            let indexed_done = Rc::new(Cell::new(false));
            let current_done = Rc::new(Cell::new(false));
            movement.player_route.as_mut().unwrap().waits = [
                Some(ActorTaskWait(indexed_done.clone())),
                Some(ActorTaskWait(current_done.clone())),
            ];
            context
                .moving_entities
                .borrow_mut()
                .insert(ActorId::Player(slot), movement);
            waiters.push((indexed_done, current_done));
        }

        context.set_player_costume(0, false);
        assert!(
            waiters
                .iter()
                .all(|(indexed, current)| !indexed.get() && !current.get())
        );
        assert_eq!(context.moving_entities.borrow().len(), 2);

        context.set_player_costume(0, true);
        assert!(waiters[0].0.get() && waiters[0].1.get());
        assert!(!waiters[1].0.get() && !waiters[1].1.get());
        let moving = context.moving_entities.borrow();
        assert!(!moving.contains_key(&ActorId::Player(0)));
        assert!(moving.contains_key(&ActorId::Player(1)));
        let actor = context.scene.borrow().get_player(0);
        assert_eq!(
            Vec3::sub(&actor.transform().borrow().position(), &start).norm(),
            0.
        );
    }

    #[test]
    fn player_movement_wait_releases_on_replacement_not_on_another_slot_finishing() {
        use std::cell::Cell;

        let actor = radiance::scene::CoreEntity::create("player".into(), true);
        let motion = || super::MovingEntity::player_tween(actor.clone(), Vec3::BACK, false, false);
        let done = Rc::new(Cell::new(false));
        let mut submitted = motion();
        submitted.move_wait = Some(super::ActorTaskWait(done.clone()));
        let mut motions = std::collections::HashMap::from([(0, submitted), (1, motion())]);
        drop(motions.remove(&1));
        assert!(!done.get());
        drop(motions.insert(0, motion()));
        assert!(done.get());
        assert!(motions.contains_key(&0));
    }

    #[test]
    fn backward_party_walk_reverses_facing_without_changing_travel_or_completion() {
        use super::MovingEntity;
        use radiance::scene::CoreEntity;

        let target = Vec3::new(65.9409, 0.6808, 11.7467);
        let motion = |name: &str, reverse_facing| {
            MovingEntity::player_tween(
                CoreEntity::create(name.into(), true),
                target,
                false,
                reverse_facing,
            )
        };
        let walk = motion("walk", false);
        let back = motion("back", true);

        for frame in 0..120 {
            let walk_done = walk.step(walk.tween_speed() / 60.);
            let back_done = back.step(back.tween_speed() / 60.);
            assert_eq!(walk_done, back_done);

            let walk_transform = walk.entity.transform();
            let back_transform = back.entity.transform();
            let walk_pose = walk_transform.borrow();
            let back_pose = back_transform.borrow();
            let position = walk_pose.position();
            assert_eq!(Vec3::sub(&position, &back_pose.position()).norm2(), 0.);
            for axis in [0, 2] {
                let combined = walk_pose.matrix()[axis][2] + back_pose.matrix()[axis][2];
                assert!(combined.abs() < 1e-5);
            }
            if walk_done {
                assert!(frame > 0);
                assert_eq!(Vec3::sub(&position, &target).norm2(), 0.);
                return;
            }
            assert!(walk_pose.matrix()[0][2] > 0.);
        }
        panic!("party walks did not complete");
    }

    #[test]
    fn block_reentry_discards_outgoing_npc_motion() {
        use super::{ActorId, MovingEntity, NpcWalkPhase, discard_block_npc_motion};
        use radiance::scene::CoreEntity;
        use std::collections::HashMap;

        let motion = |name: &str, npc_walk, run| MovingEntity {
            entity: CoreEntity::create(name.into(), true),
            target: Vec3::new(100., 0., 0.),
            tween_speed: if run { 150. } else { 75. },
            reverse_facing: false,
            npc_walk,
            npc_ground: None,
            cancelled: false,
            move_wait: None,
            player_route: None,
        };
        let reentered_npc = ActorId::Npc("4104".into());
        let other_npc = ActorId::Npc("4102".into());
        let player = ActorId::Player(0);
        let mut moving = HashMap::from([
            (
                reentered_npc.clone(),
                motion("4104", Some(NpcWalkPhase::Moving(None)), false),
            ),
            (other_npc.clone(), motion("4102", None, true)),
            (player.clone(), motion("player", None, false)),
        ]);

        discard_block_npc_motion(&mut moving);
        assert!(!moving.contains_key(&reentered_npc));
        assert!(!moving.contains_key(&other_npc));
        assert!(!moving[&player].step(5.));
    }

    #[test]
    fn cancelled_party_tween_finishes_without_publishing_another_pose() {
        use super::{ActorId, MovingEntity, Pal4Scene, set_script_player_visibility};
        use radiance::comdef::IEntityExt;
        use std::collections::HashMap;

        for visible in [false, true] {
            let scene = Pal4Scene::new_empty();
            scene.set_script_player_visible(1, true);
            let mut motions: HashMap<_, _> = [0, 1]
                .into_iter()
                .map(|slot| {
                    (
                        ActorId::Player(slot),
                        MovingEntity {
                            entity: scene.get_player(slot),
                            target: Vec3::new(100., 10., 20.),
                            tween_speed: 75.,
                            reverse_facing: false,
                            npc_walk: None,
                            npc_ground: None,
                            cancelled: false,
                            move_wait: None,
                            player_route: None,
                        },
                    )
                })
                .collect();
            let one = ActorId::Player(1);
            assert!(!motions[&one].step(5.));
            let transform = motions[&one].entity.transform();
            let before = *transform.borrow().matrix();

            set_script_player_visibility(&scene, &mut motions, 1, visible);
            assert_eq!(scene.get_player(1).visible(), visible);
            assert!(motions[&one].cancelled);
            assert!(motions[&one].step(500.));
            assert!(!motions[&ActorId::Player(0)].step(5.));
            set_script_player_visibility(&scene, &mut motions, 1, true);
            assert!(motions[&one].step(500.));
            for row in 0..4 {
                assert_eq!(transform.borrow().matrix()[row], before[row]);
            }
        }
    }

    #[test]
    fn red_flash_out_reaches_the_endpoint_without_drawing_it_unless_held() {
        use super::{ActDrop, ScriptFlashColor, ScriptFlashLayer};
        for (keep, endpoint) in [(0, 0.), (1, 1.)] {
            let mut flash = ScriptFlashLayer::default();
            let mut drop = ActDrop::new();
            assert!(flash.start(&mut drop, 0.5, true, keep, ScriptFlashColor::Red));
            flash.advance(&mut drop, 0.25, false);
            assert_eq!(drop.current(), 127. / 255.);
            assert!(!flash.finished(&drop));
            flash.advance(&mut drop, 0.25, false);
            assert_eq!(drop.current(), endpoint);
            assert!(flash.finished(&drop));
        }
    }

    #[test]
    fn red_flash_in_starts_opaque_and_zero_duration_out_is_transparent() {
        let mut flash = super::ScriptFlash {
            duration: 0.5,
            elapsed: 0.,
            out: false,
            hold: false,
            color: super::ScriptFlashColor::Red,
        };
        assert_eq!(flash.advance(0., false), (255, false));
        assert_eq!(flash.advance(0.125, false), (191, false));
        assert_eq!(flash.advance(0., true), (0, true));

        let mut instant = super::ScriptFlash {
            duration: 0.,
            elapsed: 0.,
            out: true,
            hold: true,
            color: super::ScriptFlashColor::Red,
        };
        assert_eq!(instant.advance(0., false), (0, true));
    }

    #[test]
    fn white_flash_matches_m08_hold_and_in_sequence() {
        use super::{ActDrop, ScriptFlashColor::White, ScriptFlashLayer};
        let mut flash = ScriptFlashLayer::default();
        let mut drop = ActDrop::new();
        assert!(flash.start(&mut drop, 1., true, 0x101, White));
        flash.advance(&mut drop, 0.5, false);
        assert_eq!(drop.current(), 127. / 255.);
        assert!(!flash.finished(&drop));
        assert!(!flash.start(&mut drop, 1., false, 0, White));
        flash.advance(&mut drop, 0.5, false);
        assert!(flash.finished(&drop));
        assert_eq!((drop.color(), drop.current()), ([1.; 3], 1.));
        assert!(flash.start(&mut drop, 1., false, 0, White));
        assert_eq!(drop.current(), 1.);
        flash.advance(&mut drop, 0.25, false);
        assert_eq!(drop.current(), 191. / 255.);
        flash.advance(&mut drop, 0.75, false);
        assert!(flash.finished(&drop));
        assert_eq!(drop.current(), 0.);
    }

    #[test]
    fn white_flash_observes_shared_busy_state_and_preserves_the_hidden_sample() {
        use super::{
            ActDrop, InterpValue,
            ScriptFlashColor::{Red, White},
            ScriptFlashLayer,
        };
        let mut flash = ScriptFlashLayer::default();
        let mut drop = ActDrop::new();
        drop.set_darkness(InterpValue::new(0., 1., 1.));
        assert!(!flash.start(&mut drop, 0.5, true, 1, White));
        flash.advance(&mut drop, 1., false);
        assert!(flash.start(&mut drop, 0.5, true, 0x100, White));
        assert!(!flash.start(&mut drop, 0.5, false, 0, Red));
        flash.advance(&mut drop, 0.5, false);
        assert_eq!(drop.current(), 0.);
        assert!(flash.finished(&drop));
        assert!(flash.start(&mut drop, 0.5, false, 0, White));
        assert_eq!(drop.current(), 1.);
        flash.advance(&mut drop, 0., true);
        assert!(flash.finished(&drop));
        assert_eq!(drop.current(), 0.);
    }

    #[test]
    fn black_flash_m08_holds_until_in_and_rejects_overlapping_black() {
        use super::{ActDrop, ScriptFlashColor::Black, ScriptFlashLayer};
        let mut flash = ScriptFlashLayer::default();
        let mut overlay = ActDrop::new();
        assert!(flash.start(&mut overlay, 0.5, true, 1, Black));
        flash.advance(&mut overlay, 0.25, false);
        assert_eq!((overlay.color(), overlay.current()), ([0.; 3], 127. / 255.));
        assert!(!flash.finished(&overlay));
        assert!(!flash.start(&mut overlay, 0.5, false, 0, Black));
        flash.advance(&mut overlay, 0.25, false);
        assert!(flash.finished(&overlay));
        assert_eq!(overlay.current(), 1.);
        assert!(flash.start(&mut overlay, 0.5, false, 0, Black));
        flash.advance(&mut overlay, 0.125, false);
        assert_eq!(overlay.current(), 191. / 255.);
        assert!(!flash.finished(&overlay));
        flash.advance(&mut overlay, 0.375, false);
        assert!(flash.finished(&overlay));
        assert_eq!(overlay.current(), 0.);
    }

    #[test]
    fn black_flash_rejects_a_competing_color_and_does_not_hold_with_zero_keep_byte() {
        use super::{
            ActDrop,
            ScriptFlashColor::{Black, White},
            ScriptFlashLayer,
        };
        let mut flash = ScriptFlashLayer::default();
        let mut overlay = ActDrop::new();
        assert!(flash.start(&mut overlay, 0.5, true, 1, White));
        assert!(!flash.start(&mut overlay, 0.5, true, 0x100, Black));
        assert_eq!(overlay.color(), [1.; 3]);
        flash.advance(&mut overlay, 0.5, false);
        assert!(flash.start(&mut overlay, 0.5, true, 0x100, Black));
        assert_eq!((overlay.color(), overlay.current()), ([0.; 3], 1.));
        assert!(!flash.finished(&overlay));
        flash.advance(&mut overlay, 0.5, false);
        assert!(flash.finished(&overlay));
        assert_eq!(overlay.current(), 0.);
    }

    #[cfg(target_os = "windows")]
    fn headless_npc_vm() -> super::ScriptVm<super::Pal4VmContext> {
        use radiance::{application::Platform, input::CoreInputEngine};

        let mut platform = Platform::new();
        let input = CoreInputEngine::new(&mut platform);
        stock_test_vm(Rc::new(UiManager::new(&mut platform)), input)
    }

    fn stock_test_vm(
        ui: Rc<UiManager>,
        input: Rc<RefCell<dyn InputEngine>>,
    ) -> super::ScriptVm<super::Pal4VmContext> {
        use super::*;
        use crate::openpal4::{object_blend::tests::Factory, scripting};
        use radiance::{audio::SoftwareAudioEngine, scene::DefaultSceneManager};

        let factory = Rc::new(Factory::default());
        let audio = Rc::new(SoftwareAudioEngine::new_headless(44100));
        let loader = AssetLoader::new(
            factory.clone(),
            audio.clone(),
            input.clone(),
            packfs::init_virtual_fs(&std::env::var("PAL4_ASSET_ROOT").unwrap(), None),
        );
        scripting::create_script_vm(Pal4VmContext::new(
            factory,
            loader,
            ComRc::<ISceneManager>::from_object(DefaultSceneManager::new()),
            ui,
            input,
            audio,
            Rc::new(RefCell::new(Pal4Session::new())),
            Rc::new(RefCell::new(Pal4Scene::new_empty())),
            Rc::default(),
            Rc::default(),
        ))
    }

    #[test]
    #[ignore = "requires original PAL4 gameplay database; set PAL4_ASSET_ROOT"]
    fn player_blend_rejects_invalid_slots_without_fading_the_leader() {
        use super::*;

        struct NoInput;
        impl InputEngine for NoInput {
            fn get_key_state(&self, _: radiance::input::Key) -> radiance::input::KeyState {
                Default::default()
            }
            fn get_axis_state(&self, _: radiance::input::Axis) -> radiance::input::AxisState {
                Default::default()
            }
        }
        let mut vm = stock_test_vm(
            Rc::new(UiManager::new_headless()),
            Rc::new(RefCell::new(NoInput)),
        );
        let ctx = vm.vm_context_mut();
        let leader = ctx.scene.borrow().get_player(ctx.leader());
        leader.set_visible(true);
        for slot in [-1, 4, i32::MAX] {
            assert!(ctx.blend_player(slot, 1., false).is_none());
        }
        assert!(ctx.actor_blends.is_empty());
        assert!(leader.visible());
        assert!(ctx.blend_player(ctx.leader() as i32, 1., false).is_some());
        assert_eq!(ctx.actor_blends[0].entity.ptr_value(), leader.ptr_value());
    }

    #[test]
    #[ignore = "requires original PAL4 gameplay database; set PAL4_ASSET_ROOT"]
    fn object_fade_out_does_not_hide_same_name_replacement() {
        use super::*;
        use crate::openpal4::scene::TAG_OBJECT;

        struct NoInput;
        impl InputEngine for NoInput {
            fn get_key_state(&self, _: radiance::input::Key) -> radiance::input::KeyState {
                Default::default()
            }
            fn get_axis_state(&self, _: radiance::input::Axis) -> radiance::input::AxisState {
                Default::default()
            }
        }
        let mut vm = stock_test_vm(
            Rc::new(UiManager::new_headless()),
            Rc::new(RefCell::new(NoInput)),
        );
        let ctx = vm.vm_context_mut();
        let object = || {
            let entity = radiance::debug::create_box_entity(ctx.loader.component_factory());
            entity.set_name("prop");
            entity.add_tag(TAG_OBJECT);
            entity
        };
        let original = object();
        let replacement = object();
        let scene = ctx.scene.borrow().scene.clone();
        scene.add_entity(original.clone());
        let done = ctx.blend_object("prop", 1., true).unwrap();
        scene.remove_entity(&original);
        scene.add_entity(replacement.clone());
        ctx.tick_object_blends(1.);
        assert!(done.get());
        assert!(!original.visible() && !original.enabled());
        assert!(replacement.visible() && replacement.enabled());
    }

    #[test]
    #[ignore = "requires original M10, M07 and M15 assets; set PAL4_ASSET_ROOT"]
    fn stock_effect_object_fades_keep_the_host_wait_and_delay_out_removal() {
        use super::*;
        use crate::{
            openpal4::{
                comdef::IPal4ObjectComponent, object_component::Pal4ObjectComponent,
                scene::FieldEffects, world_effect::ObjectEffect,
            },
            scripting::angelscript::{ContinuationState, GlobalFunctionState},
        };
        use fileformats::pal4::gob::GobObjectType;
        use radiance::{comdef::IComponent, math::Mat44, scene::CoreEntity};

        let mut vm = headless_stock_test_vm();
        let effects = Rc::new(FieldEffects {
            player: RefCell::new(EftCombatPlayer::new()),
            loader: vm.vm_context.loader.clone(),
        });
        let bindings = super::super::scripting::create_context();
        let mut submit = |host, group, block, name: &str, duration: f32, sync, active| {
            let gob = vm.vm_context.loader.load_gob(group, block).unwrap();
            let (index, entry) = gob
                .entries
                .iter()
                .enumerate()
                .find(|(_, entry)| entry.name.to_string().as_deref().ok() == Some(name))
                .unwrap();
            assert_eq!(gob.header.object_types[index], GobObjectType::EFFECT);
            let object = CoreEntity::create(name.into(), active);
            object.add_tag(super::super::scene::TAG_OBJECT);
            let component = Pal4ObjectComponent::create(
                entry.clone(),
                GobObjectType::EFFECT,
                Mat44::new_identity(),
            );
            if group == "M15" {
                assert_eq!(entry.file_name.to_string().unwrap(), "G");
                let effect =
                    ObjectEffect::load_generic(entry, index, &effects.loader, || effects.clone())
                        .unwrap();
                assert!(effect.is_stored());
                component
                    .inner::<Pal4ObjectComponent>()
                    .effect
                    .replace(Some(effect));
            } else {
                assert_eq!(entry.file_name.to_string().unwrap(), "JDumy");
            }
            object.add_component(
                IPal4ObjectComponent::uuid(),
                component.query_interface::<IComponent>().unwrap(),
            );
            vm.vm_context.scene.borrow().scene.add_entity(object);
            vm.vm_context.enable_object(name, active);
            let object_ref = vm.push_object(name.into()) as u32;
            vm.stack_push(sync);
            vm.stack_push(duration);
            vm.stack_push(object_ref);
            let host = bindings
                .functions()
                .iter()
                .find(|f| f.name == host)
                .unwrap();
            (host.func)(&host.name, &mut vm)
        };

        let mut waits = Vec::new();
        for name in ["gEff01", "gEff02", "gEff03"] {
            let GlobalFunctionState::Yield(wait) =
                submit("giOBJBlendIn", "M10", "10", name, 0.5, 1_i32, false)
            else {
                panic!("{name} did not yield for its authored fade");
            };
            waits.push(wait);
        }
        assert!(matches!(
            submit("giOBJBlendOut", "M07", "6", "bigBoom_eff", 0.8, 0_i32, true),
            GlobalFunctionState::Completed
        ));
        let GlobalFunctionState::Yield(mut m15_wait) =
            submit("giOBJBlendOut", "M15", "1", "ctrlA_2", 0.8, 1_i32, true)
        else {
            panic!("M15 ctrlA_2 did not yield for its authored fade");
        };
        let m15_object = vm.vm_context.scene.borrow().get_object("ctrlA_2").unwrap();
        let m15_key = vm.vm_context.reward_key(&m15_object);
        assert_eq!(
            vm.vm_context.persistent_state().effect_activation(&m15_key),
            Some(true)
        );
        let active =
            |vm: &ScriptVm<Pal4VmContext>, name| vm.vm_context.scene.borrow().object_active(name);
        assert!(active(&vm, "gEff01") && active(&vm, "bigBoom_eff"));
        vm.vm_context.tick_object_blends(0.25);
        for wait in &mut waits {
            assert!(matches!(wait(&mut vm, 0.25), ContinuationState::Loop));
        }
        vm.vm_context.tick_object_blends(0.25);
        for wait in &mut waits {
            assert!(matches!(wait(&mut vm, 0.25), ContinuationState::Completed));
        }
        assert!(active(&vm, "gEff01") && active(&vm, "bigBoom_eff"));
        assert!(matches!(m15_wait(&mut vm, 0.25), ContinuationState::Loop));
        vm.vm_context.tick_object_blends(0.375);
        assert!(!active(&vm, "bigBoom_eff"));
        assert!(matches!(
            m15_wait(&mut vm, 0.375),
            ContinuationState::Completed
        ));
        let state = vm.vm_context.persistent_state();
        assert_eq!(state.effect_activation(&m15_key), Some(false));
        assert_eq!(state.model_activation(&m15_key), None);
        assert!(!vm.vm_context.object_blend_running());
    }

    #[test]
    #[ignore = "requires original M10 treasure clump and animation; set PAL4_ASSET_ROOT"]
    fn stock_action_object_fades_keep_the_wait_and_independent_animation_clock() {
        use super::*;
        use crate::openpal4::{
            comdef::IPal4ObjectComponent,
            object_blend::{Model, supported},
            object_component::Pal4ObjectComponent,
            scene::TAG_OBJECT,
            scripting,
        };
        use crate::scripting::angelscript::{ContinuationState, GlobalFunctionState};
        use fileformats::pal4::gob::GobObjectType;
        use radiance::{comdef::IComponent, components::mesh::armature::ArmatureComponent};

        let mut vm = headless_stock_test_vm();
        let loader = &vm.vm_context.loader;
        let gob = loader.load_gob("M10", "10").unwrap();
        let scene = vm.vm_context.scene.borrow().scene.clone();
        let load = |name| {
            let (index, entry) = gob
                .entries
                .iter()
                .enumerate()
                .find(|(_, entry)| entry.name.to_string().as_deref().ok() == Some(name))
                .unwrap();
            assert_eq!(gob.header.object_types[index], GobObjectType::ACTION);
            assert!(!entry.action_default_play());
            let object = loader
                .load_object(
                    name,
                    &entry.folder.to_string().unwrap(),
                    &entry.file_name.to_string().unwrap(),
                )
                .unwrap();
            object.add_tag(TAG_OBJECT);
            object.add_component(
                IPal4ObjectComponent::uuid(),
                Pal4ObjectComponent::create(
                    entry.clone(),
                    GobObjectType::ACTION,
                    Mat44::new_identity(),
                )
                .query_interface::<IComponent>()
                .unwrap(),
            );
            scene.add_entity(object.clone());
            object
        };
        let object = load("treasure01");
        let neighbor = load("treasure02");
        assert!(supported(&object));
        let model = Model::new_clump(&object).expect("OM08 supports per-instance clump color");
        let neighbor_model = Model::new_clump(&neighbor).unwrap();
        let armature = object_armature(&object).unwrap();
        let clock = armature.inner::<ArmatureComponent>();
        scene.load();

        let bindings = scripting::create_context();
        let host = |name| {
            bindings
                .functions()
                .iter()
                .position(|f| f.name == name)
                .unwrap()
        };
        let object_ref = vm.push_object("treasure01".into()) as u32;
        let action_ref = vm.push_object("OM08".into()) as u32;
        vm.vm_context.enable_object("treasure01", false);
        vm.stack_push(1_i32);
        vm.stack_push(1.5_f32);
        vm.stack_push(object_ref);
        let GlobalFunctionState::Yield(mut fade_in) =
            bindings.call_function(&mut vm, host("giOBJBlendIn"))
        else {
            panic!("stock ACTION fade-in must yield");
        };
        assert!(object.visible() && model.has_color(Some([255, 255, 255, 0])));
        vm.vm_context.tick_object_blends(0.75);
        assert!(model.has_color(Some([255, 255, 255, 127])));
        assert!(matches!(fade_in(&mut vm, 0.75), ContinuationState::Loop));
        vm.vm_context.tick_object_blends(0.75);
        assert!(matches!(
            fade_in(&mut vm, 0.75),
            ContinuationState::Completed
        ));

        vm.stack_push(1_i32);
        vm.stack_push(-1_i32);
        vm.stack_push(action_ref);
        vm.stack_push(object_ref);
        let GlobalFunctionState::Yield(mut action) =
            bindings.call_function(&mut vm, host("giObjectDoAction"))
        else {
            panic!("stock OM08 action must yield");
        };
        scene.update(1.);
        assert!(matches!(action(&mut vm, 1.), ContinuationState::Completed));
        assert_eq!(clock.animation_tick(), 1.);

        vm.stack_push(0_i32);
        vm.stack_push(1.0_f32);
        vm.stack_push(object_ref);
        assert!(matches!(
            bindings.call_function(&mut vm, host("giOBJBlendOut")),
            GlobalFunctionState::Completed
        ));
        vm.vm_context.tick_object_blends(0.5);
        scene.update(0.5);
        assert!(object.visible() && model.has_color(Some([255, 255, 255, 127])));
        assert_eq!(clock.animation_tick(), 1.);
        vm.vm_context.tick_object_blends(0.5);
        assert!(!object.visible() && model.has_color(Some([255, 255, 255, 255])));
        assert!(neighbor_model.has_color(None));
    }

    #[test]
    #[ignore = "requires original PAL4 ACTION GOB and animation; set PAL4_ASSET_ROOT"]
    fn object_action_loop_waits_for_a_same_key_replacement() {
        use super::*;
        use crate::{
            openpal4::{
                comdef::IPal4ObjectComponent, object_component::Pal4ObjectComponent,
                scene::TAG_OBJECT, scripting,
            },
            scripting::angelscript::{ContinuationState, GlobalFunctionState},
        };
        use fileformats::pal4::gob::GobObjectType;
        use radiance::comdef::IComponent;

        let mut vm = headless_stock_test_vm();
        let loader = &vm.vm_context.loader;
        let gob = loader.load_gob("M10", "10").unwrap();
        let entry = gob
            .entries
            .iter()
            .find(|entry| {
                entry
                    .name
                    .to_string()
                    .is_ok_and(|name| name == "treasure01")
            })
            .unwrap();
        let folder = "gamedata\\PALObject\\OM08\\";
        let object = loader.load_object("treasure01", folder, "OM08").unwrap();
        object.add_tag(TAG_OBJECT);
        object.add_component(
            IPal4ObjectComponent::uuid(),
            Pal4ObjectComponent::create(
                entry.clone(),
                GobObjectType::ACTION,
                Mat44::new_identity(),
            )
            .query_interface::<IComponent>()
            .unwrap(),
        );
        let scene = vm.vm_context.scene.borrow().scene.clone();
        scene.add_entity(object.clone());
        scene.load();

        let bindings = scripting::create_context();
        let visibility = bindings
            .functions()
            .iter()
            .position(|binding| binding.name == "giSetObjectVisible")
            .unwrap();
        let host = bindings
            .functions()
            .iter()
            .position(|binding| binding.name == "giObjectDoAction")
            .unwrap();
        let object_ref = vm.push_object("treasure01".into()) as u32;
        for (value, active) in [(0x100_i32, false), (0x101, true), (-256, false), (-1, true)] {
            vm.stack_push(value);
            vm.stack_push(object_ref);
            assert!(matches!(
                bindings.call_function(&mut vm, visibility),
                GlobalFunctionState::Completed
            ));
            assert_eq!(object.enabled(), active, "visibility word {value}");
        }
        let wrong_ref = vm.push_object("Treasure01".into()) as u32;
        let clip = vm.push_object("OM08".into()) as u32;
        let missing = vm.push_object("no-such-clip".into()) as u32;
        let call = |vm: &mut ScriptVm<Pal4VmContext>, name, clip, count, sync| {
            vm.stack_push(sync);
            vm.stack_push(count);
            vm.stack_push(clip);
            vm.stack_push(name);
            bindings.call_function(vm, host)
        };
        for count in [0_i32, -2] {
            let GlobalFunctionState::Yield(mut end) =
                call(&mut vm, object_ref, clip, count, 257_i32)
            else {
                panic!("a synchronous loop must install a waiter");
            };
            scene.update(2.);
            assert!(matches!(end(&mut vm, 120.), ContinuationState::Loop));
            assert!(matches!(
                call(&mut vm, wrong_ref, clip, 1, 256),
                GlobalFunctionState::Completed
            ));
            assert!(matches!(end(&mut vm, 0.), ContinuationState::Loop));
            assert!(matches!(
                call(&mut vm, object_ref, clip, 1, 256),
                GlobalFunctionState::Completed
            ));
            assert!(matches!(end(&mut vm, 0.), ContinuationState::Completed));
        }

        let GlobalFunctionState::Yield(mut previous) = call(&mut vm, object_ref, clip, -1, 1)
        else {
            panic!("hold action must install a waiter");
        };
        scene.update(1.);
        let armature = object_armature(&object).unwrap();
        let clock = armature.inner::<radiance::components::mesh::armature::ArmatureComponent>();
        let endpoint = clock.animation_tick();
        assert_eq!(endpoint, 1.);
        let GlobalFunctionState::Yield(mut resumed) = call(&mut vm, object_ref, missing, 2, 1)
        else {
            panic!("a missing clip must still install a waiter on the retained clock");
        };
        assert_eq!(clock.animation_tick(), endpoint);
        assert!(matches!(
            previous(&mut vm, 0.),
            ContinuationState::Completed
        ));
        assert!(matches!(resumed(&mut vm, 0.), ContinuationState::Loop));
        scene.update(0.125);
        assert!(matches!(resumed(&mut vm, 0.), ContinuationState::Loop));
        scene.update(1.);
        assert!(matches!(resumed(&mut vm, 0.), ContinuationState::Loop));
        scene.update(0.);
        assert!(matches!(resumed(&mut vm, 0.), ContinuationState::Completed));
        assert_eq!(clock.animation_tick(), 0.);

        clock.set_renderware_gob_cycles(1);
        let GlobalFunctionState::Yield(mut hidden) = call(&mut vm, object_ref, clip, -1, 1) else {
            panic!("hold action must install a waiter");
        };
        scene.update(0.125);
        for active in [false, true] {
            vm.stack_push(i32::from(active));
            vm.stack_push(object_ref);
            bindings.call_function(&mut vm, visibility);
            scene.update(120.);
            assert_eq!(clock.animation_tick(), 0.125);
            assert!(matches!(hidden(&mut vm, 120.), ContinuationState::Loop));
        }
        clock.set_renderware_gob_cycles(0);
        vm.stack_push(1_i32);
        vm.stack_push(object_ref);
        bindings.call_function(&mut vm, visibility);
        assert_eq!(clock.animation_tick(), 0.);
        assert!(matches!(hidden(&mut vm, 0.), ContinuationState::Loop));

        clock.set_renderware_gob_cycles(-1);
        for (count, polls) in [(-1_i32, 1), (1, 2), (2, 3)] {
            object.set_enabled(true);
            assert!(matches!(
                call(&mut vm, object_ref, clip, 0, 0),
                GlobalFunctionState::Completed
            ));
            scene.update(1.);
            assert_eq!(clock.animation_tick(), 0.);
            let mut wait = match call(&mut vm, object_ref, clip, count, i32::from(count == 1)) {
                GlobalFunctionState::Yield(wait) if count == 1 => Some(wait),
                GlobalFunctionState::Completed if count != 1 => None,
                _ => panic!("unexpected waiter for count {count}"),
            };
            object.set_enabled(false);
            for poll in 1..=polls {
                vm.vm_context.poll_retained_object_cycle_tasks();
                assert_eq!(Pal4VmContext::object_act_completed(&object), poll == polls);
                if let Some(wait) = &mut wait {
                    assert_eq!(
                        matches!(wait(&mut vm, 0.), ContinuationState::Completed),
                        poll == polls
                    );
                }
            }
            assert_eq!(clock.animation_tick(), if count == -1 { 1. } else { 0. });
        }

        object.set_enabled(true);
        call(&mut vm, object_ref, clip, 0, 0);
        scene.update(1.);
        call(&mut vm, object_ref, clip, -1, 0);
        scene.update(0.125);
        vm.vm_context.poll_retained_object_cycle_tasks();
        assert_eq!(clock.animation_tick(), 0.125);
        assert!(!Pal4VmContext::object_act_completed(&object));

        let GlobalFunctionState::Yield(mut removed) = call(&mut vm, object_ref, clip, 1, 1) else {
            panic!("finite action must install a waiter");
        };
        assert!(matches!(hidden(&mut vm, 0.), ContinuationState::Completed));
        object.set_enabled(false);
        scene.remove_entity(&object);
        assert!(matches!(removed(&mut vm, 0.), ContinuationState::Completed));
    }

    #[test]
    #[ignore = "requires original M13 field and script assets; set PAL4_ASSET_ROOT"]
    fn stock_m13_key_callback_observes_visibility_at_execution() {
        use super::*;
        use crate::openpal4::combat::BattleOutcome;

        struct NoInput;
        impl InputEngine for NoInput {
            fn get_key_state(&self, _: radiance::input::Key) -> radiance::input::KeyState {
                Default::default()
            }
            fn get_axis_state(&self, _: radiance::input::Axis) -> radiance::input::AxisState {
                Default::default()
            }
        }

        for (key, result, succeeds) in [
            ("key01", None, false),
            ("key01", Some(BattleOutcome::Fled), false),
            ("key01", Some(BattleOutcome::Victory), true),
            ("key02", None, false),
            ("key02", Some(BattleOutcome::Victory), true),
        ] {
            let input = Rc::new(RefCell::new(NoInput));
            let mut vm = stock_test_vm(Rc::new(UiManager::new_headless()), input.clone());
            let mut scene = Pal4Scene::load_staged(
                &vm.vm_context.loader,
                input,
                "M13",
                "1",
                "",
                None,
                [false; 3],
            )
            .unwrap();
            let module = scene.module.clone().unwrap();
            scene.set_script_monster_visible(key, true, true);
            assert!(scene.enable_object("flag", true).is_some());
            assert!(scene.object_active("flag"));
            assert!(scene.enable_object("calculagraphTheOne", true).is_some());
            assert!(scene.object_active("calculagraphTheOne"));
            if let Some(result) = result {
                scene.apply_encounter_result(key, result);
            }
            *vm.vm_context.scene.borrow_mut() = scene;
            vm.vm_context.set_fast_forward(true);
            vm.set_function_by_name2(module, "func7003");

            for _ in 0..128 {
                vm.execute(0.1);
                if vm.is_idle() || !vm.vm_context.scene.borrow().object_active("flag") {
                    break;
                }
            }

            let scene = vm.vm_context.scene.borrow();
            assert!(
                !scene.object_active("calculagraphTheOne"),
                "{key} {result:?}"
            );
            assert_eq!(scene.object_active("flag"), !succeeds, "{key} {result:?}");
            if !succeeds {
                assert!(vm.is_idle(), "{key} {result:?}");
            }
        }
    }

    #[test]
    #[ignore = "requires original PAL4 world map script; set PAL4_ASSET_ROOT"]
    fn world_map_click_runs_the_stock_m13_destination_tail_before_returning() {
        use radiance::input::{Axis, AxisState, Key, KeyState};
        use std::sync::Arc;

        struct NoInput;
        impl InputEngine for NoInput {
            fn get_key_state(&self, _: Key) -> KeyState {
                KeyState::default()
            }
            fn get_axis_state(&self, _: Axis) -> AxisState {
                AxisState::default()
            }
        }

        let mut vm = stock_test_vm(
            Rc::new(UiManager::new_headless()),
            Rc::new(RefCell::new(NoInput)),
        );
        vm.g.borrow_mut().restore_globals(&[141000]);
        let fixture = vm.vm_context.loader.load_script_module("M13").unwrap();
        let mut caller = fixture.borrow().module_loading.clone();
        caller.name = "world_map_fixture".into();
        caller.inst = [97u32, (-310i32) as u32, 108]
            .into_iter()
            .flat_map(u32::to_le_bytes)
            .chain([13u8, 0, 0, 0, 0, 0])
            .collect();
        let index = fixture.borrow().functions.len();
        fixture.borrow_mut().functions.push(Arc::new(caller));
        vm.set_function(fixture.clone(), index);
        vm.execute(0.);
        assert!(vm.vm_context.session().world_map_open());
        assert_eq!(
            vm.current_function_name().as_deref(),
            Some("world_map_fixture")
        );
        vm.vm_context
            .session()
            .buffer_world_map_callback("missing".into());
        vm.execute(0.016);
        assert!(vm.vm_context.session().world_map_open());
        assert!(!vm.vm_context.session().has_pending_scene_load());
        vm.vm_context
            .session()
            .buffer_world_map_callback("M13".into());
        let request = (0..128)
            .find_map(|_| {
                vm.execute(0.016);
                vm.vm_context.session().take_pending_scene_load()
            })
            .expect("stock M13 callback should submit giArenaLoad");
        assert!(!vm.vm_context.session().world_map_open());
        assert_eq!(vm.current_function_name().as_deref(), Some("M13"));
        assert_eq!(request.scene, "M13");
        assert_eq!(request.block, "1");
        assert!(request.sub_block.is_empty() && request.wait_for_arena_ready && !request.silent);
        assert_eq!(vm.vm_context.get_player_pos(-1).norm2(), 0.);
        let leader = vm.vm_context.leader();
        let actor = vm
            .vm_context
            .loader
            .load_actor("world-map fixture player", "101", None)
            .unwrap();
        {
            let mut scene = vm.vm_context.scene.borrow_mut();
            scene.module = Some(fixture);
            scene.set_waiting_for_arena_ready(true);
            scene.replace_player_for_test(leader, actor);
        }
        vm.vm_context
            .session_mut()
            .state_mut()
            .set_player_locked(true);
        vm.vm_context.session().note_deferred_load_finished(true);
        for _ in 0..128 {
            vm.execute(0.016);
            if vm.current_function_name().as_deref() == Some("world_map_fixture") || vm.is_idle() {
                break;
            }
        }
        let p = vm.vm_context.get_player_pos(-1);
        assert_eq!([p.x, p.y, p.z], [-1995., -182., 4668.]);
        assert!(!vm.vm_context.scene.borrow().waiting_for_arena_ready);
        assert!(!vm.vm_context.session().state().player_locked());
        assert_eq!(
            vm.current_function_name().as_deref(),
            Some("world_map_fixture")
        );
        for _ in 0..4 {
            vm.execute(0.);
        }
        assert!(vm.is_idle());
    }

    #[test]
    #[ignore = "requires original PAL4 C07 animation; set PAL4_ASSET_ROOT"]
    fn actor_hold_action_waits_for_a_marker_not_a_pause_or_cycle() {
        use super::*;
        use crate::{
            openpal4::{scene::TAG_NPC, scripting},
            scripting::angelscript::{ContinuationState, GlobalFunctionState},
        };

        let mut vm = headless_stock_test_vm();
        let actor = vm
            .vm_context
            .loader
            .load_actor("MN001", "103", None)
            .unwrap();
        actor.add_tag(TAG_NPC);
        let scene = vm.vm_context.scene.borrow().scene.clone();
        scene.add_entity(actor.clone());
        scene.load();
        let controller = actor_animation_controller(&actor).unwrap();
        let animation = controller.inner::<Pal4ActorAnimationController>();
        let armature = object_armature(&actor).unwrap();
        let hold = vm
            .vm_context
            .loader
            .load_amf("103", "C07")
            .into_iter()
            .find(|event| event.name.eq_ignore_ascii_case("hold"))
            .unwrap()
            .tick;
        let bindings = scripting::create_context();
        let host = bindings
            .functions()
            .iter()
            .position(|binding| binding.name == "giNpcDoAction")
            .unwrap();
        let name = vm.push_object("MN001".into()) as u32;
        let missing = vm.push_object("no-such-clip".into()) as u32;
        let no_hold_clip = vm.push_object("C02".into()) as u32;
        let hold_clip = vm.push_object("C07".into()) as u32;
        let request_hold = |vm: &mut ScriptVm<Pal4VmContext>, clip| {
            for arg in [1, u32::MAX, clip, name] {
                vm.stack_push(arg);
            }
            let GlobalFunctionState::Yield(wait) = bindings.call_function(vm, host) else {
                panic!("a synchronous hold action must install a waiter");
            };
            wait
        };

        animation.play_script_action("C07", 0).unwrap();
        armature.pause();
        let mut wait = request_hold(&mut vm, missing);
        assert!(matches!(wait(&mut vm, 0.), ContinuationState::Loop));
        animation.unhold_standalone_script_action();
        scene.update(hold);
        assert!(matches!(wait(&mut vm, 0.), ContinuationState::Loop));
        assert_eq!(
            armature.animation_state(),
            radiance::components::mesh::skinned_mesh::AnimationState::Playing
        );

        animation.play_script_action("C07", 0).unwrap();
        let mut wait = request_hold(&mut vm, missing);
        scene.update(hold);
        assert!(matches!(wait(&mut vm, 0.), ContinuationState::Completed));
        assert_eq!(
            armature.animation_state(),
            radiance::components::mesh::skinned_mesh::AnimationState::Paused
        );
        animation.unhold_standalone_script_action();
        let mut wait = request_hold(&mut vm, missing);
        assert!(matches!(wait(&mut vm, 0.), ContinuationState::Completed));

        assert!(
            !vm.vm_context
                .loader
                .load_amf("103", "C02")
                .iter()
                .any(|event| event.name.eq_ignore_ascii_case("hold"))
        );
        let mut without_marker = request_hold(&mut vm, no_hold_clip);
        let clock = armature.inner::<radiance::components::mesh::armature::ArmatureComponent>();
        for _ in 0..2 {
            scene.update(clock.animation_length() + 0.01);
            assert_eq!(clock.animation_tick(), 0.);
            assert!(matches!(
                without_marker(&mut vm, 120.),
                ContinuationState::Loop
            ));
        }
        armature.pause();
        assert!(matches!(
            without_marker(&mut vm, 0.),
            ContinuationState::Loop
        ));
        let mut with_marker = request_hold(&mut vm, hold_clip);
        assert!(matches!(
            without_marker(&mut vm, 0.),
            ContinuationState::Completed
        ));
        scene.update(hold);
        assert!(matches!(
            with_marker(&mut vm, 0.),
            ContinuationState::Completed
        ));
    }

    #[test]
    #[ignore = "requires original PAL4 actor 201 and gameplay database; set PAL4_ASSET_ROOT"]
    fn actor_action_miss_uses_the_retained_clip_without_restarting() {
        use super::*;
        use crate::{
            openpal4::{scene::TAG_NPC, scripting},
            scripting::angelscript::{ContinuationState, GlobalFunctionState},
        };

        let mut vm = headless_stock_test_vm();
        let actor = vm
            .vm_context
            .loader
            .load_actor("MN001", "201", None)
            .unwrap();
        actor.add_tag(TAG_NPC);
        let scene = vm.vm_context.scene.borrow().scene.clone();
        scene.add_entity(actor.clone());
        scene.load();
        let leader = vm.vm_context.leader();
        vm.vm_context
            .scene
            .borrow()
            .replace_player_for_test(leader, actor.clone());
        let controller = actor_animation_controller(&actor).unwrap();
        let animation = controller.inner::<Pal4ActorAnimationController>();
        let armature = object_armature(&actor).unwrap();
        let clock = armature.inner::<radiance::components::mesh::armature::ArmatureComponent>();
        let bindings = scripting::create_context();
        let missing = vm.push_object("C03".into()) as u32;
        let valid = vm.push_object("C02".into()) as u32;
        let name = vm.push_object("MN001".into()) as u32;
        for (host, actor_arg) in [
            ("giPlayerDoAction", Some(leader as u32)),
            ("giPlayerCurrentDoAction", None),
            ("giNpcDoAction", Some(name)),
        ] {
            animation.play_script_action("C02", 0).unwrap();
            let duration = clock.animation_length();
            scene.update(duration * 0.5);
            let phase = clock.animation_tick();
            let slot = bindings
                .functions()
                .iter()
                .position(|binding| binding.name == host)
                .unwrap();
            let call = |vm: &mut ScriptVm<Pal4VmContext>, clip, count, sync| {
                for arg in [sync, count, clip].into_iter().chain(actor_arg) {
                    vm.stack_push(arg);
                }
                bindings.call_function(vm, slot)
            };
            let GlobalFunctionState::Yield(mut end) = call(&mut vm, missing, 2, 1) else {
                panic!("{host} must wait on the retained clip");
            };
            assert_eq!(clock.animation_tick(), phase, "{host}");
            for advance in [duration * 0.75, duration * 1.25] {
                scene.update(advance);
                assert!(
                    matches!(end(&mut vm, 0.), ContinuationState::Loop),
                    "{host}"
                );
            }
            scene.update(0.);
            scene.update(0.);
            assert!(
                matches!(end(&mut vm, 0.), ContinuationState::Completed),
                "{host}"
            );
            assert_eq!(animation.current(), Pal4ActorAnimation::Idle, "{host}");

            animation.play_script_action("C02", 0).unwrap();
            scene.update(duration + 0.01);
            assert_eq!(clock.animation_tick(), 0.);
            let GlobalFunctionState::Yield(mut latched) = call(&mut vm, missing, 1, 1) else {
                panic!("{host} must count the retained completion");
            };
            assert!(matches!(latched(&mut vm, 0.), ContinuationState::Loop));
            scene.update(0.);
            assert!(matches!(latched(&mut vm, 0.), ContinuationState::Loop));
            scene.update(0.);
            assert!(matches!(latched(&mut vm, 0.), ContinuationState::Completed));
            assert_eq!(animation.current(), Pal4ActorAnimation::Idle, "{host}");

            for flag in [0_i32, -2] {
                animation.play_script_action("C02", 0).unwrap();
                scene.update(duration * 0.5);
                let phase = clock.animation_tick();
                let GlobalFunctionState::Yield(mut loop_wait) =
                    call(&mut vm, missing, flag as u32, 257)
                else {
                    panic!("{host} must keep waiting on a rejected loop");
                };
                assert_eq!(clock.animation_tick(), phase, "{host}");
                scene.update(duration * 2.);
                assert!(matches!(loop_wait(&mut vm, 120.), ContinuationState::Loop));
                assert!(matches!(
                    call(&mut vm, valid, 1, 256),
                    GlobalFunctionState::Completed
                ));
                assert!(matches!(
                    loop_wait(&mut vm, 0.),
                    ContinuationState::Completed
                ));
            }
        }
    }

    #[test]
    #[ignore = "requires original PAL4 actors and gameplay database; set PAL4_ASSET_ROOT"]
    fn actor_repeat_hosts_start_one_cycle_and_wait_for_the_captured_model() {
        use super::*;
        use crate::{
            openpal4::{scene::TAG_NPC, scripting},
            scripting::angelscript::{ContinuationState, GlobalFunctionState},
        };

        let mut vm = headless_stock_test_vm();
        let actor = vm
            .vm_context
            .loader
            .load_actor("MN001", "103", None)
            .unwrap();
        actor.add_tag(TAG_NPC);
        let scene = vm.vm_context.scene.borrow().scene.clone();
        scene.add_entity(actor.clone());
        scene.load();
        vm.vm_context
            .scene
            .borrow()
            .replace_player_for_test(1, actor.clone());
        let controller = actor_animation_controller(&actor).unwrap();
        let animation = controller.inner::<Pal4ActorAnimationController>();
        let armature = object_armature(&actor).unwrap();
        let armature = armature.inner::<radiance::components::mesh::armature::ArmatureComponent>();
        let hold = vm
            .vm_context
            .loader
            .load_amf("103", "C07")
            .into_iter()
            .find(|event| event.name.eq_ignore_ascii_case("hold"))
            .unwrap()
            .tick;
        let bindings = scripting::create_context();
        let name = vm.push_object(actor.name().into()) as u32;
        for (start_host, end_host, arg) in [
            ("giPlayerDoActionRepeat", "giPlayerEndActionRepeat", 1),
            ("giNpcDoActionRepeat", "giNpcEndActionRepeat", name),
        ] {
            let start_slot = bindings
                .functions()
                .iter()
                .position(|binding| binding.name == start_host)
                .unwrap();
            let clip = vm.push_object("C07".into());
            vm.stack_push(clip as u32);
            vm.stack_push(arg);
            assert!(matches!(
                bindings.call_function(&mut vm, start_slot),
                GlobalFunctionState::Completed
            ));
            scene.update(hold);
            assert_ne!(animation.current(), Pal4ActorAnimation::Idle);
            scene.update(1.);
            assert_ne!(animation.current(), Pal4ActorAnimation::Idle);
            scene.update(0.);
            scene.update(0.);
            assert_eq!(
                animation.current(),
                Pal4ActorAnimation::Idle,
                "{start_host}"
            );

            let missing = vm.push_object("no-such-clip".into());
            for held in [false, true] {
                animation
                    .play_script_action("C07", if held { -1 } else { 0 })
                    .unwrap();
                scene.update(if held { hold } else { hold * 0.5 });
                let phase = armature.animation_tick();
                let state = armature.animation_state();
                vm.stack_push(missing as u32);
                vm.stack_push(arg);
                assert!(matches!(
                    bindings.call_function(&mut vm, start_slot),
                    GlobalFunctionState::Completed
                ));
                assert_eq!(armature.animation_tick(), phase, "{start_host}");
                assert_eq!(armature.animation_state(), state, "{start_host}");
                assert_ne!(animation.current(), Pal4ActorAnimation::Idle);
                scene.update(3.);
                scene.update(0.);
                scene.update(0.);
                if held {
                    assert_eq!(armature.animation_tick(), phase);
                    assert_ne!(animation.current(), Pal4ActorAnimation::Idle);
                } else {
                    assert_eq!(animation.current(), Pal4ActorAnimation::Idle);
                }
            }

            animation.play_script_action("C07", -1).unwrap();
            scene.update(hold);
            let slot = bindings
                .functions()
                .iter()
                .position(|binding| binding.name == end_host)
                .unwrap();
            vm.stack_push(arg);
            let GlobalFunctionState::Yield(mut end) = bindings.call_function(&mut vm, slot) else {
                panic!("{end_host} must wait for the submitted actor");
            };
            for _ in 0..2 {
                assert!(
                    matches!(end(&mut vm, 120.), ContinuationState::Loop),
                    "{end_host}"
                );
            }
            scene.update(1.);
            assert!(
                matches!(end(&mut vm, 0.), ContinuationState::Completed),
                "{end_host}"
            );
            assert_eq!(animation.current(), Pal4ActorAnimation::Idle);
        }
    }

    #[test]
    #[ignore = "requires original PAL4 trade assets; set PAL4_ASSET_ROOT"]
    fn trade_host_waits_through_child_close_and_submits_the_authored_callback() {
        use super::*;
        use crate::{
            openpal4::{object_blend::tests::Factory, scripting},
            scripting::angelscript::{ContinuationState, GlobalFunctionState},
        };
        use radiance::input::{Axis, AxisState, Key, KeyState};
        use radiance_scripting::services::texture_cache::ImguiTextureCache;

        struct NoInput;
        impl InputEngine for NoInput {
            fn get_key_state(&self, _: Key) -> KeyState {
                KeyState::default()
            }

            fn get_axis_state(&self, _: Axis) -> AxisState {
                AxisState::default()
            }
        }

        let mut vm = stock_test_vm(
            Rc::new(UiManager::new_headless()),
            Rc::new(RefCell::new(NoInput)),
        );
        let cache = Rc::new(RefCell::new(ImguiTextureCache::new(Rc::new(
            Factory::default(),
        ))));
        vm.vm_context.session().set_texture_cache(cache);
        let scene = vm.vm_context.loader.load_script_module("Q09").unwrap();
        vm.vm_context.scene.borrow_mut().module = Some(scene.clone());
        let bindings = scripting::create_context();
        let slot = bindings
            .functions()
            .iter()
            .position(|binding| binding.name == "giStartTradeSystem")
            .unwrap();
        for (button, dispatch_task) in [("BtnExit", false), ("BtnTask", true)] {
            let task = vm.push_object("Buiness_Q09_5003".into());
            let shop = vm.push_object("shop005".into());
            vm.stack_push(task as u32);
            vm.stack_push(shop as u32);
            let GlobalFunctionState::WaitNextSlice(mut resume) =
                bindings.call_function(&mut vm, slot)
            else {
                panic!("giStartTradeSystem did not suspend");
            };
            let trade = vm.vm_context.trade.as_mut().unwrap();
            trade.selector_click("BtnBuyProp");
            assert!(trade.selector_click("BtnExit").is_none());
            assert!(matches!(resume(&mut vm, 0.01), ContinuationState::Loop));
            vm.vm_context.trade.as_mut().unwrap().close_child();
            assert!(matches!(resume(&mut vm, 0.01), ContinuationState::Loop));
            let callback = vm.vm_context.trade.as_mut().unwrap().selector_click(button);
            assert_eq!(callback.is_some(), dispatch_task);
            if let Some((module, name)) = callback {
                assert!(Rc::ptr_eq(&module, &scene));
                assert_eq!(name, "Buiness_Q09_5003");
                assert!(vm.start_task_script(module, &name));
            }
            assert_eq!(vm.has_task_scripts(), dispatch_task);
            assert!(matches!(
                resume(&mut vm, 0.01),
                ContinuationState::Completed
            ));
            assert!(vm.vm_context.trade.is_none());
        }
    }

    #[test]
    #[ignore = "requires original PAL4 gameplay database; set PAL4_ASSET_ROOT"]
    fn talk_does_not_replace_an_active_line() {
        use crate::{
            openpal4::scripting,
            scripting::angelscript::{ContinuationState, GlobalFunctionState},
        };

        let mut vm = headless_stock_test_vm();
        vm.vm_context.dialog_box.set_text("First line");
        let bindings = scripting::create_context();
        let slot = bindings
            .functions()
            .iter()
            .position(|binding| binding.name == "giTalk")
            .unwrap();
        let voice = vm.push_object("40000".into());
        let text = vm.push_object("Second line".into());
        vm.stack_push(123_u32);
        vm.stack_push(voice as u32);
        vm.stack_push(text as u32);
        let GlobalFunctionState::Yield(mut wait) = bindings.call_function(&mut vm, slot) else {
            panic!("overlapping Talk should wait for the open line");
        };
        assert_eq!(vm.stack_pop::<u32>(), 123);
        assert_eq!(vm.vm_context.dialog_box.text(), "First line");
        assert!(matches!(wait(&mut vm, 0.), ContinuationState::Loop));
        vm.vm_context.dialog_box.close();
        assert!(matches!(wait(&mut vm, 0.), ContinuationState::Completed));
        assert!(vm.vm_context.dialog_box.text().is_empty());
    }

    #[test]
    #[ignore = "requires original PAL4 gameplay database; set PAL4_ASSET_ROOT"]
    fn talk_wait_only_polls_the_existing_dialog() {
        use crate::{
            openpal4::scripting,
            scripting::angelscript::{ContinuationState, GlobalFunctionState},
        };

        let mut vm = headless_stock_test_vm();
        let bindings = scripting::create_context();
        let slot = bindings
            .functions()
            .iter()
            .position(|binding| binding.name == "giTalkWait")
            .unwrap();
        let GlobalFunctionState::Yield(mut idle_wait) = bindings.call_function(&mut vm, slot)
        else {
            panic!("TalkWait should register a waiter even with no open line");
        };
        assert!(matches!(
            idle_wait(&mut vm, 0.),
            ContinuationState::Completed
        ));
        assert!(!vm.vm_context.dialog_box.is_active());

        vm.vm_context.dialog_box.set_text("Line in progress");
        let GlobalFunctionState::Yield(mut active_wait) = bindings.call_function(&mut vm, slot)
        else {
            panic!("TalkWait should wait for the open line");
        };
        assert!(matches!(active_wait(&mut vm, 0.), ContinuationState::Loop));
        assert_eq!(vm.vm_context.dialog_box.text(), "Line in progress");
        vm.vm_context.dialog_box.close();
        assert!(matches!(
            active_wait(&mut vm, 0.),
            ContinuationState::Completed
        ));
    }

    #[test]
    #[ignore = "requires original PAL4 gameplay database; set PAL4_ASSET_ROOT"]
    fn select_dialog_confirm_starts_on_first_choice_despite_authored_default() {
        use crate::{
            openpal4::scripting,
            scripting::angelscript::{ContinuationState, GlobalFunctionState},
        };
        use radiance::input::{Key, SyntheticInputBridge};

        let vm = RefCell::new(headless_stock_test_vm());
        let ui = vm.borrow().vm_context.ui.clone();
        let input = Rc::new(RefCell::new(SyntheticInputBridge::new(
            vm.borrow().vm_context.input.clone(),
        )));
        vm.borrow_mut().vm_context.input = input.clone();
        {
            let context = ui.imgui_context();
            let mut context = context.context_mut();
            context.io_mut().display_size = [800., 600.];
            context.fonts().build_rgba32_texture();
            context.set_ini_filename(None);
        }
        let bindings = scripting::create_context();
        let [set_default, show] =
            ["giSelectDialogSetDefaultSelect", "giShowSelectDialog"].map(|host| {
                bindings
                    .functions()
                    .iter()
                    .position(|binding| binding.name == host)
                    .unwrap()
            });
        ui.update(0.01, |_| {
            let mut vm = vm.borrow_mut();
            let session = vm.vm_context.session_handle();
            for label in ["first", "second", "third", "fourth"] {
                session.borrow().push_dialog_choice(label.into());
            }
            vm.stack_push(2_i32);
            assert!(matches!(
                bindings.call_function(&mut vm, set_default),
                GlobalFunctionState::Completed
            ));
            let text = vm.push_object("Choose a row".into());
            vm.stack_push(text as i32);
            let GlobalFunctionState::Yield(mut wait) = bindings.call_function(&mut vm, show) else {
                panic!("selection must wait for an explicit choice");
            };
            input.borrow().tap(Key::Space);
            assert!(matches!(wait(&mut vm, 0.01), ContinuationState::Completed));
            assert_eq!(session.borrow().last_select_dialog_choice(), 0);
        });
    }

    #[test]
    #[ignore = "requires original PAL4 gameplay database; set PAL4_ASSET_ROOT"]
    fn common_and_quest_dialog_results_are_independent_and_persistent() {
        use crate::{
            openpal4::scripting,
            scripting::angelscript::{ContinuationState, GlobalFunctionState},
        };

        let vm = RefCell::new(headless_stock_test_vm());
        let ui = vm.borrow().vm_context.ui.clone();
        {
            let context = ui.imgui_context();
            let mut context = context.context_mut();
            context.io_mut().display_size = [800., 600.];
            context.fonts().build_rgba32_texture();
            context.set_ini_filename(None);
        }
        let bindings = scripting::create_context();
        let [common, quest] = ["giShowCommonDialogInSelectMode", "giShowQuestDialog"].map(|host| {
            bindings
                .functions()
                .iter()
                .position(|binding| binding.name == host)
                .unwrap()
        });
        ui.update(0.01, |_| {
            let mut vm = vm.borrow_mut();
            let session = vm.vm_context.session_handle();
            let read = || {
                let session = session.borrow();
                (
                    session.common_dialog_accepted(),
                    session.quest_dialog_accepted(),
                )
            };
            assert_eq!(read(), (false, false));
            for (slot, choice, waiting, answered) in [
                (common, 1, (false, false), (true, false)),
                (quest, 1, (true, false), (true, true)),
                (common, 2, (false, true), (false, true)),
                (quest, 2, (false, false), (false, false)),
            ] {
                if slot == common {
                    vm.stack_push(0.4_f32);
                    vm.stack_push(0.5_f32);
                }
                let text = vm.push_object("Confirm?".into());
                vm.stack_push(text as i32);
                let GlobalFunctionState::Yield(mut wait) = bindings.call_function(&mut vm, slot)
                else {
                    panic!("confirmation must wait for an explicit choice");
                };
                session.borrow().buffer_dialog_choice(choice);
                assert_eq!(read(), waiting);
                assert!(matches!(wait(&mut vm, 0.01), ContinuationState::Completed));
                assert_eq!(read(), answered);
                assert_eq!(read(), answered);
            }
        });
    }

    #[test]
    #[ignore = "requires original PAL4 dialog artwork; set PAL4_ASSET_ROOT"]
    fn common_dialog_hosts_draw_at_the_same_position_for_different_xy() {
        use crate::{
            openpal4::scripting,
            scripting::angelscript::{ContinuationState, GlobalFunctionState},
        };

        let vm = RefCell::new(headless_stock_test_vm());
        let ui = vm.borrow().vm_context.ui.clone();
        assert!(vm.borrow().vm_context.loader.dialog_artwork().is_some());
        {
            let context = ui.imgui_context();
            let mut context = context.context_mut();
            context.io_mut().display_size = [800., 600.];
            context.fonts().build_rgba32_texture();
            context.set_ini_filename(None);
        }
        let bindings = scripting::create_context();
        let positions = |slot, [x, y]: [f32; 2]| {
            let vertices = RefCell::new(Vec::new());
            ui.update(0.01, |_| {
                let mut vm = vm.borrow_mut();
                let text = vm.push_object("Common dialog".into());
                vm.stack_push(y);
                vm.stack_push(x);
                vm.stack_push(text as i32);
                let GlobalFunctionState::Yield(mut wait) = bindings.call_function(&mut vm, slot)
                else {
                    panic!("common dialog must wait");
                };
                assert!(matches!(wait(&mut vm, 0.01), ContinuationState::Loop));
                let positions = unsafe {
                    let buffer = &(*imgui::sys::igGetForegroundDrawList_Nil()).VtxBuffer;
                    assert!(buffer.Size > 0, "dialog must submit visible geometry");
                    std::slice::from_raw_parts(buffer.Data, buffer.Size as usize)
                        .iter()
                        .map(|vertex| [vertex.pos.x, vertex.pos.y])
                        .collect()
                };
                vertices.replace(positions);
            });
            vertices.into_inner()
        };
        for (host, off_center) in [
            ("giShowCommonDialog", [0.25, 0.75]),
            ("giShowCommonDialogInSelectMode", [0.5, 0.4]),
        ] {
            let slot = bindings
                .functions()
                .iter()
                .position(|binding| binding.name == host)
                .unwrap();
            assert!(
                positions(slot, off_center) == positions(slot, [0.5, 0.5]),
                "{host} must draw at the centered position regardless of the script operands"
            );
        }
    }

    #[test]
    #[ignore = "requires original PAL4 dialog artwork, font, and scripts; set PAL4_ASSET_ROOT"]
    fn scripted_common_dialog_sizes_stock_text_and_hits_the_drawn_button() {
        use crate::{
            openpal4::scripting,
            scripting::angelscript::{ContinuationState, GlobalFunctionState, ScriptModule},
        };
        use common::store_ext::StoreExt2;

        let vm = RefCell::new(headless_stock_test_vm());
        let ui = vm.borrow().vm_context.ui.clone();
        let load = |path| {
            vm.borrow()
                .vm_context
                .loader
                .vfs()
                .read_to_end(path)
                .unwrap()
        };
        let m10 = ScriptModule::read_from_buffer(&load("/gamedata/script/M10.csb")).unwrap();
        let m13 = ScriptModule::read_from_buffer(&load("/gamedata/script/M13.csb")).unwrap();
        let q05 = ScriptModule::read_from_buffer(&load("/gamedata/script/Q05.csb")).unwrap();
        let font = load("/gamedata/ui/fonts/SystemBold.ttf");
        let context = ui.imgui_context();
        context.add_native_game_font(&font, 13.);
        context.apply_pending_game_font();
        {
            let mut context = context.context_mut();
            context.io_mut().display_size = [800., 600.];
            context.fonts().build_rgba32_texture();
            context.set_ini_filename(None);
        }
        let bindings = scripting::create_context();
        let [ok, yes_no] = ["giShowCommonDialog", "giShowCommonDialogInSelectMode"].map(|host| {
            bindings
                .functions()
                .iter()
                .position(|binding| binding.name == host)
                .unwrap()
        });
        for (slot, text, lines) in [
            (ok, &m10.strings[300], 1),
            (ok, &m13.strings[459], 2),
            (ok, &m10.strings[304], 2),
            (ok, &m10.strings[306], 1),
            (ok, &m10.strings[307], 3),
            (yes_no, &q05.strings[523], 1),
        ] {
            let wait = RefCell::new(None);
            let x = if slot == ok { 400. } else { 335. };
            for (frame, down) in [false, true, false].into_iter().enumerate() {
                {
                    let mut context = context.context_mut();
                    context.io_mut().add_mouse_pos_event([x, 306.]);
                    context
                        .io_mut()
                        .add_mouse_button_event(imgui::MouseButton::Left, down);
                }
                ui.update(0.01, |_| {
                    let mut vm = vm.borrow_mut();
                    if frame == 0 {
                        let text = vm.push_object(text.clone().into());
                        vm.stack_push(0.4_f32);
                        vm.stack_push(0.5_f32);
                        vm.stack_push(text as i32);
                        let GlobalFunctionState::Yield(continuation) =
                            bindings.call_function(&mut vm, slot)
                        else {
                            panic!("common dialog must open");
                        };
                        wait.replace(Some(continuation));
                    }
                    let result = wait.borrow_mut().as_mut().unwrap()(&mut vm, 0.01);
                    if frame == 2 {
                        assert!(matches!(result, ContinuationState::Completed));
                        if slot == yes_no {
                            assert!(vm.vm_context.session().common_dialog_accepted());
                        }
                        return;
                    }
                    assert!(matches!(result, ContinuationState::Loop));
                    let (left, top, bottom) = unsafe {
                        let buffer = &(*imgui::sys::igGetForegroundDrawList_Nil()).VtxBuffer;
                        assert!(buffer.Size > 0);
                        std::slice::from_raw_parts(buffer.Data, buffer.Size as usize)
                            .iter()
                            .fold((f32::MAX, f32::MAX, f32::MIN), |(left, top, bottom), v| {
                                (left.min(v.pos.x), top.min(v.pos.y), bottom.max(v.pos.y))
                            })
                    };
                    let expected_top = 300. - 17. - (44. + lines as f32 * 15.48828125);
                    assert!((left - 263.5).abs() < 0.001, "left: {left}");
                    assert!((top - expected_top).abs() < 0.001, "{lines} lines: {top}");
                    assert!((bottom - 317.).abs() < 0.001, "bottom: {bottom}");
                });
            }
        }
    }

    #[test]
    #[ignore = "requires original PAL4 gameplay database and portraits; set PAL4_ASSET_ROOT"]
    fn set_portrait_preserves_the_active_line_and_accepts_changes_after_close() {
        use crate::{openpal4::scripting, scripting::angelscript::GlobalFunctionState};

        let mut vm = headless_stock_test_vm();
        let bindings = scripting::create_context();
        let slot = bindings
            .functions()
            .iter()
            .position(|binding| binding.name == "giSetPortrait")
            .unwrap();
        let mut select = |name: &str, left: i32, active: bool, expected_position| {
            if active {
                vm.vm_context.dialog_box.set_text("A line in progress");
            } else {
                vm.vm_context.dialog_box.close();
            }
            let handle = vm.push_object(name.into());
            vm.stack_push(left);
            vm.stack_push(handle as i32);
            assert!(matches!(
                bindings.call_function(&mut vm, slot),
                GlobalFunctionState::Completed
            ));
            assert!(
                vm.vm_context.dialog_box.avatar_position() == expected_position,
                "unexpected portrait position for operand {left:#x}, active={active}"
            );
            vm.vm_context
                .dialog_box
                .avatar()
                .map(|image| image.name.clone())
        };

        use super::AvatarPosition::{Left, Right};

        assert_eq!(select("101A", 1, false, Left).as_deref(), Some("101a"));
        assert_eq!(select("101B", 0, true, Left).as_deref(), Some("101a"));
        assert_eq!(select("101B", 0x100, false, Right).as_deref(), Some("101b"));
        assert_eq!(select("101A", 2, false, Left).as_deref(), Some("101a"));
    }

    #[test]
    #[cfg(target_os = "windows")]
    #[ignore = "requires original PAL4 gameplay database; set PAL4_ASSET_ROOT"]
    fn random_talk_hosts_preserve_the_open_dialog_and_wait_for_acknowledgement() {
        use super::*;
        use crate::{
            openpal4::scripting,
            scripting::angelscript::{ContinuationState, GlobalFunctionState},
        };

        let vm = RefCell::new(headless_npc_vm());
        let ui = vm.borrow().vm_context.ui.clone();
        {
            let context = ui.imgui_context();
            let mut context = context.context_mut();
            context.io_mut().display_size = [800., 600.];
            context.fonts().build_rgba32_texture();
            context.set_ini_filename(None);
        }
        let bindings = scripting::create_context();
        ui.update(0.01, |_| {
            let mut vm = vm.borrow_mut();
            let rng = vm.vm_context.loader.crt_random();
            rng.set_seed_override(Some(1));
            for text in ["first", "selected"] {
                let handle = vm.push_object(text.into());
                vm.stack_push(handle as u32);
                bindings.call_function(&mut vm, 240);
                vm.set_object(handle, "changed source".into());
            }
            let GlobalFunctionState::WaitNextSlice(mut first) =
                bindings.call_function(&mut vm, 241)
            else {
                panic!("random talk must wait for the scenario dialog");
            };
            assert_eq!(vm.vm_context.dialog_snapshot().text, "selected");
            bindings.call_function(&mut vm, 242);
            let handle = vm.push_object("not shown".into());
            vm.stack_push(handle as u32);
            bindings.call_function(&mut vm, 240);
            let GlobalFunctionState::WaitNextSlice(mut busy) = bindings.call_function(&mut vm, 241)
            else {
                panic!("random talk must also wait on an existing scenario dialog");
            };
            assert_eq!((*rng.state() >> 16) & 0x7fff, 18467);
            bindings.call_function(&mut vm, 242);
            assert_eq!(vm.vm_context.dialog_snapshot().text, "selected");
            assert!(matches!(first(&mut vm, 0.01), ContinuationState::Loop));
            assert!(matches!(busy(&mut vm, 0.01), ContinuationState::Loop));
            vm.vm_context.set_fast_forward(true);
            assert!(matches!(first(&mut vm, 0.01), ContinuationState::Completed));
            assert!(matches!(busy(&mut vm, 0.01), ContinuationState::Completed));
            assert!(!vm.vm_context.dialog_snapshot().open);
        });
    }

    #[test]
    #[ignore = "requires original PAL4 gameplay database; set PAL4_ASSET_ROOT"]
    fn script_npc_hide_and_show_detach_scripted_walk() {
        use super::*;
        use crate::openpal4::{scene::TAG_NPC, scripting};
        use radiance::scene::CoreEntity;

        struct NoInput;
        impl InputEngine for NoInput {
            fn get_key_state(&self, _: radiance::input::Key) -> radiance::input::KeyState {
                Default::default()
            }
            fn get_axis_state(&self, _: radiance::input::Axis) -> radiance::input::AxisState {
                Default::default()
            }
        }
        let mut vm = stock_test_vm(
            Rc::new(UiManager::new_headless()),
            Rc::new(RefCell::new(NoInput)),
        );
        let npc = CoreEntity::create("walker".into(), true);
        let other = vm
            .vm_context
            .loader
            .load_actor("other", "101", None)
            .unwrap();
        let controller = actor_animation_controller(&other).unwrap();
        let controller = controller.inner::<Pal4ActorAnimationController>();
        controller.play_script_action("Z02", 0).unwrap();
        for entity in [&npc, &other] {
            entity.add_tag(TAG_NPC);
            vm.vm_context()
                .scene
                .borrow()
                .scene
                .add_entity(entity.clone());
        }
        let bindings = scripting::create_context();
        let visibility = bindings
            .functions()
            .iter()
            .find(|f| f.name == "giSetNpcVisible")
            .unwrap();
        let npc_name = vm.push_object("walker".into()) as u32;
        let target = Vec3::new(100., 10., 0.);
        let armature = object_armature(&other).unwrap();
        let armature = armature.inner::<radiance::components::mesh::armature::ArmatureComponent>();
        vm.vm_context.scene.borrow().scene.load();
        vm.vm_context.scene.borrow().scene.update(0.125);
        let phase = armature.animation_tick();
        assert!(phase > 0.);
        let replaced = vm.vm_context_mut().npc_walk_to("walker", &target).unwrap();
        let walker_done = vm.vm_context_mut().npc_walk_to("walker", &target).unwrap();
        let other_done = vm.vm_context_mut().npc_walk_to("other", &target).unwrap();
        assert_eq!(armature.animation_tick(), phase);
        assert!(replaced.get());
        assert!(!walker_done.get() && !other_done.get());
        let dt = 1. / 60.;
        vm.vm_context_mut().tick_scripted_npc_walks(dt);
        assert_eq!(npc.transform().borrow().position().x, 0.);
        vm.vm_context_mut().tick_scripted_npc_walks(dt);
        let before_hide = npc.transform().borrow().position();
        assert!(before_hide.x > 0.);
        assert!(before_hide.y > 0.);

        vm.stack_push(0u32);
        vm.stack_push(npc_name);
        (visibility.func)("giSetNpcVisible", &mut vm);
        assert!(!npc.enabled() && !npc.visible());
        assert!(!vm.vm_context_mut().npc_moving("walker"));
        assert!(walker_done.get() && !other_done.get());

        vm.stack_push(1u32);
        vm.stack_push(npc_name);
        (visibility.func)("giSetNpcVisible", &mut vm);
        vm.vm_context_mut().tick_scripted_npc_walks(dt);
        assert!(npc.enabled() && npc.visible());
        assert_eq!(
            Vec3::sub(&npc.transform().borrow().position(), &before_hide).norm(),
            0.
        );
        assert!(vm.vm_context_mut().npc_moving("other"));
        assert!(other.transform().borrow().position().x > before_hide.x);
        vm.vm_context_mut().tick_scripted_npc_walks(10.);
        assert_eq!(
            Vec3::sub(&other.transform().borrow().position(), &target).norm(),
            0.
        );
        assert!(vm.vm_context_mut().npc_moving("other"));
        assert!(!other_done.get());
        vm.vm_context_mut().tick_scripted_npc_walks(dt);
        assert!(!vm.vm_context_mut().npc_moving("other"));
        assert!(other_done.get());

        // The floor remains routable without any registered BSP collision meshes.
        let start = Vec3::new(10., 5., 35.);
        let goal = Vec3::new(75., 5., 35.);
        other.set_position(start.x, start.y, start.z);
        {
            let mut scene = vm.vm_context().scene.borrow_mut();
            scene.game_context = Some(Pal4GameContext::create(scene.scene.clone()));
        }
        assert!(vm.vm_context_mut().npc_walk_to("other", &goal).is_none());
        assert!(!vm.vm_context_mut().npc_moving("other"));
        assert_eq!(controller.current(), Pal4ActorAnimation::Idle);
        {
            let mut scene = vm.vm_context().scene.borrow_mut();
            let a = Vec3::new(0., 0., 0.);
            let b = Vec3::new(0., 0., 100.);
            let c = Vec3::new(100., 50., 100.);
            let d = Vec3::new(100., 50., 0.);
            scene.npc_floor = Some(Rc::new(
                NpcFloor::from_triangles(vec![[a, b, c], [a, c, d]]).unwrap(),
            ));
        }
        let detached = vm.vm_context_mut().npc_walk_to("other", &goal).unwrap();
        vm.vm_context_mut().tick_scripted_npc_walks(dt);
        assert!(other.enabled() && other.visible());
        assert!(vm.vm_context_mut().npc_moving("other") && !detached.get());
        let before_show = other.transform().borrow().position();
        let other_name = vm.push_object("other".into()) as u32;
        vm.stack_push(1u32);
        vm.stack_push(other_name);
        (visibility.func)("giSetNpcVisible", &mut vm);
        assert!(other.enabled() && other.visible());
        assert!(detached.get() && !vm.vm_context_mut().npc_moving("other"));
        vm.vm_context_mut().tick_scripted_npc_walks(dt);
        assert_eq!(
            Vec3::sub(&other.transform().borrow().position(), &before_show).norm(),
            0.
        );

        let routed = vm.vm_context_mut().npc_walk_to("other", &goal).unwrap();
        assert!((0..180).any(|_| {
            vm.vm_context_mut().tick_scripted_npc_walks(dt);
            routed.get()
        }));
        let projected = Vec3::new(75., 37.5, 35.);
        assert!(Vec3::sub(&other.transform().borrow().position(), &projected).norm() < 0.001);
        assert_eq!(controller.current(), Pal4ActorAnimation::Idle);
    }

    #[test]
    #[cfg(target_os = "windows")]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn original_q09y_npc_navigation_publishes_script_walk() {
        use super::*;
        use crate::openpal4::{camera_collision::CameraCollision, scripting};
        use common::store_ext::StoreExt2;

        let mut vm = headless_npc_vm();
        let loader = vm.vm_context().loader.clone();
        let bytes = loader
            .vfs()
            .read_to_end("/gamedata/PALWorld/Q09/Q09Y/Q09Y.bsp")
            .unwrap();
        let mut collision = CameraCollision::default();
        for world in fileformats::rwbs::read_bsp(&bytes).unwrap() {
            collision.add_bsp(&world.sector).unwrap();
        }
        assert!(collision.has_npc_bsp());
        let start = Vec3::new(-2325.632, 376.11307, -1858.5635);
        let goal = Vec3::new(-2209.4856, 375.5439, -1801.9387);
        let entity = {
            let mut scene = vm.vm_context().scene.borrow_mut();
            scene.npc_floor = loader
                .load_scene_floor_with_navigation("Q09", "Q09Y")
                .1
                .map(Rc::new);
            assert!(scene.npc_floor.is_some());
            let game = Pal4GameContext::create(scene.scene.clone());
            game.inner::<Pal4GameContext>()
                .set_camera_collision(collision);
            scene.game_context = Some(game);
            scene
                .create_script_npc(&loader, "walker", "261", start)
                .unwrap();
            scene.get_npc("walker").unwrap()
        };
        let bindings = scripting::create_context();
        let walk = bindings
            .functions()
            .iter()
            .find(|f| f.name == "giNpcWalkTo")
            .unwrap();
        let name = vm.push_object("walker".into()) as u32;
        vm.stack_push(0u32);
        vm.stack_push(goal.z);
        vm.stack_push(goal.y);
        vm.stack_push(goal.x);
        vm.stack_push(name);
        (walk.func)("giNpcWalkTo", &mut vm);
        for tick in 1..=176 {
            let vm = vm.vm_context_mut();
            vm.tick_scripted_npc_walks(1. / 60.);
            assert_eq!(vm.npc_moving("walker"), tick < 176, "tick {tick}");
            let expected = match tick {
                1 => start,
                2 => Vec3::new(-2325.0801, 376.42792, -1858.0557),
                175 | 176 => Vec3::new(-2209.4856, 375.54388, -1801.9387),
                _ => continue,
            };
            let position = entity.transform().borrow().position();
            assert!(
                Vec3::sub(&position, &expected).norm() < 0.0005,
                "tick {tick}: {position:?}"
            );
        }
    }

    #[test]
    #[cfg(target_os = "windows")]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn script_wait_releases_on_the_expiring_update() {
        use super::*;
        use crate::{
            openpal4::{platforms::tests::UnrenderedFactory, scripting},
            scripting::angelscript::{ContinuationState, GlobalFunctionState},
        };
        use radiance::{
            application::Platform, audio::SoftwareAudioEngine, input::CoreInputEngine,
            scene::DefaultSceneManager,
        };

        let factory = Rc::new(UnrenderedFactory(false));
        let audio = Rc::new(SoftwareAudioEngine::new_headless(44100));
        let mut platform = Platform::new();
        let input = CoreInputEngine::new(&mut platform);
        let loader = AssetLoader::new(
            factory.clone(),
            audio.clone(),
            input.clone(),
            packfs::init_virtual_fs(&std::env::var("PAL4_ASSET_ROOT").unwrap(), None),
        );
        let mut vm = scripting::create_script_vm(Pal4VmContext::new(
            factory,
            loader,
            ComRc::<ISceneManager>::from_object(DefaultSceneManager::new()),
            Rc::new(UiManager::new(&mut platform)),
            input,
            audio,
            Rc::new(RefCell::new(Pal4Session::new())),
            Rc::new(RefCell::new(Pal4Scene::new_empty())),
            Rc::default(),
            Rc::default(),
        ));
        let bindings = scripting::create_context();
        let binding = bindings
            .functions()
            .iter()
            .find(|f| f.name == "giWait")
            .unwrap();
        for (duration, steps) in [
            (1.5_f64, &[0.5, 0.5, 0.5][..]),
            (1.5, &[1., 0.75][..]),
            (1.50000001, &[1.5, 0.125][..]),
        ] {
            vm.stack_push(duration);
            let GlobalFunctionState::Yield(mut poll) = (binding.func)("giWait", &mut vm) else {
                panic!("giWait did not install a continuation");
            };
            let (last, pending) = steps.split_last().unwrap();
            for &delta in pending {
                assert!(matches!(poll(&mut vm, delta), ContinuationState::Loop));
            }
            assert!(matches!(poll(&mut vm, *last), ContinuationState::Completed));
        }
    }

    #[test]
    fn sky_camera_clip_survives_field_loads_without_leaking_to_another_camera() {
        use super::{ISceneExt, Pal4Scene};
        use crate::openpal4::scene::FieldCameraClip;

        fn clips(scene: &Pal4Scene) -> (f32, f32) {
            let camera = scene.scene.camera();
            (camera.near_clip(), camera.far_clip())
        }

        let mut main = FieldCameraClip::default();
        let mut script = FieldCameraClip::default();
        let mut sky = Pal4Scene::new_empty();
        sky.sky_radius = Some(2000.);
        main.project(&sky);
        assert_eq!(clips(&sky), (5., 4000.));

        let mut next = Pal4Scene::new_empty();
        main.project(&next);
        assert_eq!(clips(&next), (5., 4000.));
        script.project(&next);
        assert_eq!(clips(&next), (5., 45000.));
        next.sky_radius = Some(3000.);
        script.project(&next);
        assert_eq!(clips(&next), (5., 6000.));

        let no_sky = Pal4Scene::new_empty();
        main.project(&no_sky);
        assert_eq!(clips(&no_sky), (5., 4000.));
        FieldCameraClip::default().project(&no_sky);
        assert_eq!(clips(&no_sky), (5., 45000.));
    }

    #[test]
    fn gob_facing_yaw_uses_native_full_direction_and_x_sign() {
        for (xyz, native) in [
            ([0.0, 0.0, 1.0], 0.02797512),
            ([0.0, 0.0, -1.0], 179.97203),
            ([1.0, 0.0, 0.0], 89.99613),
            ([-1.0, 0.0, 0.0], 270.00388),
            ([1.0, 1.0, 1.0], 54.733963),
            ([-1.0, 1.0, 1.0], 305.26605),
            ([0.0, 0.0, 0.0], 89.99613),
        ] {
            let yaw = gob_facing_yaw(Vec3::new(xyz[0], xyz[1], xyz[2]));
            assert!((yaw - native).abs() < 0.0001, "{xyz:?}: {yaw} != {native}");
        }
    }

    #[test]
    fn gob_turn_crosses_zero_at_native_speed() {
        use super::RotatingEntity;
        let entity = radiance::scene::CoreEntity::create("player".into(), true);
        entity
            .transform()
            .borrow_mut()
            .rotate_axis_angle_local(&Vec3::UP, 350_f32.to_radians());
        let mut turn = RotatingEntity::toward_gob(entity.clone(), Vec3::new(1., 1., 1.));
        assert_eq!(turn.tick_yaw_arc(0.1), Some(false));
        assert!((turn.current_deg - 394.1).abs() < 0.0001);
        assert!((super::yaw_from_transform(&entity) - 34.1).abs() < 0.0001);
        assert_eq!(turn.tick_yaw_arc(0.1), Some(true));
        assert!((super::yaw_from_transform(&entity) - 54.733963).abs() < 0.0001);
    }

    #[test]
    fn replaced_yaw_arc_releases_its_wait_without_waiting_for_new_turn() {
        let actor = radiance::scene::CoreEntity::create("player".into(), true);
        let (first, _) = super::RotatingEntity::explicit_yaw_turn(actor.clone(), 90.);
        let second = super::RotatingEntity::toward_gob(actor, Vec3::new(10., 0., 0.));
        let first_done = first.yaw_arc.as_ref().unwrap().done.clone();
        let second_done = second.yaw_arc.as_ref().unwrap().done.clone();
        let mut turns = std::collections::HashMap::from([(0, first)]);
        assert!(!first_done.get());
        drop(turns.insert(0, second));
        assert!(first_done.get());
        assert!(!second_done.get());
        drop(turns.remove(&0));
        assert!(second_done.get());
    }

    #[test]
    fn gob_turn_alignment_completes_without_publishing_yaw() {
        use super::RotatingEntity;
        let entity = radiance::scene::CoreEntity::create("player".into(), true);
        entity
            .transform()
            .borrow_mut()
            .rotate_axis_angle_local(&Vec3::UP, 89.99413_f32.to_radians());
        let before = *entity.transform().borrow().matrix();
        let mut turn = RotatingEntity::toward_gob(entity.clone(), Vec3::new(0., 20., 0.));
        assert_eq!(turn.tick_yaw_arc(0.1), Some(true));
        for row in 0..4 {
            assert_eq!(entity.transform().borrow().matrix()[row], before[row]);
        }
        let mut arc = super::FacingArc::new(269.99613, 89.99613);
        assert!((arc.step(0.1).unwrap().0 - 225.89612).abs() < 0.0001);
    }

    #[test]
    fn actor_facing_turn_publishes_native_steps_before_release() {
        let entity = radiance::scene::CoreEntity::create("player".into(), true);
        let target = gob_facing_yaw(Vec3::new(30., 40., 0.));
        let (mut turn, done) = super::RotatingEntity::facing(entity.clone(), target);
        for (finished, expected) in [(false, 44.1), (false, 88.2), (true, 89.99613)] {
            assert_eq!(turn.tick_facing(0.1), Some(finished));
            assert!((super::yaw_from_transform(&entity) - expected).abs() < 0.0001);
            assert!(!done.get());
        }
        drop(turn);
        assert!(done.get());
    }

    #[test]
    fn actor_facing_no_turn_completes_when_ticked_without_writing_yaw() {
        let entity = radiance::scene::CoreEntity::create("npc".into(), true);
        let (mut turn, done) = super::RotatingEntity::facing(entity.clone(), 0.004);
        assert!(!done.get());
        assert_eq!(turn.tick_facing(0.1), Some(true));
        assert_eq!(super::yaw_from_transform(&entity), 0.);
        drop(turn);
        assert!(done.get());
    }

    #[test]
    #[ignore = "requires original M09 scene assets; set PAL4_ASSET_ROOT"]
    fn npc_reset_dir_turns_to_stock_yaw_without_flattening_the_live_pose() {
        use super::*;

        let mut vm = headless_stock_test_vm();
        let ctx = vm.vm_context_mut();
        let scene = Pal4Scene::load(&ctx.loader, ctx.input.clone(), "M09", "2", "", None).unwrap();
        let actor = scene.get_npc("4001").unwrap();
        *ctx.scene.borrow_mut() = scene;

        let pose = |yaw: f32| {
            let mut transform = Transform::new();
            transform
                .rotate_axis_angle_local(&Vec3::BACK, (-18_f32).to_radians())
                .rotate_axis_angle_local(&Vec3::UP, yaw.to_radians())
                .rotate_axis_angle_local(&Vec3::EAST, 12_f32.to_radians())
                .scale_local(&Vec3::new(2., 3., 4.))
                .set_position(&Vec3::new(10., 20., 30.));
            transform
        };
        actor
            .transform()
            .borrow_mut()
            .set_matrix(*pose(180.).matrix());
        let done = ctx.npc_reset_dir("4001").unwrap();
        let mut turn = ctx
            .rotating_entities
            .borrow_mut()
            .remove(&RotationKey::Npc("4001".into()))
            .unwrap();
        for (finished, expected) in [(false, 224.1), (false, 268.2), (true, 269.)] {
            assert_eq!(turn.tick_yaw_arc(0.1), Some(finished));
            assert!((turn.current_deg - expected).abs() < 0.001);
            assert!(!done.get());
        }
        drop(turn);
        assert!(done.get());
        let matrix = actor.transform();
        for (actual, expected) in matrix
            .borrow()
            .matrix()
            .floats()
            .iter()
            .flatten()
            .zip(pose(269.).matrix().floats().iter().flatten())
        {
            assert!((actual - expected).abs() < 0.001);
        }
    }

    #[test]
    fn target_facing_turns_keep_pitch_roll_and_scale_on_every_poll() {
        use super::*;
        use radiance::scene::CoreEntity;

        let pose = |yaw: f32| {
            let mut transform = Transform::new();
            transform
                .rotate_axis_angle_local(&Vec3::BACK, (-18_f32).to_radians())
                .rotate_axis_angle_local(&Vec3::UP, yaw.to_radians())
                .rotate_axis_angle_local(&Vec3::EAST, 12_f32.to_radians())
                .scale_local(&Vec3::new(2., 3., 4.))
                .set_position(&Vec3::new(10., 20., 30.));
            transform
        };
        for (gob, final_yaw) in [(true, 54.733963), (false, 89.99613)] {
            let actor = CoreEntity::create("actor".into(), true);
            actor
                .transform()
                .borrow_mut()
                .set_matrix(*pose(180.).matrix());
            let mut turn = if gob {
                RotatingEntity::toward_gob(actor.clone(), Vec3::new(1., 1., 1.))
            } else {
                RotatingEntity::facing(actor.clone(), gob_facing_yaw(Vec3::EAST)).0
            };
            for (finished, expected_yaw) in [(false, 135.9), (false, 91.8), (true, final_yaw)] {
                let result = if gob {
                    turn.tick_yaw_arc(0.1)
                } else {
                    turn.tick_facing(0.1)
                };
                assert_eq!(result, Some(finished));
                assert!((turn.current_deg - expected_yaw).abs() < 0.001);
                let transform = actor.transform();
                for (actual, expected) in transform
                    .borrow()
                    .matrix()
                    .floats()
                    .iter()
                    .flatten()
                    .zip(pose(expected_yaw).matrix().floats().iter().flatten())
                {
                    assert!((actual - expected).abs() < 0.001);
                }
            }
        }
    }

    #[test]
    #[ignore = "requires original PAL4 gameplay database; set PAL4_ASSET_ROOT"]
    fn actor_facing_current_player_captures_leader_and_waits_on_source_slot() {
        use super::*;
        use crate::{
            openpal4::scripting,
            scripting::angelscript::{ContinuationState, GlobalFunctionState},
        };

        let mut vm = headless_stock_test_vm();
        vm.vm_context.session.borrow_mut().state_mut().set_leader(2);
        let (actor, leader) = {
            let scene = vm.vm_context.scene.borrow();
            (scene.get_player(0), scene.get_player(2))
        };
        leader.set_position(1., 1., 1.);
        let bindings = scripting::create_context();
        let slot = bindings
            .functions()
            .iter()
            .position(|binding| binding.name == "giPlayerFaceToCurrentPlayer")
            .unwrap();
        let call = |vm: &mut ScriptVm<Pal4VmContext>, source: i32, sync: i32| {
            vm.stack_push(sync);
            vm.stack_push(source);
            bindings.call_function(vm, slot)
        };

        let GlobalFunctionState::Yield(mut wait) = call(&mut vm, 0, 2) else {
            panic!("nonzero low sync byte should wait");
        };
        assert_eq!(yaw_from_transform(&actor), 0.);
        leader.set_position(-1., 0., 0.);
        let mut turn = vm
            .vm_context
            .rotating_entities
            .borrow_mut()
            .remove(&RotationKey::Player(0))
            .unwrap();
        assert_eq!(turn.tick_yaw_arc(0.1), Some(false));
        assert!(matches!(wait(&mut vm, 0.1), ContinuationState::Loop));
        assert_eq!(turn.tick_yaw_arc(0.1), Some(true));
        assert!((yaw_from_transform(&actor) - 54.733963).abs() < 0.001);
        drop(turn);
        assert!(matches!(wait(&mut vm, 0.1), ContinuationState::Completed));

        assert!(matches!(
            call(&mut vm, 2, 256),
            GlobalFunctionState::Completed
        ));
        let turns = vm.vm_context.rotating_entities.borrow();
        let self_turn = turns.get(&RotationKey::Player(2)).unwrap();
        let arc = &self_turn.yaw_arc.as_ref().unwrap().arc;
        assert!((arc.start_deg + arc.delta_deg - 89.99613).abs() < 0.001);
        drop(turns);

        assert!(matches!(
            call(&mut vm, 4, 1),
            GlobalFunctionState::Completed
        ));
        assert_eq!(vm.vm_context.rotating_entities.borrow().len(), 1);
    }

    #[test]
    fn actor_facing_indexed_lookup_selects_the_authored_slot_and_requires_both_actors() {
        use super::{Pal4Scene, indexed_facing_actors};

        let scene = Pal4Scene::new_empty();
        let npc = radiance::scene::CoreEntity::create("4001".into(), true);
        npc.add_tag(crate::openpal4::scene::TAG_NPC);
        scene.scene.add_entity(npc.clone());

        for slot in [0, 2] {
            let (selected, player, target) = indexed_facing_actors(&scene, slot, "4001").unwrap();
            assert_eq!(selected, slot as usize);
            assert_eq!(player.ptr_value(), scene.get_player(selected).ptr_value());
            assert_eq!(target.ptr_value(), npc.ptr_value());
        }
        assert!(indexed_facing_actors(&scene, 0, "unloaded").is_none());
        for slot in [-1, 4] {
            assert!(indexed_facing_actors(&scene, slot, "4001").is_none());
        }
    }

    #[test]
    fn actor_facing_indexed_party_requires_both_authored_slots() {
        use super::{Pal4Scene, indexed_facing_party};

        let scene = Pal4Scene::new_empty();
        let (slot, source, target) = indexed_facing_party(&scene, 0, 2).unwrap();
        assert_eq!(slot, 0);
        assert_eq!(source.ptr_value(), scene.get_player(0).ptr_value());
        assert_eq!(target.ptr_value(), scene.get_player(2).ptr_value());
        for invalid in [-1, 4] {
            assert!(indexed_facing_party(&scene, invalid, 2).is_none());
            assert!(indexed_facing_party(&scene, 0, invalid).is_none());
        }
    }

    #[test]
    fn time_script_consumes_due_interval_even_when_dispatch_is_blocked() {
        let mut script = TimeScript {
            function: "func9001".into(),
            period_sec: 0.25,
            elapsed_sec: 0.,
        };
        assert_eq!(script.advance(0.125, true, true), None);
        assert_eq!(script.advance(0.125, true, true), None);
        assert_eq!(script.advance(0.125, true, false), None);
        assert_eq!(
            script.advance(0.125, true, false).as_deref(),
            Some("func9001")
        );
        for present in [true, false] {
            assert_eq!(
                script.advance(0.25, false, present).as_deref(),
                Some("func9001")
            );
        }
    }

    #[test]
    fn time_script_compares_the_accumulator_before_rounding() {
        let period_sec = 0.25_f32;
        let previous = f32::from_bits(period_sec.to_bits() - 1);
        let mut script = TimeScript {
            function: "test".into(),
            period_sec,
            elapsed_sec: previous,
        };
        assert_eq!(
            script.advance((period_sec - previous) / 2., false, false),
            None
        );
        assert_eq!(script.advance(0., false, false).as_deref(), Some("test"));
    }

    #[test]
    fn camera_circle_uses_byte_sorted_first_records() {
        use super::{CameraDataFile, CameraQueue};
        use fileformats::binrw::BinRead;
        use std::io::Cursor;

        let names: &[&[u8]] = &[b"b", b"a\0", b"B", b"a\0ignored", b"a0", b"\x81"];
        let mut bytes = (names.len() as u32).to_le_bytes().to_vec();
        for &name in names {
            bytes.extend((name.len() as u32).to_le_bytes());
            bytes.extend(name);
            bytes.extend([0; 52]);
            bytes.extend(2_u32.to_le_bytes());
            bytes.extend(2_u32.to_le_bytes());
        }
        let data = CameraDataFile::read(&mut Cursor::new(bytes)).unwrap();
        let circle = CameraQueue::circle(&data).unwrap();
        assert_eq!(circle.pending, [2, 1, 4, 0, 5]);
        assert!(std::ptr::eq(
            data.get_camera_data("a").unwrap(),
            &data.entries()[1]
        ));
    }

    #[test]
    #[cfg(target_os = "windows")]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn new_game_clears_obstacle_status_before_a_block_load() {
        use super::*;
        use crate::openpal4::{
            game_context::Pal4GameContext, obstacle::ObstacleEffectSpec,
            platforms::tests::UnrenderedFactory,
        };
        use radiance::{
            application::Platform, audio::SoftwareAudioEngine, input::CoreInputEngine,
            scene::DefaultSceneManager,
        };

        let root = std::env::var("PAL4_ASSET_ROOT").unwrap();
        let factory = Rc::new(UnrenderedFactory(false));
        let audio = Rc::new(SoftwareAudioEngine::new_headless(44100));
        let mut platform = Platform::new();
        let input = CoreInputEngine::new(&mut platform);
        let loader = AssetLoader::new(
            factory.clone(),
            audio.clone(),
            input.clone(),
            packfs::init_virtual_fs(&root, None),
        );
        let mut scene = Pal4Scene::new_empty();
        let game = Pal4GameContext::create(scene.scene.clone());
        scene.game_context = Some(game.clone());
        let mut ctx = Pal4VmContext::new(
            factory,
            loader,
            ComRc::<ISceneManager>::from_object(DefaultSceneManager::new()),
            Rc::new(UiManager::new(&mut platform)),
            input,
            audio,
            Rc::new(RefCell::new(Pal4Session::new())),
            Rc::new(RefCell::new(scene)),
            Rc::default(),
            Rc::default(),
        );

        let game = game.inner::<Pal4GameContext>();
        game.apply_obstacle_slow(60.);
        assert!(game.scan_obstacle_slow(0.));
        let mut hp = 100;
        ctx.obstacle_damage.trigger(
            ObstacleEffectSpec {
                eff_type: 2,
                eff_time: 60.,
                eff_duration: 0.5,
                eff_hurt: 20.,
            },
            &mut hp,
            100,
        );
        assert!(ctx.obstacle_damage.advance(0.5, &mut hp, 100) > 0);

        ctx.start_new_game().unwrap();

        assert!(!game.scan_obstacle_slow(0.));
        assert_eq!(ctx.obstacle_damage.advance(0.5, &mut hp, 100), 0);
    }

    #[test]
    #[cfg(target_os = "windows")]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn obstacle_world_scan_uses_the_leader_diameter_as_its_strict_height_limit() {
        use super::*;
        use crate::loaders::cegui::imageset::load_imageset_with_atlas;
        use crate::openpal4::{
            comdef::IPal4ObjectComponent, object_component::Pal4ObjectComponent,
            platforms::tests::UnrenderedFactory, scene::WorldGob, scripting::create_script_vm,
        };
        use common::store_ext::StoreExt2;
        use fileformats::{
            binrw::BinRead,
            pal4::gob::{
                GobFile, GobObjectType, GobObstacleProperty as Obstacle, GobProperty,
                GobPropertyF32, GobPropertyI32,
            },
        };
        use radiance::{
            application::Platform,
            audio::{Codec, SoftwareAudioEngine},
            comdef::IComponent,
            components::audio::{AudioNodeConfig, AudioSourceComponent},
            input::CoreInputEngine,
            scene::{CoreEntity, DefaultSceneManager},
        };
        use radiance_scripting::services::{
            texture_cache::ImguiTextureCache,
            ui_host_recording::{RecordingUiHost, UiCall},
        };

        let root = std::env::var("PAL4_ASSET_ROOT").unwrap();
        let vfs = packfs::init_virtual_fs(&root, None);
        let (font_atlas, font_png) =
            load_imageset_with_atlas(&vfs, "/gamedata/ui/fonts/RoleHpDec.imageset").unwrap();
        let font_image = image::load_from_memory(&font_png).unwrap().to_rgba8();
        let gob = GobFile::read(&mut std::io::Cursor::new(
            vfs.read_to_end("/gamedata/scenedata/M17/1/GameObjs.gob")
                .unwrap(),
        ))
        .unwrap();
        let mut entry = gob
            .entries
            .into_iter()
            .find(|entry| entry.name.to_string().unwrap() == "cookie01_2")
            .unwrap();
        entry.active = 1;
        entry.trigger_distance = 50.;
        entry.parameters = vec![
            GobProperty::GobPropertyF32(GobPropertyF32 {
                ty: 2,
                name: Obstacle::THRUST.into(),
                value: 2.,
            }),
            GobProperty::GobPropertyI32(GobPropertyI32 {
                ty: 1,
                name: Obstacle::EFF_TYPE.into(),
                value: 1,
            }),
            GobProperty::GobPropertyF32(GobPropertyF32 {
                ty: 2,
                name: Obstacle::EFF_HURT.into(),
                value: 10.,
            }),
        ];

        let entity = CoreEntity::create("obstacle".into(), true);
        let component =
            Pal4ObjectComponent::create(entry, GobObjectType::OBSTACLE, Mat44::new_identity());
        entity.add_component(
            IPal4ObjectComponent::uuid(),
            component.query_interface::<IComponent>().unwrap(),
        );
        let mut scene = Pal4Scene::new_empty();
        scene.player_interaction_diameters[0] = 80.;
        let player = scene.get_player(0);
        scene
            .world_gobs
            .insert((b"obstacle".to_vec(), 0), WorldGob::Object(entity));

        let factory = Rc::new(UnrenderedFactory(false));
        let audio = Rc::new(SoftwareAudioEngine::new_headless(44100));
        let mut platform = Platform::new();
        let input = CoreInputEngine::new(&mut platform);
        let loader = AssetLoader::new(factory.clone(), audio.clone(), input.clone(), vfs);
        let metadata = scene.get_player_metadata(0);
        loader
            .load_actor("leader", metadata.actor_name(), None)
            .unwrap();
        let (_, bounds) = loader.actor_local_bounds(metadata.actor_name()).unwrap();
        scene
            .scene
            .camera_mut()
            .transform_mut()
            .set_position(&Vec3::new(10., 79.999 + bounds.y + 20., 100.));
        let session = Rc::new(RefCell::new(Pal4Session::new()));
        session
            .borrow()
            .set_texture_cache(Rc::new(RefCell::new(ImguiTextureCache::new(
                factory.clone(),
            ))));
        let mut observed_hp = Vec::new();
        for name in ["a-probe", "z-probe"] {
            let value = Rc::new(Cell::new(0));
            let (output, session) = (value.clone(), session.clone());
            let observer = CoreEntity::create(name.into(), true);
            let sound = AudioSourceComponent::create_scheduled(
                observer.clone(),
                audio.clone(),
                None,
                Codec::Wav,
                AudioNodeConfig::default(),
                move |_, _, _| {
                    output.set(session.borrow().state().player(0).unwrap().hp);
                    None
                },
            );
            scene.world_gobs.insert(
                (name.as_bytes().to_vec(), 0),
                WorldGob::Sound(observer, sound),
            );
            observed_hp.push(value);
        }
        let ctx = Pal4VmContext::new(
            factory,
            loader,
            ComRc::<ISceneManager>::from_object(DefaultSceneManager::new()),
            Rc::new(UiManager::new(&mut platform)),
            input,
            audio,
            session.clone(),
            Rc::new(RefCell::new(scene)),
            Rc::default(),
            Rc::default(),
        );
        let mut vm = create_script_vm(ctx);
        {
            let mut session = session.borrow_mut();
            let state = session.state_mut();
            state.set_player_locked(false);
            let leader = state.player_mut(0);
            leader.hp = 10;
            leader.max_hp = 200;
        }
        let camera_input = Rc::new(Cell::new(false));
        session.borrow().bind_camera_input(&camera_input);
        for (height, camera_owned, expected_hp) in [
            (80., false, 10),
            (-80., false, 10),
            (79.999, true, 10),
            (79.999, false, 1),
        ] {
            camera_input.set(camera_owned);
            player
                .transform()
                .borrow_mut()
                .set_position(&Vec3::new(10., height, 0.));
            vm.tick_world_gobs(0., 0., 0., false);
            assert_eq!(session.borrow().state().player(0).unwrap().hp, expected_hp);
            assert_eq!(observed_hp[0].get(), 10);
            assert_eq!(
                observed_hp[1].get(),
                expected_hp,
                "damage is visible at the next GOB"
            );
            let labels = &vm.vm_context().obstacle_damage_labels;
            if expected_hp == 1 {
                assert_eq!(labels.len(), 1);
                assert_eq!(labels[0].damage, 20);
                assert_eq!(labels[0].anchor, [0.5, 0.5]);
            } else {
                assert!(labels.is_empty());
            }
        }
        player
            .transform()
            .borrow_mut()
            .set_position(&Vec3::new(0., 0., 0.));
        vm.tick_world_gobs(0., 0.125, 0., false);
        let labels = &vm.vm_context().obstacle_damage_labels;
        assert_eq!(labels.len(), 1);
        assert_eq!(labels[0].anchor, [0.5, 0.5]);
        assert_eq!(labels[0].rise, 10.);

        let (recorder, ui) = RecordingUiHost::create();
        recorder.set_display_size(800, 600);
        vm.vm_context().draw_obstacle_damage_labels(&ui);
        {
            let calls = recorder.calls.borrow();
            assert_eq!(calls.len(), 3);
            for ((call, glyph), left) in calls
                .iter()
                .zip(["-", "2", "0"])
                .zip([353.6875, 384.5625, 415.4375])
            {
                let UiCall::TintedImageRect {
                    rect, uv, color, ..
                } = call
                else {
                    panic!("expected an atlas glyph, got {call:?}");
                };
                let bounds = &font_atlas.images[glyph];
                assert_eq!((uv[0] * font_image.width() as f32).floor() as u32, bounds.x);
                assert_eq!(
                    (uv[1] * font_image.height() as f32).floor() as u32,
                    bounds.y
                );
                assert_eq!(*rect, [left, 269.6875, left + 30.875, 310.3125]);
                assert_eq!(*color, [1.; 4]);
            }
        }
        vm.tick_world_gobs(0., 0.375, 0., false);
        recorder.calls.borrow_mut().clear();
        vm.vm_context().draw_obstacle_damage_labels(&ui);
        assert!(recorder.calls.borrow().is_empty());
    }

    #[test]
    #[cfg(target_os = "windows")]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn obstacle_warning_follows_locked_launcher_and_releases_only_after_unlock() {
        use super::*;
        use crate::openpal4::{
            comdef::IPal4ObjectComponent,
            object_component::Pal4ObjectComponent,
            scene::{WorldGob, object_component},
            scripting::create_script_vm,
            world_effect::{gob_effect_frame, tests::Factory},
        };
        use common::store_ext::StoreExt2;
        use fileformats::{binrw::BinRead, pal4::gob::GobFile};
        use radiance::{
            application::Platform,
            audio::SoftwareAudioEngine,
            comdef::IComponent,
            input::CoreInputEngine,
            scene::{CoreEntity, DefaultSceneManager},
        };

        let root = std::env::var("PAL4_ASSET_ROOT").unwrap();
        let vfs = packfs::init_virtual_fs(&root, None);
        let gob = GobFile::read(&mut std::io::Cursor::new(
            vfs.read_to_end("/gamedata/scenedata/M17/1/GameObjs.gob")
                .unwrap(),
        ))
        .unwrap();
        let factory = Rc::new(Factory::default());
        let audio = Rc::new(SoftwareAudioEngine::new_headless(44100));
        let mut platform = Platform::new();
        let input = CoreInputEngine::new(&mut platform);
        let loader = AssetLoader::new(factory.clone(), audio.clone(), input.clone(), vfs);
        let mut scene = Pal4Scene::new_empty();
        let mut add_obstacle = |name: &str, enabled| {
            let (index, entry) = gob
                .entries
                .iter()
                .enumerate()
                .find(|(_, entry)| entry.name.to_string().unwrap() == name)
                .unwrap();
            let entity = CoreEntity::create(name.into(), true);
            let component = Pal4ObjectComponent::create(
                entry.clone(),
                gob.header.object_types[index],
                Mat44::new_identity(),
            );
            component
                .inner::<Pal4ObjectComponent>()
                .obstacle
                .as_ref()
                .unwrap()
                .borrow_mut()
                .sample_launch_interval(&loader.crt_random());
            entity.add_component(
                IPal4ObjectComponent::uuid(),
                component.query_interface::<IComponent>().unwrap(),
            );
            entity.add_tag(crate::openpal4::scene::TAG_OBJECT);
            entity.set_enabled(enabled);
            scene.scene.add_entity(entity.clone());
            if enabled {
                // Keep the target discoverable without ticking its rendered trail.
                scene.world_gobs.insert(
                    (name.as_bytes().to_vec(), index),
                    WorldGob::Object(entity.clone()),
                );
            }
            entity
        };
        let launcher = add_obstacle("cookie01_1", true);
        let projectile = add_obstacle("cookie01_2", false);
        let origin = Vec3::new(10., 20., 30.);
        launcher.transform().borrow_mut().set_position(&origin);
        let mut ctx = Pal4VmContext::new(
            factory,
            loader,
            ComRc::<ISceneManager>::from_object(DefaultSceneManager::new()),
            Rc::new(UiManager::new(&mut platform)),
            input,
            audio,
            Rc::new(RefCell::new(Pal4Session::new())),
            Rc::new(RefCell::new(scene)),
            Rc::default(),
            Rc::default(),
        );
        ctx.lock_player(true);
        let mut vm = create_script_vm(ctx);

        vm.tick_world_gobs(1000., 1000., 1000., true);
        assert!(!projectile.enabled());
        vm.vm_context_mut().lock_player(false);
        let camera_input = Rc::new(Cell::new(true));
        vm.vm_context().session().bind_camera_input(&camera_input);
        vm.tick_world_gobs(1000., 1000., 1000., false);
        assert!(!projectile.enabled());
        camera_input.set(false);
        vm.tick_world_gobs(1000., 0., 0., false);
        let tag = format!("obstacle-launch:{:p}", launcher.ptr_value());
        vm.vm_context_mut().lock_player(true);
        let component = object_component(&launcher).unwrap();
        let obstacle = component
            .inner::<Pal4ObjectComponent>()
            .obstacle
            .as_ref()
            .unwrap();
        assert!(
            obstacle
                .borrow_mut()
                .start(&launcher, &vm.vm_context().loader.crt_random())
        );
        vm.tick_world_gobs(1. / 60., 0., 0., true);
        let start = launcher.transform().borrow().position();
        for _ in 0..15 {
            vm.tick_world_gobs(1. / 60., 0., 0., true);
        }
        let position = launcher.transform().borrow().position();
        assert!(Vec3::sub(&position, &start).norm() > 1.);
        let scene = vm.vm_context().scene.clone();
        let frame = scene.borrow().test_field_effect_frame(&tag).unwrap();
        assert_eq!(frame.floats(), gob_effect_frame(&launcher).floats());
        assert!(!projectile.enabled());

        for _ in 0..180 {
            vm.vm_context_mut().tick_world_effects(1. / 60.);
        }
        assert!(scene.borrow().test_field_effect_frame(&tag).is_none());
        vm.tick_world_gobs(0., 0., 0., true);
        assert!(
            !projectile.enabled(),
            "a retired warning cannot release while locked"
        );
        vm.vm_context_mut().lock_player(false);
        vm.tick_world_gobs(0., 0., 0., false);
        assert!(projectile.enabled());
        let origin = launcher.transform().borrow().position();
        let position = projectile.transform().borrow().position();
        assert_eq!(
            (position.x, position.y, position.z),
            (origin.x, origin.y, origin.z)
        );
    }

    #[test]
    #[cfg(target_os = "windows")]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn camera_queue_replacement_preserves_standalone_mechanism_ownership() {
        use super::*;
        use crate::openpal4::{
            comdef::IPal4ObjectComponent, object_component::Pal4ObjectComponent,
            platforms::tests::UnrenderedFactory, scene::WorldGob, scripting::create_script_vm,
        };
        use common::store_ext::StoreExt2;
        use fileformats::{
            binrw::BinRead,
            pal4::gob::{
                GobFile, GobObjectType, GobObstacleProperty as Obstacle, GobProperty,
                GobPropertyF32, GobPropertyI32,
            },
        };
        use radiance::{
            application::Platform,
            audio::SoftwareAudioEngine,
            comdef::IComponent,
            input::{Axis, AxisState, Key, KeyState},
            scene::{CoreEntity, DefaultSceneManager},
        };

        struct UnusedInput;
        impl InputEngine for UnusedInput {
            fn get_key_state(&self, _: Key) -> KeyState {
                unreachable!()
            }
            fn get_axis_state(&self, _: Axis) -> AxisState {
                unreachable!()
            }
        }

        let root = std::env::var("PAL4_ASSET_ROOT").unwrap();
        let factory = Rc::new(UnrenderedFactory(false));
        let audio = Rc::new(SoftwareAudioEngine::new_headless(44100));
        let input = Rc::new(RefCell::new(UnusedInput));
        let vfs = packfs::init_virtual_fs(&root, None);
        let gob = GobFile::read(&mut std::io::Cursor::new(
            vfs.read_to_end("/gamedata/scenedata/M08/2/GameObjs.gob")
                .unwrap(),
        ))
        .unwrap();
        let camera_entity = |name: &str| {
            let (index, entry) = gob
                .entries
                .iter()
                .enumerate()
                .find(|(_, entry)| entry.name.to_string().unwrap() == name)
                .unwrap();
            let entity = CoreEntity::create(name.into(), true);
            let component = Pal4ObjectComponent::create(
                entry.clone(),
                gob.header.object_types[index],
                Mat44::new_identity(),
            );
            entity.add_component(
                IPal4ObjectComponent::uuid(),
                component.query_interface::<IComponent>().unwrap(),
            );
            entity
        };
        let controller = camera_entity("camera2");
        let camera1 = camera_entity("camera1");
        let scan = |ctx: Pal4VmContext, dt: f32| {
            let mut vm = create_script_vm(ctx);
            vm.update_world(dt, dt, false);
            vm.vm_context
        };
        let obstacles = GobFile::read(&mut std::io::Cursor::new(
            vfs.read_to_end("/gamedata/scenedata/M17/1/GameObjs.gob")
                .unwrap(),
        ))
        .unwrap();
        let mut obstacle = obstacles
            .entries
            .into_iter()
            .find(|entry| entry.name.to_string().unwrap() == "cookie01_2")
            .unwrap();
        obstacle.active = 1;
        obstacle.trigger_distance = 50.;
        obstacle.parameters = vec![
            GobProperty::GobPropertyF32(GobPropertyF32 {
                ty: 2,
                name: Obstacle::THRUST.into(),
                value: 2.,
            }),
            GobProperty::GobPropertyI32(GobPropertyI32 {
                ty: 1,
                name: Obstacle::EFF_TYPE.into(),
                value: 1,
            }),
        ];
        let settle = |ctx: Pal4VmContext, entity: &ComRc<IEntity>| {
            let mut vm = create_script_vm(ctx);
            assert!(!vm.vm_context.start_object_camera(entity));
            vm.tick_world_gobs(0., 0., 0., false);
            assert!(!vm.vm_context.start_object_camera(entity));
            vm.tick_world_gobs(0., 0., 0., false);
            let component = super::super::scene::object_component(entity).unwrap();
            assert!(
                component
                    .inner::<Pal4ObjectComponent>()
                    .camera
                    .as_ref()
                    .unwrap()
                    .available()
            );
            vm.vm_context
        };
        let loader = AssetLoader::new(factory.clone(), audio.clone(), input.clone(), vfs);
        let mut scene = Pal4Scene::new_empty();
        for (index, entity) in [&camera1, &controller].into_iter().enumerate() {
            scene.world_gobs.insert(
                (entity.name().as_bytes().to_vec(), index),
                WorldGob::Object(entity.clone()),
            );
        }
        let manager = ComRc::<ISceneManager>::from_object(DefaultSceneManager::new());
        scene
            .scene
            .camera_mut()
            .transform_mut()
            .set_position(&Vec3::new(0., 40., 100.))
            .look_at(&Vec3::new(0., 0., 0.));
        manager.push_scene(scene.scene.clone());
        let mut platform = Platform::new();
        let mut ctx = Pal4VmContext::new(
            factory,
            loader,
            manager,
            Rc::new(UiManager::new(&mut platform)),
            input,
            audio,
            Rc::new(RefCell::new(Pal4Session::new())),
            Rc::new(RefCell::new(scene)),
            Rc::default(),
            Rc::default(),
        );
        assert!(!ctx.start_camera_run("missing"));
        ctx.persistent_state_mut()
            .set_scene("M08".into(), "2".into());
        ctx.prepare_camera("viewfloor").unwrap();
        let name = ctx.camera_data.as_ref().unwrap().entries()[0]
            .name()
            .unwrap();
        assert!(ctx.start_camera_run(&name));
        ctx.tick_camera_run(0.);
        let generation = ctx.camera_run_generation;
        assert!(!ctx.start_camera_run("missing"));
        assert_eq!(ctx.camera_run_generation, generation);
        assert!(ctx.camera_running());

        assert!(ctx.prepare_camera("missing").is_err());
        assert!(!ctx.camera_running());
        assert!(ctx.start_camera_run(&name));

        assert!(ctx.start_camera_circle());
        let pose = *ctx.camera_transform().unwrap().matrix();
        ctx.prepare_camera("restoreMode5").unwrap();
        assert!(!ctx.camera_running());
        assert_eq!(
            ctx.camera_transform().unwrap().matrix().floats(),
            pose.floats()
        );
        assert!(!ctx.start_camera_run(&name));

        for circle in [false, true] {
            ctx.prepare_camera("viewfloor").unwrap();
            ctx.persistent_state_mut()
                .set_camera_target(Some(Vec3::new(0., 0., 0.)));
            let preset = i32::from(!circle);
            ctx.session.borrow_mut().select_camera_mode(preset);
            ctx.session.borrow().set_camera_collide_enabled(!circle);
            ctx.session.borrow().set_camera_dist_opt_enabled(circle);
            assert!(ctx.start_object_camera(&controller));
            assert_eq!(ctx.session.borrow().camera_collide_enabled(), !circle);
            assert!(
                ctx.camera_data
                    .as_ref()
                    .unwrap()
                    .get_camera_data(&name)
                    .is_some()
            );
            ctx = scan(ctx, 0.);
            assert!(ctx.object_camera.as_ref().unwrap().auto_seek);
            assert!(ctx.session.borrow().camera_input_blocked());
            assert!(!ctx.session.borrow().camera_collide_enabled());
            assert!(ctx.camera_run.is_none());
            assert!(ctx.camera_running());
            let pose = *ctx.camera_transform().unwrap().matrix();
            ctx = scan(ctx, 0.125);
            assert_eq!(ctx.camera_run.as_ref().unwrap().elapsed, 0.);
            assert_eq!(
                ctx.camera_transform().unwrap().matrix().floats(),
                pose.floats()
            );
            assert!(!ctx.start_camera_run(&name));
            assert!(if circle {
                ctx.start_camera_circle()
            } else {
                ctx.start_camera_run("restoreMode5")
            });
            ctx = scan(ctx, 0.125);
            assert!(ctx.camera_running() && ctx.object_camera_running());
            assert!(ctx.session.borrow().camera_input_blocked());
            assert!(!ctx.session.borrow().camera_collide_enabled());

            if circle {
                ctx.prepare_camera("viewfloor").unwrap();
            } else {
                ctx = scan(ctx, 10.);
                assert!(ctx.camera_running() && ctx.object_camera_running());
            }
            assert!(ctx.session.borrow().camera_input_blocked());
            ctx = scan(ctx, 0.);
            assert!(!ctx.camera_running());
            assert!(!ctx.object_camera_running());
            assert!(!ctx.session.borrow().camera_input_blocked());
            assert_eq!(ctx.persistent_state().camera_mode(), Some(preset));
            assert_eq!(ctx.session.borrow().camera_collide_enabled(), circle);
            assert_eq!(ctx.session.borrow().camera_dist_opt_enabled(), circle);
            let catalog = ctx.camera_data.as_ref().unwrap();
            assert_eq!(catalog.get_camera_data(&name).is_some(), circle);
            assert_eq!(catalog.get_camera_data("restoreMode5").is_some(), !circle);
            ctx = settle(ctx, &controller);
        }

        let controller = camera1;
        for saved_collision in [true, false] {
            ctx.session
                .borrow()
                .set_camera_collide_enabled(saved_collision);
            assert!(ctx.start_object_camera(&controller));
            // These stock controllers autoseek; isolate the restore-only branch.
            ctx.object_camera.as_mut().unwrap().auto_seek = false;
            ctx = scan(ctx, 0.125);
            assert!(!ctx.session.borrow().camera_collide_enabled());
            ctx.session
                .borrow()
                .set_camera_collide_enabled(!saved_collision);
            ctx = scan(ctx, 0.);
            assert_eq!(ctx.camera_run.as_ref().unwrap().elapsed, 0.);
            ctx = scan(ctx, 10.);
            assert!(ctx.camera_run.is_none());
            assert!(ctx.camera_running() && ctx.object_camera_running());
            assert!(ctx.session.borrow().camera_input_blocked());
            ctx = scan(ctx, 0.);
            assert!(!ctx.camera_running());
            assert!(!ctx.object_camera_running());
            assert_eq!(
                ctx.session.borrow().camera_collide_enabled(),
                saved_collision
            );
            ctx = settle(ctx, &controller);
        }

        let early = "a-obstacle";
        let late = "z-obstacle";
        {
            let mut scene = ctx.scene.borrow_mut();
            scene.player_interaction_diameters[0] = 80.;
            scene
                .get_player(0)
                .transform()
                .borrow_mut()
                .set_position(&Vec3::new(10., 0., 0.));
            for (name, hurt) in [(early, 25.), (late, 50.)] {
                let entity = CoreEntity::create(name.into(), true);
                let mut entry = obstacle.clone();
                entry
                    .parameters
                    .push(GobProperty::GobPropertyF32(GobPropertyF32 {
                        ty: 2,
                        name: Obstacle::EFF_HURT.into(),
                        value: hurt,
                    }));
                let component = Pal4ObjectComponent::create(
                    entry,
                    GobObjectType::OBSTACLE,
                    Mat44::new_identity(),
                );
                entity.add_component(
                    IPal4ObjectComponent::uuid(),
                    component.query_interface::<IComponent>().unwrap(),
                );
                scene
                    .world_gobs
                    .insert((name.as_bytes().to_vec(), 0), WorldGob::Object(entity));
            }
        }
        {
            let mut state = ctx.persistent_state_mut();
            state.set_player_locked(false);
            let leader = state.player_mut(0);
            leader.hp = 10;
            leader.max_hp = 10;
        }
        ctx.seek_camera_to(ctx.leader_pos());
        assert!(ctx.start_object_camera(&controller));
        ctx = scan(ctx, 0.);
        assert_eq!(ctx.persistent_state().player(0).unwrap().hp, 8);
        assert!(!ctx.is_player_locked());
        ctx.time_script = Some(TimeScript {
            function: "periodic".into(),
            period_sec: 0.25,
            elapsed_sec: 0.,
        });
        assert!(ctx.poll_time_script(0.25, true).is_none());
        assert!(ctx.poll_time_script(0., false).is_none());
        assert_eq!(
            ctx.poll_time_script(0.25, false).as_deref(),
            Some("periodic")
        );

        let module = ctx.loader.load_script_module("script").unwrap();
        let function = module.borrow().functions[0].name.clone();
        let mut vm = create_script_vm(ctx);
        assert!(vm.start_gob_task_script(module.clone(), &function, true));
        assert!(!vm.task_script_running(&module, &function));
        assert!(vm.start_gob_task_script(module.clone(), &function, false));
        assert!(vm.task_script_running(&module, &function));
        ctx = vm.vm_context;

        ctx = scan(ctx, 10.);
        assert_eq!(ctx.camera_run.as_ref().unwrap().elapsed, 0.);
        assert_eq!(ctx.persistent_state().player(0).unwrap().hp, 8);
        ctx = scan(ctx, 10.);
        assert_eq!(ctx.persistent_state().player(0).unwrap().hp, 8);
        ctx = scan(ctx, 0.);
        assert!(!ctx.object_camera_running());
        assert_eq!(ctx.persistent_state().player(0).unwrap().hp, 4);
        assert_eq!(
            ctx.poll_time_script(0.25, true).as_deref(),
            Some("periodic")
        );
        let mut vm = create_script_vm(ctx);
        assert!(vm.start_gob_task_script(module.clone(), &function, true));
        assert!(vm.task_script_running(&module, &function));
        ctx = vm.vm_context;
        {
            let mut scene = ctx.scene.borrow_mut();
            for name in [early, late] {
                scene.world_gobs.remove(&(name.as_bytes().to_vec(), 0));
            }
        }
        ctx = settle(ctx, &controller);

        for replace_state in [false, true] {
            ctx.session.borrow_mut().select_camera_mode(1);
            ctx.seek_camera_to(ctx.leader_pos());
            ctx.session.borrow().set_camera_collide_enabled(true);
            assert!(ctx.start_object_camera(&controller));
            ctx = scan(ctx, 0.125);
            let frame = ctx.camera_transform().unwrap();
            if replace_state {
                let state = ctx.persistent_state().clone();
                ctx.set_persistent_state(state);
            }
            ctx.set_camera_transform(&frame);
            assert!(!ctx.object_camera_running());
            assert_eq!(
                ctx.session.borrow().camera_collide_enabled(),
                !replace_state
            );
        }

        ctx.persistent_state_mut()
            .set_scene("M01".into(), "1".into());
        ctx.prepare_camera("MC002").unwrap();
        let target = |name| {
            ctx.camera_data
                .as_ref()
                .unwrap()
                .get_camera_data(name)
                .unwrap()
                .get_look_at()
        };
        let targets = ["001", "002", "003", "004"].map(target);
        let current_target = |ctx: &Pal4VmContext| {
            ctx.persistent_state()
                .camera_target()
                .map(|v| [v.x, v.y, v.z])
        };
        let before = current_target(&ctx);
        assert!(ctx.start_camera_circle());
        assert_eq!(current_target(&ctx), before);
        for (index, (target, duration)) in targets.into_iter().zip([0., 3., 0., 2.]).enumerate() {
            ctx.tick_camera_run(0.125);
            assert_eq!(current_target(&ctx), Some(target));
            assert_eq!(
                ctx.camera_run
                    .as_ref()
                    .map(|run| (run.elapsed, run.duration)),
                (duration > 0.).then_some((0., duration))
            );
            ctx.tick_camera_run(duration);
            assert!(ctx.camera_running());
            assert!(ctx.camera_run.is_none());
            if index < targets.len() - 1 {
                ctx.tick_camera_run(0.);
                assert_eq!(current_target(&ctx), Some(target));
                assert!(ctx.camera_running());
            }
        }
        ctx.tick_camera_run(0.);
        assert!(!ctx.camera_running());
        ctx.persistent_state_mut()
            .set_scene("M08".into(), "2".into());

        use crate::scripting::angelscript::{ContinuationState, GlobalFunctionState};
        let bindings = super::super::scripting::create_context();
        let seek = bindings
            .functions()
            .iter()
            .find(|f| f.name == "giCameraSeekToPlayer")
            .unwrap();
        let mut vm = super::super::scripting::create_script_vm(ctx);
        for syscall in ["giCameraWait", "giCameraRunSingle", "giCameraRunCircle"] {
            vm.vm_context.prepare_camera("viewfloor").unwrap();
            if syscall == "giCameraWait" {
                assert!(vm.vm_context.start_camera_run(&name));
            } else {
                vm.stack_push(2_i32);
                if syscall == "giCameraRunSingle" {
                    let name_index = vm.push_object(name.clone()) as u32;
                    vm.stack_push(name_index);
                }
            }
            let binding = bindings
                .functions()
                .iter()
                .find(|f| f.name == syscall)
                .unwrap();
            let mut wait = match (syscall, (binding.func)(syscall, &mut vm)) {
                ("giCameraRunSingle", GlobalFunctionState::WaitNextSlice(wait)) => wait,
                ("giCameraWait" | "giCameraRunCircle", GlobalFunctionState::Yield(wait)) => wait,
                _ => panic!("{syscall} did not register the expected camera waiter"),
            };
            assert!(matches!(wait(&mut vm, 0.01), ContinuationState::Loop));
            assert!(vm.vm_context.start_camera_run(&name));
            assert!(matches!(wait(&mut vm, 0.01), ContinuationState::Loop));
            vm.vm_context.tick_camera_run(100.);
            assert_eq!(vm.vm_context.camera_run.as_ref().unwrap().elapsed, 0.);
            if syscall == "giCameraWait" {
                vm.vm_context.tick_camera_run(0.125);
                let elapsed = vm.vm_context.camera_run.as_ref().unwrap().elapsed;
                let generation = vm.vm_context.camera_run_generation;
                (seek.func)("giCameraSeekToPlayer", &mut vm);
                let leader = vm.vm_context.leader_pos();
                assert_eq!(
                    current_target(&vm.vm_context),
                    Some([leader.x, leader.y, leader.z])
                );
                assert_eq!(vm.vm_context.camera_run_generation, generation);
                assert_eq!(vm.vm_context.camera_run.as_ref().unwrap().elapsed, elapsed);
            }
            assert!(matches!(wait(&mut vm, 0.01), ContinuationState::Loop));
            vm.vm_context.tick_camera_run(100.);
            assert!(matches!(wait(&mut vm, 0.01), ContinuationState::Loop));
            vm.vm_context.tick_camera_run(0.);
            assert!(matches!(wait(&mut vm, 0.01), ContinuationState::Completed));
        }

        vm.vm_context
            .persistent_state_mut()
            .set_scene("M01".into(), "1".into());
        vm.vm_context.prepare_camera("MC002").unwrap();
        let before = current_target(&vm.vm_context);
        let instant = vm.push_object("001".to_owned()) as u32;
        vm.stack_push(1_i32);
        vm.stack_push(instant);
        let binding = bindings
            .functions()
            .iter()
            .find(|f| f.name == "giCameraRunSingle")
            .unwrap();
        let GlobalFunctionState::WaitNextSlice(mut wait) =
            (binding.func)("giCameraRunSingle", &mut vm)
        else {
            panic!("synchronous instant shot must wait for the camera queue");
        };
        assert_eq!(current_target(&vm.vm_context), before);
        (seek.func)("giCameraSeekToPlayer", &mut vm);
        assert!(matches!(wait(&mut vm, 0.01), ContinuationState::Loop));
        vm.vm_context.tick_camera_run(0.);
        assert_eq!(current_target(&vm.vm_context), Some(targets[0]));
        let expected_eye = Vec3::new(-1177.9624, 171.82162, 1829.3516);
        assert!(Vec3::sub(&vm.vm_context.camera_position(), &expected_eye).norm() < 0.01);
        assert!(matches!(wait(&mut vm, 0.01), ContinuationState::Loop));
        vm.vm_context.tick_camera_run(0.);
        assert!(matches!(wait(&mut vm, 0.01), ContinuationState::Loop));
        vm.vm_context.tick_camera_run(0.);
        assert!(matches!(wait(&mut vm, 0.01), ContinuationState::Completed));

        vm.vm_context
            .persistent_state_mut()
            .set_scene("Q09".into(), "Q09Y".into());
        vm.vm_context.prepare_camera("MC001").unwrap();
        let eye = vm.vm_context.camera_position();
        assert!(vm.vm_context.start_camera_run("010"));
        vm.vm_context.tick_camera_run(0.);
        assert!(Vec3::sub(&vm.vm_context.camera_position(), &eye).norm() < 0.001);
        let target = Vec3::from(current_target(&vm.vm_context).unwrap());
        let offset = Vec3::sub(&target, &eye);
        assert!((offset.norm() - 981.4004).abs() < 0.01);
        assert!(offset.x.abs() < 0.01 && offset.y > 59. && offset.z < -979.);

        vm.vm_context
            .persistent_state_mut()
            .set_scene("M05".into(), "1".into());
        vm.vm_context.prepare_camera("MC001").unwrap();
        let start_eye = Vec3::new(0., 0., -10.);
        let start_target = Vec3::new_zeros();
        let mut frame = Transform::new();
        frame.set_position(&start_eye).look_at(&start_target);
        vm.vm_context.set_camera_transform(&frame);
        vm.vm_context
            .persistent_state_mut()
            .set_camera_target(Some(start_target));
        assert!(vm.vm_context.start_camera_run("003"));
        vm.vm_context.tick_camera_run(1.);
        assert!(Vec3::sub(&vm.vm_context.camera_position(), &start_eye).norm() < 0.001);
        assert_eq!(current_target(&vm.vm_context), Some([0.; 3]));
        let end_eye = Vec3::new(823.40186, 165.17442, 630.9391);
        vm.vm_context.tick_camera_run(2.5);
        let mid_eye = vm.vm_context.camera_position();
        let mid_target = Vec3::from(current_target(&vm.vm_context).unwrap());
        let expected_mid_eye = Vec3::scalar_mul(0.5, &Vec3::add(&start_eye, &end_eye));
        assert!(Vec3::sub(&mid_eye, &expected_mid_eye).norm() < 0.01);
        let mid_offset = Vec3::sub(&mid_target, &mid_eye);
        assert!((mid_offset.norm() - 792.).abs() < 0.01);
        assert!(mid_offset.x < -740. && mid_offset.z > 260.);
        vm.vm_context.adjust_camera_yprd(0., 0., 15., 10., false);
        vm.vm_context.tick_camera_run(0.25);
        assert!((vm.vm_context.camera_euler_deg().z - 15.).abs() < 0.001);
        vm.vm_context.set_camera_mode(2, false);
        vm.vm_context.tick_camera_run(0.25);
        assert!(vm.vm_context.camera_euler_deg().z.abs() < 0.001);
        vm.vm_context.tick_camera_run(2.);
        assert!(Vec3::sub(&vm.vm_context.camera_position(), &end_eye).norm() < 0.01);
        let end_target = Vec3::from(current_target(&vm.vm_context).unwrap());
        let authored_target = Vec3::new(-166.8115, 192.6831, -592.2522);
        assert!(Vec3::sub(&end_target, &authored_target).norm() < 0.03);

        let (matrix, forward) = camera_matrix_from_ypr(30., 20., 15., start_eye);
        frame.set_matrix(matrix);
        vm.vm_context.set_camera_transform(&frame);
        vm.vm_context
            .persistent_state_mut()
            .set_camera_target(Some(Vec3::add(
                &start_eye,
                &Vec3::scalar_mul(10., &forward),
            )));
        assert!(vm.vm_context.start_camera_run("003"));
        vm.vm_context.tick_camera_run(0.);
        assert!(Vec3::sub(&vm.vm_context.camera_position(), &start_eye).norm() < 0.001);
        for (step, (eye, angles, forward)) in [
            (
                expected_mid_eye,
                Vec3::new(13.47422, 302.6503, 15.),
                Vec3::new(-0.73055476, -0.43698257, 0.52472466),
            ),
            (
                end_eye,
                Vec3::new(6.94844, 215.30063, 25.),
                Vec3::new(-0.4688646, -0.3521253, -0.81004554),
            ),
        ]
        .into_iter()
        .enumerate()
        {
            vm.vm_context.tick_camera_run(2.5);
            assert!(Vec3::sub(&vm.vm_context.camera_position(), &eye).norm() < 0.01);
            assert!(Vec3::sub(&vm.vm_context.camera_euler_deg(), &angles).norm() < 0.02);
            let target = Vec3::from(current_target(&vm.vm_context).unwrap());
            assert!(
                Vec3::sub(&Vec3::normalized(&Vec3::sub(&target, &eye)), &forward).norm() < 0.0001
            );
            if step == 0 {
                let elapsed = vm.vm_context.camera_run.as_ref().unwrap().elapsed;
                let before = vm.vm_context.camera_transform().unwrap();
                let leader = vm.vm_context.leader_pos();
                let revision = vm.vm_context.session.borrow().camera_pose_revision();
                (seek.func)("giCameraSeekToPlayer", &mut vm);
                assert_eq!(
                    vm.vm_context.session.borrow().camera_pose_revision(),
                    revision
                );
                let after = vm.vm_context.camera_transform().unwrap();
                let expected_eye = Vec3::add(&leader, &Vec3::sub(&before.position(), &target));
                assert!(Vec3::sub(&after.position(), &expected_eye).norm() < 0.001);
                for row in 0..3 {
                    assert_eq!(after.matrix()[row][..3], before.matrix()[row][..3]);
                }
                assert_eq!(
                    current_target(&vm.vm_context),
                    Some([leader.x, leader.y, leader.z])
                );
                assert_eq!(vm.vm_context.camera_run.as_ref().unwrap().elapsed, elapsed);
                let ctrl_ypr = bindings
                    .functions()
                    .iter()
                    .find(|f| f.name == "giCameraCtrlYPR")
                    .unwrap();
                vm.stack_push(1_i32);
                vm.stack_push(10_f32);
                vm.stack_push(5_f32);
                vm.stack_push(10_f32);
                (ctrl_ypr.func)("giCameraCtrlYPR", &mut vm);
                assert!((vm.vm_context.camera_euler_deg().z - 25.).abs() < 0.001);
                vm.vm_context.tick_camera_run(0.);
                assert!(Vec3::sub(&vm.vm_context.camera_position(), &eye).norm() < 0.01);
                let expected_angles = Vec3::new(angles.x, angles.y, 25.);
                assert!(
                    Vec3::sub(&vm.vm_context.camera_euler_deg(), &expected_angles).norm() < 0.02
                );
                assert_eq!(vm.vm_context.camera_run.as_ref().unwrap().elapsed, elapsed);
            }
        }

        let set_mode = bindings
            .functions()
            .iter()
            .find(|f| f.name == "giCameraSetMode")
            .unwrap();
        let leader_pos = Vec3::new(12., 34., 56.);
        vm.vm_context
            .scene
            .borrow()
            .get_player(0)
            .transform()
            .borrow_mut()
            .set_position(&leader_pos);
        for (prior_mode, requested_mode, auto_seek, expected_target) in [
            (2, 6, 0x100_i32, [0.; 3]),
            (2, -1, 0x101, [12., 34., 56.]),
            (5, 6, 0x100, [12., 34., 56.]),
        ] {
            vm.vm_context
                .set_camera_mode(prior_mode, auto_seek & 1 == 0);
            vm.vm_context
                .persistent_state_mut()
                .set_camera_orbit(0.25, 30., 80.);
            vm.vm_context
                .session_handle()
                .borrow()
                .set_camera_collide_enabled(prior_mode == 2);
            vm.stack_push(auto_seek);
            vm.stack_push(requested_mode);
            (set_mode.func)("giCameraSetMode", &mut vm);
            let state = vm.vm_context.persistent_state();
            assert_eq!(state.camera_mode(), Some(prior_mode));
            assert_eq!(state.camera_follows_player(0), auto_seek & 1 != 0);
            assert_eq!(state.camera_orbit()[1..], [30., 80.]);
            assert_eq!(current_target(&vm.vm_context), Some(expected_target));
            assert_eq!(
                vm.vm_context
                    .session_handle()
                    .borrow()
                    .camera_collide_enabled(),
                prior_mode == 2
            );
        }
    }

    #[test]
    fn instant_camera_frame_preserves_authored_roll_and_clamps_distance() {
        use super::{Vec3, instant_camera_frame};
        use fileformats::pal4::cam::CameraInstantPose;

        let (matrix, target) = instant_camera_frame(
            Vec3::new(-1., -2., -3.),
            CameraInstantPose {
                look_at: [10., 20., 30.],
                pitch_yaw_roll: [0., 0., 90.],
                distance: 1.,
                keep_target: true,
            },
        );
        assert_eq!([target.x, target.y, target.z], [10., 20., 30.]);
        assert_eq!([matrix[0][3], matrix[1][3], matrix[2][3]], [10., 20., 25.]);
        assert!(matrix[0][0].abs() < 0.001 && (matrix[1][0] + 1.).abs() < 0.001);
        assert!((matrix[0][1] + 1.).abs() < 0.001 && matrix[1][1].abs() < 0.001);
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn original_q09y_instant_camera_matches_the_launch_draw_pose() {
        use super::instant_camera_frame;
        use common::store_ext::StoreExt2;
        use fileformats::{binrw::BinRead, pal4::cam::CameraDataFile};

        let vfs = packfs::init_virtual_fs(&std::env::var("PAL4_ASSET_ROOT").unwrap(), None);
        for (bank, track, expected_eye, expected_target) in [
            (
                "MC002",
                "003",
                Vec3::new(-1.502_724_5, 404.291_5, -1098.91),
                [-90.717_7, 344., -1314.2941],
            ),
            (
                "MC001",
                "001",
                Vec3::new(2036.9358, 698.8828, -1311.958),
                [1151033401u32, 1140380985, 3292993528].map(f32::from_bits),
            ),
        ] {
            let file = CameraDataFile::read(&mut std::io::Cursor::new(
                vfs.read_to_end(&format!("/gamedata/scenedata/Q09/Q09Y/{bank}.cam"))
                    .unwrap(),
            ))
            .unwrap();
            let pose = file.get_camera_data(track).unwrap().instant_pose().unwrap();
            assert!(pose.keep_target);
            for previous_eye in [Vec3::new_zeros(), Vec3::new(-500., 120., 900.)] {
                let (matrix, target) = instant_camera_frame(previous_eye, pose);
                let eye = Vec3::new(matrix[0][3], matrix[1][3], matrix[2][3]);
                assert!(Vec3::sub(&eye, &expected_eye).norm() < 0.01);
                assert_eq!([target.x, target.y, target.z], expected_target);
            }
        }
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn original_camera_distance_deltas_preserve_the_selected_anchor_and_saved_orbit() {
        use super::{Pal4PersistentState, Transform, Vec3, adjust_camera_distance};
        use common::store_ext::StoreExt2;
        use fileformats::{binrw::BinRead, pal4::cam::CameraDataFile};
        let vfs = packfs::init_virtual_fs(&std::env::var("PAL4_ASSET_ROOT").unwrap(), None);
        for block in ["2", "3"] {
            for name in ["viewfloor", "restoreMode5"] {
                let file = CameraDataFile::read(&mut std::io::Cursor::new(
                    vfs.read_to_end(&format!("/gamedata/scenedata/M08/{block}/{name}.cam"))
                        .unwrap(),
                ))
                .unwrap();
                let original = file.entries()[0].orbit_target().unwrap();
                let eye = Vec3::from(original.cached_eye);
                let target = Vec3::from(original.cached_look_at);
                let distance = Vec3::sub(&eye, &target).norm();
                for keep_target in [false, true] {
                    for delta in [123.5, -50., -100000., 100000.] {
                        let mut transform = Transform::new();
                        transform.set_position(&eye).look_at(&target);
                        let before = *transform.matrix();
                        let mut state = Pal4PersistentState::new("OpenPAL4".into());
                        state.set_camera_mode(5);
                        state.set_camera_auto_seek(false);
                        state.set_camera_target(Some(target));
                        assert!(adjust_camera_distance(
                            &mut transform,
                            &mut state,
                            Vec3::new(40000., 40000., 40000.),
                            delta,
                            keep_target
                        ));
                        let after_target = state.camera_target().unwrap();
                        let after_eye = transform.position();
                        assert!(
                            (Vec3::sub(&after_eye, &after_target).norm()
                                - (distance + delta).clamp(5., 45000.))
                            .abs()
                                < 0.02
                        );
                        assert!(
                            Vec3::sub(
                                &if keep_target { after_target } else { after_eye },
                                &if keep_target { target } else { eye },
                            )
                            .norm()
                                < 0.001
                        );
                        for row in 0..3 {
                            for col in 0..3 {
                                assert_eq!(transform.matrix()[row][col], before[row][col]);
                            }
                        }
                        let restored: Pal4PersistentState =
                            serde_json::from_str(&serde_json::to_string(&state).unwrap()).unwrap();
                        assert_eq!(restored.camera_mode(), Some(5));
                        assert!(!restored.camera_follows_player(0));
                        let [rotation, height, distance] = restored.camera_orbit();
                        let saved_target = restored.camera_target().unwrap();
                        let composed_eye = Vec3::new(
                            saved_target.x + distance * (rotation.cos() + rotation.sin()),
                            saved_target.y + height,
                            saved_target.z + distance * (rotation.cos() - rotation.sin()),
                        );
                        assert!(Vec3::sub(&composed_eye, &after_eye).norm() < 0.02);
                    }
                }
            }
        }
    }

    #[test]
    fn camera_distance_handles_vertical_views_and_rejects_invalid_changes_atomically() {
        use super::{Pal4PersistentState, Transform, Vec3, adjust_camera_distance};
        let target = Vec3::new(10., 20., 30.);
        let mut transform = Transform::new();
        transform
            .set_position(&Vec3::new(10., 120., 30.))
            .look_at(&target);
        let mut state = Pal4PersistentState::new("OpenPAL4".into());
        assert!(adjust_camera_distance(
            &mut transform,
            &mut state,
            target,
            50.,
            true
        ));
        assert_eq!(transform.position().y, 170.);
        assert_eq!(state.camera_orbit()[1..], [150., 0.]);
        let mut state: Pal4PersistentState =
            serde_json::from_str(&serde_json::to_string(&state).unwrap()).unwrap();
        assert!(adjust_camera_distance(
            &mut transform,
            &mut state,
            target,
            -50.,
            false
        ));
        assert_eq!(transform.position().y, 170.);
        assert_eq!(state.camera_target().unwrap().y, 70.);
        let before = serde_json::to_string(&state).unwrap();
        let matrix = *transform.matrix();
        for delta in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            assert!(!adjust_camera_distance(
                &mut transform,
                &mut state,
                target,
                delta,
                true
            ));
            assert_eq!(serde_json::to_string(&state).unwrap(), before);
            for row in 0..4 {
                for col in 0..4 {
                    assert_eq!(transform.matrix()[row][col], matrix[row][col]);
                }
            }
        }
        state.set_camera_orbit(0., 0., 0.);
        assert_eq!(serde_json::to_string(&state).unwrap(), before);
        transform.set_position(&state.camera_target().unwrap());
        assert!(!adjust_camera_distance(
            &mut transform,
            &mut state,
            target,
            1.,
            true
        ));
        assert_eq!(serde_json::to_string(&state).unwrap(), before);
    }

    #[test]
    fn camera_mode_player_yaw_matches_native_axis_angle_sign() {
        use super::{Transform, Vec3, camera_player_yaw_correction};

        for (facing, pitch, expected_yaw) in [
            (0., 0., 0.),
            (30., 0., 30.),
            (45., 0., 45.),
            (90., 0., 90.),
            (225., 0., 225.),
            (270., 0., 270.),
            (359., 0., 359.),
            (180., 60., 151.2799),
            (300., 60., 318.2037),
        ] {
            let mut player = Transform::new();
            player
                .rotate_axis_angle_local(&Vec3::UP, f32::to_radians(facing))
                .rotate_axis_angle_local(&Vec3::EAST, f32::to_radians(pitch))
                .scale_local(&Vec3::new(1.2, 1.2, 1.2))
                .set_position(&Vec3::new(70., 300., -9.));
            let correction = camera_player_yaw_correction(0., &player);
            let error =
                (225. + correction.to_degrees() - expected_yaw + 180.).rem_euclid(360.) - 180.;
            assert!(error.abs() < 0.01, "facing={facing}: error={error}");
            if facing == 45. {
                assert!(correction < 0., "retail subtracts for an upward axis");
            }
        }
    }

    #[test]
    fn camera_tail_yaw_preserves_main_camera_framing() {
        use super::*;

        let target = Vec3::new(17., -23., 91.);
        let radius = 132.;
        for (yaw, facing, actor_pitch, expected_yaw) in [
            (0., 0., 0., 0.),
            (70., 145., 0., 145.0007),
            (210., 137., 0., 136.9997),
            (122.0665, 137., 60., 183.7282),
        ] {
            let mut player = Transform::new();
            player
                .rotate_axis_angle_local(&Vec3::UP, f32::to_radians(facing))
                .rotate_axis_angle_local(&Vec3::EAST, f32::to_radians(actor_pitch))
                .set_position(&Vec3::new(70., 300., -9.));
            let (_, at) = camera_matrix_from_ypr(yaw, 25., 14., target);
            let eye = Vec3::sub(&target, &Vec3::scalar_mul(radius, &at));
            let (matrix, _) = camera_matrix_from_ypr(yaw, 25., 14., eye);
            let mut camera = Transform::new();
            camera.set_matrix(matrix);

            let mut state = Pal4PersistentState::new("OpenPAL4".into());
            let rotation = (yaw - 225.).to_radians();
            state.set_camera_orbit(rotation, 100., 250.);
            state.set_camera_target(Some(target));
            state.set_camera_auto_seek(false);
            apply_main_camera_yaw_correction(&mut camera, target, &player, &mut state);

            let (actual_yaw, pitch, roll) = camera_ypr_deg(&camera);
            let yaw_error = (actual_yaw - expected_yaw + 180.).rem_euclid(360.) - 180.;
            assert!(yaw_error.abs() < 0.01, "initial yaw {yaw}: {actual_yaw}");
            assert!((pitch - 25.).abs() < 0.01 && (roll - 14.).abs() < 0.01);
            let offset = Vec3::sub(&camera.position(), &target);
            assert!((offset.norm() - radius).abs() < 0.01);
            assert!(camera_forward_faces_target(&camera, target));
            assert_eq!(state.camera_orbit()[1..], [100., 250.]);
            assert_eq!(
                Vec3::sub(&state.camera_target().unwrap(), &target).norm2(),
                0.
            );
            assert!(!state.camera_follows_player(state.leader()));
            if yaw == 0. {
                assert_eq!(
                    [0, 1, 2, 3].map(|row| camera.matrix()[row]),
                    [0, 1, 2, 3].map(|row| matrix[row])
                );
                assert_eq!(state.camera_orbit()[0], rotation);
            } else {
                let (sin, cos) = (state.camera_orbit()[0] + std::f32::consts::FRAC_PI_4).sin_cos();
                assert!((sin - offset.x / offset.x.hypot(offset.z)).abs() < 0.001);
                assert!((cos - offset.z / offset.x.hypot(offset.z)).abs() < 0.001);
            }
        }
    }

    #[test]
    #[cfg(target_os = "windows")]
    #[ignore = "requires original PAL4 scene script and audio; set PAL4_ASSET_ROOT"]
    fn original_q03_inn_choice_and_paid_rest() {
        use super::*;
        use crate::{
            openpal4::{platforms::tests::UnrenderedFactory, scripting},
            scripting::angelscript::{
                AsInst, ContinuationState, GlobalFunctionState, ScriptModule, disasm,
            },
        };
        use common::store_ext::StoreExt2;
        use radiance::{
            application::Platform,
            audio::SoftwareAudioEngine,
            input::{CoreInputEngine, Key, SyntheticInputBridge},
            scene::DefaultSceneManager,
        };

        let root = std::env::var("PAL4_ASSET_ROOT").unwrap();
        let vfs = packfs::init_virtual_fs(&root, None);
        let module =
            ScriptModule::read_from_buffer(&vfs.read_to_end("/gamedata/script/Q03.csb").unwrap())
                .unwrap();
        let script = module
            .functions
            .iter()
            .find(|f| f.name == "func5008")
            .unwrap();
        let bindings = scripting::create_context();
        let calls: Vec<_> = disasm(script)
            .into_iter()
            .filter_map(|op| match op.inst {
                AsInst::CallSys { function_index } => {
                    Some(&bindings.functions()[(-function_index - 1) as usize])
                }
                _ => None,
            })
            .collect();
        let binding = |name| *calls.iter().find(|call| call.name == name).unwrap();
        let show = binding("giShowInnDialog");
        let rest = binding("giPlayerTakeARest");

        let factory = Rc::new(UnrenderedFactory(false));
        let audio = Rc::new(SoftwareAudioEngine::new_headless(44100));
        let mut platform = Platform::new();
        let input = Rc::new(RefCell::new(SyntheticInputBridge::new(
            CoreInputEngine::new(&mut platform),
        )));
        let loader = AssetLoader::new(factory.clone(), audio.clone(), input.clone(), vfs);
        let ui = Rc::new(UiManager::new(&mut platform));
        {
            let context = ui.imgui_context();
            let mut context = context.context_mut();
            context.io_mut().display_size = [800., 600.];
            context.fonts().build_rgba32_texture();
            context.set_ini_filename(None);
        }
        let vm = RefCell::new(scripting::create_script_vm(Pal4VmContext::new(
            factory,
            loader,
            ComRc::<ISceneManager>::from_object(DefaultSceneManager::new()),
            ui.clone(),
            input.clone(),
            audio,
            Rc::new(RefCell::new(Pal4Session::new())),
            Rc::new(RefCell::new(Pal4Scene::new_empty())),
            Rc::default(),
            Rc::default(),
        )));
        ui.update(0.01, |_| {
            let mut vm = vm.borrow_mut();
            vm.vm_context.set_fast_forward(true);
            for (show_delegate, choice, expected) in [
                (0_i32, Some(1), 1),
                (0, Some(2), 0),
                (1, Some(2), 2),
                (1, Some(3), 0),
                (0, None, 0),
            ] {
                vm.stack_push(show_delegate);
                let GlobalFunctionState::Yield(mut wait) = (show.func)(&show.name, &mut vm) else {
                    panic!("inn must wait for an explicit choice");
                };
                let session = vm.vm_context.session_handle();
                assert_eq!(
                    session.borrow().dialog_choices(),
                    if show_delegate == 0 {
                        vec!["投宿", "离开"]
                    } else {
                        vec!["投宿", "委托", "离开"]
                    }
                );
                assert_eq!(session.borrow().inn_dialog_result(), 0);
                assert!(matches!(wait(&mut vm, 0.01), ContinuationState::Loop));
                if let Some(choice) = choice {
                    session.borrow().buffer_dialog_choice(choice);
                } else {
                    input.borrow().tap(Key::Escape);
                }
                assert!(matches!(wait(&mut vm, 0.01), ContinuationState::Completed));
                assert!(session.borrow().dialog_choices().is_empty());
                assert_eq!(session.borrow().inn_dialog_result(), expected);
                input.borrow().end_frame();
            }
        });
        let module = Rc::new(RefCell::new(module));
        for (inn, confirm, funds, remaining, rested) in [
            (Some(2), None, 175, 175, false),
            (None, None, 175, 175, false),
            (Some(1), Some(2), 175, 175, false),
            (Some(1), Some(1), 149, 149, false),
            (Some(1), Some(1), 150, 0, true),
        ] {
            let session = vm.borrow().vm_context.session_handle();
            {
                let mut vm = vm.borrow_mut();
                let mut state = vm.vm_context.persistent_state_mut();
                let current = state.money();
                state.add_money(funds - current);
                drop(state);
                vm.set_function_by_name2(module.clone(), "func5008");
            }
            let tick = || {
                ui.update(0.1, |_| {
                    vm.borrow_mut().execute_script_tick(0.1);
                });
                input.borrow().end_frame();
            };
            for _ in 0..64 {
                tick();
                if session.borrow().dialog_choices() == ["投宿", "离开"] {
                    break;
                }
            }
            assert_eq!(session.borrow().dialog_choices(), ["投宿", "离开"]);
            if let Some(inn) = inn {
                session.borrow().buffer_dialog_choice(inn);
            } else {
                input.borrow().tap(Key::Escape);
            }
            if let Some(confirm) = confirm {
                for _ in 0..64 {
                    tick();
                    if session.borrow().dialog_choices() == ["是", "否"] {
                        break;
                    }
                }
                assert_eq!(session.borrow().dialog_choices(), ["是", "否"]);
                assert_eq!(vm.borrow().vm_context.persistent_state().money(), funds);
                session.borrow().buffer_dialog_choice(confirm);
            }
            for _ in 0..64 {
                tick();
                if vm.borrow().is_idle() {
                    break;
                }
            }
            let vm = vm.borrow();
            assert!(
                vm.is_idle(),
                "Q03 did not finish: {inn:?}, {confirm:?}, {funds}"
            );
            assert_eq!(vm.vm_context.sound_sources.len(), usize::from(rested));
            assert_eq!(vm.vm_context.persistent_state().money(), remaining);
        }

        // The script's shared tail also writes stats; exercise the rest callback in isolation.
        let mut vm = vm.into_inner();
        vm.vm_context.stop_all_sounds();
        {
            let mut state = vm.vm_context.persistent_state_mut();
            state.add_money(175);
            for slot in 0..3 {
                state.set_in_team(slot, slot != 1);
                let player = state.player_mut(slot);
                (player.hp, player.mp, player.rage) = (7, 3, 10);
                (player.max_hp, player.max_mp) = (50 + slot as i32, 20 + slot as i32);
            }
        }
        (rest.func)(&rest.name, &mut vm);
        assert_eq!(vm.vm_context.sound_sources.len(), 1);
        let state = vm.vm_context.persistent_state();
        assert_eq!(state.money(), 175);
        for (slot, (hp, mp)) in [(50, 20), (7, 3), (52, 22)].into_iter().enumerate() {
            let player = state.player(slot).unwrap();
            assert_eq!((player.hp, player.mp, player.rage), (hp, mp, 10));
        }
    }

    #[test]
    #[ignore = "requires original PAL4 gameplay database; set PAL4_ASSET_ROOT"]
    fn camera_script_leader_rebinds_live_view_without_changing_shot_ownership() {
        use super::*;
        use crate::openpal4::scripting;

        let mut vm = headless_stock_test_vm();
        vm.vm_context
            .scene_manager
            .push_scene(vm.vm_context.scene.borrow().scene.clone());
        let bindings = scripting::create_context();
        let name = "giPlayerSetLeader";
        let bind = bindings
            .functions()
            .iter()
            .find(|f| f.name == name)
            .unwrap();
        let old_target = Vec3::new(1., 2., 3.);
        let target = Vec3::new(17., -23., 91.);
        vm.vm_context
            .scene
            .borrow()
            .get_player(1)
            .transform()
            .borrow_mut()
            .set_position(&target)
            .rotate_axis_angle_local(&Vec3::UP, 145_f32.to_radians());
        vm.vm_context.set_leader(0);
        let radius = 132.;
        let (mut matrix, at) = camera_matrix_from_ypr(70., 25., 14., old_target);
        let eye = Vec3::sub(&old_target, &Vec3::scalar_mul(radius, &at));
        matrix[0][3] = eye.x;
        matrix[1][3] = eye.y;
        matrix[2][3] = eye.z;
        let mut transform = Transform::new();
        transform.set_matrix(matrix);
        vm.vm_context.set_camera_transform(&transform);
        {
            let mut state = vm.vm_context.persistent_state_mut();
            state.set_in_team(1, true);
            state.set_in_team(2, true);
            state.set_camera_auto_seek(true);
            state.set_camera_target(Some(old_target));
            state.set_camera_orbit((70_f32 - 225.).to_radians(), 100., 250.);
        }
        let revision = vm.vm_context.session.borrow().camera_pose_revision();

        vm.stack_push(1_i32);
        (bind.func)(name, &mut vm);
        let ctx = &mut vm.vm_context;
        let angles = ctx.camera_euler_deg();
        assert!(Vec3::sub(&angles, &Vec3::new(25., 145., 14.)).norm() < 0.01);
        assert!((Vec3::sub(&ctx.camera_position(), &target).norm() - radius).abs() < 0.01);
        assert_eq!(ctx.session.borrow().camera_pose_revision(), revision);
        {
            let state = ctx.persistent_state();
            assert_eq!(state.leader(), 1);
            assert!(!state.camera_follows_player(0));
            assert!(state.camera_follows_player(1));
            assert!(Vec3::sub(&state.camera_target().unwrap(), &target).norm() < 0.001);
            assert_eq!(state.camera_orbit()[1..], [100., 250.]);
        }
        let camera_matrix = |ctx: &Pal4VmContext| {
            let transform = ctx.camera_transform().unwrap();
            [0, 1, 2, 3].map(|row| transform.matrix()[row])
        };
        let before = camera_matrix(ctx);
        ctx.set_player_pos(1, &old_target);
        ctx.set_script_leader(1);
        assert_eq!(camera_matrix(ctx), before);

        ctx.persistent_state_mut().set_camera_auto_seek(false);
        ctx.camera_run = Some(CameraRun {
            waypoints: vec![],
            segment_lengths: vec![],
            total_length: 0.,
            look_at: target,
            elapsed: 0.5,
            duration: 1.,
            orbit: None,
        });
        ctx.set_script_leader(2);
        assert_eq!(camera_matrix(ctx), before);
        assert_eq!(ctx.camera_run.as_ref().unwrap().elapsed, 0.5);
        {
            let state = ctx.persistent_state();
            assert_eq!(state.leader(), 2);
            assert!(!state.camera_follows_player(2));
            assert!(Vec3::sub(&state.camera_target().unwrap(), &target).norm() < 0.001);
        }

        transform
            .set_position(&Vec3::new(target.x - 100., target.y + 40., target.z))
            .look_at(&target);
        ctx.set_camera_transform(&transform);
        ctx.persistent_state_mut().set_camera_target(Some(target));
        ctx.set_script_leader(1);
        assert!((ctx.camera_euler_deg().y - 145.).abs() < 0.01);
        assert!(!ctx.persistent_state().camera_follows_player(1));
    }

    #[test]
    fn camera_ypr_readback_matches_all_six_presets_and_gimbal_poles() {
        use super::{Pal4PersistentState, Transform, Vec3, camera_matrix_from_ypr, camera_ypr_deg};
        let presets = [
            (0, 225., 26.),
            (1, 180., 18.),
            (2, 240., 18.),
            (3, 120., 18.),
            (4, 180., 18.),
            (5, 225., 7.),
        ];
        let target = Vec3::new(100., 25., -50.);
        for (mode, expected_yaw, expected_pitch) in presets {
            let mut state = Pal4PersistentState::new("OpenPAL4".into());
            assert!(state.set_camera_mode(mode));
            let [rotation, height, distance] = state.camera_orbit();
            let eye = Vec3::new(
                target.x + distance * (rotation.cos() + rotation.sin()),
                target.y + height,
                target.z + distance * (rotation.cos() - rotation.sin()),
            );
            let mut transform = Transform::new();
            transform.set_position(&eye).look_at(&target);
            let (yaw, pitch, roll) = camera_ypr_deg(&transform);
            assert!((yaw - expected_yaw).abs() < 0.01, "mode {mode}: yaw={yaw}");
            assert!(
                (pitch - expected_pitch).abs() < 0.01,
                "mode {mode}: pitch={pitch}"
            );
            assert!(roll.abs() < 0.01, "mode {mode}: roll={roll}");
        }
        for (expected_yaw, expected_pitch, expected_roll) in [
            (90., 25., 0.),
            (270., 35., 0.),
            (30., 20., 15.),
            (225., 15., 345.),
            (0., 0., 0.),
        ] {
            let (matrix, _) =
                camera_matrix_from_ypr(expected_yaw, expected_pitch, expected_roll, target);
            let mut transform = Transform::new();
            transform.set_matrix(matrix);
            let (yaw, pitch, roll) = camera_ypr_deg(&transform);
            assert!(
                (yaw - expected_yaw).abs() < 0.01,
                "expected yaw {expected_yaw}, got {yaw}"
            );
            assert!(
                (pitch - expected_pitch).abs() < 0.01,
                "expected pitch {expected_pitch}, got {pitch}"
            );
            assert!(
                (roll - expected_roll).abs() < 0.01,
                "expected roll {expected_roll}, got {roll}"
            );
        }
    }

    #[test]
    fn camera_ypr_and_yprd_preserve_selected_anchor_clamp_distance_and_reject_invalid_atomically() {
        use super::{Pal4PersistentState, Transform, Vec3, adjust_camera_yprd, camera_ypr_deg};
        let target = Vec3::new(10., 20., 30.);
        let eye = Vec3::new(10., 120., -170.);
        let mut transform = Transform::new();
        transform.set_position(&eye).look_at(&target);
        let initial_dist = Vec3::sub(&eye, &target).norm();
        let (yaw0, pitch0, roll0) = camera_ypr_deg(&transform);

        let mut state = Pal4PersistentState::new("OpenPAL4".into());
        state.set_camera_mode(2);
        state.set_camera_auto_seek(false);
        state.set_camera_target(Some(target));

        // Additive YPR keeping target preserves distance & target, wraps yaw across 360.
        assert!(
            adjust_camera_yprd(
                &mut transform,
                &mut state,
                Vec3::new(999., 999., 999.),
                -45.,
                10.,
                12.,
                None,
                true,
            )
            .is_some()
        );
        assert!(Vec3::sub(&state.camera_target().unwrap(), &target).norm() < 0.001);
        assert!((Vec3::sub(&transform.position(), &target).norm() - initial_dist).abs() < 0.02);
        let (yaw1, pitch1, roll1) = camera_ypr_deg(&transform);
        assert!((yaw1 - (yaw0 - 45.).rem_euclid(360.)).abs() < 0.02);
        assert!((pitch1 - (pitch0 + 10.).rem_euclid(360.)).abs() < 0.02);
        assert!((roll1 - (roll0 + 12.).rem_euclid(360.)).abs() < 0.02);
        assert_eq!(state.camera_mode(), Some(2));
        assert!(!state.camera_follows_player(0));

        // Additive YPRD keeping eye moves target and clamps distance to [5, 45000].
        let eye_before = transform.position();
        assert!(
            adjust_camera_yprd(
                &mut transform,
                &mut state,
                Vec3::new(999., 999., 999.),
                15.,
                -5.,
                -12.,
                Some(-100000.),
                false,
            )
            .is_some()
        );
        assert!(Vec3::sub(&transform.position(), &eye_before).norm() < 0.001);
        assert!(
            (Vec3::sub(&transform.position(), &state.camera_target().unwrap()).norm() - 5.).abs()
                < 0.01
        );

        // Atomic rejection on nonfinite inputs and coincident eye/target.
        let before_state = serde_json::to_string(&state).unwrap();
        let before_matrix = *transform.matrix();
        for (dy, dp, dr, dd) in [
            (f32::NAN, 0., 0., None),
            (0., f32::INFINITY, 0., None),
            (0., 0., f32::NEG_INFINITY, None),
            (0., 0., 0., Some(f32::NAN)),
        ] {
            assert!(
                adjust_camera_yprd(&mut transform, &mut state, target, dy, dp, dr, dd, true,)
                    .is_none()
            );
            assert_eq!(serde_json::to_string(&state).unwrap(), before_state);
            for r in 0..4 {
                assert_eq!(transform.matrix()[r], before_matrix[r]);
            }
        }
        transform.set_position(&state.camera_target().unwrap());
        assert!(
            adjust_camera_yprd(
                &mut transform,
                &mut state,
                target,
                10.,
                0.,
                0.,
                Some(10.),
                true,
            )
            .is_none()
        );
        assert_eq!(serde_json::to_string(&state).unwrap(), before_state);
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn original_camera_yprd_deltas_match_native_basis_and_saved_orbit() {
        use super::{Pal4PersistentState, Transform, Vec3, adjust_camera_yprd, camera_ypr_deg};
        use common::store_ext::StoreExt2;
        use fileformats::{binrw::BinRead, pal4::cam::CameraDataFile};
        let vfs = packfs::init_virtual_fs(&std::env::var("PAL4_ASSET_ROOT").unwrap(), None);
        for block in ["2", "3"] {
            for name in ["viewfloor", "restoreMode5"] {
                let file = CameraDataFile::read(&mut std::io::Cursor::new(
                    vfs.read_to_end(&format!("/gamedata/scenedata/M08/{block}/{name}.cam"))
                        .unwrap(),
                ))
                .unwrap();
                let original = file.entries()[0].orbit_target().unwrap();
                let eye = Vec3::from(original.cached_eye);
                let target = Vec3::from(original.cached_look_at);
                let distance = Vec3::sub(&eye, &target).norm();
                for keep_target in [false, true] {
                    let mut transform = Transform::new();
                    transform.set_position(&eye).look_at(&target);
                    let (yaw0, pitch0, roll0) = camera_ypr_deg(&transform);
                    assert!(roll0.abs() < 0.01);
                    let mut state = Pal4PersistentState::new("OpenPAL4".into());
                    state.set_camera_mode(5);
                    state.set_camera_auto_seek(false);
                    state.set_camera_target(Some(target));
                    assert!(
                        adjust_camera_yprd(
                            &mut transform,
                            &mut state,
                            Vec3::new(40000., 40000., 40000.),
                            22.5,
                            -6.0,
                            0.0,
                            Some(45.0),
                            keep_target,
                        )
                        .is_some()
                    );
                    let (yaw1, pitch1, roll1) = camera_ypr_deg(&transform);
                    assert!((yaw1 - (yaw0 + 22.5).rem_euclid(360.)).abs() < 0.05);
                    assert!((pitch1 - (pitch0 - 6.0).rem_euclid(360.)).abs() < 0.05);
                    assert!(roll1.abs() < 0.05);
                    let after_target = state.camera_target().unwrap();
                    let after_eye = transform.position();
                    assert!(
                        (Vec3::sub(&after_eye, &after_target).norm()
                            - (distance + 45.0).clamp(5., 45000.))
                        .abs()
                            < 0.02
                    );
                    assert!(
                        Vec3::sub(
                            &if keep_target { after_target } else { after_eye },
                            &if keep_target { target } else { eye },
                        )
                        .norm()
                            < 0.001
                    );
                    let restored: Pal4PersistentState =
                        serde_json::from_str(&serde_json::to_string(&state).unwrap()).unwrap();
                    let [rotation, height, orbit_dist] = restored.camera_orbit();
                    let saved_target = restored.camera_target().unwrap();
                    let composed_eye = Vec3::new(
                        saved_target.x + orbit_dist * (rotation.cos() + rotation.sin()),
                        saved_target.y + height,
                        saved_target.z + orbit_dist * (rotation.cos() - rotation.sin()),
                    );
                    assert!(Vec3::sub(&composed_eye, &after_eye).norm() < 0.02);
                }
            }
        }
    }

    #[test]
    fn camera_orbit_moves_target_and_distance_using_cached_direction() {
        use super::{CameraOrbit, Vec3};
        let orbit = CameraOrbit::new(
            Vec3::new(0., 0., -10.),
            Vec3::new(0., 0., 0.),
            fileformats::pal4::cam::CameraOrbitTarget {
                look_at: [-10., 4., 20.],
                cached_eye: [-40., 30., 10.],
                cached_look_at: [-40., 30., 30.],
                distance: 30.,
            },
        )
        .unwrap();
        let (eye, target) = orbit.pose(0.5);
        assert!(Vec3::sub(&eye, &Vec3::new(-5., 2., -10.)).norm() < 0.0001);
        assert!(Vec3::sub(&target, &Vec3::new(-5., 2., 10.)).norm() < 0.0001);
        let (eye, target) = orbit.pose(1.);
        assert!(Vec3::sub(&eye, &Vec3::new(-10., 4., -10.)).norm() < 0.0001);
        assert!(Vec3::sub(&target, &Vec3::new(-10., 4., 20.)).norm() < 0.0001);
    }

    #[test]
    fn camera_orbit_changes_preserve_legacy_polyline_timing() {
        use super::{CameraRun, Vec3};
        let look_at = Vec3::new(5., 10., 15.);
        let mut run = CameraRun {
            waypoints: vec![
                Vec3::new(0., 0., 0.),
                Vec3::new(10., 0., 0.),
                Vec3::new(10., 0., 30.),
            ],
            segment_lengths: vec![10., 30.],
            total_length: 40.,
            look_at,
            elapsed: 0.,
            duration: 4.,
            orbit: None,
        };
        let ((eye, target), finished) = run.advance(2.).unwrap();
        assert!(!finished);
        assert!(Vec3::sub(&eye, &Vec3::new(10., 0., 10.)).norm() < 0.0001);
        assert!(Vec3::sub(&target, &look_at).norm() < 0.0001);
        assert!(run.advance(0.).is_none());
        assert_eq!(run.elapsed, 2.);
        let ((eye, _), finished) = run.advance(2.).unwrap();
        assert!(finished);
        assert!(Vec3::sub(&eye, &Vec3::new(10., 0., 30.)).norm() < 0.0001);
        assert_eq!(run.elapsed, run.duration);
    }

    #[test]
    fn camera_shot_completion_compares_elapsed_before_rounding() {
        use super::{CameraOrbit, CameraRun, Vec3};
        let look_at = Vec3::new(0., 0., 0.);
        let mut run = CameraRun {
            waypoints: Vec::new(),
            segment_lengths: Vec::new(),
            total_length: 0.,
            look_at,
            elapsed: 0.,
            duration: 1.,
            orbit: Some(
                CameraOrbit::with_anchor(
                    Vec3::new(0., 0., -10.),
                    look_at,
                    fileformats::pal4::cam::CameraOrbitTarget {
                        look_at: [0.; 3],
                        cached_eye: [0., 0., -20.],
                        cached_look_at: [0.; 3],
                        distance: 20.,
                    },
                    false,
                )
                .unwrap(),
            ),
        };
        assert!(!run.advance(1.0_f32.next_down()).unwrap().1);
        let ((eye, _), finished) = run.advance((1. - run.elapsed) * 0.75).unwrap();
        assert_eq!(run.elapsed, run.duration);
        assert!((eye.z + 20.).abs() < 0.0001);
        assert!(!finished);
        assert!(run.advance(0.).unwrap().1);
    }

    #[test]
    fn camera_orbit_crosses_yaw_seam_and_rejects_unknown_or_rolled_targets() {
        use super::{CameraOrbit, Transform, Vec3, camera_faces_target};
        let target = fileformats::pal4::cam::CameraOrbitTarget {
            look_at: [0.; 3],
            cached_eye: [0.174524, 0., 9.998477],
            cached_look_at: [0.; 3],
            distance: 10.,
        };
        let eye = Vec3::new(-0.174524, 0., 9.998477);
        let look_at = Vec3::new(0., 0., 0.);
        let orbit = CameraOrbit::new(eye, look_at, target).unwrap();
        assert!((orbit.yaw_delta - 2.).abs() < 0.0001);
        assert!(Vec3::sub(&orbit.pose(0.5).0, &Vec3::new(0., 0., 10.)).norm() < 0.0001);
        assert!(CameraOrbit::new(look_at, look_at, target).is_none());
        assert!(CameraOrbit::new(Vec3::new(0., 10., 0.), look_at, target).is_none());
        let mut transform = Transform::new();
        transform.set_position(&eye).look_at(&look_at);
        assert!(camera_faces_target(&transform, look_at));
        assert!(!camera_faces_target(&transform, Vec3::new(10., 0., 0.)));
        transform.rotate_axis_angle_local(&Vec3::new(0., 0., 1.), 0.5);
        assert!(!camera_faces_target(&transform, look_at));
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn original_m08_camera_orbits_follow_native_angles_and_cached_endpoints() {
        use super::{CameraOrbit, Vec3};
        use common::store_ext::StoreExt2;
        use fileformats::{binrw::BinRead, pal4::cam::CameraDataFile};
        let vfs = packfs::init_virtual_fs(&std::env::var("PAL4_ASSET_ROOT").unwrap(), None);
        for block in ["2", "3"] {
            for (name, pitch, yaw, distance) in [
                ("viewfloor", 50_f32, 89.5_f32, 398.8_f32),
                ("restoreMode5", 7_f32, 225_f32, 293_f32),
            ] {
                let bytes = vfs
                    .read_to_end(&format!("/gamedata/scenedata/M08/{block}/{name}.cam"))
                    .unwrap();
                let file = CameraDataFile::read(&mut std::io::Cursor::new(bytes)).unwrap();
                assert!(super::object_camera_target(&file).is_some());
                let data = file.get_camera_data(name).unwrap();
                let target = data.orbit_target().unwrap();
                let start_target = Vec3::new(-600., 260., 360.);
                let start_eye = Vec3::new(-300., 560., 660.);
                let orbit = CameraOrbit::new(start_eye, start_target, target).unwrap();
                assert!(Vec3::sub(&orbit.pose(0.).0, &start_eye).norm() < 0.001);
                let (eye, look_at) = orbit.pose(1.);
                assert!(
                    Vec3::sub(
                        &eye,
                        &Vec3::new(
                            target.cached_eye[0],
                            target.cached_eye[1],
                            target.cached_eye[2]
                        ),
                    )
                    .norm()
                        < 0.001
                );
                let (eye, look_at_mid) = orbit.pose(0.5);
                let expected_target = Vec3::new(
                    (start_target.x + look_at.x) / 2.,
                    (start_target.y + look_at.y) / 2.,
                    (start_target.z + look_at.z) / 2.,
                );
                assert!(Vec3::sub(&look_at_mid, &expected_target).norm() < 0.001);
                let offset = Vec3::sub(&eye, &look_at_mid);
                let measured_yaw = (-offset.x).atan2(-offset.z).to_degrees();
                let measured_pitch = offset.y.atan2(offset.x.hypot(offset.z)).to_degrees();
                let expected_yaw = 225. + super::wrap_deg(yaw - 225.) / 2.;
                let expected_pitch = (35.26439 + pitch) / 2.;
                assert!(super::wrap_deg(measured_yaw - expected_yaw).abs() < 0.001);
                assert!((measured_pitch - expected_pitch).abs() < 0.001);
                assert!((offset.norm() - (519.61523 + distance) / 2.).abs() < 0.001);
                let mut run = super::CameraRun {
                    waypoints: Vec::new(),
                    segment_lengths: Vec::new(),
                    total_length: 0.,
                    look_at: start_target,
                    elapsed: 0.,
                    duration: data.duration(),
                    orbit: Some(orbit),
                };
                assert!(run.advance(0.).is_none());
                assert!(run.advance(f32::NAN).is_none());
                assert_eq!(run.elapsed, 0.);
                let (halfway, finished) = run.advance(data.duration() / 2.).unwrap();
                assert!(!finished);
                assert!(Vec3::sub(&halfway.0, &eye).norm() < 0.001);
                assert!(run.elapsed < run.duration);
                let (endpoint, finished) = run.advance(data.duration() / 2.).unwrap();
                assert!(finished);
                assert_eq!(run.elapsed, run.duration);
                assert!(Vec3::sub(&endpoint.1, &look_at).norm() < 0.001);
                let ((eye, _), _) = run.advance(10.).unwrap();
                assert!(Vec3::sub(&eye, &endpoint.0).norm() < 0.001);
            }
        }
    }

    #[test]
    fn object_camera_input_ownership_does_not_clear_script_locks_or_replacement_owners() {
        use super::{Cell, ObjectCameraTask, Rc};
        use crate::openpal4::session::Pal4Session;
        use radiance::scene::CoreEntity;
        let mut session = Pal4Session::new();
        session.state_mut().set_player_locked(true);
        session.state_mut().grant_menu(0, true);
        session.set_menu_host_available(true);
        let task = || ObjectCameraTask {
            owner: CoreEntity::create("camera".into(), true),
            active: Rc::new(Cell::new(true)),
            input: Rc::new(Cell::new(true)),
            auto_seek: true,
            pending_catalog: None,
            generation: None,
            saved_collision: None,
        };
        let first = task();
        let active = first.active.clone();
        session.bind_camera_input(&first.input);
        assert!(session.player_input_blocked());
        assert!(!session.request_menu(0, true));
        let second = task();
        session.bind_camera_input(&second.input);
        drop(first);
        assert!(!active.get());
        assert!(session.player_input_blocked());
        assert!(session.state().player_locked());
        let serialized = serde_json::to_string(session.state()).unwrap();
        assert!(!serialized.contains("camera_input"));
        drop(second);
        assert!(!session.player_input_blocked());
        assert!(session.state().player_locked());
        assert!(session.request_menu(0, false));
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn object_camera_rejects_empty_multiple_and_unsupported_records() {
        use common::store_ext::StoreExt2;
        use fileformats::{binrw::BinRead, pal4::cam::CameraDataFile};
        let vfs = packfs::init_virtual_fs(&std::env::var("PAL4_ASSET_ROOT").unwrap(), None);
        let original = vfs
            .read_to_end("/gamedata/scenedata/M08/2/viewfloor.cam")
            .unwrap();
        let mut empty = original.clone();
        empty[..4].copy_from_slice(&0_u32.to_le_bytes());
        let mut multiple = original.clone();
        multiple[..4].copy_from_slice(&2_u32.to_le_bytes());
        multiple.extend_from_slice(&original[4..]);
        let mut instant = original;
        let name_size = u32::from_le_bytes(instant[4..8].try_into().unwrap()) as usize;
        let offset = 8 + name_size + 44;
        instant[offset..offset + 4].copy_from_slice(&1_i32.to_le_bytes());
        for bytes in [empty, multiple, instant] {
            let file = CameraDataFile::read(&mut std::io::Cursor::new(bytes)).unwrap();
            assert!(super::object_camera_target(&file).is_none());
        }
    }
    #[test]
    fn gob_scale_interpolates_absolute_axes_without_resetting_pose() {
        use super::{Cell, GobScaleTask, Rc};

        let object = radiance::scene::CoreEntity::create("surface".into(), true);
        let transform = object.transform();
        let position = Vec3::new(15., 23., 37.);
        let from = Vec3::new(0.5, 1., 1.5);
        transform
            .borrow_mut()
            .rotate_axis_angle_local(&Vec3::UP, std::f32::consts::FRAC_PI_2)
            .scale_local(&from)
            .set_position(&position);
        let completed = Rc::new(Cell::new(false));
        let mut task = GobScaleTask {
            object,
            from: GobScaleTask::basis_lengths(transform.borrow().matrix()),
            target: 2.,
            duration: 1.5,
            elapsed: 0.,
            completed: completed.clone(),
        };

        assert!(!task.advance(0.75, true));
        assert!(!completed.get());
        let mid = transform.borrow();
        let axes = GobScaleTask::basis_lengths(mid.matrix());
        assert!((axes.x - 1.25).abs() < 0.00001);
        assert!((axes.y - 1.5).abs() < 0.00001);
        assert!((axes.z - 1.75).abs() < 0.00001);
        assert!(mid.matrix()[0][2].abs() > 1.7);
        assert_eq!(Vec3::sub(&mid.position(), &position).norm(), 0.);
        drop(mid);

        assert!(task.advance(1., true));
        drop(task);
        assert!(completed.get());
        let end = transform.borrow();
        let axes = GobScaleTask::basis_lengths(end.matrix());
        assert!((axes.x - 2.).abs() < 0.00001);
        assert!((axes.y - 2.).abs() < 0.00001);
        assert!((axes.z - 2.).abs() < 0.00001);
    }

    #[test]
    fn gob_scale_rounds_elapsed_between_polls_but_not_before_comparing() {
        use super::{Cell, GobScaleTask, Rc};

        let make_task = |elapsed| GobScaleTask {
            object: radiance::scene::CoreEntity::create("surface01".into(), true),
            from: Vec3::new(1., 1., 1.),
            target: 1.12,
            duration: 1.5,
            elapsed,
            completed: Rc::new(Cell::new(false)),
        };
        for (delta, completion) in [(1. / 60., 91), (0.05, 31)] {
            let mut task = make_task(0.);
            for poll in 1..=completion {
                assert_eq!(task.advance(delta, true), poll == completion, "poll {poll}");
            }
        }

        let previous = f32::from_bits(1.5_f32.to_bits() - 1);
        let half_ulp = (1.5 - previous) * 0.5;
        let mut task = make_task(previous);
        assert!(!task.advance(half_ulp, true));
        assert_eq!(task.elapsed, 1.5);
        assert!(task.advance(half_ulp, true));
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn gob_scale_stock_surface_uses_registration_not_render_availability() {
        use super::{GobScaleTask, gob_scale_model_loaded};
        use crate::openpal4::{
            comdef::IPal4ObjectComponent, object_component::Pal4ObjectComponent, scene::TAG_OBJECT,
        };
        use radiance::{comdef::IComponent, math::Mat44, scene::CoreEntity};

        let mut vm = headless_stock_test_vm();
        let context = vm.vm_context_mut();
        let gob = context.loader.load_gob("M10", "1").unwrap();
        let (entry, kind) = gob
            .entries
            .iter()
            .zip(gob.header.object_types)
            .find(|(entry, _)| entry.name.to_string().ok().as_deref() == Some("surface01"))
            .unwrap();
        let (model, _) = context
            .loader
            .load_object_model(
                "surface01",
                &entry.folder.to_string().unwrap(),
                &entry.file_name.to_string().unwrap(),
                &entry.file_name2.to_string().unwrap(),
                false,
            )
            .expect("stock scripted object model");
        let scene = context.scene.borrow().scene.clone();
        let placeholder = CoreEntity::create("missing_model".into(), true);
        for object in [&model, &placeholder] {
            object.add_tag(TAG_OBJECT);
            object.add_component(
                IPal4ObjectComponent::uuid(),
                Pal4ObjectComponent::create(entry.clone(), kind, Mat44::new_identity())
                    .query_interface::<IComponent>()
                    .unwrap(),
            );
            scene.add_entity(object.clone());
        }
        scene.load();
        assert!(gob_scale_model_loaded(&model));
        assert!(!gob_scale_model_loaded(&placeholder));

        context.enable_object("surface01", false);
        assert!(context.start_gob_scale("surface01", 2., 1.).is_none());
        context.enable_object("surface01", true);
        model.set_visible(false);
        let done = context.start_gob_scale("surface01", 2., 1.).unwrap();
        let model_less = context.start_gob_scale("missing_model", 2., 1.).unwrap();
        context.tick_gob_scales(0.5);
        assert!(!done.get() && !model_less.get());
        context.enable_object("surface01", false);
        context.tick_gob_scales(0.5);
        assert!(done.get() && model_less.get());
        let axes = GobScaleTask::basis_lengths;
        assert!((axes(model.transform().borrow().matrix()).x - 2.).abs() < 0.00001);
        assert_eq!(axes(placeholder.transform().borrow().matrix()).x, 1.);
    }

    #[test]
    fn nonpositive_actor_fades_finish_on_the_first_poll_not_at_submission() {
        use super::{ActorBlend, Pal4Scene};
        use radiance::scene::CoreEntity;

        for duration in [0., -1.] {
            let mut scene = Pal4Scene::new_empty();
            let actor = CoreEntity::create("actor".into(), true);
            let mut queue = Vec::new();
            let out = ActorBlend::schedule(
                &mut queue,
                &mut scene,
                actor.clone(),
                duration,
                false,
                false,
            );
            assert!(actor.visible() && !out.get());
            queue.retain_mut(|fade| !fade.advance(&mut scene, 0.));
            assert!(!actor.visible() && out.get());

            let fade_in =
                ActorBlend::schedule(&mut queue, &mut scene, actor.clone(), duration, true, false);
            assert!(actor.visible() && !fade_in.get());
            queue.retain_mut(|fade| !fade.advance(&mut scene, 0.));
            assert!(actor.visible() && fade_in.get());
            assert!(queue.is_empty());
        }
    }

    #[test]
    fn actor_blend_out_hides_at_completion_but_blend_in_does_not_reinsert() {
        use super::{ActorBlend, Pal4Scene};
        use radiance::scene::CoreEntity;
        let mut scene = Pal4Scene::new_empty();
        let entity = CoreEntity::create("player".into(), true);
        let mut blend = ActorBlend::new(entity.clone(), 0.5, false);
        let completed = blend.completed.clone();
        assert!(!blend.advance(&mut scene, 0.25));
        assert!(entity.visible());
        assert!(entity.enabled());
        assert!(!completed.get());
        assert!(!blend.advance(&mut scene, 0.));
        assert!(blend.advance(&mut scene, 0.25));
        assert!(!entity.visible());
        assert!(!entity.enabled());
        assert!(completed.get());
        let blend_in = || ActorBlend::new(entity.clone(), 0.5, true);
        let mut blend = blend_in();
        let cancelled = blend.completed.clone();
        assert!(!blend.advance(&mut scene, 0.25));
        drop(blend);
        assert!(cancelled.get());
        assert!(
            !entity.visible(),
            "cancellation must not reinsert the actor"
        );
        assert!(blend_in().advance(&mut scene, 0.5));
        assert!(!entity.visible(), "completion must not reinsert the actor");
    }

    #[test]
    #[ignore = "requires original PAL4 gameplay database; set PAL4_ASSET_ROOT"]
    fn npc_blends_detach_the_captured_ground_route_at_native_removal_points() {
        use super::*;
        use crate::openpal4::scene::TAG_NPC;
        use radiance::scene::CoreEntity;

        let mut vm = headless_stock_test_vm();
        let ctx = vm.vm_context_mut();
        let actor = CoreEntity::create("4100".into(), true);
        actor.add_tag(TAG_NPC);
        ctx.scene.borrow().scene.add_entity(actor.clone());
        let key = ActorId::Npc(actor.name());
        let start = Vec3::new(1., 0., 1.);
        let goal = Vec3::new(2., 0., 2.);
        let floor = Rc::new(
            NpcFloor::from_triangles(vec![[
                Vec3::new(0., 0., 0.),
                Vec3::new(0., 0., 10.),
                Vec3::new(10., 0., 0.),
            ]])
            .unwrap(),
        );
        let moving = ctx.moving_entities.clone();
        let schedule = |owner| {
            schedule_npc_ground_move(
                &mut moving.borrow_mut(),
                key.clone(),
                owner,
                goal,
                floor.clone(),
                floor.route(start, goal, 0.).unwrap(),
                ScriptNpcGroundMotion::Run,
            )
        };

        let route = schedule(actor.clone());
        let fade_out = ctx.blend_npc("4100", 0.3, false).unwrap();
        ctx.begin_world_update(0.125);
        assert!(actor.visible() && !route.get() && !fade_out.get());
        ctx.begin_world_update(0.25);
        assert!(!actor.visible() && route.get() && fade_out.get());

        let route = schedule(actor.clone());
        let fade_in = ctx.blend_npc("4100", 0.5, true).unwrap();
        assert!(actor.visible() && route.get() && !fade_in.get());
        let new_route = schedule(actor.clone());
        ctx.begin_world_update(0.5);
        assert!(actor.visible() && !new_route.get() && fade_in.get());

        let fade_out = ctx.blend_npc("4100", 0.5, false).unwrap();
        let other_route = schedule(CoreEntity::create("4100".into(), true));
        ctx.begin_world_update(0.5);
        assert!(fade_out.get() && !other_route.get());
    }

    #[test]
    fn monster_blend_out_keeps_the_monster_active_until_the_deadline() {
        use super::{ActorBlend, Pal4Scene};
        use crate::openpal4::scene::{FieldMonster, FieldMonsterAiState};
        use radiance::{math::Vec3, scene::CoreEntity};

        let mut scene = Pal4Scene::new_empty();
        let name = "m14-08-01";
        let entity = CoreEntity::create(name.into(), true);
        scene.field_monsters.push(FieldMonster {
            name: name.into(),
            entity: entity.clone(),
            script_visible: true,
            home_position: Vec3::new(0., 0., 0.),
            alert_radius: 0.,
            alert_propagation_radius: 0.,
            chain_radius: 0.,
            contact_script: Some("func7001".into()),
            max_pursuit_speed: 0.,
            monster_ids: vec![],
            monster_slots: vec![],
            facing_rad: 0.,
            ai_state: FieldMonsterAiState::Chasing,
            navigation: Default::default(),
            pursuit_suppressed: false,
            defeated: false,
            flee_cooldown_sec: 0.,
            skill_state: Default::default(),
        });

        let mut blends = Vec::new();
        let monster = scene.get_monster(name).unwrap();
        ActorBlend::schedule(&mut blends, &mut scene, monster, 1., false, false);
        blends.retain_mut(|blend| !blend.advance(&mut scene, 0.5));
        assert!(entity.visible() && entity.enabled());
        assert!(scene.script_monster_visible(name));
        assert!(matches!(
            scene.field_monsters[0].ai_state,
            FieldMonsterAiState::Chasing
        ));
        blends.retain_mut(|blend| !blend.advance(&mut scene, 0.5));
        assert!(!entity.visible() && !entity.enabled());
        assert!(!scene.script_monster_visible(name));
        assert!(matches!(
            scene.field_monsters[0].ai_state,
            FieldMonsterAiState::Idle
        ));
        assert!(blends.is_empty());
        let fade_in = ActorBlend::schedule(&mut blends, &mut scene, entity, 1., true, false);
        assert!(!fade_in.get());
        assert!(scene.script_monster_visible(name));
    }

    #[test]
    #[ignore = "requires original PAL4 actor model 466; set PAL4_ASSET_ROOT"]
    fn stock_monster_fade_in_preserves_idle_and_blends_from_other_clips() {
        use super::{ActorBlend, Pal4Scene, object_armature};
        use crate::openpal4::{
            actor::{
                IPal4ActorAnimationControllerExt, Pal4ActorAnimationConfig,
                Pal4ActorAnimationController,
            },
            comdef::IPal4ActorAnimationController,
            object_blend::tests::eft_fixture_loader,
            scene::TAG_MONSTER,
        };
        use radiance::{
            comdef::{IComponent, IEntityExt},
            components::mesh::skinned_mesh::ArmatureComponent,
            math::Vec3,
        };

        let actors = std::path::PathBuf::from(std::env::var_os("PAL4_ASSET_ROOT").unwrap())
            .join("gamedata/PALActor");
        let loader = eft_fixture_loader(
            mini_fs::MiniFs::new(false).mount("/gamedata/PALActor", mini_fs::LocalFs::new(&actors)),
        );
        let monster = loader.load_actor("m14-08-01", "466", None).unwrap();
        monster.add_tag(TAG_MONSTER);
        monster.set_visible(false);
        let idle = loader.load_animation("466", "Z01").unwrap();
        let mut scene = Pal4Scene::new_empty();
        scene.scene.add_entity(monster.clone());
        let mut blends = Vec::new();
        let armature_handle = object_armature(&monster).unwrap();
        let armature = armature_handle.inner::<ArmatureComponent>();
        let controller = monster
            .get_component(IPal4ActorAnimationController::uuid())
            .and_then(|component| component.query_interface::<IPal4ActorAnimationController>())
            .unwrap();
        controller
            .inner::<Pal4ActorAnimationController>()
            .initialize_field_monster_animation();
        assert!(armature.animation_looping());
        let expected_length = idle
            .keyframes
            .iter()
            .filter_map(|track| track.last().map(|frame| frame.timestamp))
            .fold(0.0_f32, f32::max);
        assert!(expected_length > 0.0);
        assert_eq!(armature.animation_length(), expected_length);
        armature_handle
            .query_interface::<IComponent>()
            .unwrap()
            .on_updating(0.125);
        let tick = armature.animation_tick();
        assert!(tick > 0.0);
        scene.set_actor_visible_with_removal(&monster, true);
        Pal4Scene::start_monster_idle(&monster, false);
        assert_eq!(armature.animation_tick(), tick);

        let completion =
            ActorBlend::schedule(&mut blends, &mut scene, monster.clone(), 1., true, false);
        assert!(monster.visible());
        assert!(!completion.get());
        assert_eq!(armature.animation_length(), expected_length);
        assert_eq!(armature.animation_tick(), tick);

        let component = armature_handle.query_interface::<IComponent>().unwrap();
        let walking = loader.load_animation("466", "C02").unwrap();
        let bones = armature.bones();
        let (bone, from, to) = walking
            .keyframes
            .iter()
            .zip(&idle.keyframes)
            .zip(&bones)
            .find_map(|((from, to), bone)| {
                let (from, to) = (from.first()?.position, to.first()?.position);
                (Vec3::sub(&to, &from).norm() > 0.01).then_some((bone, from, to))
            })
            .expect("stock walk and idle have different start poses");

        for final_delta in [0.25, 0.375] {
            controller.play_action("C02", Pal4ActorAnimationConfig::Looping);
            component.on_updating(0.125);
            ActorBlend::schedule(&mut blends, &mut scene, monster.clone(), 1., true, false);

            for (delta, progress) in [(0.125, 0.), (0.125, 0.25), (final_delta, 1.)] {
                component.on_updating(delta);
                let expected = Vec3::lerp(&from, &to, progress);
                assert!(Vec3::sub(&bone.transform().borrow().position(), &expected).norm() < 0.001);
                assert_eq!(armature.animation_tick(), 0.);
            }
            component.on_updating(0.125);
            assert_eq!(armature.animation_tick(), 0.125);
        }
    }

    #[test]
    #[ignore = "requires original PAL4 party models; set PAL4_ASSET_ROOT"]
    fn stock_actor_blends_publish_native_alpha_without_recoloring_the_other_instance() {
        use super::{ActorBlend, Pal4Scene};
        use crate::openpal4::object_blend::{Model, tests::eft_fixture_loader};

        let actors = std::path::PathBuf::from(std::env::var_os("PAL4_ASSET_ROOT").unwrap())
            .join("gamedata/PALActor");
        let loader = eft_fixture_loader(
            mini_fs::MiniFs::new(false).mount("/gamedata/PALActor", mini_fs::LocalFs::new(&actors)),
        );
        let mut scene = Pal4Scene::new_empty();
        for id in ["101", "103", "105", "106"] {
            let actor = loader.load_actor("fading", id, None).unwrap();
            let other = loader.load_actor("other", id, None).unwrap();
            let model = Model::new_clump(&actor).unwrap();
            let other = Model::new_clump(&other).unwrap();
            let has_alpha = |alpha| model.has_color(Some([255, 255, 255, alpha]));

            for (visible, start, sample) in [(false, 255, 178), (true, 0, 76)] {
                let mut blend = ActorBlend::new(actor.clone(), 1., visible);
                blend.start(&mut scene);
                assert!(has_alpha(start), "{id}: start");
                assert!(!blend.advance(&mut scene, 0.3));
                assert!(has_alpha(sample), "{id}: running");
                assert!(other.has_color(None), "{id}: shared material changed");
                assert!(blend.advance(&mut scene, 0.75));
                assert!(has_alpha(255), "{id}: completion");
                assert_eq!(actor.visible(), visible);
            }

            let mut blends = Vec::new();
            let out =
                ActorBlend::schedule(&mut blends, &mut scene, actor.clone(), 0.5, false, false);
            let blend_in =
                ActorBlend::schedule(&mut blends, &mut scene, actor.clone(), 1., true, false);
            assert!(!out.get());
            blends.retain_mut(|blend| !blend.advance(&mut scene, 0.25));
            assert!(has_alpha(63), "{id}: later task writes last");
            blends.retain_mut(|blend| !blend.advance(&mut scene, 0.25));
            assert!(out.get());
            assert!(!blend_in.get());
            assert!(
                !actor.visible(),
                "{id}: earlier task still removes the actor"
            );
            blends.retain_mut(|blend| !blend.advance(&mut scene, 0.5));
            assert!(blend_in.get());
            assert!(
                !actor.visible(),
                "{id}: finishing blend-in does not reinsert"
            );
            assert!(blends.is_empty());
        }
    }

    #[test]
    fn normalize_track_name_strips_extension_and_lowercases() {
        // Music.csb passes mp3 names; on disk tracks are lowercase .smp.
        assert_eq!(normalize_track_name("P10.mp3"), "p10");
        assert_eq!(normalize_track_name("P02.MP3"), "p02");
    }

    #[test]
    fn normalize_track_name_passes_through_bare_names() {
        assert_eq!(normalize_track_name("p10"), "p10");
        // Dashes are not extension separators.
        assert_eq!(normalize_track_name("p01-1"), "p01-1");
        assert_eq!(normalize_track_name("WA15"), "wa15");
    }

    fn headless_stock_test_vm() -> super::ScriptVm<super::Pal4VmContext> {
        use super::*;

        struct NoInput;
        impl InputEngine for NoInput {
            fn get_key_state(&self, _: radiance::input::Key) -> radiance::input::KeyState {
                Default::default()
            }
            fn get_axis_state(&self, _: radiance::input::Axis) -> radiance::input::AxisState {
                Default::default()
            }
        }
        stock_test_vm(
            Rc::new(UiManager::new_headless()),
            Rc::new(RefCell::new(NoInput)),
        )
    }

    #[test]
    #[ignore = "requires original PAL4 gameplay database; set PAL4_ASSET_ROOT"]
    fn unused_quest_percentage_host_does_not_change_save_metadata() {
        use crate::openpal4::scripting;

        let mut vm = headless_stock_test_vm();
        vm.vm_context
            .persistent_state_mut()
            .add_quest_percentage(42);
        let bindings = scripting::create_context();
        let host = bindings
            .functions()
            .iter()
            .position(|binding| binding.name == "giAddQuestComplatePercentage")
            .unwrap();

        vm.stack_push(123_i32);
        vm.stack_push(25_i32);
        bindings.call_function(&mut vm, host);
        assert_eq!(vm.stack_pop::<i32>(), 123);
        assert_eq!(vm.vm_context.persistent_state().quest_percentage(), 42);
    }

    #[test]
    #[ignore = "requires original PAL4 gameplay database; set PAL4_ASSET_ROOT"]
    fn script_player_level_uses_absolute_slots_and_rejects_out_of_range_ids() {
        use super::*;
        use crate::scripting::angelscript::{
            ScriptFunction, TraceEventKind, trace::test_support::VecSink,
        };

        let mut vm = headless_stock_test_vm();
        {
            let mut state = vm.vm_context.persistent_state_mut();
            state.player_mut(0).level = 7;
            state.player_mut(3).level = 27;
            state.set_in_team(3, false);
        }
        let trace = Rc::new(VecSink::new());
        vm.set_trace_sink(Some(trace.clone()));
        for (role, level) in [(0_i32, 7), (3, 27), (4, -1), (i32::MAX, -1), (-1, -1)] {
            // Set4 <role>; CallSys -116 (slot 115); Suspend.
            let mut inst = vec![2, 0, 0, 0];
            inst.extend(role.to_le_bytes());
            inst.extend([97, 0, 0, 0]);
            inst.extend((-116_i32).to_le_bytes());
            inst.extend([108, 0, 0, 0]);
            let module =
                ScriptModule::test_module(vec![ScriptFunction::test_function("test_level", inst)]);
            vm.set_function(Rc::new(RefCell::new(module)), 0);
            vm.execute_script_tick(0.0);
            let actual = trace
                .drain()
                .into_iter()
                .find_map(|event| match event.kind {
                    TraceEventKind::CallSys {
                        sysfn_name,
                        r1_after,
                        ..
                    } if sysfn_name == "giGetPlayerLevel" => Some(r1_after as i32),
                    _ => None,
                });
            assert_eq!(actual, Some(level), "role {role}");
        }
    }

    #[test]
    #[ignore = "requires original PAL4 gameplay database; set PAL4_ASSET_ROOT"]
    fn script_leader_nonmember_changes_selection_without_activating_actor_or_camera() {
        use super::*;

        let mut vm = headless_stock_test_vm();
        let ctx = &mut vm.vm_context;
        ctx.scene_manager
            .push_scene(ctx.scene.borrow().scene.clone());
        ctx.set_leader(0);
        ctx.enable_player(1, false);
        ctx.enable_player(2, true);
        let target = Vec3::new(1., 2., 3.);
        {
            let mut state = ctx.persistent_state_mut();
            state.set_in_team(1, false);
            state.set_in_team(2, false);
            state.set_camera_target(Some(target));
            state.set_camera_auto_seek(true);
        }
        let camera_before = ctx.camera_position();

        for (slot, active) in [(1, false), (2, true)] {
            ctx.set_script_leader(slot as i32);
            let actor = ctx.scene.borrow().get_player(slot);
            let state = ctx.persistent_state();
            assert_eq!(state.leader(), slot);
            assert_eq!((actor.visible(), actor.enabled()), (active, active));
            assert!(state.camera_follows_player(0));
            assert!(!state.camera_follows_player(slot));
            assert!(Vec3::sub(&state.camera_target().unwrap(), &target).norm() < 0.001);
            assert!(Vec3::sub(&ctx.camera_position(), &camera_before).norm() < 0.001);
        }

        ctx.persistent_state_mut().set_in_team(1, true);
        ctx.set_script_leader(1);
        assert_eq!(ctx.leader(), 1);
        let actor = ctx.scene.borrow().get_player(1);
        assert!(actor.visible() && actor.enabled());
    }

    #[test]
    #[ignore = "requires original PAL4 M03/M06 scripts and GOBs; set PAL4_ASSET_ROOT"]
    fn stock_periodic_callbacks_reset_only_inactive_numbered_items() {
        check_stock_periodic_item_reset("M06", "1B", &["item201"], &["item001", "cover02"]);
        check_stock_periodic_item_reset(
            "M03",
            "3",
            &["item209", "item210"],
            &["item001", "item015"],
        );
    }

    fn check_stock_periodic_item_reset(
        world: &str,
        block: &str,
        resets: &[&str],
        untouched: &[&str],
    ) {
        use super::*;
        use crate::openpal4::{
            comdef::IPal4ObjectComponent, object_component::Pal4ObjectComponent, scene::TAG_OBJECT,
        };
        use crate::scripting::angelscript::{TraceEvent, TraceEventKind, TraceSink};
        use fileformats::pal4::gob::GobFixedProperty;
        use radiance::comdef::IComponent;

        #[cfg(vulkan)]
        use crate::openpal4::field_order::FieldClump;
        #[cfg(vulkan)]
        use radiance::scene::CoreEntity;

        #[derive(Default)]
        struct Trace(Cell<bool>);
        impl TraceSink for Trace {
            fn record(&self, event: TraceEvent) {
                if matches!(event.kind, TraceEventKind::FnExit { name, depth: 0 } if name == "func9001")
                {
                    self.0.set(true);
                }
            }
        }

        let mut vm = headless_stock_test_vm();
        let trace = Rc::new(Trace::default());
        vm.set_trace_sink(Some(trace.clone()));
        vm.vm_context
            .persistent_state_mut()
            .set_scene(world.into(), block.into());
        vm.vm_context.persistent_state_mut().set_leader(3);
        vm.vm_context
            .persistent_state_mut()
            .set_player_locked(false);
        let script = vm.vm_context.loader.load_script_module(world).unwrap();
        let gob = vm.vm_context.loader.load_gob(world, block).unwrap();
        let scene = vm.vm_context.scene.clone();
        let objects: Vec<_> = resets
            .iter()
            .chain(untouched)
            .copied()
            .map(|name| {
                let (index, entry) = gob
                    .entries
                    .iter()
                    .enumerate()
                    .find(|(_, entry)| entry.name.to_string().as_deref().ok() == Some(name))
                    .unwrap();
                let entity = if resets.contains(&name) {
                    vm.vm_context
                        .loader
                        .load_object(
                            name,
                            &entry.folder.to_string().unwrap(),
                            &entry.file_name.to_string().unwrap(),
                        )
                        .unwrap()
                } else {
                    radiance::debug::create_box_entity(vm.vm_context.loader.component_factory())
                };
                entity.set_name(name);
                entity.add_tag(TAG_OBJECT);
                let scale = entry
                    .get_property(GobFixedProperty::SCALE)
                    .and_then(|property| property.value_f32())
                    .unwrap_or(1.);
                let pose = *entity
                    .transform()
                    .borrow_mut()
                    .scale_local(&Vec3::new(scale, scale, scale))
                    .rotate_axis_angle_local(&Vec3::BACK, entry.rotation[2].to_radians())
                    .rotate_axis_angle_local(&Vec3::UP, entry.rotation[1].to_radians())
                    .rotate_axis_angle_local(&Vec3::EAST, entry.rotation[0].to_radians())
                    .set_position(&Vec3::from(entry.position))
                    .matrix();
                entity.add_component(
                    IPal4ObjectComponent::uuid(),
                    Pal4ObjectComponent::create(
                        entry.clone(),
                        gob.header.object_types[index],
                        pose,
                    )
                    .query_interface::<IComponent>()
                    .unwrap(),
                );
                scene.borrow().scene.add_entity(entity.clone());
                if resets.contains(&name) {
                    #[cfg(vulkan)]
                    let clump = entity
                        .inner::<CoreEntity>()
                        .user_data::<FieldClump>()
                        .unwrap();
                    assert!(scene.borrow().enable_object(name, true).is_some());
                    assert!(vm.vm_context.start_object_reward(entity.clone()), "{name}");
                    assert!(scene.borrow().object_active(name));
                    vm.vm_context.tick_research_fades(1.);
                    assert!(scene.borrow().object_active(name));
                    assert!(entity.visible());
                    assert!(
                        super::super::object_blend::Model::new_clump(&entity)
                            .unwrap()
                            .has_color(Some([0; 4]))
                    );
                    #[cfg(vulkan)]
                    assert!(clump.registered_after.get().is_some());
                    let key = vm.vm_context.reward_key(&entity);
                    let state = vm.vm_context.persistent_state();
                    let progress = state.object_reward(&key).unwrap();
                    assert_eq!(progress.remaining, 0);
                    assert_eq!(
                        serde_json::to_value(progress).unwrap()["pickup_active"],
                        false
                    );
                    drop(state);
                    vm.vm_context.tick_research_fades(2.0_f32.powi(-25));
                    assert!(!scene.borrow().object_active(name));
                    #[cfg(vulkan)]
                    assert!(clump.registered_after.get().is_none());
                } else {
                    assert!(scene.borrow().enable_object(name, false).is_some());
                }
                entity
                    .transform()
                    .borrow_mut()
                    .set_position(&Vec3::new(1., 2., 3.));
                (name, entity, pose)
            })
            .collect();

        let run = |vm: &mut ScriptVm<Pal4VmContext>| {
            trace.0.set(false);
            assert!(vm.queue_time_script(script.clone(), "func9001"));
            assert!(
                (0..16).any(|_| vm.execute_script_tick(0.) && trace.0.get()),
                "{world}/{block}: callback did not return"
            );
            vm.execute_script_tick(0.);
        };
        run(&mut vm);

        for (name, entity, pose) in &objects {
            let reset = resets.contains(name);
            assert_eq!(
                scene.borrow().object_active(name),
                reset,
                "{world}/{block}: {name}"
            );
            if reset {
                assert_eq!(entity.transform().borrow().matrix().floats(), pose.floats());
                #[cfg(vulkan)]
                assert!(
                    entity
                        .inner::<CoreEntity>()
                        .user_data::<FieldClump>()
                        .unwrap()
                        .registered_after
                        .get()
                        .is_some()
                );
                let key = vm.vm_context.reward_key(entity);
                assert_eq!(
                    vm.vm_context
                        .persistent_state()
                        .object_reward(&key)
                        .unwrap()
                        .remaining,
                    1,
                    "{world}/{block}: {name} must be collectible again"
                );
            } else {
                let pos = entity.transform().borrow().position();
                assert_eq!([pos.x, pos.y, pos.z], [1., 2., 3.]);
            }
        }

        objects[0]
            .1
            .transform()
            .borrow_mut()
            .set_position(&Vec3::new(4., 5., 6.));
        run(&mut vm);
        assert!(scene.borrow().object_active(objects[0].0));
        let pos = objects[0].1.transform().borrow().position();
        assert_eq!([pos.x, pos.y, pos.z], [4., 5., 6.]);

        let restore_rewards = |vm: &mut ScriptVm<Pal4VmContext>| {
            let save = serde_json::to_string(&*vm.vm_context.persistent_state()).unwrap();
            *vm.vm_context.persistent_state_mut() = serde_json::from_str(&save).unwrap();
            vm.vm_context.restore_object_rewards();
        };
        for (name, entity, _) in objects.iter().filter(|(name, _, _)| resets.contains(name)) {
            vm.vm_context.enable_object(name, false);
            assert!(scene.borrow().enable_object(name, true).is_some());
            restore_rewards(&mut vm);
            assert!(!scene.borrow().object_active(name));
            #[cfg(vulkan)]
            let clump = entity
                .inner::<CoreEntity>()
                .user_data::<FieldClump>()
                .unwrap();
            #[cfg(vulkan)]
            assert!(clump.registered_after.get().is_none());

            vm.vm_context.enable_object(name, true);
            assert!(scene.borrow().enable_object(name, false).is_some());
            restore_rewards(&mut vm);
            assert!(scene.borrow().object_active(name));
            #[cfg(vulkan)]
            assert!(clump.registered_after.get().is_some());
            assert!(vm.vm_context.start_object_reward(entity.clone()));
            vm.vm_context.tick_research_fades(1.01);
            assert!(!scene.borrow().object_active(name));
        }
    }

    #[test]
    #[ignore = "requires original PAL4 gameplay database; set PAL4_ASSET_ROOT"]
    fn arena_getters_return_owned_world_and_gameplay_block_strings() {
        use crate::{openpal4::scripting, scripting::angelscript::GlobalFunctionState};

        let mut vm = headless_stock_test_vm();
        let bindings = scripting::create_context();
        let [name, area] = ["giArenaGetName", "giArenaGetArea"].map(|host| {
            bindings
                .functions()
                .iter()
                .position(|binding| binding.name == host)
                .unwrap()
        });
        let mut returns = Vec::new();
        for (world, base, variant, effective) in [
            ("q04", "CN05Y", "CN05Ya", "CN05Ya"),
            ("Q04", "CN05Y", "", "CN05Y"),
            ("", "", "", ""),
        ] {
            vm.vm_context
                .persistent_state_mut()
                .set_scene_with_sub_block(world.into(), base.into(), variant.into());
            for (slot, expected) in [(name, world), (area, effective)] {
                assert!(matches!(
                    bindings.call_function(&mut vm, slot),
                    GlobalFunctionState::Completed
                ));
                returns.push((vm.robj, expected));
            }
        }
        for (handle, expected) in returns {
            assert_eq!(vm.get_object(handle).map(String::as_str), Some(expected));
        }
    }

    #[test]
    #[ignore = "requires original PAL4 gameplay database; set PAL4_ASSET_ROOT"]
    fn script_menu_grants_use_only_the_low_byte() {
        use crate::openpal4::scripting;

        let mut vm = headless_stock_test_vm();
        let bindings = scripting::create_context();
        let slot = bindings
            .functions()
            .iter()
            .position(|binding| binding.name == "giGrantSystemUi")
            .unwrap();
        for (tab, enabled, expected) in [(3, 0x100, false), (3, 0x101, true), (7, 0, false)] {
            vm.stack_push(enabled);
            vm.stack_push(tab);
            bindings.call_function(&mut vm, slot);
            assert_eq!(vm.vm_context.session().state().menu_enabled(tab), expected);
        }
        for tab in [-1, 8] {
            vm.stack_push(0_i32);
            vm.stack_push(tab);
            bindings.call_function(&mut vm, slot);
        }
        let session = vm.vm_context.session();
        assert!((0..7).all(|tab| session.state().menu_enabled(tab)));
        assert!(!session.state().menu_enabled(7));
    }

    #[test]
    #[ignore = "requires original PAL4 gameplay database; set PAL4_ASSET_ROOT"]
    fn smith_and_magic_script_grants_use_only_the_low_byte() {
        use crate::openpal4::scripting;

        let mut vm = headless_stock_test_vm();
        let bindings = scripting::create_context();
        let [smith, magic] = ["giGrantSmithSystem", "giGrantMagicSystem"].map(|host| {
            bindings
                .functions()
                .iter()
                .position(|binding| binding.name == host)
                .unwrap()
        });
        for (args, expected) in [
            ([0x100, 0x101, 0x80, -256], [false, true, true, false]),
            ([0x81, -256, 0x100, -1], [true, false, false, true]),
        ] {
            for (slot, count) in [(smith, 4), (magic, 2)] {
                for &value in args[..count].iter().rev() {
                    vm.stack_push(value);
                }
                bindings.call_function(&mut vm, slot);
            }
            let session = vm.vm_context.session();
            let state = session.state();
            assert_eq!(
                [0, 1, 2, 3].map(|mode| state.smith_mode_granted(mode)),
                expected
            );
            assert_eq!(
                [state.magic_elements_granted(), state.magic_learn_granted()],
                [expected[0], expected[1]]
            );
        }
    }

    #[test]
    #[ignore = "requires original PAL4 gameplay database; set PAL4_ASSET_ROOT"]
    fn script_reward_notices_use_only_the_low_byte() {
        use crate::openpal4::scripting;

        let mut vm = headless_stock_test_vm();
        let bindings = scripting::create_context();
        let [add, remove, unlock] =
            ["giAddProperty", "giDelProperty", "giAddPrescription"].map(|host| {
                bindings
                    .functions()
                    .iter()
                    .position(|binding| binding.name == host)
                    .unwrap()
            });
        let mut recipes = vm
            .vm_context
            .session()
            .catalog()
            .prescriptions
            .keys()
            .copied()
            .collect::<Vec<_>>();
        recipes.sort_unstable();
        for (notice, recipe, visible) in [(0x100, recipes[0], false), (0x80, recipes[1], true)] {
            let property = 3101;
            let before = vm.vm_context.persistent_state().equipment_count(property);
            for (slot, args) in [
                (add, &[property, 1, notice][..]),
                (remove, &[property, 1, notice][..]),
                (unlock, &[recipe, notice][..]),
            ] {
                vm.vm_context
                    .session_handle()
                    .borrow_mut()
                    .show_reward_notice("previous".into());
                for &value in args.iter().rev() {
                    vm.stack_push(value);
                }
                bindings.call_function(&mut vm, slot);
                let session = vm.vm_context.session();
                let message = session.reward_notice().unwrap();
                assert_eq!(
                    message != "previous",
                    visible,
                    "{}",
                    bindings.functions()[slot].name
                );
                let state = session.state();
                assert_eq!(
                    state.equipment_count(property),
                    before + i32::from(slot == add)
                );
                if slot == unlock {
                    assert!(state.has_prescription(recipe));
                }
            }
        }
    }

    #[test]
    #[ignore = "requires original PAL4 gameplay database and music; set PAL4_ASSET_ROOT"]
    fn bgm_config_records_or_clears_selection_without_playback() {
        use super::*;
        use crate::{openpal4::scripting, scripting::angelscript::GlobalFunctionState};

        let mut vm = headless_stock_test_vm();
        let bindings = scripting::create_context();
        let slot = bindings
            .functions()
            .iter()
            .position(|binding| binding.name == "giBGMConfigSetMusic")
            .unwrap();
        let configure = |vm: &mut ScriptVm<Pal4VmContext>, name: &str| {
            let handle = vm.push_object(name.into());
            vm.stack_push(handle as i32);
            assert!(matches!(
                bindings.call_function(vm, slot),
                GlobalFunctionState::Completed
            ));
        };

        configure(&mut vm, "P10.mp3");
        assert_eq!(vm.vm_context.bgm_baseline_track.as_deref(), Some("p10"));
        assert!(vm.vm_context.bgm_source.is_none());

        vm.vm_context_mut().play_bgm("p56").unwrap();
        for (name, expected) in [("P10.mp3", Some("p10")), ("", None)] {
            configure(&mut vm, name);
            assert_eq!(vm.vm_context.bgm_baseline_track.as_deref(), expected);
            assert_eq!(vm.vm_context.bgm_current.as_deref(), Some("p56"));
            assert!(vm.vm_context.bgm_fading_out.is_empty());
        }
    }

    #[test]
    #[ignore = "requires original PAL4 gameplay database and music; set PAL4_ASSET_ROOT"]
    fn field_music_transition_fades_baselines_and_preserves_protected_script_music() {
        let mut vm = headless_stock_test_vm();
        let ctx = vm.vm_context_mut();

        ctx.play_bgm("p56").unwrap();
        ctx.apply_scene_music_selection(Some("P56.mp3".into()));
        assert!(ctx.bgm_fading_out.is_empty());
        assert_eq!(ctx.bgm_source.as_ref().unwrap().gain, 1.);

        ctx.apply_scene_music_selection(Some("P10.mp3".into()));
        assert_eq!(ctx.bgm_current.as_deref(), Some("p10"));
        assert_eq!(ctx.bgm_source.as_ref().unwrap().gain, 0.);
        assert_eq!(ctx.bgm_source.as_ref().unwrap().gain_per_second, 1. / 3.);
        assert_eq!(ctx.bgm_fading_out[0].gain_per_second, -1.);

        ctx.play_bgm("p56").unwrap();
        ctx.apply_scene_music_selection(None);
        assert!(ctx.bgm_current.is_none());
        assert!(ctx.bgm_baseline_track.is_none());
        assert_eq!(ctx.bgm_fading_out[0].gain_per_second, -1.);

        ctx.play_script_bgm("p56", 0, 0., 0.).unwrap();
        ctx.apply_scene_music_selection(Some("P10.mp3".into()));
        assert!(ctx.script_music_active);
        assert_eq!(ctx.bgm_current.as_deref(), Some("p56"));
        assert_eq!(ctx.bgm_baseline_track.as_deref(), Some("p10"));
        ctx.stop_script_bgm(2, 2.5);
        ctx.apply_scene_music_selection(None);
        assert!(!ctx.script_music_active);
        assert!(ctx.bgm_current.is_none());
        assert_eq!(ctx.bgm_fading_out.last().unwrap().gain_per_second, -1.);
    }

    #[test]
    #[ignore = "requires original PAL4 gameplay database; set PAL4_ASSET_ROOT"]
    fn scripted_combat_empty_launch_does_not_wait_or_discard_staged_parameters() {
        use super::*;
        use crate::{openpal4::scripting, scripting::angelscript::GlobalFunctionState};

        let mut vm = headless_stock_test_vm();
        let bindings = scripting::create_context();
        let call = |vm: &mut ScriptVm<Pal4VmContext>, name, args: &[i32]| {
            let slot = bindings
                .functions()
                .iter()
                .position(|binding| binding.name == name)
                .unwrap();
            for &arg in args.iter().rev() {
                vm.stack_push(arg);
            }
            bindings.call_function(vm, slot)
        };
        let scene = vm.push_object("M01".into()) as i32;
        call(&mut vm, "giConfigCombatParam", &[256, 3, 401, 2]);
        assert!(matches!(
            call(&mut vm, "giStartCombat", &[scene]),
            GlobalFunctionState::Completed
        ));
        assert!(!vm.vm_context.session().has_pending_battle());

        call(&mut vm, "giConfigCombatParam", &[256, 4, 402, 99]);
        call(&mut vm, "giAddCombatMonster", &[402, -1]);
        assert!(matches!(
            call(&mut vm, "giStartCombat", &[scene]),
            GlobalFunctionState::Yield(_)
        ));
        let request = vm.vm_context.session().take_pending_battle().unwrap();
        assert!(request.config.force_manual_entry);
        assert!(request.config.allow_defeat_continue);
        assert_eq!(request.config.round_limit, 4);
        assert_eq!(request.config.round_limit_monster_id, 402);
        assert_eq!(request.config.round_limit_outcome, 2);
    }

    #[test]
    #[ignore = "requires original PAL4 gameplay database and p56.smp; set PAL4_ASSET_ROOT"]
    fn script_music_resume_restores_live_voice_or_restarts_retained_track() {
        use super::*;
        use crate::openpal4::scripting;

        let mut vm = headless_stock_test_vm();
        let bindings = scripting::create_context();
        let call = |vm: &mut ScriptVm<Pal4VmContext>, name| {
            let slot = bindings
                .functions()
                .iter()
                .position(|binding| binding.name == name)
                .unwrap();
            bindings.call_function(vm, slot);
        };

        call(&mut vm, "giScriptMusicResume");
        assert!(vm.vm_context.bgm_source.is_none());
        let ctx = vm.vm_context_mut();
        ctx.play_script_bgm("p56", 1, 2., 4.).unwrap();
        let voice = ctx.bgm_source.as_mut().unwrap();
        assert!(voice.update(0.5));
        ctx.stop_script_bgm(1, 2.5);
        call(&mut vm, "giScriptMusicPause");
        let voice = vm.vm_context.bgm_source.as_ref().unwrap();
        assert_eq!(voice.source.state(), AudioSourceState::Paused);

        call(&mut vm, "giScriptMusicResume");
        let voice = vm.vm_context.bgm_source.as_mut().unwrap();
        assert_eq!(voice.source.state(), AudioSourceState::Playing);
        assert_eq!(voice.gain, 0.25);
        assert!(voice.handoff.is_some());

        voice.source.stop();
        call(&mut vm, "giScriptMusicPause");
        let voice = vm.vm_context.bgm_source.as_ref().unwrap();
        assert_eq!(voice.source.state(), AudioSourceState::Stopped);
        call(&mut vm, "giScriptMusicResume");
        let ctx = vm.vm_context_mut();
        let voice = ctx.bgm_source.as_ref().unwrap();
        assert_eq!(voice.source.state(), AudioSourceState::Playing);
        assert_eq!(voice.gain, 1.);
        assert!(voice.handoff.is_none());
        assert_eq!(ctx.bgm_current.as_deref(), Some("p56"));
        assert!(ctx.script_music_active);
        assert_eq!(ctx.script_music_stop_policy, 1);

        ctx.stop_script_bgm(1, 2.);
        assert_eq!(ctx.script_music_deferred_fade, 2.);
        assert!(ctx.bgm_source.as_ref().unwrap().handoff.is_none());

        ctx.stop_script_bgm(0, 0.);
        call(&mut vm, "giScriptMusicResume");
        assert!(vm.vm_context.bgm_source.is_none());

        let ctx = vm.vm_context_mut();
        let stock_loader = ctx.loader.clone();
        ctx.loader =
            crate::openpal4::object_blend::tests::eft_fixture_loader(mini_fs::MiniFs::new(false));
        assert!(ctx.play_script_bgm("P56.mp3", 1, 2., 4.).is_err());
        assert!(ctx.bgm_source.is_none());
        assert_eq!(ctx.bgm_current.as_deref(), Some("p56"));
        ctx.loader = stock_loader;
        call(&mut vm, "giScriptMusicResume");
        let ctx = vm.vm_context_mut();
        let voice = ctx.bgm_source.as_ref().unwrap();
        assert_eq!(voice.source.state(), AudioSourceState::Playing);
        assert_eq!(voice.gain, 1.);
        assert!(voice.handoff.is_none());
        assert!(ctx.script_music_active);
        assert_eq!(ctx.script_music_stop_policy, 1);
    }

    #[test]
    #[ignore = "requires original PAL4 gameplay database and p56.smp; set PAL4_ASSET_ROOT"]
    fn arena_music_stop_uses_script_fade_unless_script_owns_bgm() {
        use super::*;
        use crate::openpal4::scripting;

        let mut vm = headless_stock_test_vm();
        let bindings = scripting::create_context();
        let slot = bindings
            .functions()
            .iter()
            .position(|binding| binding.name == "giArenaMusicStop")
            .unwrap();
        let stop = |vm: &mut ScriptVm<Pal4VmContext>, seconds: f32| {
            vm.stack_push(seconds);
            bindings.call_function(vm, slot);
        };

        vm.vm_context_mut().play_bgm("p56").unwrap();
        stop(&mut vm, 2.);
        let ctx = vm.vm_context_mut();
        assert!(ctx.bgm_current.is_none());
        let [tail] = ctx.bgm_fading_out.as_mut_slice() else {
            panic!("arena music should finish on its fade tail");
        };
        assert!(tail.update(1.));
        assert_eq!(tail.gain, 0.5);
        assert!(!tail.update(1.));

        ctx.play_bgm("p56").unwrap();
        stop(&mut vm, 0.1);
        let ctx = vm.vm_context_mut();
        assert!(ctx.bgm_current.is_none());
        assert!(ctx.bgm_fading_out.is_empty(), "no new fade tail");

        ctx.play_script_bgm("p56", 1, 0., 0.).unwrap();
        stop(&mut vm, 2.);
        assert_eq!(vm.vm_context.bgm_current.as_deref(), Some("p56"));
    }

    #[test]
    #[ignore = "requires original PAL4 gameplay database and Music.csb; set PAL4_ASSET_ROOT"]
    fn q04_music_uses_effective_gameplay_block() {
        let mut vm = headless_stock_test_vm();
        let ctx = vm.vm_context_mut();
        for variant in ["CN05Ya", "CN05Yb", "CN05Yc"] {
            ctx.session_mut().state_mut().set_scene_with_sub_block(
                "Q04".into(),
                "CN05Y".into(),
                variant.into(),
            );
            assert!(ctx.bgm_is_in_area(&variant.to_ascii_lowercase()));
            assert!(!ctx.bgm_is_in_area("CN05Y"));
            assert!(!ctx.is_night_time());
            assert_eq!(ctx.evaluate_scene_music("Q04"), None);
        }

        for (variant, night, track) in [("", true, None), ("CN05", false, Some("P10.mp3"))] {
            ctx.session_mut().state_mut().set_scene_with_sub_block(
                "Q04".into(),
                "CN05Y".into(),
                variant.into(),
            );
            let effective_block = if variant.is_empty() { "CN05Y" } else { variant };
            assert!(ctx.bgm_is_in_area(effective_block));
            assert_eq!(ctx.is_night_time(), night);
            assert_eq!(ctx.evaluate_scene_music("Q04").as_deref(), track);
        }
    }

    #[test]
    #[cfg(target_os = "windows")]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn q01_day_vs_night_bgm_and_script_music_stop_resume_baseline() {
        let mut vm = headless_npc_vm();
        let loader = vm.vm_context.loader.clone();
        let module = loader.load_music_module().unwrap();

        // Retail `giIsNightTime` (`0x5d7040`): block ending in 'y'/'Y' is night.
        let day_track = super::evaluate_scene_music_from_module(
            module.clone(),
            "Q01",
            "Q01",
            loader.crt_random(),
        );
        let night_track =
            super::evaluate_scene_music_from_module(module, "Q01", "q01y", loader.crt_random());
        assert!(
            day_track.is_some(),
            "daytime Q01_MUSIC must select a baseline track"
        );
        assert_ne!(day_track, night_track);

        // Verify `giScriptMusicStop(0, _)` resumes baseline, `giArenaMusicStop`
        // is a no-op during script music, and `flag == 2` defers until next block.
        let ctx = vm.vm_context_mut();
        let day_track = day_track.unwrap();
        let expected_baseline = normalize_track_name(&day_track);
        ctx.apply_scene_music_selection(Some(day_track));
        assert_eq!(ctx.bgm_current.as_deref(), Some(expected_baseline.as_str()));

        ctx.play_script_bgm("p01-1", 1, 2.5, 4.).unwrap();
        assert_eq!(ctx.bgm_current.as_deref(), Some("p01-1"));
        assert_eq!(ctx.script_music_stop_policy, 1);
        assert_eq!(ctx.script_music_deferred_fade, 4.);

        // `giArenaMusicStop` must not interrupt active script music.
        ctx.stop_arena_bgm(2.5);
        assert_eq!(ctx.bgm_current.as_deref(), Some("p01-1"));

        // `giScriptMusicStop(0, _)` stops script music and resumes baseline.
        ctx.stop_script_bgm(0, 0.0);
        assert!(!ctx.script_music_active);
        assert_eq!(ctx.bgm_current.as_deref(), Some(expected_baseline.as_str()));

        // `giScriptMusicStop(2, _)` keeps script music playing until next block load.
        ctx.play_script_bgm("p01-1", 3, 0., 0.).unwrap();
        ctx.stop_script_bgm(1, 2.5);
        assert!(ctx.script_music_active);
        assert_eq!(ctx.script_music_stop_policy, 1);
        assert_eq!(ctx.script_music_deferred_fade, 2.5);
        assert_eq!(ctx.bgm_current.as_deref(), Some("p01-1"));
        ctx.stop_script_bgm(2, 0.0);
        assert!(ctx.script_music_active);
        assert_eq!(ctx.script_music_stop_policy, 2);
        assert_eq!(ctx.bgm_current.as_deref(), Some("p01-1"));

        let baseline = ctx.bgm_baseline_track.take().unwrap();
        ctx.stop_script_bgm(0, 2.5);
        assert!(ctx.script_music_active, "no baseline takes ownership");
        assert!(ctx.bgm_current.is_none());
        assert!(!ctx.bgm_fading_out.is_empty());
        ctx.bgm_baseline_track = Some(baseline);

        // `giArenaMusicStop` stops arena BGM once script music is inactive.
        ctx.stop_script_bgm(0, 0.0);
        ctx.stop_arena_bgm(0.);
        assert_eq!(ctx.bgm_current, None);
    }

    #[test]
    #[cfg(target_os = "windows")]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn camera_dist_opt_syscall_updates_scene_independently_of_collision() {
        use super::*;
        use crate::openpal4::{platforms::tests::UnrenderedFactory, scripting};
        use radiance::{
            application::Platform, audio::SoftwareAudioEngine, input::CoreInputEngine,
            scene::DefaultSceneManager,
        };

        let root_path = std::env::var("PAL4_ASSET_ROOT").unwrap();
        let factory = Rc::new(UnrenderedFactory(false));
        let audio = Rc::new(SoftwareAudioEngine::new_headless(44100));
        let mut platform = Platform::new();
        let input = CoreInputEngine::new(&mut platform);
        let loader = AssetLoader::new(
            factory.clone(),
            audio.clone(),
            input.clone(),
            packfs::init_virtual_fs(&root_path, None),
        );
        let session = Rc::new(RefCell::new(Pal4Session::new()));
        let scene = Pal4Scene::new_empty();
        let root = scene.scene.clone();
        let ctx = Pal4VmContext::new(
            factory,
            loader,
            ComRc::<ISceneManager>::from_object(DefaultSceneManager::new()),
            Rc::new(UiManager::new(&mut platform)),
            input,
            audio,
            session.clone(),
            Rc::new(RefCell::new(scene)),
            Rc::default(),
            Rc::default(),
        );
        let mut vm = scripting::create_script_vm(ctx);
        let bindings = scripting::create_context();
        let name = "giCameraSetDistOptEnable";
        let set_dist_opt = bindings
            .functions()
            .iter()
            .find(|f| f.name == name)
            .unwrap();
        assert!(session.borrow().camera_collide_enabled());
        assert!(session.borrow().camera_dist_opt_enabled());
        assert!(root.camera_distance_opt_enabled());
        for collide in [false, true] {
            session.borrow().set_camera_collide_enabled(collide);
            for (arg, enabled) in [(0x100_i32, false), (0x102, true)] {
                vm.stack_push(arg);
                (set_dist_opt.func)(name, &mut vm);
                assert_eq!(session.borrow().camera_dist_opt_enabled(), enabled);
                assert_eq!(root.camera_distance_opt_enabled(), enabled);
                assert_eq!(session.borrow().camera_collide_enabled(), collide);
            }
        }
    }
}
