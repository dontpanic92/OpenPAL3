//! PAL5 story-runtime command context (game-specific Rust).
//!
//! Holds all engine handles + script state the PAL5 Lua command
//! handlers need, and implements the handlers themselves. The Lua
//! bridge (the `extern "C"` trampolines + registration + harness) lives
//! in [`super::commands`]; the per-frame driver in [`super::director`].
//!
//! The `NewGame -> m001_1` path implements scene changes, NPC movement
//! and animation, the opening movie, audio, fades, camera lerps, and
//! blocking dialogs. Battle and later-gameplay commands remain stubs.

use std::cell::RefCell;
use std::collections::HashMap;
use std::os::raw::c_char;
use std::rc::Rc;

use crosscom::ComRc;
use encoding::{DecoderTrap, Encoding};
use imgui::TextureId;
use radiance::audio::{AudioEngine, AudioMemorySource, AudioSourceState, Codec as AudioCodec};
use radiance::comdef::{
    IArmatureComponent, IArmatureComponentExt, IEntity, IEntityExt, ISceneManager,
};
use radiance::input::{InputEngine, Key};
use radiance::math::Vec3;
use radiance::radiance::UiManager;
use radiance::rendering::{ComponentFactory, Sprite, VideoPlayer};
use radiance::utils::act_drop::ActDrop;
use radiance::utils::interp_value::InterpValue;
use radiance::video::VideoStreamState;
use shared::loaders::anm::load_anm;

use shared::openpal5::asset_loader::AssetLoader;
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
}

struct Dialog {
    speaker: Option<i32>,
    text: String,
    visible_text: String,
    font_size: f32,
    side: DialogSide,
    expression: u32,
}

#[derive(Clone, Copy, PartialEq)]
enum DialogSide {
    Left,
    Right,
}

struct Npc {
    entity: ComRc<IEntity>,
    model_id: i32,
    source_id: i32,
    facing: Vec3,
    move_target: Option<Vec3>,
    move_speed: f32,
    animation: Option<i32>,
    next_animation: Option<i32>,
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Pal5SaveData {
    pub map_id: i32,
    pub player_pos: [f32; 3],
    pub player_facing: [f32; 3],
    pub party: Vec<i32>,
    pub flags: HashMap<i32, i32>,
    pub inventory: HashMap<i32, i32>,
    pub money: i32,
    pub magics: Vec<i32>,
}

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

#[derive(Clone, Copy, PartialEq)]
enum CameraMode {
    Static,
    FollowPlayer,
    BindNpc {
        handle: i32,
        offset: [f32; 3],
        look_offset: [f32; 3],
    },
}

#[derive(Clone, Copy)]
struct SavedCamera {
    eye: Vec3,
    look: Vec3,
    mode: CameraMode,
}

#[derive(Clone, Debug)]
struct ActiveBattle {
    battle_map_id: i32,
    team_id: u32,
    team_name: String,
    monsters: Vec<u32>,
    end_script: Option<u32>,
    fail_script: Option<u32>,
}

#[derive(Clone, Debug)]
struct ActiveChoice {
    prompt: String,
    flag_id: i32,
    callback_script_id: u32,
    options: Vec<String>,
    selected: usize,
}

pub struct Pal5ScriptContext {
    asset_loader: Rc<AssetLoader>,
    script_index: Rc<ScriptIndex>,
    scene_manager: ComRc<ISceneManager>,
    component_factory: Rc<dyn ComponentFactory>,
    audio_engine: Rc<dyn AudioEngine>,
    input_engine: Rc<RefCell<dyn InputEngine>>,
    ui: Rc<UiManager>,

    scene: Option<Pal5Scene>,
    scene_loaded: bool,
    current_map_id: Option<i32>,

    flags: HashMap<i32, i32>,
    inventory: HashMap<i32, i32>,
    money: i32,
    magics: Vec<i32>,
    npcs: HashMap<i32, Npc>,
    players: HashMap<i32, ComRc<IEntity>>,
    party: Vec<i32>,
    player_pos: Vec3,
    player_facing: Vec3,
    player_visible: HashMap<i32, bool>,
    player_control: bool,
    player_move_target: Option<Vec3>,
    player_anim: Option<i32>,

    map_events: Vec<MapEvent>,
    interactables: Vec<Interactable>,
    active_battle: Option<ActiveBattle>,
    active_choice: Option<ActiveChoice>,
    pause_menu_open: bool,
    pause_slot_summaries: [Option<String>; 5],
    pause_status_msg: Option<String>,

    cam_eye: Vec3,
    cam_look: Vec3,
    cam_mode: CameraMode,
    saved_camera: Option<SavedCamera>,
    follow_yaw: f32,
    follow_pitch: f32,
    follow_distance: f32,
    pending_lerp_ms: f32,
    lerp: Option<CameraLerp>,

    actdrop: ActDrop,
    dialog: Option<Dialog>,
    dialog_font_size: f32,
    dialog_panel: Option<Sprite>,
    dialog_portraits: HashMap<String, Sprite>,
    anykey_latch: bool,

    bgm: Box<dyn AudioMemorySource>,
    sounds: Vec<RefCell<Box<dyn AudioMemorySource>>>,
    video_player: Box<VideoPlayer>,
    movie_texture: Option<TextureId>,
    wide_screen: bool,

    sleep_sec: f32,
    script_active: bool,
    pending_script: Option<u32>,
    finished: bool,
}

impl Pal5ScriptContext {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        asset_loader: Rc<AssetLoader>,
        script_index: Rc<ScriptIndex>,
        scene_manager: ComRc<ISceneManager>,
        component_factory: Rc<dyn ComponentFactory>,
        audio_engine: Rc<dyn AudioEngine>,
        input_engine: Rc<RefCell<dyn InputEngine>>,
        ui: Rc<UiManager>,
    ) -> Self {
        let bgm = audio_engine.create_source();
        let video_player = component_factory.create_video_player();
        let dialog_panel = asset_loader
            .load_ui_image("dhk@")
            .ok()
            .map(|image| Sprite::load_from_image(image, component_factory.as_ref()));
        Self {
            asset_loader,
            script_index,
            scene_manager,
            component_factory,
            audio_engine,
            input_engine,
            ui,
            scene: None,
            scene_loaded: false,
            current_map_id: None,
            flags: HashMap::new(),
            inventory: HashMap::new(),
            money: 0,
            magics: Vec::new(),
            npcs: HashMap::new(),
            players: HashMap::new(),
            party: Vec::new(),
            player_pos: Vec3::new_zeros(),
            player_facing: Vec3::new(0.0, 0.0, 1.0),
            player_visible: HashMap::new(),
            player_control: false,
            player_move_target: None,
            player_anim: None,
            map_events: Vec::new(),
            interactables: Vec::new(),
            active_battle: None,
            active_choice: None,
            pause_menu_open: false,
            pause_slot_summaries: [None, None, None, None, None],
            pause_status_msg: None,
            cam_eye: Vec3::new(0.0, 0.0, 0.0),
            cam_look: Vec3::new(0.0, 0.0, 1.0),
            cam_mode: CameraMode::Static,
            saved_camera: None,
            follow_yaw: 0.0,
            follow_pitch: 0.38,
            follow_distance: 260.0,
            pending_lerp_ms: 0.0,
            lerp: None,
            actdrop: ActDrop::new(),
            dialog: None,
            dialog_font_size: 25.0,
            dialog_panel,
            dialog_portraits: HashMap::new(),
            anykey_latch: false,
            bgm,
            sounds: Vec::new(),
            video_player,
            movie_texture: None,
            wide_screen: false,
            sleep_sec: 0.0,
            script_active: true,
            pending_script: None,
            finished: false,
        }
    }

    // ---- driver-facing helpers -----------------------------------

    pub fn script_index(&self) -> &Rc<ScriptIndex> {
        &self.script_index
    }

    pub fn asset_loader(&self) -> &Rc<AssetLoader> {
        &self.asset_loader
    }

    pub fn set_sleep(&mut self, sec: f32) {
        self.sleep_sec = sec.max(0.0);
        self.anykey_latch = false;
    }

    pub fn is_sleeping(&self) -> bool {
        self.sleep_sec > 0.0
    }

    pub fn set_script_active(&mut self, active: bool) {
        self.script_active = active;
        if !active && self.player_control && self.cam_mode == CameraMode::Static {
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
    }

    pub fn take_pending_script(&mut self) -> Option<u32> {
        self.pending_script.take()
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
            player_pos: [self.player_pos.x, self.player_pos.y, self.player_pos.z],
            player_facing: [
                self.player_facing.x,
                self.player_facing.y,
                self.player_facing.z,
            ],
            party: self.party.clone(),
            flags: self.flags.clone(),
            inventory: self.inventory.clone(),
            money: self.money,
            magics: self.magics.clone(),
        }
    }

    pub fn save_slot_path(slot: i32) -> std::path::PathBuf {
        shared::ydirs::save_dir()
            .join(shared::GameType::PAL5.app_name())
            .join("Save")
            .join(format!("{slot}.json"))
    }

    pub fn save_to_slot(&self, slot: i32) -> anyhow::Result<std::path::PathBuf> {
        let path = Self::save_slot_path(slot);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let json = serde_json::to_string_pretty(&self.snapshot_save_data())?;
        std::fs::write(&path, json)?;
        log::info!("PAL5: saved slot {} to {}", slot, path.display());
        Ok(path)
    }

    pub fn load_from_slot(&mut self, slot: i32) -> anyhow::Result<()> {
        let path = Self::save_slot_path(slot);
        let raw = std::fs::read_to_string(&path)?;
        let data: Pal5SaveData = serde_json::from_str(&raw)?;
        self.apply_save_data(data);
        log::info!("PAL5: loaded slot {} from {}", slot, path.display());
        Ok(())
    }

    pub fn apply_save_data(&mut self, data: Pal5SaveData) {
        self.dialog = None;
        self.active_battle = None;
        self.active_choice = None;
        self.pause_menu_open = false;
        self.pause_status_msg = None;
        self.wide_screen = false;
        self.pending_script = None;
        self.sleep_sec = 0.0;
        self.player_move_target = None;
        self.lerp = None;

        self.flags = data.flags;
        self.inventory = data.inventory;
        self.money = data.money;
        self.magics = data.magics;
        self.party = data.party;
        self.player_facing = Vec3::new(
            data.player_facing[0],
            data.player_facing[1],
            data.player_facing[2],
        );

        // Reload map triggers and NPCs via the map's init script.
        self.map_events.clear();
        self.interactables.clear();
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
        self.finished = true;
    }

    pub fn is_finished(&self) -> bool {
        self.finished
    }

    pub fn camera_lerp_remaining(&self) -> f32 {
        self.lerp
            .as_ref()
            .map(|l| (l.duration - l.elapsed).max(0.0))
            .unwrap_or(0.0)
    }

    /// Current scene name for the agent snapshot — empty until the
    /// bootstrap scene has been loaded.
    pub fn current_scene_name(&self) -> String {
        self.current_map_id
            .and_then(|id| self.asset_loader.map_name(id))
            .unwrap_or("")
            .to_string()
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

    /// Agent fast-forward tick: collapse any pending `Wait` sleep and
    /// dismiss the current dialog so the Lua VM resumes immediately
    /// this frame. Mirrors PAL3's SCE fast-forward, which skips
    /// `giWait` / dialog waits.
    pub fn fast_forward_skip(&mut self) {
        self.sleep_sec = 0.0;
        self.dialog = None;
        if self.video_player.get_state() != VideoStreamState::Stopped {
            self.video_player.stop();
        }
        for npc in self.npcs.values_mut() {
            if let Some(target) = npc.move_target.take() {
                npc.entity.transform().borrow_mut().set_position(&target);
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

    pub fn is_battle_active(&self) -> bool {
        self.active_battle.is_some()
    }

    pub fn is_choice_active(&self) -> bool {
        self.active_choice.is_some()
    }

    pub fn choice_state(&self) -> Option<(&str, &[String])> {
        self.active_choice
            .as_ref()
            .map(|c| (c.prompt.as_str(), c.options.as_slice()))
    }

    pub fn ui_dialog_choose(
        &mut self,
        flag_id: f64,
        callback_script_id: f64,
        prompt_id: f64,
        opt1: f64,
        opt2: f64,
        opt3: f64,
    ) {
        let prompt = self
            .asset_loader
            .string(prompt_id as i32)
            .map(clean_dialog_markup)
            .unwrap_or_default();
        let mut options = Vec::new();
        for id in [opt1 as i32, opt2 as i32, opt3 as i32] {
            if id <= 0 {
                continue;
            }
            if let Some(raw) = self.asset_loader.string(id) {
                let text = clean_dialog_markup(raw)
                    .trim_start_matches('◇')
                    .trim()
                    .to_string();
                if !text.is_empty() {
                    options.push(text);
                }
            }
        }
        if options.is_empty() {
            options.push("继续".to_string());
        }
        log::info!(
            "PAL5: ui.DialogChoose(flag={}, cb={}, prompt='{}', options={:?})",
            flag_id as i32,
            callback_script_id as u32,
            prompt,
            options
        );
        self.player_control = false;
        self.active_choice = Some(ActiveChoice {
            prompt,
            flag_id: flag_id as i32,
            callback_script_id: callback_script_id.max(0.0) as u32,
            options,
            selected: 0,
        });
    }

    pub fn ui_popo_choose(
        &mut self,
        prompt_id: i32,
        flag_id: i32,
        callback_script_id: u32,
        opt_ids: &[i32],
    ) {
        let prompt = self
            .asset_loader
            .string(prompt_id)
            .map(clean_dialog_markup)
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "请选择".to_string());
        let mut options = Vec::new();
        for (i, &id) in opt_ids.iter().enumerate() {
            let text = self
                .asset_loader
                .string(id)
                .map(|raw| {
                    clean_dialog_markup(raw)
                        .trim_start_matches('◇')
                        .trim()
                        .to_string()
                })
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| format!("选项 {} (#{})", i + 1, id));
            options.push(text);
        }
        if options.is_empty() {
            options.push("继续".to_string());
        }
        log::info!(
            "PAL5: ui.PopoChoose(flag={}, cb={}, prompt='{}', options={:?})",
            flag_id,
            callback_script_id,
            prompt,
            options
        );
        self.player_control = false;
        self.active_choice = Some(ActiveChoice {
            prompt,
            flag_id,
            callback_script_id,
            options,
            selected: 0,
        });
    }

    pub fn finish_choice(&mut self, one_based_index: usize) {
        let Some(choice) = self.active_choice.take() else {
            return;
        };
        let picked = one_based_index.clamp(1, choice.options.len().max(1));
        self.flags.insert(choice.flag_id, picked as i32);
        log::info!(
            "PAL5: choice resolved flag[{}] = {} ('{}'), next_script={}",
            choice.flag_id,
            picked,
            choice
                .options
                .get(picked - 1)
                .map(String::as_str)
                .unwrap_or(""),
            choice.callback_script_id
        );
        if choice.callback_script_id != 0 {
            self.queue_script(choice.callback_script_id);
        }
    }

    pub fn battle_begin(&mut self, battle_map_id: f64, team_id: f64) {
        let battle_map_id = battle_map_id as i32;
        let team_id = team_id.max(0.0) as u32;
        let team = self.asset_loader.battle_team(team_id).cloned();
        let (team_name, monsters, end_script, fail_script) = match team {
            Some(t) => (t.name, t.monsters, t.end_script, t.fail_script),
            None => (format!("Team {team_id}"), Vec::new(), None, None),
        };
        log::info!(
            "PAL5: battle.Begin(map={}, team={} '{}', monsters={:?}, end={:?}, fail={:?})",
            battle_map_id,
            team_id,
            team_name,
            monsters,
            end_script,
            fail_script
        );
        self.player_control = false;
        self.active_battle = Some(ActiveBattle {
            battle_map_id,
            team_id,
            team_name,
            monsters,
            end_script,
            fail_script,
        });
    }

    pub fn finish_battle(&mut self, won: bool) {
        let Some(battle) = self.active_battle.take() else {
            return;
        };
        let next_script = if won {
            battle.end_script
        } else {
            battle.fail_script.or(battle.end_script)
        };
        log::info!(
            "PAL5: battle {} (team {}) finished (won={}), next_script={:?}",
            battle.team_name,
            battle.team_id,
            won,
            next_script
        );
        if let Some(sid) = next_script {
            self.queue_script(sid);
        }
    }

    /// Per-frame update (runs every frame, even while sleeping).
    pub fn update(&mut self, delta_sec: f32) {
        self.anykey_latch = self.anykey_pressed();
        if self.is_sleeping() {
            self.sleep_sec -= delta_sec;
            // A keypress fast-forwards the current Wait (skip dialog).
            if self.anykey_latch {
                self.sleep_sec = 0.0;
            }
        }

        self.update_player_script_move(delta_sec);
        let can_free_roam = self.player_control
            && !self.script_active
            && self.dialog.is_none()
            && self.active_battle.is_none()
            && self.active_choice.is_none()
            && !self.is_movie_playing();
        if can_free_roam && self.input_engine.borrow().get_key_state(Key::Escape).pressed() {
            self.pause_menu_open = !self.pause_menu_open;
            self.pause_status_msg = None;
            if self.pause_menu_open {
                self.refresh_pause_slot_summaries();
            }
        }
        let free_roam = can_free_roam && !self.pause_menu_open;
        if free_roam {
            self.update_player_exploration(delta_sec);
            if self.pending_script.is_none() {
                self.update_map_triggers();
            }
        }

        self.update_npcs(delta_sec);
        self.update_camera_lerp(delta_sec);
        if self.lerp.is_none() {
            match self.cam_mode {
                CameraMode::FollowPlayer => self.update_follow_camera(delta_sec),
                CameraMode::BindNpc {
                    handle,
                    offset,
                    look_offset,
                } => self.update_bind_npc_camera(handle, offset, look_offset),
                CameraMode::Static => {}
            }
        }
        self.actdrop.update(self.ui.ui(), delta_sec);
        self.update_audio();
        self.update_video();
        self.update_wide_screen();
        self.update_dialog();
        self.update_battle();
        self.update_choice();
        self.update_pause_menu();
    }

    pub fn is_pause_menu_open(&self) -> bool {
        self.pause_menu_open
    }

    fn refresh_pause_slot_summaries(&mut self) {
        for idx in 0..5 {
            let slot = (idx + 1) as i32;
            let path = Self::save_slot_path(slot);
            self.pause_slot_summaries[idx] = std::fs::read_to_string(&path)
                .ok()
                .and_then(|raw| serde_json::from_str::<Pal5SaveData>(&raw).ok())
                .map(|data| {
                    let map_label = self
                        .asset_loader
                        .map_name(data.map_id)
                        .unwrap_or("unknown");
                    let progress = data.flags.get(&5001).copied().unwrap_or(0);
                    format!("{map_label} (进度 {progress}, {} 文)", data.money)
                });
        }
    }

    fn party_member_display_name(id: i32) -> &'static str {
        match id {
            1 | 101 => "姜云凡",
            2 | 104 => "小蛮",
            4 | 103 => "龙幽",
            8 | 102 => "唐雨柔",
            _ => "队友",
        }
    }

    fn update_pause_menu(&mut self) {
        if !self.pause_menu_open {
            return;
        }
        let map_name = self.current_scene_name();
        let progress = self.flags.get(&5001).copied().unwrap_or(0);
        let money = self.money;
        let party_label = if self.party.is_empty() {
            "姜云凡".to_string()
        } else {
            self.party
                .iter()
                .map(|&id| Self::party_member_display_name(id))
                .collect::<Vec<_>>()
                .join(" / ")
        };
        let summaries = self.pause_slot_summaries.clone();
        let status_msg = self.pause_status_msg.clone();

        let mut save_slot: Option<i32> = None;
        let mut load_slot: Option<i32> = None;
        let mut close_menu = false;

        let ui = self.ui.ui();
        let [w, h] = ui.io().display_size;
        ui.window("pal5_pause_menu")
            .position([w * 0.5, h * 0.5], imgui::Condition::Always)
            .position_pivot([0.5, 0.5])
            .always_auto_resize(true)
            .movable(false)
            .resizable(false)
            .collapsible(false)
            .title_bar(false)
            .bg_alpha(0.92)
            .build(|| {
                let _font = radiance::imgui::native_game_font().map(|(font, _)| ui.push_font(font));
                ui.text("仙剑奇侠传五 — 系统菜单");
                ui.separator();
                ui.text(format!("场景: {map_name}   主线进度: {progress}"));
                ui.text(format!("队伍: {party_label}   金钱: {money} 文"));
                ui.separator();
                for (idx, summary) in summaries.iter().enumerate() {
                    let slot = (idx + 1) as i32;
                    let desc = summary.as_deref().unwrap_or("(空)");
                    ui.text(format!("存档 {slot}: {desc}"));
                    ui.same_line();
                    if ui.button(format!("保存##save_{slot}")) {
                        save_slot = Some(slot);
                    }
                    if summary.is_some() {
                        ui.same_line();
                        if ui.button(format!("读取##load_{slot}")) {
                            load_slot = Some(slot);
                        }
                    }
                }
                if let Some(msg) = &status_msg {
                    ui.separator();
                    ui.text_colored([0.5, 1.0, 0.5, 1.0], msg);
                }
                ui.separator();
                if ui.button("继续游戏 (Esc)") {
                    close_menu = true;
                }
            });

        if let Some(slot) = save_slot {
            match self.save_to_slot(slot) {
                Ok(_) => {
                    self.refresh_pause_slot_summaries();
                    self.pause_status_msg = Some(format!("已保存到存档 {slot}"));
                }
                Err(e) => {
                    self.pause_status_msg = Some(format!("保存存档 {slot} 失败: {e}"));
                }
            }
        } else if let Some(slot) = load_slot {
            if let Err(e) = self.load_from_slot(slot) {
                self.pause_status_msg = Some(format!("读取存档 {slot} 失败: {e}"));
            }
        } else if close_menu {
            self.pause_menu_open = false;
            self.pause_status_msg = None;
        }
    }

    fn update_choice(&mut self) {
        let Some(mut choice) = self.active_choice.clone() else {
            return;
        };
        let opt_count = choice.options.len().max(1);
        let mut picked: Option<usize> = None;
        {
            let input = self.input_engine.borrow();
            if input.get_key_state(Key::Up).pressed() || input.get_key_state(Key::W).pressed() {
                choice.selected = (choice.selected + opt_count - 1) % opt_count;
            }
            if input.get_key_state(Key::Down).pressed() || input.get_key_state(Key::S).pressed() {
                choice.selected = (choice.selected + 1) % opt_count;
            }
            if input.get_key_state(Key::Escape).pressed() {
                picked = Some(opt_count);
            } else if input.get_key_state(Key::Space).pressed()
                || input.get_key_state(Key::GamePadSouth).pressed()
            {
                picked = Some(choice.selected + 1);
            }
        }

        let ui = self.ui.ui();
        let [w, h] = ui.io().display_size;
        ui.window("pal5_choice_dialog")
            .position([w * 0.5, h * 0.5], imgui::Condition::Always)
            .position_pivot([0.5, 0.5])
            .always_auto_resize(true)
            .movable(false)
            .resizable(false)
            .collapsible(false)
            .title_bar(false)
            .bg_alpha(0.92)
            .build(|| {
                let _font = radiance::imgui::native_game_font().map(|(font, _)| ui.push_font(font));
                if !choice.prompt.is_empty() {
                    ui.text(&choice.prompt);
                    ui.separator();
                }
                for (i, label) in choice.options.iter().enumerate() {
                    let btn_text = if i == choice.selected {
                        format!("> {label}")
                    } else {
                        format!("  {label}")
                    };
                    if ui.button(&btn_text) {
                        picked = Some(i + 1);
                    }
                }
            });

        if let Some(one_based) = picked {
            self.finish_choice(one_based);
        } else if let Some(active) = self.active_choice.as_mut() {
            active.selected = choice.selected;
        }
    }

    fn update_battle(&mut self) {
        let Some(battle) = self.active_battle.clone() else {
            return;
        };
        let mut outcome: Option<bool> = None;
        if self.anykey_latch {
            outcome = Some(true);
        }
        let ui = self.ui.ui();
        let [w, h] = ui.io().display_size;
        ui.window("pal5_battle_bridge")
            .position([w * 0.5, h * 0.5], imgui::Condition::Always)
            .position_pivot([0.5, 0.5])
            .always_auto_resize(true)
            .movable(false)
            .resizable(false)
            .collapsible(false)
            .title_bar(false)
            .bg_alpha(0.92)
            .build(|| {
                let _font = radiance::imgui::native_game_font().map(|(font, _)| ui.push_font(font));
                ui.text_colored([1.0, 0.85, 0.3, 1.0], "PAL5 Battle Encounter");
                ui.separator();
                let title = if battle.team_name.is_empty() {
                    format!("Team #{}", battle.team_id)
                } else {
                    format!("{} (Team #{})", battle.team_name, battle.team_id)
                };
                ui.text(&title);
                ui.text(format!(
                    "Arena Map #{} | Enemies: {}",
                    battle.battle_map_id,
                    battle.monsters.len(),
                ));
                ui.spacing();
                if ui.button("Win Battle [Space / Enter]") {
                    outcome = Some(true);
                }
                ui.same_line();
                if ui.button("Lose Battle") {
                    outcome = Some(false);
                }
            });
        if let Some(won) = outcome {
            self.finish_battle(won);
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

    fn update_npcs(&mut self, delta_sec: f32) {
        let mut animation_chains = Vec::new();
        let mut movement_done = Vec::new();
        for (handle, npc) in self.npcs.iter_mut() {
            let animation_done = npc.animation.is_some()
                && npc
                    .entity
                    .get_component(IArmatureComponent::uuid())
                    .and_then(|component| component.query_interface::<IArmatureComponent>())
                    .map_or(false, |armature| {
                        matches!(
                            armature.animation_state(),
                            radiance::components::mesh::skinned_mesh::AnimationState::Stopped
                                | radiance::components::mesh::skinned_mesh::AnimationState::Paused
                                | radiance::components::mesh::skinned_mesh::AnimationState::NoAnimation
                        )
                    });
            if animation_done {
                if let Some(next) = npc.next_animation.take() {
                    animation_chains.push((*handle, next));
                }
            }
            let Some(target) = npc.move_target else {
                continue;
            };
            let current = npc.entity.transform().borrow().position();
            let delta = Vec3::sub(&target, &current);
            let distance = delta.norm();
            let step = npc.move_speed * delta_sec;
            if step >= distance || distance < 0.001 {
                npc.entity.transform().borrow_mut().set_position(&target);
                npc.move_target = None;
                movement_done.push(*handle);
            } else {
                let next = Vec3::add(&current, &Vec3::scalar_mul(step / distance, &delta));
                npc.entity.transform().borrow_mut().set_position(&next);
            }
        }
        for (handle, animation) in animation_chains {
            self.npc_set_anim(handle as f64, animation as f64);
        }
        for handle in movement_done {
            self.npc_set_anim(handle as f64, 200.0);
        }
    }

    fn update_camera_lerp(&mut self, delta_sec: f32) {
        let Some(lerp) = self.lerp.as_mut() else {
            return;
        };
        lerp.elapsed += delta_sec;
        let t = if lerp.duration > 0.0 {
            (lerp.elapsed / lerp.duration).clamp(0.0, 1.0)
        } else {
            1.0
        };
        let eye = lerp_vec3(&lerp.from_eye, &lerp.to_eye, t);
        let look = lerp_vec3(&lerp.from_look, &lerp.to_look, t);
        let done = t >= 1.0;
        self.apply_camera(eye, look);
        if done {
            self.lerp = None;
        }
    }

    fn apply_player_position(&mut self, pos: Vec3) {
        self.player_pos = pos;
        for e in self.players.values() {
            e.transform().borrow_mut().set_position(&pos);
        }
    }

    fn apply_player_facing(&mut self, dir: Vec3) {
        let len = (dir.x * dir.x + dir.z * dir.z).sqrt();
        if len < 1e-4 {
            return;
        }
        let fwd = Vec3::new(dir.x / len, 0.0, dir.z / len);
        self.player_facing = fwd;
        for e in self.players.values() {
            let pos = e.transform().borrow().position();
            e.transform()
                .borrow_mut()
                .look_at(&actor_look_target(&pos, &fwd));
        }
    }

    fn set_leader_anim(&mut self, animation_id: i32, looping: bool) {
        if self.player_anim == Some(animation_id) {
            return;
        }
        let leader_id = self.leader_role_id();
        let Some(entity) = self.players.get(&leader_id) else {
            return;
        };
        let Some(path) = self
            .asset_loader
            .animation_path(leader_id, animation_id)
            .map(str::to_string)
        else {
            return;
        };
        if let Ok(keyframes) = load_anm(self.asset_loader.vfs(), format!("/Model/{path}")) {
            if let Some(armature) = npc_armature(entity) {
                armature.set_animation(keyframes, vec![]);
                armature.set_looping(looping);
                armature.set_hold_end(!looping);
                armature.play();
                self.player_anim = Some(animation_id);
            }
        }
    }

    fn update_player_script_move(&mut self, delta_sec: f32) {
        let Some(target) = self.player_move_target else {
            return;
        };
        let current = self.player_pos;
        let dx = target.x - current.x;
        let dz = target.z - current.z;
        let dist = (dx * dx + dz * dz).sqrt();
        let step = 140.0 * delta_sec;
        if step >= dist || dist < 1.0 {
            self.apply_player_position(target);
            self.player_move_target = None;
            self.set_leader_anim(200, true);
        } else {
            let nx = current.x + dx * (step / dist);
            let nz = current.z + dz * (step / dist);
            let ny = self
                .scene
                .as_ref()
                .and_then(|s| s.height_at(nx, nz))
                .unwrap_or(current.y);
            self.apply_player_position(Vec3::new(nx, ny, nz));
            self.apply_player_facing(Vec3::new(dx, 0.0, dz));
            self.set_leader_anim(202, true);
        }
    }

    fn update_player_exploration(&mut self, delta_sec: f32) {
        if self.player_move_target.is_some() {
            return;
        }
        let (forward_in, right_in, orbit_in, walk_mod) = {
            let input = self.input_engine.borrow();
            let fwd = (input.get_key_state(Key::W).is_down()
                || input.get_key_state(Key::Up).is_down()) as i32
                - (input.get_key_state(Key::S).is_down()
                    || input.get_key_state(Key::Down).is_down()) as i32;
            let right = (input.get_key_state(Key::D).is_down()
                || input.get_key_state(Key::Right).is_down()) as i32
                - (input.get_key_state(Key::A).is_down()
                    || input.get_key_state(Key::Left).is_down()) as i32;
            let orbit = (input.get_key_state(Key::E).is_down() as i32)
                - (input.get_key_state(Key::Q).is_down() as i32);
            (fwd as f32, right as f32, orbit as f32, false)
        };

        if orbit_in != 0.0 {
            self.follow_yaw += orbit_in * 1.8 * delta_sec;
        }

        if forward_in == 0.0 && right_in == 0.0 {
            self.set_leader_anim(200, true);
            return;
        }

        // Move relative to the horizontal camera forward/right vectors.
        let mut cam_fwd_x = self.cam_look.x - self.cam_eye.x;
        let mut cam_fwd_z = self.cam_look.z - self.cam_eye.z;
        let cam_len = (cam_fwd_x * cam_fwd_x + cam_fwd_z * cam_fwd_z).sqrt();
        if cam_len > 1e-3 {
            cam_fwd_x /= cam_len;
            cam_fwd_z /= cam_len;
        } else {
            cam_fwd_x = 0.0;
            cam_fwd_z = 1.0;
        }
        // Left-handed Y-up: right = cross(up, fwd) = (fwd_z, 0, -fwd_x).
        let cam_right_x = cam_fwd_z;
        let cam_right_z = -cam_fwd_x;

        let mut mx = cam_fwd_x * forward_in + cam_right_x * right_in;
        let mut mz = cam_fwd_z * forward_in + cam_right_z * right_in;
        let mlen = (mx * mx + mz * mz).sqrt();
        if mlen < 1e-4 {
            return;
        }
        mx /= mlen;
        mz /= mlen;

        let speed = if walk_mod { 110.0 } else { 240.0 };
        let nx = self.player_pos.x + mx * speed * delta_sec;
        let nz = self.player_pos.z + mz * speed * delta_sec;

        if let Some(ny) = self.scene.as_ref().and_then(|s| s.height_at(nx, nz)) {
            self.apply_player_position(Vec3::new(nx, ny, nz));
        }
        self.apply_player_facing(Vec3::new(mx, 0.0, mz));
        self.set_leader_anim(if walk_mod { 202 } else { 203 }, true);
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
            let nearest = self
                .interactables
                .iter()
                .filter_map(|item| {
                    let dx = pos.x - item.x;
                    let dz = pos.z - item.z;
                    let dist = (dx * dx + dz * dz).sqrt();
                    (dist <= 95.0).then_some((dist, item.script_id))
                })
                .min_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
            if let Some((_, script_id)) = nearest {
                self.queue_script(script_id);
            }
        }
    }

    fn update_follow_camera(&mut self, _delta_sec: f32) {
        let look = Vec3::new(
            self.player_pos.x,
            self.player_pos.y + 65.0,
            self.player_pos.z,
        );
        let horiz = self.follow_distance * self.follow_pitch.cos();
        let ex = look.x - self.follow_yaw.sin() * horiz;
        let ez = look.z - self.follow_yaw.cos() * horiz;
        let mut ey = look.y + self.follow_distance * self.follow_pitch.sin();
        if let Some(ground) = self.scene.as_ref().and_then(|s| s.height_at(ex, ez)) {
            ey = ey.max(ground + 25.0);
        }
        self.apply_camera(Vec3::new(ex, ey, ez), look);
    }

    fn update_bind_npc_camera(&mut self, handle: i32, offset: [f32; 3], look_offset: [f32; 3]) {
        let Some(npc) = self.npcs.get(&handle) else {
            return;
        };
        let p = npc.entity.transform().borrow().position();
        let look = Vec3::new(
            p.x + look_offset[0],
            p.y + 60.0 + look_offset[1],
            p.z + look_offset[2],
        );
        let eye = Vec3::new(look.x + offset[0], look.y + offset[1], look.z + offset[2]);
        self.apply_camera(eye, look);
    }

    fn update_audio(&mut self) {
        for s in &self.sounds {
            s.borrow_mut().update();
        }
        self.sounds
            .retain(|s| s.borrow().state() != AudioSourceState::Stopped);
        self.bgm.update();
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
        self.movie_texture = shared::utils::play_movie(
            self.ui.ui(),
            &mut self.video_player,
            self.movie_texture,
            source_size,
            false,
        );
    }

    fn update_dialog(&mut self) {
        if self.anykey_latch {
            self.dialog = None;
        }
        let ui = self.ui.ui();
        if let Some(dialog) = &self.dialog {
            let [w, h] = ui.io().display_size;
            let (scale, ox, oy) = dialog_canvas([w, h], 1440.0, 900.0);
            let panel_pos = [0.0, canvas_x(oy, scale, 751.0)];
            let panel_size = [w, 149.0 * scale];
            let name = dialog
                .speaker
                .and_then(|handle| self.npcs.get(&handle))
                .and_then(|npc| self.asset_loader.npc_name(npc.source_id))
                .unwrap_or("");
            let portrait = dialog
                .speaker
                .and_then(|handle| self.npcs.get(&handle))
                .and_then(|npc| portrait_sheet_name(npc.model_id));

            if let Some(panel_art) = self.dialog_panel.as_ref() {
                draw_dialog_panel(ui, panel_art, panel_pos, panel_size, scale);
            } else {
                let border = ui.push_style_var(imgui::StyleVar::WindowBorderSize(0.0));
                ui.window("pal5_dialog_panel_fallback")
                    .position(panel_pos, imgui::Condition::Always)
                    .size(panel_size, imgui::Condition::Always)
                    .movable(false)
                    .resizable(false)
                    .collapsible(false)
                    .title_bar(false)
                    .no_decoration()
                    .bg_alpha(0.88)
                    .build(|| {});
                border.pop();
            }

            if let Some(sheet_name) = portrait {
                if !self.dialog_portraits.contains_key(sheet_name) {
                    if let Ok(image) = self.asset_loader.load_ui_image(sheet_name) {
                        self.dialog_portraits.insert(
                            sheet_name.to_string(),
                            Sprite::load_from_image(image, self.component_factory.as_ref()),
                        );
                    }
                }
                if let Some(sprite) = self.dialog_portraits.get(sheet_name) {
                    let (mut uv0, mut uv1) = portrait_uv(dialog.expression);
                    if dialog.side == DialogSide::Right {
                        std::mem::swap(&mut uv0[0], &mut uv1[0]);
                    }
                    let x = if dialog.side == DialogSide::Left {
                        0.0
                    } else {
                        1042.0
                    };
                    draw_image_window(
                        ui,
                        "pal5_dialog_portrait",
                        sprite,
                        [canvas_x(ox, scale, x), canvas_x(oy, scale, 402.0)],
                        [398.0 * scale, 498.0 * scale],
                        uv0,
                        uv1,
                    );
                }
            }

            let padding = ui.push_style_var(imgui::StyleVar::WindowPadding([0.0, 0.0]));
            let border = ui.push_style_var(imgui::StyleVar::WindowBorderSize(0.0));
            ui.window("pal5_dialog_text")
                .position(
                    [canvas_x(ox, scale, 445.0), canvas_x(oy, scale, 760.0)],
                    imgui::Condition::Always,
                )
                .size([550.0 * scale, 134.0 * scale], imgui::Condition::Always)
                .movable(false)
                .resizable(false)
                .collapsible(false)
                .title_bar(false)
                .draw_background(false)
                .scroll_bar(false)
                .no_decoration()
                .build(|| {
                    let _font =
                        radiance::imgui::native_game_font().map(|(font, _)| ui.push_font(font));
                    let body_y = if name.is_empty() {
                        6.0 * scale
                    } else {
                        ui.set_window_font_scale(scale * 28.0 / 25.0);
                        // DialogBox1440.xml LabelName NormalCapFontFColor="-16649773" (0xFF01F1D3).
                        ui.text_colored([1.0 / 255.0, 241.0 / 255.0, 211.0 / 255.0, 1.0], name);
                        (36.0 * scale).max(ui.text_line_height() + 6.0 * scale)
                    };
                    ui.set_window_font_scale(scale * dialog.font_size / 25.0);
                    ui.set_cursor_pos([0.0, body_y]);
                    let token = ui.push_style_var(imgui::StyleVar::ItemSpacing([0.0, 6.0 * scale]));
                    render_pal5_dialog_text(ui, dialog.text.as_str(), 550.0 * scale);
                    token.pop();
                });
            border.pop();
            padding.pop();
        }
    }

    fn update_wide_screen(&mut self) {
        if !self.wide_screen {
            return;
        }
        let ui = self.ui.ui();
        let [w, h] = ui.io().display_size;
        let bar = (h * 0.12).min(90.0);
        let border = ui.push_style_var(imgui::StyleVar::WindowBorderSize(0.0));
        for (name, y) in [
            ("pal5_letterbox_top", 0.0),
            ("pal5_letterbox_bottom", h - bar),
        ] {
            ui.window(name)
                .position([0.0, y], imgui::Condition::Always)
                .size([w, bar], imgui::Condition::Always)
                .movable(false)
                .resizable(false)
                .collapsible(false)
                .title_bar(false)
                .no_decoration()
                .draw_background(true)
                .bg_alpha(1.0)
                .build(|| {});
        }
        border.pop();
    }

    fn apply_camera(&mut self, eye: Vec3, look: Vec3) {
        if let Some(cam) = self.scene_manager.camera() {
            cam.set_position(eye.x, eye.y, eye.z);
            cam.look_at(look.x, look.y, look.z);
        }
        self.cam_eye = eye;
        self.cam_look = look;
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
                if self.scene_loaded {
                    self.scene_manager.pop_scene();
                }
                self.scene_manager.push_scene(scene.scene.clone());
                self.scene = Some(scene);
                self.scene_loaded = true;
                self.current_map_id = Some(map_id);
                self.npcs.clear();
                self.map_events.clear();
                self.interactables.clear();
                self.players.clear();
                self.player_anim = None;
                self.respawn_party();
                log::info!("PAL5: loaded scene '{scene_name}' (map {map_id})");
            }
            Err(e) => log::error!("PAL5: failed to load scene '{scene_name}': {e}"),
        }
    }

    fn spawn_model(&self, model_id: i32, x: f32, z: f32) -> Option<ComRc<IEntity>> {
        let scene = self.scene.as_ref()?;
        let item = self.asset_loader.index.get(&(model_id as u32))?;
        let file_path = item.file_path.to_string();
        if !file_path.ends_with(".dff") {
            return None;
        }
        match self.asset_loader.load_model(&file_path) {
            Ok(entity) => {
                let y = scene.height_at(x, z).unwrap_or(0.0);
                entity
                    .transform()
                    .borrow_mut()
                    .set_position(&Vec3::new(x, y, z));
                scene.scene.add_entity(entity.clone());
                Some(entity)
            }
            Err(e) => {
                log::warn!("PAL5: load model {} ({}): {}", model_id, file_path, e);
                None
            }
        }
    }

    // ---- command handlers: global --------------------------------

    pub fn global_print(&mut self, text: *const c_char) {
        log::info!("[PAL5 script] {}", decode_gbk(text));
    }

    pub fn global_begin_scene(&mut self, _scene_id: f64) {
        if !self.scene_loaded {
            self.ensure_scene(BOOTSTRAP_MAP_ID);
        }
        self.player_control = false;
    }

    pub fn global_end_scene(&mut self) {}

    pub fn global_set_wide_screen(&mut self, on: f64) {
        self.wide_screen = on != 0.0;
    }

    pub fn global_play_music(&mut self, music_id: f64, _vol: f64) {
        let id = music_id as i32;
        if id < 0 {
            self.bgm.stop();
            return;
        }
        match self.asset_loader.load_music(id) {
            Ok(data) => {
                let codec = self.audio_codec_for_music(id);
                self.bgm.set_data(data, codec);
                self.bgm.play(true);
            }
            Err(e) => log::error!("PAL5: PlayMusic({id}) failed: {e}"),
        }
    }

    pub fn global_get_music_id(&mut self) -> f64 {
        0.0
    }

    pub fn global_music_fade_in(&mut self, _ms: f64) {}

    pub fn global_music_fade_out(&mut self, _ms: f64) {
        self.bgm.stop();
    }

    pub fn global_play_sound(&mut self, sound_id: f64, volume: f64) {
        let sound_id = sound_id as i32;
        match self.asset_loader.load_sound(sound_id) {
            Ok(data) => {
                let mut source = self.audio_engine.create_source();
                source.set_data(data, AudioCodec::Wav);
                source.set_gain((volume as f32 / 100.0).clamp(0.0, 1.0));
                source.play(false);
                self.sounds.push(RefCell::new(source));
            }
            Err(e) => log::error!("PAL5: PlaySound({sound_id}) failed: {e}"),
        }
    }

    pub fn global_stop_last_sound(&mut self) {}

    pub fn global_play_cg(&mut self, cg_id: f64) {
        let cg_id = cg_id as i32;
        match self.asset_loader.load_movie(cg_id) {
            Ok(reader) => {
                self.video_player.play(
                    self.component_factory.clone(),
                    self.audio_engine.clone(),
                    reader,
                    radiance::video::Codec::Bik,
                    false,
                );
            }
            Err(e) => log::error!("PAL5: PlayCg({cg_id}) failed: {e}"),
        }
    }

    fn audio_codec_for_music(&self, music_id: i32) -> AudioCodec {
        if (201..=210).contains(&music_id) {
            AudioCodec::Wav
        } else {
            AudioCodec::Mp3
        }
    }

    // ---- command handlers: flag ----------------------------------

    pub fn flag_set_value(&mut self, flag: f64, value: f64) {
        self.flags.insert(flag as i32, value as i32);
    }

    pub fn flag_get_value(&mut self, flag: f64) -> f64 {
        *self.flags.get(&(flag as i32)).unwrap_or(&0) as f64
    }

    // ---- command handlers: player --------------------------------

    fn respawn_party(&mut self) {
        if self.scene.is_none() {
            return;
        }
        let pos = self.player_pos;
        let leader = self.leader_role_id();
        let vis = *self.player_visible.get(&leader).unwrap_or(&true);
        if vis {
            if let Some(e) = self.spawn_model(leader, pos.x, pos.z) {
                e.set_visible(true);
                self.players.insert(leader, e);
            }
        }
        self.apply_player_facing(self.player_facing);
        self.player_anim = None;
        self.set_leader_anim(200, true);
    }

    pub fn player_create(&mut self, role_id: f64, x: f64, z: f64) {
        let role_id = role_id as i32;
        if !self.party.contains(&role_id) {
            self.party.push(role_id);
        }
        let is_leader = role_id == self.leader_role_id();
        let vis = *self.player_visible.entry(role_id).or_insert(true);
        if self.party.len() == 1 {
            let y = self
                .scene
                .as_ref()
                .and_then(|s| s.height_at(x as f32, z as f32))
                .unwrap_or(0.0);
            self.player_pos = Vec3::new(x as f32, y, z as f32);
        }
        if !is_leader || !vis {
            return;
        }
        if let Some(e) = self.spawn_model(role_id, x as f32, z as f32) {
            e.set_visible(true);
            self.players.insert(role_id, e);
            self.player_anim = None;
            self.set_leader_anim(200, true);
        }
    }

    pub fn player_add(&mut self, role_id: f64) {
        let pos = self.player_pos;
        self.player_create(role_id, pos.x as f64, pos.z as f64);
    }

    pub fn player_set_pos(&mut self, x: f64, z: f64) {
        let y = self
            .scene
            .as_ref()
            .and_then(|scene| scene.height_at(x as f32, z as f32))
            .unwrap_or(0.0);
        self.player_move_target = None;
        self.apply_player_position(Vec3::new(x as f32, y, z as f32));
    }

    pub fn player_set_at(&mut self, _role_id: f64, dx: f64, dz: f64) {
        self.apply_player_facing(Vec3::new(dx as f32, 0.0, dz as f32));
        // Point follow camera behind the player's new facing direction.
        let len = (dx * dx + dz * dz).sqrt();
        if len > 1e-4 {
            self.follow_yaw = (dx as f32).atan2(dz as f32);
        }
    }

    pub fn player_set_at_pos(&mut self, role_id: f64, x: f64, z: f64) {
        let dx = x - self.player_pos.x as f64;
        let dz = z - self.player_pos.z as f64;
        self.player_set_at(role_id, dx, dz);
    }

    pub fn player_control(&mut self, on: f64) {
        self.player_control = on != 0.0;
        if self.player_control {
            self.player_move_target = None;
            if self.cam_mode == CameraMode::Static {
                self.cam_mode = CameraMode::FollowPlayer;
            }
            self.set_leader_anim(200, true);
        }
    }

    pub fn player_stop(&mut self) {
        self.player_move_target = None;
        self.set_leader_anim(200, true);
    }

    pub fn player_move_to(&mut self, x: f64, z: f64) {
        let y = self
            .scene
            .as_ref()
            .and_then(|s| s.height_at(x as f32, z as f32))
            .unwrap_or(self.player_pos.y);
        self.player_move_target = Some(Vec3::new(x as f32, y, z as f32));
    }

    pub fn player_at(&self, x: f64, z: f64) -> bool {
        self.player_move_target.is_none()
            || ((self.player_pos.x - x as f32).abs() < 2.0
                && (self.player_pos.z - z as f32).abs() < 2.0)
    }

    pub fn player_get_main_player(&mut self) -> f64 {
        self.leader_role_id() as f64
    }

    pub fn player_set_main_player(&mut self, role_id: f64) {
        let role_id = role_id as i32;
        if let Some(pos) = self.party.iter().position(|&id| id == role_id) {
            self.party.remove(pos);
        }
        self.party.insert(0, role_id);
        let leader = self.leader_role_id();
        for (&id, entity) in &self.players {
            let vis = self.player_visible.get(&id).copied().unwrap_or(true);
            entity.set_visible(vis && id == leader);
        }
        if !self.players.contains_key(&leader)
            && self.player_visible.get(&leader).copied().unwrap_or(true)
        {
            let pos = self.player_pos;
            if let Some(e) = self.spawn_model(leader, pos.x, pos.z) {
                e.set_visible(true);
                self.players.insert(leader, e);
            }
        }
        self.apply_player_position(self.player_pos);
        self.apply_player_facing(self.player_facing);
        self.player_anim = None;
        self.set_leader_anim(200, true);
    }

    pub fn player_set_visible(&mut self, role_id: f64, visible: f64) {
        let role_id = role_id as i32;
        let vis = visible != 0.0;
        self.player_visible.insert(role_id, vis);
        if let Some(e) = self.players.get(&role_id) {
            e.set_visible(vis && role_id == self.leader_role_id());
        } else if vis && role_id == self.leader_role_id() {
            let pos = self.player_pos;
            if let Some(e) = self.spawn_model(role_id, pos.x, pos.z) {
                e.set_visible(true);
                self.players.insert(role_id, e);
                self.apply_player_facing(self.player_facing);
                self.player_anim = None;
                self.set_leader_anim(200, true);
            }
        }
    }

    pub fn player_remove(&mut self, role_id: f64) {
        let role_id = role_id as i32;
        self.party.retain(|&id| id != role_id);
        self.player_visible.remove(&role_id);
        if let Some(e) = self.players.remove(&role_id) {
            e.set_visible(false);
        }
    }

    pub fn player_is_in_team(&mut self, role_id: f64) -> f64 {
        self.party.contains(&(role_id as i32)) as i32 as f64
    }

    pub fn player_get_item_count(&mut self, item_id: f64) -> f64 {
        *self.inventory.get(&(item_id as i32)).unwrap_or(&0) as f64
    }

    pub fn player_add_item(&mut self, item_id: f64, count: f64) {
        let id = item_id as i32;
        let delta = count as i32;
        let entry = self.inventory.entry(id).or_insert(0);
        *entry = (*entry + delta).max(0);
    }

    pub fn player_add_money(&mut self, amount: f64) {
        self.money = (self.money + amount as i32).max(0);
    }

    pub fn player_add_magic(&mut self, magic_id: f64) {
        let id = magic_id as i32;
        if !self.magics.contains(&id) {
            self.magics.push(id);
        }
    }

    // ---- command handlers: npc -----------------------------------

    pub fn npc_create(&mut self, npc_id: f64, handle: f64, x: f64, z: f64) {
        let npc_id = npc_id as i32;
        let model_id = self.asset_loader.npc_model_id(npc_id).unwrap_or(npc_id);
        if let Some(e) = self.spawn_model(model_id, x as f32, z as f32) {
            self.npcs.insert(
                handle as i32,
                Npc {
                    entity: e,
                    model_id,
                    source_id: npc_id,
                    facing: Vec3::new(0.0, 0.0, 1.0),
                    move_target: None,
                    move_speed: 90.0,
                    animation: None,
                    next_animation: None,
                },
            );
        } else {
            log::warn!(
                "PAL5: npc.Create({npc_id}, {}) could not load model {model_id}",
                handle
            );
        }
    }

    pub fn npc_create_float(&mut self, npc_id: f64, handle: f64, x: f64, y: f64, z: f64) {
        self.npc_create(npc_id, handle, x, z);
        self.npc_set_pos_3d(handle, x, y, z);
    }

    pub fn npc_create_monster(&mut self, monster_id: f64, handle: f64, x: f64, z: f64) {
        self.npc_create(monster_id, handle, x, z);
    }

    pub fn npc_create_object(&mut self, obj_id: f64, handle: f64, x: f64, z: f64, script_id: f64) {
        self.npc_create(obj_id, handle, x, z);
        let sid = script_id as u32;
        if sid > 0 {
            self.interactables.push(Interactable {
                handle: handle as i32,
                x: x as f32,
                z: z as f32,
                script_id: sid,
            });
        }
    }

    pub fn npc_create_chest(&mut self, handle: f64, x: f64, z: f64, script_id: f64) {
        // Default chest model id 2041 (or skip gracefully if absent).
        self.npc_create_object(2041.0, handle, x, z, script_id);
    }

    pub fn npc_dash_to(&mut self, handle: f64, x: f64, z: f64) {
        self.start_npc_move(handle as i32, x as f32, None, z as f32, true);
        if let Some(npc) = self.npcs.get_mut(&(handle as i32)) {
            npc.move_speed = npc.move_speed.max(260.0);
        }
    }

    pub fn npc_stop(&mut self, handle: f64) {
        if let Some(npc) = self.npcs.get_mut(&(handle as i32)) {
            npc.move_target = None;
        }
        self.npc_set_anim(handle, 200.0);
    }

    pub fn npc_set_pos(&mut self, handle: f64, x: f64, z: f64) {
        let y = self
            .scene
            .as_ref()
            .and_then(|scene| scene.height_at(x as f32, z as f32))
            .unwrap_or(0.0);
        if let Some(npc) = self.npcs.get_mut(&(handle as i32)) {
            npc.move_target = None;
            npc.entity
                .transform()
                .borrow_mut()
                .set_position(&Vec3::new(x as f32, y, z as f32));
        }
    }

    pub fn npc_set_pos_3d(&mut self, handle: f64, x: f64, y: f64, z: f64) {
        if let Some(npc) = self.npcs.get_mut(&(handle as i32)) {
            npc.move_target = None;
            npc.entity
                .transform()
                .borrow_mut()
                .set_position(&Vec3::new(x as f32, y as f32, z as f32));
        }
    }

    pub fn npc_move_to(&mut self, handle: f64, x: f64, z: f64) {
        self.start_npc_move(handle as i32, x as f32, None, z as f32, false);
    }

    pub fn npc_run_to(&mut self, handle: f64, x: f64, z: f64) {
        self.start_npc_move(handle as i32, x as f32, None, z as f32, true);
    }

    pub fn npc_move_back_to(&mut self, handle: f64, x: f64, z: f64) {
        let (x, z) = (x as f32, z as f32);
        let y = self
            .scene
            .as_ref()
            .and_then(|scene| scene.height_at(x, z))
            .unwrap_or(0.0);
        if let Some(npc) = self.npcs.get_mut(&(handle as i32)) {
            npc.move_target = Some(Vec3::new(x, y, z));
            npc.move_speed = 90.0;
        }
    }

    pub fn camera_lerp_done(&self) -> bool {
        self.lerp.is_none()
    }

    pub fn npc_set_visible(&mut self, handle: f64, visible: f64) {
        if let Some(npc) = self.npcs.get(&(handle as i32)) {
            npc.entity.set_visible(visible != 0.0);
        }
    }

    pub fn npc_destroy(&mut self, handle: f64) {
        if let Some(npc) = self.npcs.remove(&(handle as i32)) {
            npc.entity.set_visible(false);
        }
    }

    pub fn npc_is_created(&mut self, handle: f64) -> f64 {
        self.npcs.contains_key(&(handle as i32)) as i32 as f64
    }

    pub fn npc_at(&self, handle: f64, x: f64, y: Option<f64>, z: f64) -> bool {
        let Some(npc) = self.npcs.get(&(handle as i32)) else {
            return true;
        };
        let position = npc.entity.transform().borrow().position();
        (position.x - x as f32).abs() < 1.0
            && y.map_or(true, |y| (position.y - y as f32).abs() < 1.0)
            && (position.z - z as f32).abs() < 1.0
    }

    pub fn npc_animation_done(&self, handle: f64) -> bool {
        let Some(npc) = self.npcs.get(&(handle as i32)) else {
            return true;
        };
        npc_armature(&npc.entity).map_or(true, |armature| {
            matches!(
                armature.animation_state(),
                radiance::components::mesh::skinned_mesh::AnimationState::Stopped
                    | radiance::components::mesh::skinned_mesh::AnimationState::Paused
                    | radiance::components::mesh::skinned_mesh::AnimationState::NoAnimation
            ) || armature
                .inner::<radiance::components::mesh::skinned_mesh::ArmatureComponent>()
                .animation_looping()
        })
    }

    pub fn npc_set_speed(&mut self, handle: f64, speed: f64) {
        if let Some(npc) = self.npcs.get_mut(&(handle as i32)) {
            npc.move_speed = (speed as f32) * 60.0;
        }
    }

    pub fn npc_set_anim(&mut self, handle: f64, animation_id: f64) {
        let handle = handle as i32;
        let animation_id = animation_id as i32;
        let Some(npc) = self.npcs.get_mut(&handle) else {
            return;
        };
        let Some(path) = self
            .asset_loader
            .animation_path(npc.model_id, animation_id)
            .map(str::to_string)
        else {
            log::debug!(
                "PAL5: model {} has no animation {animation_id}",
                npc.model_id
            );
            return;
        };
        match load_anm(self.asset_loader.vfs(), format!("/Model/{path}")) {
            Ok(keyframes) => {
                if let Some(armature) = npc_armature(&npc.entity) {
                    armature.set_animation(keyframes, vec![]);
                    armature.set_looping(false);
                    armature.set_hold_end(true);
                    armature.play();
                    npc.animation = Some(animation_id);
                } else {
                    log::warn!("PAL5: npc {handle} has no armature for animation {animation_id}");
                }
            }
            Err(e) => log::warn!("PAL5: animation {animation_id} ('{path}') failed: {e}"),
        }
    }

    fn start_npc_move(&mut self, handle: i32, x: f32, explicit_y: Option<f32>, z: f32, run: bool) {
        let y = explicit_y
            .or_else(|| self.scene.as_ref().and_then(|scene| scene.height_at(x, z)))
            .unwrap_or(0.0);
        if let Some(npc) = self.npcs.get_mut(&handle) {
            let target = Vec3::new(x, y, z);
            let current = npc.entity.transform().borrow().position();
            npc.entity
                .transform()
                .borrow_mut()
                .look_at(&actor_look_target(
                    &current,
                    &Vec3::new(x - current.x, 0.0, z - current.z),
                ));
            npc.move_target = Some(target);
            if run {
                npc.move_speed = npc.move_speed.max(150.0);
            }
        }
        self.npc_set_anim(handle as f64, if run { 203.0 } else { 202.0 });
        if let Some(npc) = self.npcs.get(&handle) {
            if let Some(armature) = npc_armature(&npc.entity) {
                armature.set_looping(true);
            }
        }
    }

    pub fn npc_float_to(&mut self, handle: f64, x: f64, y: f64, z: f64) {
        self.start_npc_move(handle as i32, x as f32, Some(y as f32), z as f32, true);
    }

    pub fn npc_set_at(&mut self, handle: f64, x: f64, z: f64) {
        if let Some(npc) = self.npcs.get_mut(&(handle as i32)) {
            let dir = Vec3::new(x as f32, 0.0, z as f32);
            npc.facing = dir;
            let current = npc.entity.transform().borrow().position();
            npc.entity
                .transform()
                .borrow_mut()
                .look_at(&actor_look_target(&current, &dir));
        }
    }

    pub fn npc_get_at(&self, handle: f64) -> (f64, f64) {
        self.npcs
            .get(&(handle as i32))
            .map(|n| (n.facing.x as f64, n.facing.z as f64))
            .unwrap_or((0.0, 1.0))
    }

    pub fn npc_get_current_id(&self) -> f64 {
        0.0
    }

    pub fn npc_turn_to_player(&mut self, handle: f64) {
        let p = self.player_pos;
        self.turn_npc_toward(handle as i32, p.x, Some(p.y), p.z);
    }

    pub fn npc_turn_to(&mut self, handle: f64, x: f64, z: f64) {
        self.npc_set_at(handle, x, z);
    }

    pub fn npc_set_at_pos(&mut self, handle: f64, x: f64, z: f64) {
        self.turn_npc_toward(handle as i32, x as f32, None, z as f32);
    }

    pub fn npc_turn_to_npc(&mut self, handle: f64, other: f64) {
        let target = self
            .npcs
            .get(&(other as i32))
            .map(|npc| npc.entity.transform().borrow().position());
        if let Some(target) = target {
            self.turn_npc_toward(handle as i32, target.x, Some(target.y), target.z);
        }
    }

    pub fn npc_turn_to_pos(&mut self, handle: f64, x: f64, z: f64) {
        self.turn_npc_toward(handle as i32, x as f32, None, z as f32);
    }

    pub fn npc_add_anim_chain(&mut self, handle: f64, current: f64, next: f64) {
        let Some(npc) = self.npcs.get_mut(&(handle as i32)) else {
            return;
        };
        if npc.animation == Some(current as i32) {
            npc.next_animation = Some(next as i32);
        }
    }

    pub fn npc_turn_done(&self, _handle: f64) -> bool {
        true
    }

    fn turn_npc_toward(&mut self, handle: i32, x: f32, _target_y: Option<f32>, z: f32) {
        if let Some(npc) = self.npcs.get_mut(&handle) {
            let current = npc.entity.transform().borrow().position();
            let dir = Vec3::new(x - current.x, 0.0, z - current.z);
            npc.facing = dir;
            npc.entity
                .transform()
                .borrow_mut()
                .look_at(&actor_look_target(&current, &dir));
        }
    }

    // ---- command handlers: camera --------------------------------

    pub fn camera_change_static(&mut self, ex: f64, ey: f64, ez: f64, lx: f64, ly: f64, lz: f64) {
        self.cam_mode = CameraMode::Static;
        let eye = Vec3::new(ex as f32, ey as f32, ez as f32);
        let look = Vec3::new(lx as f32, ly as f32, lz as f32);
        if self.pending_lerp_ms > 0.0 {
            self.lerp = Some(CameraLerp {
                from_eye: self.cam_eye,
                from_look: self.cam_look,
                to_eye: eye,
                to_look: look,
                duration: self.pending_lerp_ms / 1000.0,
                elapsed: 0.0,
            });
            self.pending_lerp_ms = 0.0;
        } else {
            self.lerp = None;
            self.apply_camera(eye, look);
        }
    }

    pub fn camera_change_path(&mut self, _cam: *const c_char, _path: *const c_char) {
        self.lerp = None;
        self.cam_mode = CameraMode::FollowPlayer;
    }

    pub fn camera_change_fix_degree(&mut self, dist: f64, pitch_deg: f64, yaw_deg: f64) {
        self.lerp = None;
        if dist > 20.0 {
            self.follow_distance = dist as f32;
        }
        self.follow_pitch = (pitch_deg as f32).to_radians().clamp(0.1, 1.2);
        self.follow_yaw = (yaw_deg as f32).to_radians();
        self.cam_mode = CameraMode::FollowPlayer;
    }

    pub fn camera_save(&mut self) {
        self.saved_camera = Some(SavedCamera {
            eye: self.cam_eye,
            look: self.cam_look,
            mode: self.cam_mode,
        });
    }

    pub fn camera_resume(&mut self) {
        if let Some(saved) = self.saved_camera.take() {
            self.lerp = None;
            self.cam_mode = saved.mode;
            self.apply_camera(saved.eye, saved.look);
        } else {
            self.cam_mode = CameraMode::FollowPlayer;
        }
    }

    pub fn camera_change_bind_npc(&mut self, handle: f64, ox: f64, oy: f64, oz: f64) {
        self.lerp = None;
        self.cam_mode = CameraMode::BindNpc {
            handle: handle as i32,
            offset: [ox as f32, oy as f32, oz as f32],
            look_offset: [0.0, 0.0, 0.0],
        };
    }

    pub fn camera_set_bind_npc_offset(&mut self, ox: f64, oy: f64, oz: f64) {
        if let CameraMode::BindNpc { look_offset, .. } = &mut self.cam_mode {
            *look_offset = [ox as f32, oy as f32, oz as f32];
        }
    }

    pub fn camera_change_static_eye(
        &mut self,
        ex: f64,
        ey: f64,
        ez: f64,
        lx: f64,
        ly: f64,
        lz: f64,
    ) {
        self.camera_change_static(ex, ey, ez, lx, ly, lz);
    }

    pub fn camera_change_static_to_npc(&mut self, ex: f64, ey: f64, ez: f64, handle: f64) {
        let target = self
            .npcs
            .get(&(handle as i32))
            .map(|npc| npc.entity.transform().borrow().position())
            .unwrap_or(self.player_pos);
        self.camera_change_static(
            ex,
            ey,
            ez,
            target.x as f64,
            target.y as f64 + 60.0,
            target.z as f64,
        );
    }

    pub fn camera_reset_lerp(&mut self, ms: f64) {
        self.pending_lerp_ms = ms as f32;
    }

    /// Place the camera at an absolute pose (used by the agent server's
    /// `/v1/camera/pose`). Cancels any in-flight lerp and pending-lerp
    /// request so the pose is not immediately animated away. Stable only
    /// while the debug camera is enabled (plot frozen); otherwise the
    /// next scripted camera command will overwrite it.
    pub fn set_camera_pose(&mut self, eye: Vec3, look: Vec3) {
        self.lerp = None;
        self.pending_lerp_ms = 0.0;
        self.apply_camera(eye, look);
    }

    /// Current camera pose `(eye, look)` for the agent state snapshot.
    pub fn camera_pose(&self) -> (Vec3, Vec3) {
        (self.cam_eye, self.cam_look)
    }

    // ---- command handlers: effect --------------------------------

    pub fn effect_fade_in(&mut self, _arg: f64, speed: f64) {
        // FadeIn = reveal the scene (darkness 1 -> 0).
        let sp = (speed as f32).max(0.05);
        self.actdrop.set_darkness(InterpValue::new(1.0, 0.0, sp));
    }

    pub fn effect_fade_out(&mut self, _arg: f64, speed: f64) {
        let sp = (speed as f32).max(0.05);
        self.actdrop.set_darkness(InterpValue::new(0.0, 1.0, sp));
    }

    pub fn effect_fade_in_white(&mut self, arg: f64, speed: f64) {
        self.effect_fade_in(arg, speed);
    }

    pub fn effect_fade_out_white(&mut self, arg: f64, speed: f64) {
        self.effect_fade_out(arg, speed);
    }

    // ---- command handlers: ui ------------------------------------

    pub fn ui_dialog(
        &mut self,
        string_id: f64,
        _sound_id: f64,
        _side: f64,
        speaker: f64,
        expression: f64,
        _arg6: f64,
    ) {
        let string_id = string_id as i32;
        let text = self
            .asset_loader
            .string(string_id)
            .map(str::to_string)
            .unwrap_or_else(|| string_id.to_string());
        let visible_text = clean_dialog_markup(&text);
        self.dialog = Some(Dialog {
            speaker: Some(speaker as i32),
            text,
            visible_text,
            font_size: self.dialog_font_size,
            side: if _side != 0.0 {
                DialogSide::Right
            } else {
                DialogSide::Left
            },
            expression: expression.max(0.0) as u32,
        });
    }

    pub fn ui_message(&mut self, text: *const c_char) {
        let raw = decode_gbk(text);
        let text = raw
            .trim()
            .parse::<i32>()
            .ok()
            .and_then(|id| self.asset_loader.string(id))
            .map(str::to_string)
            .unwrap_or(raw);
        let visible_text = clean_dialog_markup(&text);
        self.dialog = Some(Dialog {
            speaker: None,
            text,
            visible_text,
            font_size: self.dialog_font_size,
            side: DialogSide::Left,
            expression: 0,
        });
    }

    pub fn ui_dialog_t(
        &mut self,
        string_id: f64,
        sound_id: f64,
        side: f64,
        speaker: f64,
        expression: f64,
        arg6: f64,
    ) {
        self.ui_dialog(string_id, sound_id, side, speaker, expression, arg6);
    }

    pub fn ui_set_dialog_font_size(&mut self, size: f64) {
        self.dialog_font_size = if size > 0.0 { size as f32 } else { 25.0 };
    }

    pub fn ui_close_start_menu(&mut self) {}

    // ---- command handlers: map -----------------------------------

    pub fn map_change_no_script(&mut self, _variant: f64, map_id: f64) {
        self.ensure_scene(map_id as i32);
    }

    pub fn map_get_current_map_id(&mut self) -> f64 {
        self.current_map_id.unwrap_or(0) as f64
    }

    pub fn map_change(&mut self, _variant: f64, map_id: f64) -> f64 {
        let map_id = map_id as i32;
        // Clear map triggers before re-running the map script, even when
        // staying on the same map_id, so repeated map.Change calls never
        // accumulate duplicate triggers.
        self.map_events.clear();
        self.interactables.clear();
        self.ensure_scene(map_id);
        self.asset_loader.map_script_id(map_id).unwrap_or(0) as f64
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

fn lerp_vec3(a: &Vec3, b: &Vec3, t: f32) -> Vec3 {
    Vec3::new(
        a.x + (b.x - a.x) * t,
        a.y + (b.y - a.y) * t,
        a.z + (b.z - a.z) * t,
    )
}

fn actor_look_target(position: &Vec3, forward: &Vec3) -> Vec3 {
    Vec3::new(position.x - forward.x, position.y, position.z - forward.z)
}

fn dialog_canvas(display: [f32; 2], width: f32, height: f32) -> (f32, f32, f32) {
    let scale = (display[0] / width).min(display[1] / height);
    (
        scale,
        (display[0] - width * scale) * 0.5,
        display[1] - height * scale,
    )
}

fn canvas_x(origin: f32, scale: f32, value: f32) -> f32 {
    origin + value * scale
}

fn draw_image_window(
    ui: &imgui::Ui,
    name: &str,
    sprite: &Sprite,
    position: [f32; 2],
    size: [f32; 2],
    uv0: [f32; 2],
    uv1: [f32; 2],
) {
    let padding = ui.push_style_var(imgui::StyleVar::WindowPadding([0.0, 0.0]));
    let border = ui.push_style_var(imgui::StyleVar::WindowBorderSize(0.0));
    ui.window(name)
        .position(position, imgui::Condition::Always)
        .size(size, imgui::Condition::Always)
        .movable(false)
        .resizable(false)
        .collapsible(false)
        .title_bar(false)
        .draw_background(false)
        .scroll_bar(false)
        .no_decoration()
        .build(|| {
            imgui::Image::new(sprite.imgui_texture_id(), size)
                .uv0(uv0)
                .uv1(uv1)
                .build(ui);
        });
    border.pop();
    padding.pop();
}

fn draw_nine_slice(
    ui: &imgui::Ui,
    tex_id: imgui::TextureId,
    origin: [f32; 2],
    size: [f32; 2],
    uv_min: [f32; 2],
    uv_max: [f32; 2],
    uv_border: [f32; 2],
    px_border: f32,
) {
    let bx = px_border.min(size[0] * 0.45);
    let by = px_border.min(size[1] * 0.45);
    let xs = [
        (
            origin[0],
            origin[0] + bx,
            uv_min[0],
            uv_min[0] + uv_border[0],
        ),
        (
            origin[0] + bx,
            origin[0] + size[0] - bx,
            uv_min[0] + uv_border[0],
            uv_max[0] - uv_border[0],
        ),
        (
            origin[0] + size[0] - bx,
            origin[0] + size[0],
            uv_max[0] - uv_border[0],
            uv_max[0],
        ),
    ];
    let ys = [
        (
            origin[1],
            origin[1] + by,
            uv_min[1],
            uv_min[1] + uv_border[1],
        ),
        (
            origin[1] + by,
            origin[1] + size[1] - by,
            uv_min[1] + uv_border[1],
            uv_max[1] - uv_border[1],
        ),
        (
            origin[1] + size[1] - by,
            origin[1] + size[1],
            uv_max[1] - uv_border[1],
            uv_max[1],
        ),
    ];
    for (y0, y1, v0, v1) in ys {
        if y1 <= y0 {
            continue;
        }
        for (x0, x1, u0, u1) in xs {
            if x1 <= x0 {
                continue;
            }
            ui.set_cursor_pos([x0, y0]);
            imgui::Image::new(tex_id, [x1 - x0, y1 - y0])
                .uv0([u0, v0])
                .uv1([u1, v1])
                .build(ui);
        }
    }
}

fn draw_dialog_panel(
    ui: &imgui::Ui,
    sprite: &Sprite,
    position: [f32; 2],
    size: [f32; 2],
    scale: f32,
) {
    let padding = ui.push_style_var(imgui::StyleVar::WindowPadding([0.0, 0.0]));
    let border = ui.push_style_var(imgui::StyleVar::WindowBorderSize(0.0));
    ui.window("pal5_dialog_panel")
        .position(position, imgui::Condition::Always)
        .size(size, imgui::Condition::Always)
        .movable(false)
        .resizable(false)
        .collapsible(false)
        .title_bar(false)
        .draw_background(false)
        .scroll_bar(false)
        .no_decoration()
        .build(|| {
            let tex_id = sprite.imgui_texture_id();
            // dhk@.dds (256x256) packs the dark translucent rounded panel in [0..200, 0..100]
            // and the thin cyan lattice border in [112..201, 120..209].
            draw_nine_slice(
                ui,
                tex_id,
                [0.0, 0.0],
                size,
                [0.0, 0.0],
                [200.0 / 256.0, 100.0 / 256.0],
                [20.0 / 256.0, 20.0 / 256.0],
                (18.0 * scale).clamp(8.0, 20.0),
            );
            let inset = (4.0 * scale).clamp(2.0, 6.0);
            draw_nine_slice(
                ui,
                tex_id,
                [inset, inset],
                [
                    (size[0] - 2.0 * inset).max(1.0),
                    (size[1] - 2.0 * inset).max(1.0),
                ],
                [112.0 / 256.0, 120.0 / 256.0],
                [201.0 / 256.0, 209.0 / 256.0],
                [16.0 / 256.0, 16.0 / 256.0],
                (16.0 * scale).clamp(8.0, 18.0),
            );
        });
    border.pop();
    padding.pop();
}

fn portrait_sheet_name(model_id: i32) -> Option<&'static str> {
    Some(match model_id {
        1 => "bq-l@",
        2 => "bq-t@",
        4 => "bq-l@",
        8 => "bq-m@",
        104 => "bq-2NPC2@",
        106 => "bq-2NPC8@",
        _ => return None,
    })
}

fn portrait_uv(expression: u32) -> ([f32; 2], [f32; 2]) {
    // Portrait atlases (bq-*.dds) are 2048x2048 with 5x4 cells on a 400x500px grid
    // and 398x498px active regions (matching uvlist.tb).
    let columns = 5u32;
    let index = expression.min(19);
    let column = index % columns;
    let row = index / columns;
    let u0 = (column * 400) as f32 / 2048.0;
    let u1 = (column * 400 + 398) as f32 / 2048.0;
    let v0 = (row * 500 + 2) as f32 / 2048.0;
    let v1 = (row * 500 + 500) as f32 / 2048.0;
    ([u0, v0], [u1, v1])
}

fn render_pal5_dialog_text(ui: &imgui::Ui, text: &str, width: f32) {
    let mut color = [1.0, 1.0, 1.0, 1.0];
    let mut run = String::new();
    let mut runs = Vec::new();
    let chars: Vec<char> = text.chars().collect();
    let mut index = 0;
    while index < chars.len() {
        if let Some((command_start, end)) = pal5_markup_command(&chars, index) {
            let command: String = chars[command_start..end].iter().collect();
            if !run.is_empty() {
                runs.push((std::mem::take(&mut run), color));
            }
            if let Some(hex) = command.strip_prefix('c') {
                if let (Some(r), Some(g), Some(b)) = (
                    parse_hex_pair(hex.get(0..2)),
                    parse_hex_pair(hex.get(2..4)),
                    parse_hex_pair(hex.get(4..6)),
                ) {
                    color = [r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0, 1.0];
                }
            } else if command == "r" {
                color = [1.0, 1.0, 1.0, 1.0];
            }
            index = end + 1;
            continue;
        }
        run.push(chars[index]);
        index += 1;
    }
    if !run.is_empty() {
        runs.push((run, color));
    }

    let mut x = 0.0;
    for (run, color) in runs {
        for line in run.split_inclusive('\n') {
            let has_newline = line.ends_with('\n');
            let visible = line.trim_end_matches('\n');
            for ch in visible.chars() {
                let mut glyph = [0; 4];
                let glyph = ch.encode_utf8(&mut glyph);
                let glyph_width = ui.calc_text_size(&*glyph)[0];
                if x + glyph_width > width - 8.0 {
                    x = 0.0;
                    ui.new_line();
                } else if x > 0.0 {
                    ui.same_line_with_spacing(0.0, 0.0);
                }
                ui.text_colored(color, &*glyph);
                x += glyph_width;
            }
            if has_newline {
                ui.new_line();
                x = 0.0;
            }
        }
    }
}

fn parse_hex_pair(value: Option<&str>) -> Option<u8> {
    u8::from_str_radix(value?, 16).ok()
}

/// Decode a GBK C string from the Lua side into a Rust `String`.
pub fn decode_gbk(s: *const c_char) -> String {
    if s.is_null() {
        return String::new();
    }
    let cstr = unsafe { std::ffi::CStr::from_ptr(s) };
    encoding::all::GBK
        .decode(cstr.to_bytes(), DecoderTrap::Replace)
        .unwrap_or_else(|_| String::from_utf8_lossy(cstr.to_bytes()).into_owned())
}

fn npc_armature(entity: &ComRc<IEntity>) -> Option<ComRc<IArmatureComponent>> {
    entity
        .get_component(IArmatureComponent::uuid())
        .and_then(|component| component.query_interface::<IArmatureComponent>())
}

fn clean_dialog_markup(text: &str) -> String {
    let mut cleaned = String::with_capacity(text.len());
    let chars: Vec<char> = text.chars().collect();
    let mut index = 0;
    while index < chars.len() {
        if let Some((_, end)) = pal5_markup_command(&chars, index) {
            index = end + 1;
            continue;
        }
        cleaned.push(chars[index]);
        index += 1;
    }
    cleaned
}

fn pal5_markup_command(chars: &[char], index: usize) -> Option<(usize, usize)> {
    let command_start =
        if chars.get(index) == Some(&'\u{1}') && chars.get(index + 1) == Some(&'\u{2}') {
            index + 2
        } else if chars.get(index..index + 4) == Some(&['\\', '1', '\\', '2']) {
            index + 4
        } else {
            return None;
        };
    let end = chars[command_start..].iter().position(|ch| *ch == '|')? + command_start;
    Some((command_start, end))
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn pal5_primary_portrait_mapping_matches_authored_assets() {
        assert_eq!(portrait_sheet_name(1), Some("bq-l@"));
        assert_eq!(portrait_sheet_name(104), Some("bq-2NPC2@"));
    }

    #[test]
    fn pal5_dialog_canvas_anchors_bottom_flush_with_viewport() {
        let (scale, ox, oy) = dialog_canvas([800.0, 600.0], 1440.0, 900.0);
        assert!((scale - 800.0 / 1440.0).abs() < 1e-5);
        assert!(ox.abs() < 1e-4);
        assert!(((oy + 900.0 * scale) - 600.0).abs() < 1e-4);
    }

    #[test]
    fn pal5_portrait_uv_uses_400x500_atlas_cells() {
        let (uv0, uv1) = portrait_uv(4);
        assert!((uv0[0] - 1600.0 / 2048.0).abs() < 1e-5);
        assert!((uv1[0] - 1998.0 / 2048.0).abs() < 1e-5);
        assert!((uv0[1] - 2.0 / 2048.0).abs() < 1e-5);
        assert!((uv1[1] - 500.0 / 2048.0).abs() < 1e-5);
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
    fn pal5_save_data_json_round_trip_preserves_story_state() {
        let mut flags = HashMap::new();
        flags.insert(5001, 17);
        flags.insert(5002, 1);
        let mut inventory = HashMap::new();
        inventory.insert(2001, 3);
        let original = Pal5SaveData {
            map_id: 70,
            player_pos: [3218.0, 12.5, 1829.0],
            player_facing: [0.0, 0.0, -1.0],
            party: vec![1, 2],
            flags,
            inventory,
            money: 1500,
            magics: vec![101, 102],
        };
        let json = serde_json::to_string(&original).expect("serialize");
        let restored: Pal5SaveData = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(restored, original);
    }
}
