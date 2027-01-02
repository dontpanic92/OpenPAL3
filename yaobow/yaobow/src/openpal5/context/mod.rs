//! PAL5 story-runtime command context (game-specific Rust).
//!
//! Holds all engine handles + script state the PAL5 Lua command
//! handlers need, and implements the handlers themselves. The Lua
//! bridge (the `extern "C"` trampolines + registration + harness) lives
//! in [`super::commands`]; the per-frame driver in [`super::director`].
//!
//! Submodules:
//! - [`actors`]: player and NPC spawning, movement, animation, and exploration input.
//! - [`camera`]: follow/static/bound camera modes and smooth camera lerping.
//! - [`ui`]: dialog rendering, choices, pause menu, battle overlay, and GBK/markup helpers.

#[cfg(feature = "agent")]
mod actor_poses;
mod actors;
mod attachments;
mod camera;
mod difficulty;
mod help;
mod path_camera;
mod pause_screen;
pub(super) mod point_light;
mod scene_title;
mod screen_filter;
mod ui;

pub use ui::decode_gbk;

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::os::raw::c_char;
use std::rc::Rc;

use crosscom::ComRc;
use radiance::audio::{AudioEngine, AudioMemorySource, AudioSourceState};
use radiance::comdef::{IEntity, IEntityExt, ISceneExt, ISceneManager};
use radiance::input::{InputEngine, Key};
use radiance::math::Vec3;
use radiance::radiance::UiManager;
use radiance::rendering::{ComponentFactory, RenderingEngine, VideoPlayer};
use radiance::utils::act_drop::ActDrop;
use radiance::utils::interp_value::InterpValue;
use radiance::video::VideoStreamState;

use shared::GameType;
use shared::openpal5::asset_loader::{AssetLoader, TitleDefinition};
use shared::openpal5::scene::Pal5Scene;
use shared::openpal5::script::ScriptIndex;

const BOOTSTRAP_MAP_ID: i32 = 24;

struct CameraLerp {
    from_eye: Vec3,
    from_look: Vec3,
    to_eye: Vec3,
    to_look: Vec3,
    duration: f32,
    elapsed: f32,
    retail_speed: bool,
}

struct Dialog {
    speaker: Option<i32>,
    name: String,
    text: String,
    visible_text: String,
    font_size_px: Option<f32>,
    portrait: Option<(u32, usize)>,
    timeout: Option<DialogTimeout>,
}

struct DialogTimeout {
    duration: f32,
    elapsed: f32,
}

struct Npc {
    entity: ComRc<IEntity>,
    effects: Vec<super::model_effects::MountedModelEffect>,
    visible: bool,
    se_visible: bool,
    disabled: bool,
    appear: actors::AppearFade,
    model_id: i32,
    source_id: i32,
    field_monster: bool,
    collision_mask: i32,
    model_scale: Vec3,
    facing: Vec3,
    turn_target: Option<f32>,
    head_turn: Option<actors::HeadTurn>,
    move_target: Option<actors::NpcMove>,
    move_anchors: actors::NpcMoveAnchors,
    speed_scale: f32,
    move_mode: i32,
    anim_speed: Rc<Cell<f32>>,
    animation: Option<i32>,
    next_animation: Option<i32>,
    patrol: Option<actors::NpcPatrol>,
    wander: actors::NpcWander,
    follow_dist: f32,
    follow: Option<actors::NpcFollow>,
    follow_player_binding: Option<i32>,
    carrier: Option<actors::ActorCarrier>,
}

struct WorldEffect {
    anchor: ComRc<IEntity>,
    effect: super::model_effects::MountedModelEffect,
}

struct ScriptSound {
    source: Box<dyn AudioMemorySource>,
    looping: bool,
}

fn script_sound_volume(volume: f64) -> Option<f32> {
    let gain = ((volume.trunc() as f32 / 100.0) as f64 * 0.8) as f32;
    (0.0..=1.0).contains(&gain).then_some(gain)
}

fn stop_last_loop_sound(sounds: &mut Vec<ScriptSound>) {
    if let Some(index) = sounds.iter().rposition(|sound| sound.looping) {
        sounds.remove(index).source.stop();
    }
}

enum DeferredScriptCommand {
    Call(u32),
    PushParam(i32),
    Flag(i32, i32),
    AddTimer(f32, u32),
    ClearTimer,
    PauseTimer(bool),
    ScreenFade(ScreenFadeCommand),
}

enum ScreenFadeCommand {
    SetMode(ScreenFadeMode, bool, f32),
    SetTarget(f32),
    Clear,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ScreenFadeMode {
    BlackIn,
    BlackOut,
    WhiteIn,
    WhiteOut,
}

impl ScreenFadeMode {
    fn increases_blend(self) -> bool {
        matches!(self, Self::BlackIn | Self::WhiteOut)
    }

    fn is_white(self) -> bool {
        matches!(self, Self::WhiteIn | Self::WhiteOut)
    }
}

#[derive(Default)]
struct PrequelScreenFade {
    mode: Option<(ScreenFadeMode, f32)>,
    blend: f32,
    target: Option<f32>,
}

impl PrequelScreenFade {
    fn apply(&mut self, command: ScreenFadeCommand) {
        match command {
            ScreenFadeCommand::Clear => self.mode = None,
            ScreenFadeCommand::SetTarget(target) => self.target = (target >= 0.0).then_some(target),
            ScreenFadeCommand::SetMode(mode, true, speed) => {
                if self.target.take().is_none() {
                    self.blend = if mode.increases_blend() { 0.0 } else { 1.0 };
                }
                self.mode = Some((mode, speed));
            }
            ScreenFadeCommand::SetMode(mode, false, _) => {
                if self.mode.is_some_and(|(active, _)| active == mode) {
                    self.mode = None;
                }
            }
        }
    }

    fn advance(&mut self, dt: f32) -> Option<(f32, bool)> {
        let (mode, speed) = self.mode?;
        let step = dt * speed;
        if mode.increases_blend() {
            let limit = self.target.filter(|&target| target > 0.0).unwrap_or(1.0);
            self.blend = (self.blend + step).min(limit);
        } else {
            self.blend = (self.blend - step).max(self.target.unwrap_or(0.0));
        }
        let white = mode.is_white();
        let opacity = if white { self.blend } else { 1.0 - self.blend };
        if matches!(mode, ScreenFadeMode::BlackIn | ScreenFadeMode::WhiteIn) && opacity <= 0.0 {
            self.mode = None;
        }
        Some((opacity.clamp(0.0, 1.0), white))
    }
}

#[derive(Default)]
struct WorldScriptSchedule {
    commands: VecDeque<DeferredScriptCommand>,
    script_param: i32,
    timers: super::script_timers::ScriptTimers<u32>,
    timers_paused: bool,
    expired_timers: VecDeque<u32>,
    screen_fade: PrequelScreenFade,
}

impl WorldScriptSchedule {
    fn advance(&mut self, dt: f32) {
        if !self.timers_paused
            && let Some(script) = self.timers.advance(dt)
        {
            self.expired_timers.push_back(script);
        }
    }

    fn apply_state_commands(&mut self, flags: &mut HashMap<i32, i32>) {
        while let Some(command) = self
            .commands
            .pop_front_if(|command| !matches!(command, DeferredScriptCommand::Call(_)))
        {
            match command {
                DeferredScriptCommand::Flag(id, value) => {
                    flags.insert(id, value);
                }
                DeferredScriptCommand::AddTimer(delay, script) => self.timers.add(delay, script),
                DeferredScriptCommand::ClearTimer => self.timers.clear(),
                DeferredScriptCommand::PauseTimer(paused) => self.timers_paused = paused,
                DeferredScriptCommand::ScreenFade(command) => self.screen_fade.apply(command),
                DeferredScriptCommand::PushParam(value) => self.script_param = value,
                DeferredScriptCommand::Call(_) => unreachable!(),
            }
        }
    }

    fn next_script(
        &mut self,
        flags: &mut HashMap<i32, i32>,
        pending: &mut Option<u32>,
    ) -> Option<(u32, bool)> {
        self.apply_state_commands(flags);
        match self.commands.pop_front() {
            Some(DeferredScriptCommand::Call(id)) => Some((id, true)),
            None => pending
                .take()
                .or_else(|| self.expired_timers.pop_front())
                .map(|id| (id, false)),
            Some(_) => unreachable!(),
        }
    }

    fn take_script_param(&mut self) -> Option<i32> {
        (self.script_param > 0).then(|| std::mem::take(&mut self.script_param))
    }
}

fn script_param_from_lua(value: f64) -> i32 {
    fn cvtt_i32(value: f64) -> i32 {
        if (f64::from(i32::MIN)..-f64::from(i32::MIN)).contains(&value.trunc()) {
            value as i32
        } else {
            i32::MIN
        }
    }
    // The native opcode stores the truncated integer in a float record.
    cvtt_i32(f64::from(cvtt_i32(value) as f32))
}

fn motion_speed_from_lua(speed: f64) -> Option<f32> {
    if !speed.is_finite() {
        return None;
    }
    let percent = speed.trunc() as i32;
    (percent > 0).then_some(percent as f32 / 100.0)
}

fn default_player_speed_scale() -> f32 {
    1.0
}

#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(transparent)]
struct TitleProgress(HashMap<i32, i32>);

impl TitleProgress {
    fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    fn record(&mut self, id: i32, state: i32) {
        self.0
            .entry(id)
            .and_modify(|previous| {
                if (*previous, state) != (1, 0) {
                    *previous = state;
                }
            })
            .or_insert(state);
    }

    fn status(&self, id: i32) -> i32 {
        match self.0.get(&id) {
            Some(1) => 1,
            Some(0) => 2,
            _ => 0,
        }
    }

    fn can_equip(&self, role: i32, id: i32, definition: &TitleDefinition) -> bool {
        self.status(id) == 1 && role & definition.role_mask != 0
    }
}

#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(transparent)]
struct EquippedTitles(HashMap<i32, i32>);

impl EquippedTitles {
    fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    fn get(&self, role: i32) -> Option<i32> {
        self.0.get(&role).copied()
    }

    fn select(
        &mut self,
        role: i32,
        title: Option<i32>,
        progress: &TitleProgress,
        definitions: &std::collections::BTreeMap<i32, TitleDefinition>,
    ) -> bool {
        if let Some(id) = title {
            if !definitions
                .get(&id)
                .is_some_and(|definition| progress.can_equip(role, id, definition))
            {
                return false;
            }
            self.0.insert(role, id);
        } else {
            self.0.remove(&role);
        }
        true
    }
}

fn title_arg(value: f64) -> Option<i32> {
    let value = value.trunc();
    (f64::from(i32::MIN)..=f64::from(i32::MAX))
        .contains(&value)
        .then_some(value as i32)
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Pal5SaveData {
    pub map_id: i32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    timer_dialog_seconds: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub play_time_seconds: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thumbnail_png: Option<Vec<u8>>,
    pub player_pos: [f32; 3],
    pub player_facing: [f32; 3],
    #[serde(default = "default_player_speed_scale")]
    pub player_speed_scale: f32,
    pub party: Vec<i32>,
    #[serde(default)]
    pub player_weapons: HashMap<i32, i32>,
    #[serde(default, skip_serializing_if = "TitleProgress::is_empty")]
    title_progress: TitleProgress,
    #[serde(default, skip_serializing_if = "EquippedTitles::is_empty")]
    equipped_titles: EquippedTitles,
    pub flags: HashMap<i32, i32>,
    #[serde(default)]
    difficulty: difficulty::Difficulty,
    pub inventory: HashMap<i32, i32>,
    pub money: i32,
    pub magics: Vec<i32>,
}

pub(super) const SAVE_THUMBNAIL_SIZE: (u32, u32) = (80, 60);

#[derive(Clone, Debug)]
pub struct MapEvent {
    pub x: f32,
    pub z: f32,
    pub radius: f32,
    pub script_id: u32,
    pub event_type: i32,
    pub inside: bool,
}

#[derive(Clone, Debug)]
struct Interactable {
    handle: i32,
    x: f32,
    z: f32,
    script_id: u32,
}

#[derive(Clone)]
enum CameraMode {
    Static,
    FollowPlayer,
    DebugFree(Box<SavedCamera>, camera::DebugView),
    FixedDegree,
    Path(Rc<path_camera::PathCamera>),
    TimedPath(Rc<path_camera::TimedPathCamera>, std::time::Instant),
    BindNpc {
        handle: i32,
        offset: [f32; 3],
        look_offset: [f32; 3],
    },
}

#[derive(Clone)]
struct SavedCamera {
    eye: Vec3,
    look: Vec3,
    mode: CameraMode,
    live_blend: Option<camera::LiveCameraBlend>,
    fixed_offset: Vec3,
    free_recovery: camera::FreeCameraRecovery,
}

#[derive(Debug)]
struct ActiveBattle {
    battle_map_id: i32,
    team_id: u32,
    team_name: String,
    monsters: Vec<u32>,
    end_script: Option<u32>,
    fail_script: Option<u32>,
    tree: radiance::ui::UiTree,
}

#[derive(Clone, Copy)]
enum ScriptGameState {
    Field = 1,
    Battle = 2,
    Cutscene = 3,
}

#[derive(Clone, Debug)]
struct ActiveChoice {
    prompt: String,
    flag_id: i32,
    callback_script_id: u32,
    options: Vec<String>,
    selected: usize,
    tree: radiance::ui::UiTree,
}

pub struct Pal5ScriptContext {
    game: shared::GameType,
    pub(super) game_cycle: u32,
    asset_loader: Rc<AssetLoader>,
    script_index: Rc<ScriptIndex>,
    scene_manager: ComRc<ISceneManager>,
    component_factory: Rc<dyn ComponentFactory>,
    rendering_engine: Rc<RefCell<dyn RenderingEngine>>,
    audio_engine: Rc<dyn AudioEngine>,
    input_engine: Rc<RefCell<dyn InputEngine>>,
    ui: Rc<UiManager>,

    scene: Option<Pal5Scene>,
    scene_loaded: bool,
    current_map_id: Option<i32>,
    play_time_seconds: Option<f32>,

    flags: HashMap<i32, i32>,
    inventory: HashMap<i32, i32>,
    money: i32,
    magics: Vec<i32>,
    npcs: HashMap<i32, Npc>,
    npc_contact_order: Vec<i32>,
    players: HashMap<i32, ComRc<IEntity>>,
    pal5_field_actors: actors::Pal5FieldActors,
    player_effects: HashMap<i32, Vec<super::model_effects::MountedModelEffect>>,
    world_effects: Vec<WorldEffect>,
    player_weapons: HashMap<i32, i32>,
    title_progress: TitleProgress,
    equipped_titles: EquippedTitles,
    party: Vec<i32>,
    player_pos: Vec3,
    player_facing: Vec3,
    player_speed_scale: f32,
    player_move_mode: i32,
    directional_movement: shared::openpal5::ground::DirectionalMovement,
    player_visible: HashMap<i32, bool>,
    player_control: bool,
    cinematic_lighting: bool,
    cutscene_skipping: bool,
    player_move_target: Option<Vec3>,
    player_script_move: actors::PlayerScriptedMove,
    player_carrier: Option<actors::ActorCarrier>,
    player_anim: Option<i32>,
    player_light: Option<point_light::PlayerPointLight>,

    map_events: Vec<MapEvent>,
    interactables: Vec<Interactable>,
    active_battle: Option<ActiveBattle>,
    script_game_state: ScriptGameState,
    active_choice: Option<ActiveChoice>,
    difficulty: difficulty::Difficulty,
    difficulty_picker: Option<difficulty::Picker>,
    pause_menu_open: bool,
    pause_screen: pause_screen::PauseScreen,
    pause_slot_summaries: [Option<String>; 5],
    pause_status_msg: Option<String>,

    cam_eye: Vec3,
    cam_look: Vec3,
    cam_mode: CameraMode,
    saved_camera: Option<SavedCamera>,
    live_camera_blend: Option<camera::LiveCameraBlend>,
    fixed_camera_offset: Vec3,
    free_camera_recovery: camera::FreeCameraRecovery,
    free_camera_wheel: bool,
    camera_wheel_locked: bool,
    camera_target_y_offset: f32,
    free_camera_lens_scale: f32,
    debug_camera_enabled: bool,
    live_camera_zoom: f32,
    auto_camera_pull: camera::AutoCameraPull,
    follow_yaw: f32,
    follow_pitch: f32,
    follow_distance: f32,
    pending_lerp: Option<camera::LerpTiming>,
    lerp: Option<CameraLerp>,
    shake: camera::CameraShake,

    actdrop: ActDrop,
    dialog: Option<Dialog>,
    dialog_layouts: [ui::DialogLayout; 2],
    timer_dialog_layout: Option<ui::TimerDialogLayout>,
    timer_dialog_seconds: Option<f32>,
    count_dialog_layout: Option<ui::CountDialogLayout>,
    count_dialog_flag: Option<i32>,
    picture_dialog: Option<ui::PictureDialog>,
    help_dialog: Option<help::HelpDialog>,
    dialog_head_size: Option<[f32; 2]>,
    ui_atlas: ui::UiAtlas,
    screen_filter: Option<radiance::rendering::MaterialDef>,
    dialog_voice: Option<Box<dyn AudioMemorySource>>,
    scene_title: Option<scene_title::SceneTitle>,
    scene_title_sprites: scene_title::SceneTitleSprites,
    anykey_latch: bool,
    dialog_skip_enabled: bool,

    bgm: Box<dyn AudioMemorySource>,
    scripted_music_id: Option<i32>,
    music_track_gain: f32,
    music_fade: Option<MusicFade>,
    sounds: Vec<ScriptSound>,
    script_sound_gain: f32,
    video_player: Box<VideoPlayer>,
    movie_texture: Option<radiance::ui::VideoFrameHandle>,
    wide_screen: bool,

    sleep_sec: f32,
    motion_speed: f32,
    opening_title_fade_complete: bool,
    script_active: bool,
    pending_script: Option<u32>,
    last_interaction_handle: i32,
    npc_effect_table: Option<Vec<u8>>,
    script_schedule: WorldScriptSchedule,
    needs_vm_reset: bool,
    finished: bool,
    restart_requested: bool,
    autosave_requested: bool,
}

#[derive(Clone, Copy)]
pub(super) enum WorldFrameMode {
    /// Full interactive gameplay: play-time clock, player input/exploration,
    /// triggers, HUD/dialog/menus, scripted camera, and atmosphere/grass/effects.
    Interactive,
    /// Passive world driven by an external camera and optional external BGM:
    /// advances script waits/schedule, NPCs, and audio; caller updates the
    /// camera and then calls `sync_camera_view`.
    Passive { music: Option<u32> },
}

impl Pal5ScriptContext {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        game: shared::GameType,
        game_cycle: u32,
        asset_loader: Rc<AssetLoader>,
        script_index: Rc<ScriptIndex>,
        scene_manager: ComRc<ISceneManager>,
        component_factory: Rc<dyn ComponentFactory>,
        rendering_engine: Rc<RefCell<dyn RenderingEngine>>,
        audio_engine: Rc<dyn AudioEngine>,
        input_engine: Rc<RefCell<dyn InputEngine>>,
        ui: Rc<UiManager>,
    ) -> Self {
        let bgm = audio_engine.create_source();
        let video_player = component_factory.create_video_player();
        let dialog_layouts = ui::load_dialog_layouts(asset_loader.vfs());
        let timer_dialog_layout = ui::load_timer_dialog_layout(asset_loader.vfs());
        let count_dialog_layout = ui::load_count_dialog_layout(asset_loader.vfs());
        let ui_atlas = ui::UiAtlas::load(asset_loader.vfs());
        let config = shared::config::YaobowConfig::load();
        let camera_settings = config.game.get(game.config_key());
        Self {
            game,
            game_cycle,
            asset_loader,
            script_index,
            scene_manager,
            component_factory,
            rendering_engine,
            audio_engine,
            input_engine,
            ui,
            scene: None,
            scene_loaded: false,
            current_map_id: None,
            play_time_seconds: (game == shared::GameType::PAL5Q).then_some(0.0),
            flags: HashMap::new(),
            inventory: HashMap::new(),
            money: 0,
            magics: Vec::new(),
            npcs: HashMap::new(),
            npc_contact_order: Vec::new(),
            players: HashMap::new(),
            pal5_field_actors: Default::default(),
            player_effects: HashMap::new(),
            world_effects: Vec::new(),
            player_weapons: HashMap::new(),
            title_progress: TitleProgress::default(),
            equipped_titles: EquippedTitles::default(),
            party: Vec::new(),
            player_pos: Vec3::new_zeros(),
            player_facing: Vec3::new(0.0, 0.0, 1.0),
            player_speed_scale: 1.0,
            player_move_mode: 1,
            directional_movement: Default::default(),
            player_visible: HashMap::new(),
            player_control: false,
            cinematic_lighting: false,
            cutscene_skipping: false,
            player_move_target: None,
            player_script_move: Default::default(),
            player_carrier: None,
            player_anim: None,
            player_light: None,
            map_events: Vec::new(),
            interactables: Vec::new(),
            active_battle: None,
            script_game_state: ScriptGameState::Field,
            active_choice: None,
            difficulty: difficulty::Difficulty::default(),
            difficulty_picker: None,
            pause_menu_open: false,
            pause_screen: pause_screen::PauseScreen::default(),
            pause_slot_summaries: [None, None, None, None, None],
            pause_status_msg: None,
            cam_eye: Vec3::new(0.0, 0.0, 0.0),
            cam_look: Vec3::new(0.0, 0.0, 1.0),
            cam_mode: CameraMode::FollowPlayer,
            saved_camera: None,
            live_camera_blend: None,
            fixed_camera_offset: Vec3::new(0., 0., 0.),
            free_camera_recovery: camera::FreeCameraRecovery::default(),
            free_camera_wheel: camera_settings.is_some_and(|settings| settings.free_camera),
            camera_wheel_locked: false,
            camera_target_y_offset: 0.0,
            free_camera_lens_scale: 1.0,
            debug_camera_enabled: camera_settings.is_some_and(|settings| settings.debug_camera),
            live_camera_zoom: 0.,
            auto_camera_pull: Default::default(),
            follow_yaw: camera::DEFAULT_FOLLOW_YAW,
            follow_pitch: camera::DEFAULT_FOLLOW_PITCH,
            follow_distance: camera::DEFAULT_FOLLOW_DISTANCE,
            pending_lerp: None,
            lerp: None,
            shake: camera::CameraShake::default(),
            actdrop: ActDrop::new(),
            dialog: None,
            dialog_layouts,
            timer_dialog_layout,
            timer_dialog_seconds: None,
            count_dialog_layout,
            count_dialog_flag: None,
            picture_dialog: None,
            help_dialog: None,
            dialog_head_size: None,
            ui_atlas,
            screen_filter: None,
            dialog_voice: None,
            scene_title: None,
            scene_title_sprites: HashMap::new(),
            anykey_latch: false,
            dialog_skip_enabled: true,
            bgm,
            scripted_music_id: None,
            music_track_gain: 1.0,
            music_fade: None,
            sounds: Vec::new(),
            script_sound_gain: 1.0,
            video_player,
            movie_texture: None,
            wide_screen: false,
            sleep_sec: 0.0,
            motion_speed: 1.0,
            opening_title_fade_complete: false,
            script_active: true,
            pending_script: None,
            last_interaction_handle: -1,
            npc_effect_table: None,
            script_schedule: WorldScriptSchedule::default(),
            needs_vm_reset: false,
            finished: false,
            restart_requested: false,
            autosave_requested: false,
        }
    }

    // ---- driver-facing helpers -----------------------------------

    pub fn script_index(&self) -> &Rc<ScriptIndex> {
        &self.script_index
    }

    pub fn asset_loader(&self) -> &Rc<AssetLoader> {
        &self.asset_loader
    }

    pub(super) fn global_restart(&mut self) {
        self.restart_requested = true;
    }

    pub(super) fn take_restart_requested(&mut self) -> bool {
        std::mem::take(&mut self.restart_requested)
    }

    pub(super) fn stop_presentation(&mut self) {
        self.screen_filter = None;
        self.dismiss_dialog();
        self.picture_dialog = None;
        self.help_dialog = None;
        self.bgm.stop();
        self.music_fade = None;
        self.scripted_music_id = None;
        for mut sound in self.sounds.drain(..) {
            sound.source.stop();
        }
        self.video_player.stop();
    }

    pub fn set_sleep(&mut self, sec: f32) {
        // State commands before a Wait are committed even if the coroutine cannot resume yet.
        self.commit_script_state();
        let credit = if std::mem::take(&mut self.opening_title_fade_complete) {
            super::PREQUEL_TITLE_FADE_WAIT
        } else {
            0.0
        };
        self.sleep_sec = (sec - credit).max(0.0);
        self.anykey_latch = false;
    }

    pub(super) fn commit_script_state(&mut self) {
        self.script_schedule.apply_state_commands(&mut self.flags);
    }

    pub(super) fn complete_opening_title_fade(&mut self) {
        self.opening_title_fade_complete = true;
        self.actdrop.set_darkness(InterpValue::new(1.0, 1.0, 0.0));
        self.script_schedule.screen_fade = PrequelScreenFade {
            mode: Some((ScreenFadeMode::BlackOut, 0.0)),
            ..Default::default()
        };
    }

    pub fn is_sleeping(&self) -> bool {
        self.sleep_sec > 0.0
    }

    pub fn set_script_active(&mut self, active: bool) {
        self.script_active = active;
        if !active && self.player_control && matches!(self.cam_mode, CameraMode::Static) {
            self.cam_mode = CameraMode::FollowPlayer;
        }
    }

    pub fn is_script_active(&self) -> bool {
        self.script_active
    }

    pub fn queue_script(&mut self, script_id: u32) {
        if script_id == 0 {
            return;
        }
        log::info!("PAL5: queueing script {script_id}");
        self.pending_script = Some(script_id);
        self.sleep_sec = 0.0;
    }

    pub fn has_pending_script(&self) -> bool {
        self.pending_script.is_some()
            || !self.script_schedule.expired_timers.is_empty()
            || !self.script_schedule.commands.is_empty()
    }

    pub(super) fn script_ready(&self) -> bool {
        !self.is_sleeping()
            && !self.script_picture_modal_open()
            && (self.is_script_active() || self.has_pending_script())
    }

    pub(super) fn take_pending_script(&mut self) -> Option<(u32, bool)> {
        self.script_schedule
            .next_script(&mut self.flags, &mut self.pending_script)
    }

    pub(super) fn take_script_param(&mut self) -> Option<i32> {
        self.script_schedule.take_script_param()
    }

    pub fn global_push_param(&mut self, value: f64) {
        self.script_schedule
            .commands
            .push_back(DeferredScriptCommand::PushParam(script_param_from_lua(
                value,
            )));
    }

    pub(super) fn defer_script_call(&mut self, id: u32) {
        if id != 0 {
            self.script_schedule
                .commands
                .push_back(DeferredScriptCommand::Call(id));
        }
    }

    pub(super) fn attach_passive_scene(&mut self, scene: Pal5Scene, map_id: i32) {
        self.scene = Some(scene);
        self.current_map_id = Some(map_id);
        self.cam_mode = CameraMode::Static;
        self.play_time_seconds = None;
        self.script_active = false;
    }

    pub(super) fn advance_sky(&self, dt: f32) {
        if let Some(scene) = self.scene.as_ref() {
            scene.advance_sky(dt);
        }
    }

    pub(super) fn advance_water_time(&self, dt: f32) {
        if let Some(scene) = self.scene.as_ref() {
            scene.advance_water_time(dt);
        }
    }

    pub(super) fn sync_camera_view(&mut self, dt: f32) {
        if let Some(scene) = self.scene.as_mut() {
            scene.update_camera_view(dt, &mut *self.rendering_engine.borrow_mut());
        }
    }

    fn advance_script_wait(&mut self, dt: f32, skip: bool) {
        if self.is_sleeping() {
            self.sleep_sec = if skip {
                0.0
            } else {
                (self.sleep_sec - dt).max(0.0)
            };
        }
    }

    pub fn take_needs_vm_reset(&mut self) -> bool {
        std::mem::take(&mut self.needs_vm_reset)
    }

    pub fn map_events(&self) -> &[MapEvent] {
        &self.map_events
    }

    pub fn flags(&self) -> &HashMap<i32, i32> {
        &self.flags
    }

    pub fn money(&self) -> i32 {
        self.money
    }

    pub fn party(&self) -> &[i32] {
        &self.party
    }

    pub fn snapshot_save_data(&self) -> Pal5SaveData {
        Pal5SaveData {
            map_id: self.current_map_id.unwrap_or(14),
            timer_dialog_seconds: self.timer_dialog_seconds,
            play_time_seconds: self.play_time_seconds,
            thumbnail_png: None,
            player_pos: [self.player_pos.x, self.player_pos.y, self.player_pos.z],
            player_facing: [
                self.player_facing.x,
                self.player_facing.y,
                self.player_facing.z,
            ],
            player_speed_scale: self.player_speed_scale,
            party: self.party.clone(),
            player_weapons: self.player_weapons.clone(),
            title_progress: self.title_progress.clone(),
            equipped_titles: self.equipped_titles.clone(),
            flags: self.flags.clone(),
            difficulty: self.difficulty,
            inventory: self.inventory.clone(),
            money: self.money,
            magics: self.magics.clone(),
        }
    }

    pub(super) fn game(&self) -> shared::GameType {
        self.game
    }

    pub fn save_slot_path(game: shared::GameType, slot: i32) -> std::path::PathBuf {
        shared::ydirs::save_dir()
            .join(game.app_name())
            .join("Save")
            .join(format!("{slot}.json"))
    }

    pub fn save_to_slot(&self, slot: i32) -> anyhow::Result<std::path::PathBuf> {
        let path = Self::save_slot_path(self.game, slot);
        self.write_save(&path)?;
        log::info!("PAL5: saved slot {} to {}", slot, path.display());
        Ok(path)
    }

    pub(super) fn player_auto_save(&mut self) {
        self.autosave_requested = true;
    }

    pub(super) fn write_save(&self, path: &std::path::Path) -> anyhow::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut save = self.snapshot_save_data();
        if self.game == shared::GameType::PAL5Q && self.scene.is_some() {
            save.thumbnail_png = self
                .capture_save_thumbnail()
                .map_err(|error| log::warn!("PAL5Q: cannot capture save thumbnail: {error:#}"))
                .ok();
        }
        std::fs::write(path, serde_json::to_string_pretty(&save)?)?;
        Ok(())
    }

    fn capture_save_thumbnail(&self) -> anyhow::Result<Vec<u8>> {
        let scene = self
            .scene
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("no active scene"))?;
        let (width, height) = SAVE_THUMBNAIL_SIZE;
        let frame = self
            .rendering_engine
            .borrow_mut()
            .capture_scene(scene.scene.clone(), width, height)
            .ok_or_else(|| anyhow::anyhow!("offscreen readback unavailable"))?;
        anyhow::ensure!(
            (frame.width, frame.height) == (width, height),
            "unexpected capture dimensions"
        );
        let mut rgba = image::RgbaImage::from_raw(width, height, frame.rgba)
            .ok_or_else(|| anyhow::anyhow!("invalid capture pixels"))?;
        for pixel in rgba.pixels_mut() {
            pixel[3] = 255;
        }
        let mut png = Vec::new();
        image::DynamicImage::ImageRgba8(rgba).write_to(&mut png, image::ImageOutputFormat::Png)?;
        Ok(png)
    }

    pub fn load_from_slot(&mut self, slot: i32) -> anyhow::Result<()> {
        let path = Self::save_slot_path(self.game, slot);
        let raw = std::fs::read_to_string(&path)?;
        let data: Pal5SaveData = serde_json::from_str(&raw)?;
        self.apply_save_data(data);
        log::info!("PAL5: loaded slot {} from {}", slot, path.display());
        Ok(())
    }

    pub fn apply_save_data(&mut self, data: Pal5SaveData) {
        self.screen_filter = None;
        self.autosave_requested = false;
        self.count_dialog_flag = None;
        self.timer_dialog_seconds = data
            .timer_dialog_seconds
            .filter(|seconds| seconds.is_finite())
            .map(f32::trunc);
        if self.play_time_seconds.is_some() {
            self.play_time_seconds = Some(
                data.play_time_seconds
                    .filter(|seconds| seconds.is_finite() && *seconds >= 0.0)
                    .unwrap_or_default(),
            );
        }
        self.dismiss_dialog();
        self.scene_title = None;
        self.active_battle = None;
        self.script_game_state = ScriptGameState::Field;
        self.active_choice = None;
        self.picture_dialog = None;
        self.help_dialog = None;
        self.difficulty_picker = None;
        self.difficulty = data.difficulty;
        self.pause_menu_open = false;
        self.pause_screen.reset();
        self.pause_status_msg = None;
        self.wide_screen = false;
        self.video_player.stop();
        self.movie_texture = None;
        self.pending_script = None;
        self.script_schedule = WorldScriptSchedule::default();
        self.script_active = false;
        self.cinematic_lighting = false;
        self.cutscene_skipping = false;
        self.needs_vm_reset = true;
        self.finished = false;
        self.sleep_sec = 0.0;
        self.player_move_target = None;
        self.player_carrier = None;
        self.lerp = None;
        self.shake.clear();

        self.flags = data.flags;
        self.inventory = data.inventory;
        self.money = data.money;
        self.magics = data.magics;
        self.party = data.party;
        self.player_weapons = data.player_weapons;
        self.title_progress = data.title_progress;
        self.equipped_titles = data.equipped_titles;
        self.player_facing = Vec3::new(
            data.player_facing[0],
            data.player_facing[1],
            data.player_facing[2],
        );
        self.player_speed_scale = actors::clamp_player_speed_scale(data.player_speed_scale);
        self.player_move_mode = 1;
        self.directional_movement = Default::default();
        self.motion_speed = 1.0;
        self.sync_scene_time_scale();

        // Reload map triggers and NPCs via the map's init script.
        self.map_events.clear();
        self.interactables.clear();
        self.player_remove_point_light();
        if self.scene_loaded && self.current_map_id == Some(data.map_id) {
            if self.game == GameType::PAL5 {
                if let Some(scene) = &self.scene {
                    for (_, actor) in self.players.drain() {
                        scene.scene.remove_entity(&actor);
                    }
                }
                self.player_effects.clear();
                self.pal5_field_actors = Default::default();
                self.respawn_party();
            } else {
                for (&role_id, player) in &self.players {
                    self.refresh_field_weapons(role_id, player);
                }
            }
        }
        self.ensure_scene(data.map_id);
        if let Some(sid) = self.asset_loader.map_script_id(data.map_id) {
            if sid != 0 {
                self.queue_script(sid);
            }
        }

        self.player_set_pos(data.player_pos[0] as f64, data.player_pos[2] as f64);
        let leader = self.leader_role_id();
        self.player_set_visible(leader as f64, 1.0);
        self.player_control = true;
        self.cam_mode = CameraMode::FollowPlayer;
        self.update_follow_camera(0.0);
    }

    pub fn mark_finished(&mut self) {
        self.cutscene_skipping = false;
        self.finished = true;
    }

    pub fn is_finished(&self) -> bool {
        self.finished
    }

    pub fn current_scene_name(&self) -> String {
        self.current_map_id
            .and_then(|id| self.asset_loader.map_name(id))
            .unwrap_or("")
            .to_string()
    }

    #[cfg(feature = "agent")]
    pub(super) fn set_capture_producer_index(&self, enabled: bool) -> bool {
        let Some(scene) = &self.scene else {
            return false;
        };
        scene
            .scene
            .inner::<radiance::scene::CoreScene>()
            .set_capture_producer_index(enabled);
        true
    }

    #[cfg(feature = "agent")]
    pub(super) fn capture_actor_poses(
        &self,
    ) -> (
        Vec<agent_server::protocol::ActorPose>,
        Option<agent_server::protocol::ShushanRecoveryReplay>,
        Vec<agent_server::protocol::ShushanMapRigidSource>,
        Vec<agent_server::protocol::ShushanSkinPacket>,
    ) {
        let buckets = self
            .scene
            .as_ref()
            .map_or_else(actor_poses::PoseBuckets::default, |scene| {
                let scene = scene.scene.inner::<radiance::scene::CoreScene>();
                actor_poses::PoseBuckets::from_scene(scene)
            });
        let mut players: Vec<_> = self.players.iter().collect();
        players.sort_unstable_by_key(|(id, _)| **id);
        let mut npcs: Vec<_> = self.npcs.iter().collect();
        npcs.sort_unstable_by_key(|(id, _)| **id);
        let actors: Vec<_> = players
            .into_iter()
            .map(|(&id, entity)| {
                actor_poses::capture_actor("player", id, None, None, entity, &buckets)
            })
            .chain(npcs.into_iter().map(|(&id, npc)| {
                actor_poses::capture_actor(
                    "npc",
                    id,
                    Some(npc.model_id),
                    npc.animation,
                    &npc.entity,
                    &buckets,
                )
            }))
            .collect();
        let recovery_replay = if self.game == GameType::PAL5
            && self.current_scene_name() == "sn_shushan"
            && std::env::var_os("YAOBOW_PAL5_RIGID_SOURCE_CAPTURE").is_some_and(|v| v == "1")
        {
            let result = self
                .scene
                .as_ref()
                .zip(self.npcs.get(&150))
                .map(|(scene, npc)| {
                    let eye = scene.scene.camera().transform().position();
                    actor_poses::shushan_recovery_replay(
                        &npc.effects,
                        [eye.x, eye.y, eye.z],
                        &buckets,
                    )
                });
            match result {
                Some(Ok(replay)) => Some(replay),
                Some(Err(error)) => {
                    log::warn!("PAL5 Shushan recovery replay capture declined: {error:#}");
                    None
                }
                None => None,
            }
        } else {
            None
        };
        let map_rigids = self.scene.as_ref().map_or_else(Vec::new, |scene| {
            let eye = scene.scene.camera().transform().position();
            actor_poses::shushan_map_rigids(
                scene.shushan_rigid_roots(),
                [eye.x, eye.y, eye.z],
                &buckets,
            )
        });
        let skin_packets = self
            .scene
            .as_ref()
            .filter(|scene| !scene.shushan_rigid_roots().is_empty())
            .map_or_else(Vec::new, |scene| {
                let eye = scene.scene.camera().transform().position();
                match actor_poses::shushan_skin_packets(&actors, [eye.x, eye.y, eye.z]) {
                    Ok(packets) => packets,
                    Err(error) => {
                        log::warn!("PAL5 Shushan skin packet capture declined: {error:#}");
                        Vec::new()
                    }
                }
            });
        (actors, recovery_replay, map_rigids, skin_packets)
    }

    #[cfg(feature = "agent")]
    pub(super) fn capture_recovery_particles(
        &self,
    ) -> Vec<agent_server::protocol::ShushanRecoveryParticle> {
        self.scene.as_ref().map_or_else(
            Vec::new,
            shared::openpal5::scene::Pal5Scene::capture_recovery_particles,
        )
    }

    #[cfg(feature = "agent")]
    pub(super) fn capture_map_sprites(
        &self,
    ) -> Vec<agent_server::protocol::ShushanMapSpriteSource> {
        self.scene.as_ref().map_or_else(
            Vec::new,
            shared::openpal5::scene::Pal5Scene::capture_map_sprites,
        )
    }

    /// Leader (first party member, falling back to role 1) world position for
    /// the agent snapshot, if the player entity has been created.
    pub fn leader_position(&self) -> Option<[f32; 3]> {
        let leader_id = self.leader_role_id();
        if let Some(entity) = self.players.get(&leader_id) {
            let pos = entity.transform().borrow().position();
            return Some([pos.x, pos.y, pos.z]);
        }
        if !self.party.is_empty() {
            return Some([self.player_pos.x, self.player_pos.y, self.player_pos.z]);
        }
        None
    }

    fn leader_role_id(&self) -> i32 {
        self.party.first().copied().unwrap_or(1)
    }

    pub(super) fn request_cutscene_skip(&mut self) {
        if self.game != GameType::PAL5Q
            || !self.cinematic_lighting
            || !self.script_active
            || self.pause_menu_open
            || self.is_movie_playing()
            || self.is_battle_active()
            || self.is_choice_active()
            || self.is_difficulty_picker_active()
            || self.script_picture_modal_open()
        {
            return;
        }
        self.cutscene_skipping = true;
        self.sleep_sec = 0.0;
        self.dismiss_dialog();
        self.finish_cutscene_moves();
    }

    pub(super) fn cutscene_skipping(&self) -> bool {
        self.cutscene_skipping
    }

    pub(super) fn end_cutscene_skip(&mut self) {
        self.cutscene_skipping = false;
    }

    /// Agent fast-forward tick: collapse any pending `Wait` sleep and
    /// dismiss the current dialog so the Lua VM resumes immediately
    /// this frame. Mirrors PAL3's SCE fast-forward, which skips
    /// `giWait` / dialog waits.
    pub fn fast_forward_skip(&mut self) {
        self.sleep_sec = 0.0;
        self.dismiss_dialog();
        self.picture_dialog = None;
        self.help_dialog = None;
        self.scene_title = None;
        if self.video_player.get_state() != VideoStreamState::Stopped {
            self.video_player.stop();
        }
        self.update_npc_turns(f32::INFINITY);
        if self.shake.clear() {
            self.apply_camera(self.cam_eye, self.cam_look);
        }
        for npc in self.npcs.values_mut() {
            if let Some(movement) = npc.move_target.take() {
                npc.entity
                    .transform()
                    .borrow_mut()
                    .set_position(&movement.target);
            }
        }
        if let Some(target) = self.player_move_target.take() {
            self.apply_player_position(target);
        }
        if let Some(lerp) = self.lerp.take() {
            self.apply_camera(lerp.to_eye, lerp.to_look);
        }
        if self.active_battle.is_some() {
            self.finish_battle(true);
        }
        if self.active_choice.is_some() {
            self.finish_choice(1);
        }
    }

    pub(super) fn begin_world_frame(&mut self, delta_sec: f32, mode: WorldFrameMode) {
        match mode {
            WorldFrameMode::Passive { music } => {
                self.scripted_music_id = music.map(|id| id as i32);
                self.advance_script_wait(delta_sec, false);
                self.script_schedule.advance(delta_sec);
                return;
            }
            WorldFrameMode::Interactive => {}
        }

        if let Some(seconds) = &mut self.play_time_seconds
            && delta_sec.is_finite()
            && delta_sec > 0.0
        {
            *seconds += delta_sec;
        }
        self.anykey_latch = self.anykey_pressed()
            || (self.dialog.is_some() && self.ui.frame_input().pointer.clicked);
        // Consume dialog advance before the Lua wait can clear the frame's input latch.
        if self.dialog_skip_enabled && self.dialog.is_some() && self.anykey_latch {
            self.dismiss_dialog();
        }
        self.advance_script_wait(delta_sec, self.anykey_latch);

        let world_dt = delta_sec * self.motion_speed;
        self.update_player_script_move(world_dt);
        self.update_pal5_party_moves(world_dt);
        let can_free_roam = self.player_control
            && !self.script_active
            && self.dialog.is_none()
            && self.active_battle.is_none()
            && self.active_choice.is_none()
            && !self.script_picture_modal_open()
            && !self.is_movie_playing();
        let pause_escape = can_free_roam
            && self
                .input_engine
                .borrow()
                .get_key_state(Key::Escape)
                .pressed();
        let close_pause = pause_escape && self.pause_menu_open;
        if pause_escape && !self.pause_menu_open {
            self.pause_menu_open = true;
            self.pause_screen.reset();
            self.pause_status_msg = None;
            self.refresh_pause_slot_summaries();
        }
        if !self.pause_menu_open {
            self.script_schedule.advance(delta_sec);
        }
        let free_roam = can_free_roam && !self.pause_menu_open;
        if free_roam {
            self.update_debug_camera_toggle();
        }
        self.update_camera_zoom();
        if free_roam {
            self.update_free_camera_drag();
            if matches!(self.cam_mode, CameraMode::DebugFree(..)) {
                self.directional_movement.stop();
            } else {
                self.update_player_exploration(world_dt);
                if self.pending_script.is_none() {
                    self.update_map_triggers();
                }
            }
        } else {
            self.directional_movement.stop();
        }
        self.translate_debug_camera(free_roam, delta_sec);

        if self.game() == GameType::PAL5Q
            && (!self.opening_title_fade_complete
                || self.script_schedule.screen_fade.mode.is_none())
        {
            let (opacity, white) = self
                .script_schedule
                .screen_fade
                .advance(world_dt)
                .unwrap_or_default();
            self.actdrop
                .set_darkness(InterpValue::new(opacity, opacity, 0.0));
            if white {
                self.actdrop.set_color([1.0; 3]);
            }
        }
        self.actdrop.update(&self.ui, world_dt);
        self.update_audio(world_dt);
        self.update_video();
        let dialog_inset = self.update_wide_screen();
        self.update_scene_title(world_dt);
        self.update_timer_dialog(delta_sec);
        self.update_dialog(delta_sec, dialog_inset);
        self.update_battle();
        self.update_choice();
        self.update_pause_menu(close_pause);
        self.update_difficulty_picker();
        self.update_picture_dialog(delta_sec);
        self.update_help_dialog();
    }

    pub(super) fn finish_world_frame(&mut self, delta_sec: f32, mode: WorldFrameMode) {
        let world_dt = delta_sec * self.motion_speed;
        if let Some(scene) = &self.scene {
            shared::openpal5::presentation::Pal5ScenePreparer::set_ordinary_field_npc_view(
                scene.scene.inner::<radiance::scene::CoreScene>(),
                matches!(mode, WorldFrameMode::Interactive)
                    && matches!(self.script_game_state, ScriptGameState::Field),
            );
        }
        self.update_npcs(world_dt);
        self.update_player_carrier();
        match mode {
            WorldFrameMode::Passive { .. } => {
                self.update_audio(world_dt);
                return;
            }
            WorldFrameMode::Interactive => {}
        }
        self.draw_count_dialog();
        self.update_world_and_player_effects(world_dt);
        self.update_player_point_light(world_dt);
        self.advance_camera_pull(world_dt);
        self.update_camera_lerp(world_dt);
        if self.lerp.is_none() {
            match self.cam_mode {
                CameraMode::FollowPlayer => self.update_follow_camera(world_dt),
                CameraMode::FixedDegree | CameraMode::Path(_) => {
                    self.update_live_camera(world_dt);
                }
                CameraMode::TimedPath(..) => self.update_timed_camera(),
                CameraMode::BindNpc {
                    handle,
                    offset,
                    look_offset,
                } => self.update_bind_npc_camera(handle, offset, look_offset),
                CameraMode::DebugFree(..) => self.publish_debug_camera(),
                CameraMode::Static => {}
            }
        }
        self.update_camera_shake(world_dt);
        let [x, y, z] = self.leader_position().unwrap_or([0.0; 3]);
        if let Some(scene) = self.scene.as_mut() {
            scene.update_grass(world_dt, Vec3::new(x, y, z));
            scene.update_atmosphere(world_dt, self.player_pos, self.cam_eye, self.cam_look);
        }
        self.update_camera_effects(world_dt);
        if let Some(scene) = &self.scene {
            let eye = match &self.cam_mode {
                CameraMode::DebugFree(saved, _) => saved.eye,
                _ => self.cam_eye,
            };
            shared::openpal5::presentation::Pal5ScenePreparer::set_field_player_controller_eye(
                scene.scene.inner::<radiance::scene::CoreScene>(),
                [eye.x, eye.y, eye.z],
            );
        }
        self.submit_screen_filter();
        if self.scene_loaded
            && std::mem::take(&mut self.autosave_requested)
            && let Err(error) = self.save_to_slot(0)
        {
            log::warn!("PAL5: automatic save failed: {error:#}");
        }
    }

    pub(super) fn update_camera_effects(&mut self, delta_sec: f32) {
        if let Some(scene) = self.scene.as_mut() {
            scene.update_camera_effects(delta_sec, &mut *self.rendering_engine.borrow_mut());
        }
    }

    pub fn map_weather(&mut self, kind_id: f64, wind_az_deg: f64, wind_pitch_deg: f64) {
        let kind = shared::openpal5::weather::WeatherKind::from_lua_id(kind_id as i32);
        let focus = self.player_pos;
        if let Some(scene) = self.scene.as_mut() {
            scene.set_weather(
                &self.asset_loader,
                kind,
                wind_az_deg as f32,
                wind_pitch_deg as f32,
                focus,
            );
        }
    }

    pub fn map_set_grass_color(&mut self, r: f64, g: f64, b: f64) {
        if let Some(scene) = self.scene.as_ref() {
            scene.set_grass_color([r as i32, g as i32, b as i32]);
        }
    }

    pub fn map_set_amb_color(&mut self, r: f64, g: f64, b: f64) {
        if ![r, g, b].into_iter().all(f64::is_finite) {
            return;
        }
        if let Some(scene) = self.scene.as_ref() {
            scene.set_ambient_color([r as i32, g as i32, b as i32]);
        }
    }

    pub fn map_set_dir_color(&mut self, r: f64, g: f64, b: f64) {
        if ![r, g, b].into_iter().all(f64::is_finite) {
            return;
        }
        if let Some(scene) = self.scene.as_ref() {
            scene.set_directional_color([r as i32, g as i32, b as i32]);
        }
    }

    pub fn map_enable_pre_light(&mut self, enable: f64) {
        if !enable.is_finite() {
            return;
        }
        if let Some(scene) = self.scene.as_ref() {
            scene.enable_prelight((enable as i32) != 0);
        }
    }

    pub fn map_change_fog(
        &mut self,
        start: f64,
        end: f64,
        r: f64,
        g: f64,
        b: f64,
        duration_ms: f64,
    ) {
        if ![start, end, r, g, b, duration_ms]
            .into_iter()
            .all(f64::is_finite)
        {
            return;
        }
        let duration_ms = if self.cutscene_skipping() {
            0
        } else {
            duration_ms.trunc() as i32
        };
        if let Some(scene) = self.scene.as_mut() {
            scene.change_fog(
                start.trunc() as i32,
                end.trunc() as i32,
                [
                    (r.trunc() as i32) as u8,
                    (g.trunc() as i32) as u8,
                    (b.trunc() as i32) as u8,
                ],
                duration_ms,
            );
        }
    }

    pub fn is_movie_playing(&self) -> bool {
        self.video_player.get_state() == VideoStreamState::Playing
    }

    pub fn dialog_text(&self) -> Option<(Option<i32>, &str)> {
        self.dialog
            .as_ref()
            .map(|dialog| (dialog.speaker, dialog.visible_text.as_str()))
    }

    fn update_map_triggers(&mut self) {
        let pos = self.player_pos;
        if let Some(script_id) = poll_map_event_trigger(&mut self.map_events, pos) {
            self.queue_script(script_id);
            return;
        }

        // Space / Enter interacts with the nearest chest/object within range.
        let interact = {
            let input = self.input_engine.borrow();
            input.get_key_state(Key::Space).pressed()
                || input.get_key_state(Key::GamePadSouth).pressed()
        };
        if interact {
            if let Some((handle, script_id)) =
                select_nearest_interactable(&self.interactables, pos, |h| {
                    self.npcs.get(&h).is_some_and(|npc| npc.disabled)
                })
            {
                self.last_interaction_handle = handle;
                self.queue_script(script_id);
            }
        }
    }

    fn update_audio(&mut self, delta_sec: f32) {
        for sound in &mut self.sounds {
            sound.source.update();
        }
        self.sounds
            .retain(|sound| sound.source.state() != AudioSourceState::Stopped);
        self.bgm.update();
        if let Some(fade) = self.music_fade.as_mut() {
            self.bgm
                .set_gain(fade.advance(delta_sec, self.music_track_gain));
            if fade.elapsed >= fade.duration {
                self.music_fade = None;
            }
        }
    }

    fn update_video(&mut self) {
        if self.video_player.get_state() != VideoStreamState::Playing {
            return;
        }
        if self.anykey_pressed() {
            self.video_player.stop();
            return;
        }
        let Some(source_size) = self.video_player.get_source_size() else {
            return;
        };
        self.movie_texture = self.ui.play_movie(
            &mut self.video_player,
            self.movie_texture,
            source_size,
            false,
        );
    }

    fn anykey_pressed(&self) -> bool {
        let input = self.input_engine.borrow();
        input.get_key_state(Key::Space).pressed()
            || input.get_key_state(Key::Escape).pressed()
            || input.get_key_state(Key::GamePadSouth).pressed()
    }

    fn ensure_scene(&mut self, map_id: i32) {
        if self.scene_loaded && self.current_map_id == Some(map_id) {
            return;
        }
        let Some(scene_name) = self.asset_loader.map_name(map_id).map(str::to_string) else {
            log::error!("PAL5: no MapInfo entry for map id {map_id}");
            return;
        };
        match Pal5Scene::load(&self.asset_loader, &scene_name) {
            Ok(scene) => {
                self.exit_debug_camera();
                if self.cinematic_lighting {
                    scene.apply_cinematic_lighting(&self.asset_loader, false);
                }
                if self.scene_loaded {
                    self.scene_manager.pop_scene();
                }
                self.scene = None;
                self.free_camera_recovery = camera::FreeCameraRecovery::default();
                if matches!(
                    self.cam_mode,
                    CameraMode::Path(_) | CameraMode::TimedPath(..)
                ) {
                    self.cam_mode = CameraMode::FollowPlayer;
                    self.live_camera_blend = None;
                }
                if self.saved_camera.as_ref().is_some_and(|saved| {
                    matches!(
                        saved.mode,
                        CameraMode::Path(_) | CameraMode::TimedPath(..) | CameraMode::DebugFree(..)
                    )
                }) {
                    self.saved_camera = None;
                }
                if let Some(saved) = &mut self.saved_camera {
                    saved.free_recovery = camera::FreeCameraRecovery::default();
                }
                self.scene_title = None;
                self.npcs.clear();
                self.player_carrier = None;
                self.npc_contact_order.clear();
                self.world_effects.clear();
                self.player_effects.clear();
                self.map_events.clear();
                self.interactables.clear();
                self.players.clear();
                self.pal5_field_actors = Default::default();
                self.player_anim = None;
                self.player_light = None;
                self.scene_manager.push_scene(scene.scene.clone());
                self.scene = Some(scene);
                self.apply_free_camera_lens();
                self.sync_scene_time_scale();
                self.scene_loaded = true;
                self.current_map_id = Some(map_id);
                self.respawn_party();
                log::info!("PAL5: loaded scene '{scene_name}' (map {map_id})");
            }
            Err(e) => log::error!("PAL5: failed to load scene '{scene_name}': {e}"),
        }
    }

    pub fn global_print(&mut self, text: *const c_char) {
        log::info!("[PAL5 script] {}", decode_gbk(text));
    }

    pub fn player_add_title(&mut self, id: f64, state: f64) {
        let (Some(id), Some(state)) = (title_arg(id), title_arg(state)) else {
            log::warn!("PAL5Q: invalid player.AddTitleList({id}, {state})");
            return;
        };
        self.title_progress.record(id, state);
    }

    pub fn player_get_title_status(&self, id: f64) -> f64 {
        let Some(id) = title_arg(id) else {
            log::warn!("PAL5Q: invalid player.GetTitleStat({id})");
            return 0.0;
        };
        f64::from(self.title_progress.status(id))
    }

    pub fn player_get_title(&self, role: f64) -> f64 {
        let Some(role) = title_arg(role) else {
            log::warn!("PAL5Q: invalid player.GetTitle({role})");
            return 0.0;
        };
        if !self.party.contains(&role) {
            log::warn!("PAL5Q: player.GetTitle could not find party role {role}");
            return 0.0;
        }
        f64::from(self.equipped_titles.get(role).unwrap_or(0))
    }

    pub fn global_begin_scene(&mut self) {
        if !self.scene_loaded && self.game != shared::GameType::PAL5Q {
            self.ensure_scene(BOOTSTRAP_MAP_ID);
        }
        self.cinematic_lighting = true;
        self.script_game_state = ScriptGameState::Cutscene;
        if let Some(scene) = &self.scene {
            scene.apply_cinematic_lighting(&self.asset_loader, true);
        }
        self.player_control = false;
    }

    pub fn global_end_scene(&mut self) {
        self.cinematic_lighting = false;
        self.script_game_state = ScriptGameState::Field;
        if let Some(scene) = &self.scene {
            scene.enable_prelight(true);
        }
    }

    fn sync_scene_time_scale(&self) {
        if let Some(scene) = self.scene.as_ref() {
            scene
                .scene
                .inner::<radiance::scene::CoreScene>()
                .set_time_scale(self.motion_speed);
        }
    }

    pub fn global_set_motion_speed(&mut self, speed: f64) {
        let Some(scale) = motion_speed_from_lua(speed) else {
            log::warn!("PAL5: invalid global.SetMotionSpeed({speed})");
            return;
        };
        self.motion_speed = scale;
        self.sync_scene_time_scale();
    }

    pub fn global_set_wide_screen(&mut self, on: f64) {
        self.wide_screen = on != 0.0;
    }

    pub fn global_play_music(&mut self, music_id: f64, volume: f64) {
        self.play_script_music(music_id, volume, 0.0);
    }

    pub(super) fn play_script_music(&mut self, music_id: f64, volume: f64, fade_ms: f64) {
        let range = f64::from(i32::MIN)..=f64::from(i32::MAX);
        if ![music_id, volume, fade_ms]
            .into_iter()
            .all(|arg| range.contains(&arg.trunc()))
        {
            log::warn!("PAL5: invalid PlayMusic({music_id}, {volume}, {fade_ms})");
            return;
        }
        let id = music_id as i32;
        if id == -1 {
            self.music_fade = None;
            self.bgm.stop();
            self.scripted_music_id = None;
            return;
        }
        if self.scripted_music_id == Some(id) && self.bgm.state() != AudioSourceState::Stopped {
            if fade_ms.trunc() != 0.0 {
                self.start_music_fade(fade_ms, 0.0, 100.0, true);
            }
            return;
        }
        let (data, codec) = match self.asset_loader.load_music(id) {
            Ok(music) => music,
            Err(e) => {
                log::error!("PAL5: PlayMusic({id}) failed: {e}");
                return;
            }
        };
        self.music_fade = None;
        self.music_track_gain = volume.trunc() as f32 / 100.0;
        self.bgm.set_data(data, codec);
        if fade_ms.trunc() != 0.0 {
            self.start_music_fade(fade_ms, 0.0, 100.0, true);
        } else {
            self.bgm.set_gain(self.music_track_gain);
        }
        self.bgm.play(true);
        self.scripted_music_id = Some(id);
        if self.game == shared::GameType::PAL5Q {
            super::profile::unlock_soundtrack(self.game, id as u32);
        }
    }

    pub fn global_get_music_id(&mut self) -> f64 {
        f64::from(self.scripted_music_id.unwrap_or(0))
    }

    pub fn global_get_game_stat(&self) -> f64 {
        f64::from(self.script_game_state as u8)
    }

    pub fn global_music_fade_in(&mut self, ms: f64) {
        self.start_music_fade(ms, 0.0, 100.0, true);
    }

    pub fn global_music_fade_out(&mut self, ms: f64) {
        self.start_music_fade(ms, 100.0, 0.0, false);
    }

    pub(super) fn start_music_fade(&mut self, ms: f64, from: f64, to: f64, apply_start: bool) {
        let range = f64::from(i32::MIN)..=f64::from(i32::MAX);
        if ![ms, from, to]
            .into_iter()
            .all(|arg| range.contains(&arg.trunc()))
        {
            log::warn!("PAL5: invalid music fade ({ms}, {from}, {to})");
            return;
        }
        let duration = ms.trunc() as f32 / 1000.0;
        let from = from.trunc() as f32 / 100.0;
        let to = to.trunc() as f32 / 100.0;
        let skipping = self.cutscene_skipping();
        if skipping || apply_start {
            self.bgm
                .set_gain(self.music_track_gain * if skipping { to } else { from });
        }
        self.music_fade = (!skipping && duration > 0.0).then(|| MusicFade::new(duration, from, to));
    }

    pub fn replace_bgm(&mut self, mut source: Box<dyn AudioMemorySource>) {
        self.bgm.stop();
        self.scripted_music_id = None;
        source.set_gain(1.0);
        self.bgm = source;
        self.music_track_gain = 1.0;
        self.music_fade = None;
    }

    pub fn global_play_sound(&mut self, sound_id: f64, volume: f64) {
        self.play_script_sound("PlaySound", sound_id, volume, false);
    }

    pub fn global_set_sound_volume(&mut self, volume: f64) {
        if let Some(gain) = script_sound_volume(volume) {
            self.script_sound_gain = gain;
        } else {
            log::warn!("PAL5: invalid SetSoundVolume value {volume}");
        }
    }

    pub fn global_play_sound_loop(&mut self, sound_id: f64, volume: f64) {
        self.play_script_sound("PlaySoundLoop", sound_id, volume.trunc(), true);
    }

    fn play_script_sound(&mut self, command: &str, sound_id: f64, volume: f64, looping: bool) {
        let sound_id = sound_id as i32;
        match self.asset_loader.load_sound(sound_id) {
            Ok(Some((data, codec))) => {
                let mut source = self.audio_engine.create_source();
                source.set_data(data, codec);
                source.set_gain((volume as f32 / 100.0).clamp(0.0, 1.0) * self.script_sound_gain);
                source.play(looping);
                self.sounds.push(ScriptSound { source, looping });
            }
            Ok(None) => log::error!("PAL5: {command}({sound_id}) has no sound table entry"),
            Err(e) => log::error!("PAL5: {command}({sound_id}) failed: {e}"),
        }
    }

    pub fn global_stop_last_sound(&mut self) {
        if let Some(mut sound) = self.sounds.pop() {
            sound.source.stop();
        }
    }

    pub fn global_stop_last_loop_sound(&mut self) {
        stop_last_loop_sound(&mut self.sounds);
    }

    pub fn global_play_cg(&mut self, cg_id: f64) {
        let cg_id = cg_id as i32;
        match self.asset_loader.load_movie(cg_id) {
            Ok(reader) => {
                let started = self.video_player.play(
                    self.component_factory.clone(),
                    self.audio_engine.clone(),
                    reader,
                    radiance::video::Codec::Bik,
                    false,
                );
                if started.is_none() {
                    log::error!("PAL5: PlayCg({cg_id}) could not start playback");
                } else if self.game == shared::GameType::PAL5Q {
                    super::profile::unlock_cg(self.game, cg_id);
                }
            }
            Err(e) => log::error!("PAL5: PlayCg({cg_id}) failed: {e}"),
        }
    }

    // ---- command handlers: flag ----------------------------------

    pub fn flag_set_value(&mut self, flag: f64, value: f64) {
        self.script_schedule
            .commands
            .push_back(DeferredScriptCommand::Flag(flag as i32, value as i32));
    }

    pub fn flag_get_value(&mut self, flag: f64) -> f64 {
        *self.flags.get(&(flag as i32)).unwrap_or(&0) as f64
    }

    // ---- command handlers: screen fades --------------------------

    pub(super) fn effect_clear(&mut self) {
        if self.game() == GameType::PAL5Q {
            self.script_schedule
                .commands
                .push_back(DeferredScriptCommand::ScreenFade(ScreenFadeCommand::Clear));
        } else {
            self.actdrop.set_darkness(InterpValue::new(0.0, 0.0, 0.0));
        }
    }

    fn queue_screen_fade(&mut self, mode: ScreenFadeMode, enable: f64, speed: f64) {
        let speed = speed as f32;
        if !speed.is_finite() {
            log::warn!("PAL5Q: invalid screen fade speed {speed}");
            return;
        }
        self.script_schedule
            .commands
            .push_back(DeferredScriptCommand::ScreenFade(
                ScreenFadeCommand::SetMode(mode, enable as i32 != 0, speed),
            ));
    }

    pub fn effect_set_fade_target(&mut self, percent: f64) {
        if !percent.is_finite() || !(i32::MIN as f64..=i32::MAX as f64).contains(&percent.trunc()) {
            log::warn!("PAL5Q: invalid SetFadeTarget({percent})");
            return;
        }
        self.script_schedule
            .commands
            .push_back(DeferredScriptCommand::ScreenFade(
                ScreenFadeCommand::SetTarget(percent as i32 as f32 / 100.0),
            ));
    }

    pub fn effect_fade_in(&mut self, arg: f64, speed: f64) {
        if self.game() == GameType::PAL5Q {
            self.queue_screen_fade(ScreenFadeMode::BlackIn, arg, speed);
            return;
        }
        // FadeIn = reveal the scene (darkness 1 -> 0).
        let sp = (speed as f32).max(0.05);
        self.actdrop.set_darkness(InterpValue::new(1.0, 0.0, sp));
    }

    pub fn effect_fade_out(&mut self, arg: f64, speed: f64) {
        // The title director already faded the harbor before starting NewGame.
        if self.opening_title_fade_complete {
            return;
        }
        if self.game() == GameType::PAL5Q {
            self.queue_screen_fade(ScreenFadeMode::BlackOut, arg, speed);
            return;
        }
        let sp = (speed as f32).max(0.05);
        self.actdrop.set_darkness(InterpValue::new(0.0, 1.0, sp));
    }

    pub fn effect_fade_in_white(&mut self, arg: f64, speed: f64) {
        if self.game() == GameType::PAL5Q {
            self.queue_screen_fade(ScreenFadeMode::WhiteIn, arg, speed);
        } else {
            self.effect_fade_in(arg, speed);
        }
    }

    pub fn effect_fade_out_white(&mut self, arg: f64, speed: f64) {
        if self.game() != GameType::PAL5Q {
            self.effect_fade_out(arg, speed);
        } else if !self.opening_title_fade_complete {
            self.queue_screen_fade(ScreenFadeMode::WhiteOut, arg, speed);
        }
    }

    // ---- command handlers: ui ------------------------------------

    pub fn map_change_no_script(&mut self, _variant: f64, map_id: f64) {
        self.count_dialog_flag = None;
        self.ensure_scene(map_id as i32);
    }

    pub fn map_get_current_map_id(&mut self) -> f64 {
        self.current_map_id.unwrap_or(0) as f64
    }

    pub fn map_get_script_id(&self) -> f64 {
        self.current_map_id
            .and_then(|map_id| self.asset_loader.map_script_id(map_id))
            .map_or(0.0, f64::from)
    }

    pub fn player_get_money(&self) -> f64 {
        f64::from(self.money)
    }

    pub fn global_add_timer(&mut self, delay: f64, script: f64) {
        let seconds = delay as f32;
        if !seconds.is_finite()
            || delay < 0.
            || !(1. ..=f64::from(u32::MAX)).contains(&script)
            || script.fract() != 0.
        {
            log::warn!("PAL5: invalid AddTimer({delay}, {script})");
            return;
        }
        self.script_schedule
            .commands
            .push_back(DeferredScriptCommand::AddTimer(seconds, script as u32));
    }

    pub fn global_clear_timer(&mut self) {
        self.script_schedule
            .commands
            .push_back(DeferredScriptCommand::ClearTimer);
    }

    pub fn global_pause_timer(&mut self, paused: f64) {
        let paused = paused.trunc();
        if !(f64::from(i32::MIN)..=f64::from(i32::MAX)).contains(&paused) {
            log::warn!("PAL5Q: invalid PauseTimer value {paused}");
            return;
        }
        self.script_schedule
            .commands
            .push_back(DeferredScriptCommand::PauseTimer(paused != 0.0));
    }

    pub fn map_change(&mut self, _variant: f64, map_id: f64) -> f64 {
        let map_id = map_id as i32;
        self.count_dialog_flag = None;
        // Clear map triggers before re-running the map script, even when
        // staying on the same map_id, so repeated map.Change calls never
        // accumulate duplicate triggers.
        self.map_events.clear();
        self.interactables.clear();
        self.ensure_scene(map_id);
        self.asset_loader.map_script_id(map_id).unwrap_or(0) as f64
    }

    pub fn map_clear_script_events(&mut self) {
        self.map_events.clear();
    }

    pub fn map_add_event(&mut self, x: f64, z: f64, radius: f64, script_id: f64, event_type: f64) {
        let sid = script_id as u32;
        if sid == 0 {
            return;
        }
        self.map_events.push(MapEvent {
            x: x as f32,
            z: z as f32,
            radius: (radius as f32).max(1.0),
            script_id: sid,
            event_type: event_type as i32,
            inside: false,
        });
    }
}

fn poll_map_event_trigger(events: &mut [MapEvent], pos: Vec3) -> Option<u32> {
    let mut triggered = None;
    for ev in events {
        let dx = pos.x - ev.x;
        let dz = pos.z - ev.z;
        let dist = (dx * dx + dz * dz).sqrt();
        if dist <= ev.radius {
            if !ev.inside && triggered.is_none() {
                ev.inside = true;
                triggered = Some(ev.script_id);
            }
        } else if dist > ev.radius * 1.15 {
            ev.inside = false;
        }
    }
    triggered
}

fn select_nearest_interactable(
    interactables: &[Interactable],
    pos: Vec3,
    is_disabled: impl Fn(i32) -> bool,
) -> Option<(i32, u32)> {
    interactables
        .iter()
        .filter(|item| !is_disabled(item.handle))
        .filter_map(|item| {
            let dx = pos.x - item.x;
            let dz = pos.z - item.z;
            let dist = (dx * dx + dz * dz).sqrt();
            (dist <= 95.0).then_some((dist, item.handle, item.script_id))
        })
        .min_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal))
        .map(|(_, handle, script_id)| (handle, script_id))
}

struct MusicFade {
    duration: f32,
    elapsed: f32,
    from: f32,
    to: f32,
}

impl MusicFade {
    fn new(duration: f32, from: f32, to: f32) -> Self {
        Self {
            duration,
            elapsed: 0.0,
            from,
            to,
        }
    }

    fn advance(&mut self, dt: f32, track_gain: f32) -> f32 {
        self.elapsed = (self.elapsed + dt).min(self.duration);
        let fade_gain = if self.elapsed == self.duration {
            self.to
        } else {
            self.from + (self.to - self.from) * self.elapsed / self.duration
        };
        track_gain * fade_gain
    }
}

#[cfg(test)]
mod tests {
    use super::actors::actor_look_target;
    use super::ui::{clean_dialog_markup, dialog_canvas};
    use super::*;

    #[test]
    fn script_sound_volume_uses_native_percent_conversion_and_ignores_out_of_range_values() {
        assert_eq!(script_sound_volume(0.0), Some(0.0));
        assert_eq!(script_sound_volume(50.9), Some(0.4));
        assert_eq!(script_sound_volume(100.0), Some(0.8));
        assert_eq!(script_sound_volume(125.9), Some(1.0));
        assert_eq!(script_sound_volume(126.0), None);
        assert_eq!(script_sound_volume(-1.0), None);
        assert_eq!(script_sound_volume(f64::NAN), None);
    }

    #[test]
    fn stopping_the_latest_loop_keeps_newer_one_shots_in_playback_order() {
        use radiance::audio::SoftwareAudioEngine;

        let engine = SoftwareAudioEngine::new_headless(44100);
        let mut sounds: Vec<_> = [true, false, true, false]
            .into_iter()
            .map(|looping| ScriptSound {
                source: engine.create_source(),
                looping,
            })
            .collect();
        stop_last_loop_sound(&mut sounds);
        assert_eq!(
            sounds.iter().map(|sound| sound.looping).collect::<Vec<_>>(),
            [true, false, false]
        );
        stop_last_loop_sound(&mut sounds);
        stop_last_loop_sound(&mut sounds);
        assert_eq!(sounds.len(), 2);
    }

    #[test]
    fn prequel_white_fade_target_caps_the_current_fade_and_preserves_the_next_start() {
        use ScreenFadeCommand::{SetMode, SetTarget};
        use ScreenFadeMode::{WhiteIn, WhiteOut};

        let mut fade = PrequelScreenFade::default();
        fade.apply(SetMode(WhiteOut, true, 1.0));
        fade.apply(SetTarget(0.4));
        assert_eq!(fade.advance(0.75), Some((0.4, true)));
        assert_eq!(fade.advance(0.75), Some((0.4, true)));
        fade.apply(SetMode(WhiteIn, true, 1.0));
        let (opacity, white) = fade.advance(0.25).unwrap();
        assert!(white && (opacity - 0.15).abs() < 1e-6);
        assert_eq!(fade.advance(0.25), Some((0.0, true)));
        assert_eq!(fade.advance(0.25), None);
        fade.apply(SetMode(WhiteIn, true, 1.0));
        assert_eq!(fade.advance(0.25), Some((0.75, true)));
    }

    #[test]
    fn prequel_effect_clear_disables_the_fade_without_consuming_its_target() {
        use ScreenFadeCommand::{Clear, SetMode, SetTarget};
        use ScreenFadeMode::{WhiteIn, WhiteOut};

        let mut schedule = WorldScriptSchedule::default();
        schedule.screen_fade.apply(SetMode(WhiteOut, true, 1.0));
        assert_eq!(schedule.screen_fade.advance(0.5), Some((0.5, true)));
        schedule.commands.extend(
            [SetTarget(0.4), Clear]
                .into_iter()
                .map(DeferredScriptCommand::ScreenFade),
        );
        schedule.apply_state_commands(&mut HashMap::new());
        assert_eq!(schedule.screen_fade.advance(1.0), None);

        schedule.screen_fade.apply(SetMode(WhiteIn, true, 1.0));
        assert_eq!(schedule.screen_fade.advance(0.125), Some((0.375, true)));
    }

    #[test]
    fn prequel_back_to_back_story_fades_keep_the_unadvanced_blend() {
        use ScreenFadeCommand::{SetMode, SetTarget};
        use ScreenFadeMode::{WhiteIn, WhiteOut};

        let mut schedule = WorldScriptSchedule {
            commands: VecDeque::from([
                DeferredScriptCommand::ScreenFade(SetMode(WhiteOut, true, 100.0)),
                DeferredScriptCommand::ScreenFade(SetTarget(0.4)),
                DeferredScriptCommand::ScreenFade(SetMode(WhiteIn, true, 1.0)),
            ]),
            ..Default::default()
        };
        schedule.apply_state_commands(&mut HashMap::new());
        assert_eq!(schedule.screen_fade.advance(0.016), Some((0.0, true)));
    }

    #[test]
    fn world_script_state_commands_do_not_overtake_a_queued_call() {
        use DeferredScriptCommand::{AddTimer, Call, Flag};

        let mut schedule = WorldScriptSchedule {
            commands: VecDeque::from([Flag(1, 7), Call(33), Flag(1, 8), AddTimer(1.0, 44)]),
            ..Default::default()
        };
        let mut flags = HashMap::from([(1, 6)]);
        let mut pending = None;
        schedule.apply_state_commands(&mut flags);
        assert_eq!(flags[&1], 7);
        schedule.advance(2.0);
        assert_eq!(
            schedule.next_script(&mut flags, &mut pending),
            Some((33, true))
        );
        assert_eq!(flags[&1], 7);
        assert_eq!(schedule.next_script(&mut flags, &mut pending), None);
        assert_eq!(flags[&1], 8);
        schedule.advance(1.0);
        assert_eq!(
            schedule.next_script(&mut flags, &mut pending),
            Some((44, false))
        );
    }

    #[test]
    fn pushed_script_parameters_follow_deferred_call_order() {
        use DeferredScriptCommand::{Call, PushParam};

        let mut schedule = WorldScriptSchedule::default();
        let mut flags = HashMap::new();
        let mut pending = Some(5);
        schedule.commands.extend([
            PushParam(script_param_from_lua(16_777_217.9)),
            Call(10),
            Call(11),
            PushParam(3),
            PushParam(script_param_from_lua(-2.9)),
            Call(12),
            PushParam(4),
        ]);
        assert_eq!(
            schedule.next_script(&mut flags, &mut pending),
            Some((10, true))
        );
        assert_eq!(schedule.take_script_param(), Some(16_777_216));
        assert_eq!(
            schedule.next_script(&mut flags, &mut pending),
            Some((11, true))
        );
        assert_eq!(schedule.take_script_param(), None);
        assert_eq!(
            schedule.next_script(&mut flags, &mut pending),
            Some((12, true))
        );
        assert_eq!(schedule.take_script_param(), None);
        assert_eq!(
            schedule.next_script(&mut flags, &mut pending),
            Some((5, false))
        );
        assert_eq!(schedule.take_script_param(), Some(4));
        assert_eq!(script_param_from_lua(2_147_483_647.0), i32::MIN);
    }

    #[test]
    fn timer_pause_freezes_elapsed_time_without_retracting_an_expired_callback() {
        use DeferredScriptCommand::{AddTimer, Call, PauseTimer};

        let mut schedule = WorldScriptSchedule::default();
        let mut flags = HashMap::new();
        let mut pending = None;
        schedule
            .commands
            .extend([AddTimer(0.25, 101), AddTimer(1.0, 102)]);
        schedule.apply_state_commands(&mut flags);
        schedule.advance(0.25);
        schedule.advance(0.25);

        schedule
            .commands
            .extend([PauseTimer(true), Call(103), PauseTimer(false)]);
        assert_eq!(
            schedule.next_script(&mut flags, &mut pending),
            Some((103, true))
        );
        schedule.advance(10.0);
        assert_eq!(
            schedule.next_script(&mut flags, &mut pending),
            Some((101, false))
        );
        assert_eq!(schedule.next_script(&mut flags, &mut pending), None);
        schedule.advance(0.5);
        assert_eq!(schedule.next_script(&mut flags, &mut pending), None);
        schedule.advance(0.25);
        assert_eq!(
            schedule.next_script(&mut flags, &mut pending),
            Some((102, false))
        );
    }

    #[test]
    fn disabled_npcs_are_skipped_by_proximity_interaction_until_reenabled() {
        let interactables = vec![
            Interactable {
                handle: 10,
                x: 10.0,
                z: 0.0,
                script_id: 1001,
            },
            Interactable {
                handle: 20,
                x: 40.0,
                z: 0.0,
                script_id: 1001,
            },
        ];
        let pos = Vec3::new(0.0, 0.0, 0.0);

        // Both enabled: nearest (handle 10) is selected.
        assert_eq!(
            select_nearest_interactable(&interactables, pos, |_| false),
            Some((10, 1001))
        );
        // Handle 10 disabled: falls through to next nearest enabled interactable (handle 20).
        assert_eq!(
            select_nearest_interactable(&interactables, pos, |h| h == 10),
            Some((20, 1001))
        );
        // Both disabled: nothing selectable.
        assert_eq!(
            select_nearest_interactable(&interactables, pos, |h| h == 10 || h == 20),
            None
        );
    }

    #[test]
    fn clearing_timers_preserves_a_callback_already_dispatched_by_the_scan() {
        use DeferredScriptCommand::{AddTimer, ClearTimer};

        let mut schedule = WorldScriptSchedule {
            commands: VecDeque::from([AddTimer(1.0, 33), AddTimer(1.0, 44)]),
            ..Default::default()
        };
        let mut flags = HashMap::new();
        let mut pending = None;
        schedule.apply_state_commands(&mut flags);
        schedule.advance(1.0);
        schedule.commands.push_back(ClearTimer);
        assert_eq!(
            schedule.next_script(&mut flags, &mut pending),
            Some((33, false))
        );
        schedule.advance(2.0);
        assert_eq!(schedule.next_script(&mut flags, &mut pending), None);
    }

    #[test]
    fn actor_look_target_reverses_transform_target_for_forward_axis() {
        let position = Vec3::new(10.0, 20.0, 30.0);
        let target = actor_look_target(&position, &Vec3::new(1.0, 0.0, -1.0));
        assert_eq!([target.x, target.y, target.z], [9.0, 20.0, 31.0]);
    }

    #[test]
    fn pal5_dialog_markup_strips_control_tokens_but_keeps_text() {
        assert_eq!(
            clean_dialog_markup("唉，赶紧\\1\\2cff9900|去山口\\1\\2r|吧。"),
            "唉，赶紧去山口吧。"
        );
    }

    #[test]
    fn pal5_dialog_canvas_anchors_bottom_flush_with_viewport() {
        let (scale, ox, oy) = dialog_canvas([800.0, 600.0], 1440.0, 900.0);
        assert!((scale - 800.0 / 1440.0).abs() < 1e-5);
        assert!(ox.abs() < 1e-4);
        assert!(((oy + 900.0 * scale) - 600.0).abs() < 1e-4);
    }

    #[test]
    fn map_event_trigger_is_edge_triggered_with_hysteresis() {
        let mut events = vec![MapEvent {
            x: 100.0,
            z: 200.0,
            radius: 50.0,
            script_id: 7002,
            event_type: 0,
            inside: false,
        }];
        assert_eq!(
            poll_map_event_trigger(&mut events, Vec3::new(0.0, 0.0, 0.0)),
            None
        );
        assert_eq!(
            poll_map_event_trigger(&mut events, Vec3::new(100.0, 0.0, 220.0)),
            Some(7002)
        );
        // Staying inside or right at hysteresis margin does not re-fire.
        assert_eq!(
            poll_map_event_trigger(&mut events, Vec3::new(100.0, 0.0, 220.0)),
            None
        );
        assert_eq!(
            poll_map_event_trigger(&mut events, Vec3::new(100.0, 0.0, 255.0)),
            None
        );
        assert_eq!(
            poll_map_event_trigger(&mut events, Vec3::new(100.0, 0.0, 220.0)),
            None
        );
        // Leaving past 1.15x radius re-arms the trigger.
        assert_eq!(
            poll_map_event_trigger(&mut events, Vec3::new(100.0, 0.0, 265.0)),
            None
        );
        assert_eq!(
            poll_map_event_trigger(&mut events, Vec3::new(100.0, 0.0, 220.0)),
            Some(7002)
        );
    }

    #[test]
    fn titles_distinguish_discovery_from_reward_without_downgrading_earned_titles() {
        let mut titles = TitleProgress::default();
        assert_eq!(titles.status(6057), 0);
        titles.record(6057, 0);
        titles.record(6058, 0);
        assert_eq!(titles.status(6057), 2);
        titles.record(6057, 1);
        titles.record(6057, 0);
        assert_eq!(titles.status(6057), 1);
        assert_eq!(titles.status(6058), 2);
        titles.record(6058, 2);
        assert_eq!(titles.status(6058), 0);
    }

    #[test]
    fn earned_titles_can_be_shared_but_replacements_and_clears_are_per_role() {
        let label = |role_mask| TitleDefinition {
            name: String::new(),
            role_mask,
        };
        let definitions = [(6057, label(1023)), (6058, label(1023)), (6080, label(1))].into();
        let progress = TitleProgress(HashMap::from([(6057, 1), (6058, 0), (6080, 1)]));
        let mut equipped = EquippedTitles::default();
        assert!(equipped.select(1, Some(6057), &progress, &definitions));
        assert!(equipped.select(2, Some(6057), &progress, &definitions));
        assert!(!equipped.select(2, Some(6058), &progress, &definitions));
        assert!(!equipped.select(2, Some(6080), &progress, &definitions));
        assert!(!equipped.select(2, Some(7000), &progress, &definitions));
        assert!(equipped.select(1, Some(6080), &progress, &definitions));
        assert_eq!(equipped.get(1), Some(6080));
        assert_eq!(equipped.get(2), Some(6057));
        assert!(equipped.select(1, None, &progress, &definitions));
        assert_eq!(equipped.get(1), None);
        assert_eq!(equipped.get(2), Some(6057));
    }

    #[test]
    fn pal5_save_data_json_round_trip_preserves_story_state() {
        let mut flags = HashMap::new();
        flags.insert(5001, 17);
        flags.insert(5002, 1);
        let mut inventory = HashMap::new();
        inventory.insert(2001, 3);
        let mut original = Pal5SaveData {
            map_id: 70,
            timer_dialog_seconds: Some(26.75),
            play_time_seconds: Some(3723.75),
            thumbnail_png: Some(vec![1, 2, 3]),
            player_pos: [3218.0, 12.5, 1829.0],
            player_facing: [0.0, 0.0, -1.0],
            player_speed_scale: 1.2,
            party: vec![1, 2],
            player_weapons: HashMap::from([(2, 2073)]),
            title_progress: TitleProgress(HashMap::from([(6057, 1), (6058, 0)])),
            equipped_titles: EquippedTitles(HashMap::from([(1, 6057), (2, 6057)])),
            flags,
            difficulty: difficulty::Difficulty::Hard,
            inventory,
            money: 1500,
            magics: vec![101, 102],
        };
        let json = serde_json::to_string(&original).expect("serialize");
        let restored: Pal5SaveData = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(restored, original);

        original.play_time_seconds = None;
        original.timer_dialog_seconds = None;
        original.thumbnail_png = None;
        original.title_progress = TitleProgress::default();
        original.equipped_titles = EquippedTitles::default();
        let json = serde_json::to_string(&original).expect("serialize PAL5-shaped save");
        assert!(!json.contains("play_time_seconds"));
        assert!(!json.contains("timer_dialog_seconds"));
        assert!(!json.contains("thumbnail_png"));
        assert!(!json.contains("title_progress"));
        assert!(!json.contains("equipped_titles"));
        let restored: Pal5SaveData = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(restored, original);
    }

    #[test]
    fn music_fade_supports_descending_ramps() {
        let mut fade = MusicFade::new(3.0, 1.0, 0.0);
        assert_eq!(fade.advance(0.0, 1.0), 1.0);
        assert_eq!(fade.advance(1.5, 1.0), 0.5);
        assert_eq!(fade.advance(2.0, 1.0), 0.0);
    }

    #[test]
    fn music_fade_out_can_end_at_a_nonzero_scripted_level() {
        let mut fade = MusicFade::new(1.0, 0.8, 0.2);
        assert_eq!(fade.advance(0.5, 0.5), 0.25);
        assert_eq!(fade.advance(2.0, 0.5), 0.1);
    }

    #[test]
    fn music_fade_preserves_the_scripted_track_gain() {
        let mut fade = MusicFade::new(3.0, 0.0, 1.0);
        assert_eq!(fade.advance(0.0, 0.6), 0.0);
        assert_eq!(fade.advance(1.5, 0.6), 0.3);
        assert_eq!(fade.advance(1.5, 0.6), 0.6);
    }

    #[test]
    fn motion_speed_from_lua_matches_retail_percent_and_scales_core_scene() {
        use radiance::comdef::{
            IArmatureComponent, IArmatureComponentExt, IComponent, IHAnimBoneComponent, IScene,
        };
        use radiance::components::mesh::skinned_mesh::{
            AnimKeyFrame, ArmatureComponent, HAnimBoneComponent,
        };
        use radiance::math::Quaternion;
        use radiance::scene::{CoreEntity, CoreScene};

        assert_eq!(motion_speed_from_lua(100.0), Some(1.0));
        assert!((motion_speed_from_lua(35.9).unwrap() - 0.35).abs() < 1e-6);
        assert!((motion_speed_from_lua(7.0).unwrap() - 0.07).abs() < 1e-6);
        assert!((motion_speed_from_lua(150.0).unwrap() - 1.5).abs() < 1e-6);
        assert_eq!(motion_speed_from_lua(0.0), None);
        assert_eq!(motion_speed_from_lua(-50.0), None);
        assert_eq!(motion_speed_from_lua(f64::NAN), None);
        assert_eq!(motion_speed_from_lua(f64::INFINITY), None);

        let scene = CoreScene::create();
        let actor = CoreEntity::create("actor".into(), true);
        let bone = CoreEntity::create("bone".into(), true);
        let bone_comp = HAnimBoneComponent::new(bone.clone(), 0);
        bone.add_component(
            IHAnimBoneComponent::uuid(),
            ComRc::<IHAnimBoneComponent>::from_object(bone_comp)
                .query_interface::<IComponent>()
                .unwrap(),
        );
        let armature = ArmatureComponent::new(actor.clone(), bone.clone(), vec![bone.clone()]);
        let armature_rc = ComRc::<IArmatureComponent>::from_object(armature);
        actor.add_component(
            IArmatureComponent::uuid(),
            armature_rc.query_interface::<IComponent>().unwrap(),
        );
        armature_rc.set_animation(
            vec![vec![
                AnimKeyFrame {
                    rotation: Quaternion::new(0.0, 0.0, 0.0, 1.0),
                    position: Vec3::new(0.0, 0.0, 0.0),
                    timestamp: 0.0,
                },
                AnimKeyFrame {
                    rotation: Quaternion::new(0.0, 0.0, 0.0, 1.0),
                    position: Vec3::new(0.0, 0.0, 0.0),
                    timestamp: 2.0,
                },
            ]],
            vec![],
        );
        armature_rc.set_looping(true);
        armature_rc.play();
        scene.add_entity(actor);
        scene.load();

        scene
            .inner::<CoreScene>()
            .set_time_scale(motion_speed_from_lua(20.0).unwrap());
        IScene::update(&scene, 1.0);
        assert!((armature_rc.inner::<ArmatureComponent>().animation_tick() - 0.2).abs() < 1e-5);

        scene
            .inner::<CoreScene>()
            .set_time_scale(motion_speed_from_lua(150.0).unwrap());
        IScene::update(&scene, 0.5);
        assert!((armature_rc.inner::<ArmatureComponent>().animation_tick() - 0.95).abs() < 1e-5);
    }
}
