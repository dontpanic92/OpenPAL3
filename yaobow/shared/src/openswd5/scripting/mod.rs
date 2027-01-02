mod commands;
mod lua_vm;
mod music;
mod story;
mod ui;

pub use lua_vm::{RESERVED_GLOBAL_NAMES, create_lua_vm};

use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    rc::Rc,
};

use crosscom::ComRc;
use radiance::ui::VideoFrameHandle;
use radiance::{
    audio::{AudioEngine, AudioMemorySource},
    comdef::ISceneManager,
    input::{InputEngine, Key},
    math::Vec3,
    radiance::UiManager,
    rendering::{ComponentFactory, Sprite, VideoPlayer},
    utils::{act_drop::ActDrop, interp_value::InterpValue},
};

use super::{
    asset_loader::AssetLoader,
    save::{SavedLuaValue, Swd5SaveData},
    scene::Swd5Scene,
    system_ui::{Swd5SystemUi, SystemUiAction, SystemUiMode},
};
use music::Music;
use story::StoryPresentation;
use ui::{
    BIG_MAP_AREA_COUNT, BIG_MAP_DEST_CANCEL, BIG_MAP_DEST_PENDING, BigMapState, IntroPic,
    SelectMsg, StoryMsg, TalkMsg,
};

enum ScreenFadeClock {
    Idle,
    FrameStep(i16),
    StartElapsed,
    Elapsed,
}

struct ScreenFade {
    overlay: ActDrop,
    clock: ScreenFadeClock,
}

impl ScreenFade {
    fn new() -> Self {
        Self {
            overlay: ActDrop::new(),
            clock: ScreenFadeClock::Idle,
        }
    }

    fn start(&mut self, game: crate::GameType, dark: bool, speed: f64) {
        if game == crate::GameType::SWD5 {
            let speed = speed as i32;
            let step = if speed <= 0 { 5 } else { speed.min(255) } as i16;
            self.clock = ScreenFadeClock::FrameStep(if dark { step } else { -step });
        } else if !dark || (self.overlay.is_finished() && self.overlay.current() == 0.) {
            let (start, end) = if dark { (0., 1.) } else { (1., 0.) };
            self.overlay.set_darkness(InterpValue::new(start, end, 0.5));
            self.clock = ScreenFadeClock::StartElapsed;
        }
    }

    fn advance(&mut self, delta_sec: f32) {
        match self.clock {
            ScreenFadeClock::Idle => (),
            ScreenFadeClock::FrameStep(step) => {
                let alpha = (self.overlay.current() * 255.).round() as i16;
                let next = (alpha + step).clamp(0, 255);
                let opacity = f32::from(next) / 255.;
                self.overlay
                    .set_darkness(InterpValue::new(opacity, opacity, 0.));
                if next == if step > 0 { 255 } else { 0 } {
                    self.clock = ScreenFadeClock::Idle;
                }
            }
            ScreenFadeClock::StartElapsed => self.clock = ScreenFadeClock::Elapsed,
            ScreenFadeClock::Elapsed => {
                self.overlay.advance(delta_sec);
                if self.overlay.is_finished() {
                    self.clock = ScreenFadeClock::Idle;
                }
            }
        }
    }
}

pub struct SWD5Context {
    asset_loader: Rc<AssetLoader>,
    audio_engine: Rc<dyn AudioEngine>,
    input_engine: Rc<RefCell<dyn InputEngine>>,
    component_factory: Rc<dyn ComponentFactory>,
    ui: Rc<UiManager>,
    video_player: Box<VideoPlayer>,
    scene_manager: ComRc<ISceneManager>,
    scene: Option<Swd5Scene>,
    sleep_sec: f32,
    /// Current map id (set by `chang_map`). Surfaced to the agent
    /// snapshot as the `scene` field. `0` before the first map load.
    current_map_id: i32,
    /// Story / event flags controlled by `fon`, `foff`, `isfon`.
    flags: HashSet<i32>,
    /// Active main role id (default `1` = Yanfeng in SWDHC).
    main_role_id: i32,
    /// Script-recorded `(map_id, position)` for roles placed via `chang_role_map`.
    role_locations: HashMap<i32, (i32, Vec3)>,
    player_locked: bool,
    main_menu_allowed: bool,
    camera_mode: i32,
    vm_finished: bool,
    pending_script: Option<String>,
    fight_team: Vec<i32>,
    inventory: HashMap<i32, i32>,
    role_weapons: HashMap<i32, i32>,
    story_fade_time: f32,
    rng_state: u64,

    music: Music,
    map_music_overrides: HashMap<u16, fileformats::swd5::mapsdat::MapMusic>,
    sound_sources: HashMap<i32, RefCell<Box<dyn AudioMemorySource>>>,
    story_msg: Option<StoryMsg>,
    story_pic: Option<Sprite>,
    story_presentation: StoryPresentation,
    /// Character name-card shown by `intromsg`. Unlike `story_pic`
    /// (a full-screen 4:3 backdrop) this is a small sprite blitted at
    /// a scripted position, and it is dismissed by the same keypress
    /// that closes the message box it accompanies.
    intro_pic: Option<IntroPic>,
    talk_msg: Option<TalkMsg>,
    mission_msg: Option<String>,
    select_msg: Option<SelectMsg>,
    last_select_answer: i32,
    big_map: Option<BigMapState>,
    big_map_dest: i32,

    movie_texture: Option<VideoFrameHandle>,
    screen_fade: ScreenFade,
    anykey_down: bool,

    follow_cam_yaw: f32,
    follow_cam_pitch: f32,
    follow_cam_dist: f32,
    active_trigger: Option<String>,
    interact_prompt: Option<(i32, String)>,
    system_ui: Swd5SystemUi,
    start_menu_bgm_started: bool,
    play_time_sec: f32,
    gold: i32,
}

impl SWD5Context {
    pub fn new(
        asset_loader: Rc<AssetLoader>,
        audio_engine: Rc<dyn AudioEngine>,
        input_engine: Rc<RefCell<dyn InputEngine>>,
        component_factory: Rc<dyn ComponentFactory>,
        scene_manager: ComRc<ISceneManager>,
        ui: Rc<UiManager>,
    ) -> Self {
        let music = Music::new(audio_engine.as_ref(), asset_loader.game());
        let video_player = component_factory.create_video_player();
        let system_ui = Swd5SystemUi::new(&asset_loader);
        Self {
            asset_loader,
            audio_engine,
            input_engine,
            component_factory,
            ui,
            video_player,
            scene_manager,
            scene: None,
            sleep_sec: 0.,
            current_map_id: 0,
            flags: HashSet::new(),
            main_role_id: 1,
            role_locations: HashMap::new(),
            player_locked: false,
            main_menu_allowed: true,
            camera_mode: 0,
            vm_finished: false,
            pending_script: None,
            fight_team: vec![1],
            inventory: HashMap::new(),
            role_weapons: HashMap::new(),
            story_fade_time: 0.,
            rng_state: 0x5EED_CAFE_1234_5678,
            music,
            map_music_overrides: HashMap::new(),
            sound_sources: HashMap::new(),
            story_msg: None,
            story_pic: None,
            story_presentation: StoryPresentation::default(),
            intro_pic: None,
            talk_msg: None,
            mission_msg: None,
            select_msg: None,
            last_select_answer: 1,
            big_map: None,
            big_map_dest: BIG_MAP_DEST_PENDING,
            movie_texture: None,
            screen_fade: ScreenFade::new(),
            anykey_down: false,
            follow_cam_yaw: 0.,
            follow_cam_pitch: 22.,
            follow_cam_dist: 45.,
            active_trigger: None,
            interact_prompt: None,
            system_ui,
            start_menu_bgm_started: false,
            play_time_sec: 0.0,
            gold: 0,
        }
    }

    pub fn system_ui_mode(&self) -> SystemUiMode {
        self.system_ui.mode()
    }

    fn script_owns_dialog_dismissal(&self) -> bool {
        // SWDCF can show a line before its animation finishes and only poll anykey afterwards.
        self.asset_loader.game() == crate::GameType::SWDCF && !self.vm_finished
    }

    pub fn refresh_save_slots(&mut self) {
        self.system_ui.refresh_save_slots(&self.asset_loader);
    }

    pub fn show_status(&mut self, message: impl Into<String>) {
        self.system_ui.show_toast(message);
    }

    pub fn enter_new_game(&mut self) {
        self.stop_bgm();
        self.start_menu_bgm_started = false;
        self.play_time_sec = 0.0;
        self.system_ui.set_mode(SystemUiMode::InGame);
    }

    pub fn play_start_menu_movie(&mut self, movie_id: u32) {
        self.stop_bgm();
        self.start_menu_bgm_started = false;
        self.play_movie(movie_id as f64);
    }

    pub fn open_main_menu(&mut self) {
        self.system_ui.open_main_menu();
    }

    pub fn close_main_menu(&mut self) {
        self.system_ui.close_main_menu();
    }

    pub fn is_dialog_or_map_blocking_hud(&self) -> bool {
        !self.vm_finished
            || self.player_locked
            || self.is_world_map_open()
            || self.story_pic.is_some()
            || self.story_presentation.active()
            || self.scene.is_none()
    }

    pub fn capture_save_data(&self, lua_globals: Vec<(String, SavedLuaValue)>) -> Swd5SaveData {
        let player_pos = self.leader_pos();
        let player_yaw = self
            .scene
            .as_ref()
            .map_or(0.0, |s| s.get_role_dir(self.main_role_id));
        let mut flags: Vec<i32> = self.flags.iter().copied().collect();
        flags.sort_unstable();
        let mut role_locations: Vec<(i32, i32, [f32; 3])> = self
            .role_locations
            .iter()
            .map(|(&role_id, &(map_id, pos))| (role_id, map_id, [pos.x, pos.y, pos.z]))
            .collect();
        role_locations.sort_by_key(|(role_id, _, _)| *role_id);
        let mut inventory: Vec<(i32, i32)> = self
            .inventory
            .iter()
            .map(|(&item_id, &count)| (item_id, count))
            .collect();
        inventory.sort_by_key(|(item_id, _)| *item_id);
        let mut role_weapons: Vec<(i32, i32)> = self
            .role_weapons
            .iter()
            .map(|(&role_id, &weapon_id)| (role_id, weapon_id))
            .collect();
        role_weapons.sort_by_key(|(role_id, _)| *role_id);

        let map_name = self
            .asset_loader
            .map_name(self.current_map_id)
            .map(str::to_string)
            .unwrap_or_else(|| format!("Map {}", self.current_map_id));

        Swd5SaveData {
            version: Swd5SaveData::current_version(),
            map_id: self.current_map_id,
            map_name,
            play_seconds: self.play_time_sec.max(0.0) as u32,
            main_role_id: self.main_role_id,
            player_pos,
            player_yaw,
            follow_cam_yaw: self.follow_cam_yaw,
            follow_cam_pitch: self.follow_cam_pitch,
            follow_cam_dist: self.follow_cam_dist,
            camera_mode: self.camera_mode,
            player_locked: self.player_locked,
            current_music_id: self.music.story_id(),
            gold: self.gold,
            fight_team: self.fight_team.clone(),
            flags,
            role_locations,
            inventory,
            role_weapons,
            lua_globals,
        }
    }

    pub fn restore_save_data(&mut self, data: &Swd5SaveData) -> anyhow::Result<()> {
        self.reset_to_title();

        self.flags = data.flags.iter().copied().collect();
        self.main_role_id = data.main_role_id;
        self.role_locations = data
            .role_locations
            .iter()
            .map(|&(role_id, map_id, p)| (role_id, (map_id, Vec3::new(p[0], p[1], p[2]))))
            .collect();
        self.player_locked = false;
        self.camera_mode = data.camera_mode;
        self.fight_team = if data.fight_team.is_empty() {
            vec![data.main_role_id]
        } else {
            data.fight_team.clone()
        };
        self.inventory = data.inventory.iter().copied().collect();
        self.role_weapons = data.role_weapons.iter().copied().collect();
        self.gold = data.gold;
        self.play_time_sec = data.play_seconds as f32;
        self.follow_cam_yaw = data.follow_cam_yaw;
        self.follow_cam_pitch = data.follow_cam_pitch;
        self.follow_cam_dist = data.follow_cam_dist;
        self.vm_finished = true;

        if data.map_id > 0 {
            let mut scene = Swd5Scene::load(&self.asset_loader, data.map_id)?;
            let player_pos = Vec3::new(data.player_pos[0], data.player_pos[1], data.player_pos[2]);
            scene.spawn_or_move_role(&self.asset_loader, self.main_role_id, player_pos);
            scene.set_role_dir(self.main_role_id, data.player_yaw, false);
            self.role_locations
                .insert(self.main_role_id, (data.map_id, player_pos));
            for (&role_id, &(role_map, pos)) in &self.role_locations {
                if role_id != self.main_role_id && role_map == data.map_id {
                    scene.spawn_or_move_role(&self.asset_loader, role_id, pos);
                }
            }
            scene.set_follow_camera(
                player_pos,
                self.follow_cam_yaw,
                self.follow_cam_pitch,
                self.follow_cam_dist,
            );
            self.scene_manager.pop_scene();
            self.scene_manager.push_scene(scene.scene.clone());
            self.scene = Some(scene);
            self.current_map_id = data.map_id;
            self.enter_map_music(data.map_id);
        }

        if let Some(music_id) = data.current_music_id {
            self.play_bgm(music_id, 0);
        }

        self.system_ui.set_mode(SystemUiMode::InGame);
        Ok(())
    }

    pub fn reset_to_title(&mut self) {
        self.scene = None;
        self.current_map_id = 0;
        self.flags.clear();
        self.role_locations.clear();
        self.player_locked = false;
        self.main_menu_allowed = true;
        self.camera_mode = 0;
        self.vm_finished = false;
        self.pending_script = None;
        self.fight_team = vec![1];
        self.inventory.clear();
        self.role_weapons.clear();
        self.story_msg = None;
        self.story_pic = None;
        self.closeplaystory();
        self.intro_pic = None;
        self.talk_msg = None;
        self.mission_msg = None;
        self.select_msg = None;
        self.big_map = None;
        self.big_map_dest = BIG_MAP_DEST_PENDING;
        self.active_trigger = None;
        self.interact_prompt = None;
        self.sleep_sec = 0.;
        self.stop_bgm();
        self.map_music_overrides.clear();
        self.start_menu_bgm_started = false;
        self.play_time_sec = 0.0;
        self.gold = 0;
        if self.video_player.get_state() == radiance::video::VideoStreamState::Playing {
            self.video_player.stop();
        }
        self.system_ui.set_mode(SystemUiMode::StartMenu);
    }

    pub fn queue_script(&mut self, function: String) {
        self.pending_script = Some(function);
    }

    pub fn take_pending_script(&mut self) -> Option<String> {
        self.pending_script.take()
    }

    pub fn sleep(&mut self, sleep_sec: f32) {
        self.sleep_sec = sleep_sec;
        // SWDCF can yield repeatedly for an animation while a line is already visible.
        // Keep the advance press queued until Lua polls anykey or resets input.
        if !(self.script_owns_dialog_dismissal()
            && (self.talk_msg.is_some() || self.story_msg.is_some() || self.intro_pic.is_some()))
        {
            self.anykey_down = false;
        }
    }

    pub fn is_sleeping(&self) -> bool {
        self.sleep_sec > 0.
    }

    pub fn set_vm_finished(&mut self, finished: bool) {
        self.vm_finished = finished;
    }

    pub fn is_vm_finished(&self) -> bool {
        self.vm_finished
    }

    /// Current map id, exposed to the agent-server state snapshot.
    pub fn current_map_id(&self) -> i32 {
        self.current_map_id
    }

    pub fn main_role_id(&self) -> i32 {
        self.main_role_id
    }

    pub fn leader_pos(&self) -> [f32; 3] {
        let p = self.get_role_pos_vec(self.main_role_id);
        [p.x, p.y, p.z]
    }

    pub fn role_display_name(&self, role_id: i32) -> String {
        self.asset_loader
            .load_role_name(role_id)
            .unwrap_or_else(|| format!("role_{role_id}"))
    }

    pub fn scene_triggers(&self) -> Vec<fileformats::swd5::fld::FldTrigger> {
        self.scene
            .as_ref()
            .map(|s| s.triggers().to_vec())
            .unwrap_or_default()
    }

    pub fn scene_roles(&self) -> Vec<(i32, [f32; 3], bool)> {
        self.scene
            .as_ref()
            .map(|s| {
                s.roles_snapshot()
                    .into_iter()
                    .map(|(id, p, vis)| (id, [p.x, p.y, p.z], vis))
                    .collect()
            })
            .unwrap_or_default()
    }

    fn has_open_dialog(&self) -> bool {
        self.select_msg.is_some()
            || self.talk_msg.is_some()
            || self.story_msg.is_some()
            || self.mission_msg.is_some()
            || self.big_map.is_some()
    }

    pub fn is_world_map_open(&self) -> bool {
        self.big_map.is_some()
    }

    /// Select a destination area (`"0"`..`"6"`) or cancel (`"cancel"` /
    /// `"exit"` / `"-2"`) on an active `bigmap_open` world-map overlay.
    pub fn choose_world_map(&mut self, scene: &str) -> Result<(), String> {
        let Some(bm) = self.big_map.as_ref() else {
            return Err("world map is not currently open".to_string());
        };
        self.big_map_dest = parse_bigmap_choice(&bm.slots, scene)?;
        Ok(())
    }

    /// Free-roam player movement, third-person follow camera, NPC proximity
    /// interaction, and `.fld` trigger-volume dispatch. Called each frame when
    /// no Lua cutscene coroutine is running.
    ///
    /// Returns the name of a Lua event/talk/trigger function to start if the
    /// player walked into a trigger or pressed interact next to an NPC.
    pub fn update_free_roam<F>(&mut self, delta_sec: f32, mut has_fn: F) -> Option<String>
    where
        F: FnMut(&str) -> bool,
    {
        if self.system_ui.mode() != SystemUiMode::InGame
            || !self.vm_finished
            || self.player_locked
            || self.has_open_dialog()
            || self.is_movie_playing()
        {
            self.interact_prompt = None;
            return None;
        }

        if self.scene.is_none() {
            self.interact_prompt = None;
            return None;
        }

        let (esc_pressed, m_pressed) = {
            let input = self.input_engine.borrow();
            (
                input.get_key_state(Key::Escape).pressed(),
                input.get_key_state(Key::M).pressed(),
            )
        };
        if esc_pressed && self.main_menu_allowed {
            self.system_ui.open_main_menu();
            self.interact_prompt = None;
            return None;
        }
        if m_pressed {
            self.system_ui.toggle_minimap();
        }

        // Read player movement, camera orbit, and interact inputs.
        let (move_fwd, move_right, cam_orbit, sprint, interact_pressed) = {
            let input = self.input_engine.borrow();
            let fwd = (input.get_key_state(Key::W).is_down()
                || input.get_key_state(Key::Up).is_down()) as i32
                - (input.get_key_state(Key::S).is_down()
                    || input.get_key_state(Key::Down).is_down()) as i32;
            let right = (input.get_key_state(Key::D).is_down()
                || input.get_key_state(Key::Right).is_down()) as i32
                - (input.get_key_state(Key::A).is_down()
                    || input.get_key_state(Key::Left).is_down()) as i32;
            let orbit = (input.get_key_state(Key::E).is_down()) as i32
                - (input.get_key_state(Key::Q).is_down()) as i32;
            let sprint = input.get_key_state(Key::Tab).is_down();
            let interact = input.get_key_state(Key::Space).pressed()
                || input.get_key_state(Key::F).pressed()
                || input.get_key_state(Key::Enter).pressed()
                || input.get_key_state(Key::GamePadSouth).pressed();
            (fwd as f32, right as f32, orbit as f32, sprint, interact)
        };

        const CAM_ORBIT_DEG_PER_SEC: f32 = 90.0;
        const PLAYER_WALK_SPEED: f32 = 35.0;
        const PLAYER_RUN_SPEED: f32 = 60.0;
        const NPC_INTERACT_RADIUS: f32 = 28.0;

        if cam_orbit != 0. {
            self.follow_cam_yaw =
                (self.follow_cam_yaw + cam_orbit * CAM_ORBIT_DEG_PER_SEC * delta_sec) % 360.0;
        }

        let main_role_id = self.main_role_id;
        let current_map_id = self.current_map_id;
        let camera_mode = self.camera_mode;

        let mut player_pos = self.get_role_pos_vec(main_role_id);

        if let Some(scene) = self.scene.as_mut() {
            // Compute screen-relative XZ basis from the current camera orientation.
            let look_dir = Vec3::sub(&scene.camera_look_at, &scene.camera_position);
            let fwd_len = (look_dir.x * look_dir.x + look_dir.z * look_dir.z).sqrt();
            let (fx, fz) = if fwd_len > 1e-4 {
                (look_dir.x / fwd_len, look_dir.z / fwd_len)
            } else {
                (0.0, 1.0)
            };
            // Right-handed Y-up: forward × up = (-fz, 0, fx).
            let (rx, rz) = (-fz, fx);

            let mut mx = fx * move_fwd + rx * move_right;
            let mut mz = fz * move_fwd + rz * move_right;
            let mlen = (mx * mx + mz * mz).sqrt();
            if mlen > 1e-4 && delta_sec > 0. {
                mx /= mlen;
                mz /= mlen;
                let speed = if sprint {
                    PLAYER_RUN_SPEED
                } else {
                    PLAYER_WALK_SPEED
                };
                let delta = Vec3::new(mx * speed * delta_sec, 0., mz * speed * delta_sec);
                let yaw_deg = mx.atan2(mz).to_degrees();
                if let Some(new_pos) = scene.move_role_player(main_role_id, delta, yaw_deg) {
                    player_pos = new_pos;
                    self.role_locations
                        .insert(main_role_id, (current_map_id, new_pos));
                }
                let loco_motion = if sprint {
                    crate::openswd5::scene::SWDHC_MOTION_RUN
                } else {
                    crate::openswd5::scene::SWDHC_MOTION_WALK
                };
                scene.set_role_locomotion_motion(&self.asset_loader, main_role_id, loco_motion);
            } else if scene.is_role_in_locomotion(main_role_id) {
                scene.set_role_locomotion_motion(
                    &self.asset_loader,
                    main_role_id,
                    crate::openswd5::scene::SWDHC_MOTION_IDLE,
                );
            }

            if camera_mode == 0 {
                scene.set_follow_camera(
                    player_pos,
                    self.follow_cam_yaw,
                    self.follow_cam_pitch,
                    self.follow_cam_dist,
                );
            }
        }

        // Check `.fld` trigger volumes (edge-triggered so standing in a trigger
        // after it returns doesn't re-fire every frame). `.fld` trigger names
        // are often mixed-case (e.g. `Transfer002`) while the Lua globals are
        // lowercase (`transfer002`), so try exact match then ASCII-lowercase.
        let hit_trigger = self
            .scene
            .as_ref()
            .and_then(|s| s.find_trigger_at(player_pos))
            .map(|t| t.script_name.clone());
        match hit_trigger {
            Some(name) => {
                let resolved = if has_fn(&name) {
                    Some(name)
                } else {
                    let lower = name.to_ascii_lowercase();
                    if has_fn(&lower) { Some(lower) } else { None }
                };
                if let Some(fn_name) = resolved {
                    if self.active_trigger.as_deref() != Some(fn_name.as_str()) {
                        self.active_trigger = Some(fn_name.clone());
                        self.interact_prompt = None;
                        return Some(fn_name);
                    }
                }
            }
            None => {
                self.active_trigger = None;
            }
        }

        // Check nearest interactable NPC with a `t<role_id>` talk handler.
        let nearest = self.scene.as_ref().and_then(|s| {
            s.find_nearest_role_matching(main_role_id, player_pos, NPC_INTERACT_RADIUS, |id| {
                has_fn(&format!("t{id}"))
            })
        });

        if let Some((role_id, _dist)) = nearest {
            let display_name = self.role_display_name(role_id);
            self.interact_prompt = Some((role_id, display_name));
            if interact_pressed {
                self.interact_prompt = None;
                return Some(format!("t{role_id}"));
            }
        } else {
            self.interact_prompt = None;
        }

        None
    }

    /// Whether a bik movie is currently playing — surfaced to the
    /// agent snapshot's `movie_playing` flag.
    pub fn is_movie_playing(&self) -> bool {
        self.video_player.get_state() == radiance::video::VideoStreamState::Playing
    }

    /// Live dialog text as `(speaker, text)`, or `None` when no
    /// message box is up. A `talkmsg` (which carries a speaker name)
    /// takes precedence over a plain `storymsg`, matching the draw
    /// order in `update`. Surfaced to the agent snapshot's `dialog`
    /// field so a driver can read the line before tapping through it.
    pub fn dialog_text(&self) -> Option<(String, String)> {
        if let Some(sel) = self.select_msg.as_ref() {
            return Some((String::new(), sel.prompt.clone()));
        }

        if let Some(talk) = self.talk_msg.as_ref() {
            return Some((
                super::prompt_text::plain_text(&talk.name),
                super::prompt_text::plain_text(&talk.text),
            ));
        }

        if let Some(mission) = self.mission_msg.as_ref() {
            return Some((
                "Mission".to_string(),
                super::prompt_text::plain_text(mission),
            ));
        }

        self.story_msg
            .as_ref()
            .map(|story| (String::new(), super::prompt_text::plain_text(&story.text)))
    }

    pub fn dialog_choices(&self) -> Vec<String> {
        self.select_msg
            .as_ref()
            .map(|sel| sel.choices.iter().map(|(_, label)| label.clone()).collect())
            .unwrap_or_default()
    }

    /// Select a 0-based choice from an active `selmsg`/`setselect` prompt.
    pub fn choose_dialog(&mut self, index: usize) -> Result<(), String> {
        let Some(sel) = self.select_msg.take() else {
            return Err("no choice dialog is currently open".to_string());
        };
        let Some(&(answer_id, _)) = sel.choices.get(index) else {
            let count = sel.choices.len();
            self.select_msg = Some(sel);
            return Err(format!("choice index {index} out of range (0..{count})"));
        };
        self.last_select_answer = answer_id;
        self.anykey_down = true;
        Ok(())
    }

    /// Whether a full-screen story picture (`openstorypic`) is
    /// currently displayed.
    pub fn story_pic_open(&self) -> bool {
        self.story_pic.is_some()
    }

    /// Current camera pose as `(eye, look_at)` in world space, or
    /// `None` before the first map load. Surfaced to the agent
    /// snapshot's `camera_eye` / `camera_target`.
    pub fn camera_pose(&self) -> Option<([f32; 3], [f32; 3])> {
        self.scene.as_ref().map(|scene| {
            let eye = scene.camera_position;
            let target = scene.camera_look_at;
            ([eye.x, eye.y, eye.z], [target.x, target.y, target.z])
        })
    }

    /// Agent-driven camera placement: set the eye position and the
    /// look-at target in one shot. Returns `false` when no scene is
    /// loaded yet (the dispatcher turns that into a `Conflict`).
    ///
    /// Note the ordering — `set_camera_lookat` must run first because
    /// `set_camera_pos` re-aims at the stored `camera_look_at`.
    pub fn agent_set_camera(&mut self, eye: [f32; 3], target: [f32; 3]) -> bool {
        let scene = match self.scene.as_mut() {
            Some(scene) => scene,
            None => return false,
        };

        scene.set_camera_lookat(target[0], target[1], target[2]);
        scene.set_camera_pos(eye[0], eye[1], eye[2]);
        true
    }

    /// Agent-driven map change. Reuses the exact `chang_map` path the
    /// Lua VM takes (load + scene-manager pop/push), but reports
    /// failure to the caller instead of only logging it.
    ///
    /// SWDHC has no role entities, so a map id is the only navigable
    /// "position" the agent surface can offer; `/v1/player/teleport`
    /// is routed here.
    pub fn agent_change_map(&mut self, map_id: i32) -> anyhow::Result<()> {
        let scene = Swd5Scene::load(&self.asset_loader, map_id)?;
        self.scene_manager.pop_scene();
        self.scene_manager.push_scene(scene.scene.clone());
        self.scene = Some(scene);
        if self.current_map_id != map_id {
            self.enter_map_music(map_id);
        }
        self.current_map_id = map_id;
        Ok(())
    }

    /// Host functions `/v1/script/eval` is allowed to invoke. Every
    /// entry is a pure state mutation that is safe to run outside a VM
    /// tick; nothing here resumes or inspects the Lua coroutine.
    ///
    /// Keep in sync with the `match` in [`Self::agent_eval`].
    pub const EVAL_ALLOW_LIST: &'static [&'static str] = &[
        "chang_map",
        "story_music",
        "story_music_off",
        "play_sound",
        "stop_sound",
        "play_movie",
        "openstorypic",
        "closestorypic",
        "bigmap_open",
        "bigmap_close",
        "dark",
        "undark",
    ];

    /// Invoke one of the allow-listed host functions by name with
    /// `f64` arguments, mirroring the Lua ABI (every scripted SWD5
    /// builtin takes numbers). Backs `/v1/script/eval`.
    ///
    /// Deliberately does **not** re-enter the Lua VM: the coroutine is
    /// suspended mid-`sleep` and resuming it out of band would corrupt
    /// the script's control flow. These call straight into the same
    /// `&mut self` methods the registered C shims call.
    pub fn agent_eval(&mut self, function: &str, args: &[f64]) -> Result<(), String> {
        fn arg(args: &[f64], i: usize) -> f64 {
            args.get(i).copied().unwrap_or(0.)
        }

        if !Self::EVAL_ALLOW_LIST.contains(&function) {
            return Err(eval_rejection_message(function));
        }

        match function {
            "chang_map" => self.chang_map(arg(args, 0), arg(args, 1), arg(args, 2), arg(args, 3)),
            "story_music" => self.story_music(
                arg(args, 0),
                arg(args, 1),
                arg(args, 2),
                arg(args, 3),
                arg(args, 4),
                arg(args, 5),
            ),
            "story_music_off" => self.story_music_off(arg(args, 0), arg(args, 1)),
            "play_sound" => self.play_sound(arg(args, 0), arg(args, 1)),
            "stop_sound" => self.stop_sound(arg(args, 0)),
            "play_movie" => self.play_movie(arg(args, 0)),
            "openstorypic" => self.openstorypic(arg(args, 0)),
            "closestorypic" => self.closestorypic(),
            "bigmap_open" => self.bigmap_open(
                arg(args, 0),
                [
                    arg(args, 1),
                    arg(args, 2),
                    arg(args, 3),
                    arg(args, 4),
                    arg(args, 5),
                    arg(args, 6),
                    arg(args, 7),
                ],
            ),
            "bigmap_close" => self.bigmap_close(),
            "dark" => self.dark(arg(args, 0)),
            "undark" => self.undark(arg(args, 0)),
            // Unreachable: the allow-list check above already filtered
            // every name not handled here.
            other => return Err(eval_rejection_message(other)),
        }

        Ok(())
    }

    /// Agent fast-forward tick: collapse any pending `sleep` and
    /// dismiss the current story / talk message so the Lua VM resumes
    /// immediately this frame instead of waiting on a scripted pause
    /// or a player keypress. Mirrors PAL3's SCE fast-forward, which
    /// skips `giWait` / dialog waits.
    pub fn fast_forward_skip(&mut self) {
        self.sleep_sec = 0.;
        self.story_msg = None;
        self.talk_msg = None;
        self.intro_pic = None;
        self.mission_msg = None;
        if let Some(sel) = self.select_msg.take() {
            self.last_select_answer = sel.choices.first().map_or(1, |(id, _)| *id);
        }
        self.anykey_down = true;
        if self.video_player.get_state() == radiance::video::VideoStreamState::Playing {
            self.video_player.stop();
        }
        if let Some(scene) = self.scene.as_mut() {
            scene.finish_camera_anim();
            scene.finish_role_anims(&self.asset_loader);
        }
    }

    pub fn update(&mut self, delta_sec: f32) -> SystemUiAction {
        self.system_ui.tick(delta_sec);
        self.system_ui.draw_status(&self.ui);
        self.update_audio(delta_sec);

        match self.system_ui.mode() {
            SystemUiMode::StartMenu => {
                if self.is_movie_playing() {
                    self.update_video();
                    return SystemUiAction::None;
                }
                if !self.start_menu_bgm_started {
                    self.start_menu_bgm_started = true;
                    self.play_bgm(0, 0);
                }
                let input = self.input_engine.borrow();
                return self
                    .system_ui
                    .draw_start_menu(&self.ui, &self.asset_loader, &*input);
            }
            SystemUiMode::MainMenu => {
                let input = self.input_engine.borrow();
                return self.system_ui.draw_main_menu(
                    &self.ui,
                    &self.asset_loader,
                    &*input,
                    &self.fight_team,
                    self.gold,
                    self.current_map_id,
                );
            }
            SystemUiMode::InGame => {
                self.play_time_sec += delta_sec.max(0.0);
            }
        }

        let sleeping = self.is_sleeping();
        if sleeping {
            self.sleep_sec -= delta_sec;
        }
        if sleeping || self.script_owns_dialog_dismissal() {
            self.anykey_down = self.anykey_down || self.anykey_down();
        }

        if let Some(scene) = self.scene.as_mut() {
            scene.update(&self.asset_loader, delta_sec);
        }

        self.screen_fade.advance(delta_sec);
        if !self.story_presentation.active() {
            self.screen_fade.overlay.draw(&self.ui);
        }

        self.story_presentation.update(delta_sec);
        self.update_story_layer();
        self.update_talkmsg();
        self.update_missionmsg();
        self.update_selectmsg();
        self.update_bigmap();
        if !self.is_movie_playing() && !self.is_dialog_or_map_blocking_hud() {
            let ppos = self.leader_pos();
            self.system_ui.draw_hud(
                &self.ui,
                &self.asset_loader,
                self.current_map_id,
                Some(ppos),
                self.follow_cam_yaw,
            );
        }
        self.update_interact_prompt();
        self.update_video();
        SystemUiAction::None
    }
}

/// Rejection message for a `/v1/script/eval` call naming a function
/// outside [`SWD5Context::EVAL_ALLOW_LIST`].
pub(crate) fn eval_rejection_message(function: &str) -> String {
    format!(
        "'{function}' is not in the SWD5 script_eval allow-list ({})",
        SWD5Context::EVAL_ALLOW_LIST.join(", ")
    )
}

pub(crate) fn normalize_bigmap_slots(
    origin: i32,
    raw_slots: [f64; BIG_MAP_AREA_COUNT],
) -> [bool; BIG_MAP_AREA_COUNT] {
    let mut slots = [false; BIG_MAP_AREA_COUNT];
    for (dst, &v) in slots.iter_mut().zip(raw_slots.iter()) {
        *dst = (v as i32) != 0;
    }
    if (0..BIG_MAP_AREA_COUNT as i32).contains(&origin) {
        slots[origin as usize] = false;
    }
    slots
}

pub(crate) fn parse_bigmap_choice(
    slots: &[bool; BIG_MAP_AREA_COUNT],
    scene: &str,
) -> Result<i32, String> {
    let trimmed = scene.trim();
    if trimmed.eq_ignore_ascii_case("cancel")
        || trimmed.eq_ignore_ascii_case("exit")
        || trimmed == "-2"
    {
        return Ok(BIG_MAP_DEST_CANCEL);
    }
    let idx = trimmed.parse::<usize>().map_err(|_| {
        format!(
            "invalid world-map destination {:?} (expected area index 0..{} or \"cancel\")",
            scene,
            BIG_MAP_AREA_COUNT - 1
        )
    })?;
    if idx >= BIG_MAP_AREA_COUNT || !slots[idx] {
        let enabled: Vec<usize> = slots
            .iter()
            .enumerate()
            .filter_map(|(i, &on)| on.then_some(i))
            .collect();
        return Err(format!(
            "world-map area {idx} is not enabled (available: {enabled:?})"
        ));
    }
    Ok(idx as i32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn swd5_screen_fade_steps_from_current_alpha_on_each_frame() {
        let mut fade = ScreenFade::new();
        fade.start(crate::GameType::SWD5, true, 10.9);
        fade.advance(0.01);
        assert_eq!(fade.overlay.current(), 10. / 255.);
        fade.advance(0.2);
        assert_eq!(fade.overlay.current(), 20. / 255.);

        fade.start(crate::GameType::SWD5, false, 0.);
        fade.advance(0.01);
        assert_eq!(fade.overlay.current(), 15. / 255.);
        for _ in 0..4 {
            fade.advance(0.01);
        }
        assert_eq!(fade.overlay.current(), 0.);
        fade.start(crate::GameType::SWD5, true, 300.);
        fade.advance(0.01);
        assert_eq!(fade.overlay.current(), 1.);
    }

    #[test]
    fn swd_expansion_screen_fades_ignore_speed_and_hold_black_until_undark() {
        for game in [crate::GameType::SWDHC, crate::GameType::SWDCF] {
            let mut fade = ScreenFade::new();
            fade.start(game, true, 99.);
            fade.advance(0.1);
            assert_eq!(fade.overlay.current(), 0.);
            fade.advance(0.25);
            assert_eq!(fade.overlay.current(), 0.5);
            fade.start(game, true, 0.);
            fade.advance(0.25);
            assert_eq!(fade.overlay.current(), 1.);
            fade.start(game, true, 0.);
            fade.advance(0.25);
            assert_eq!(fade.overlay.current(), 1.);

            fade.start(game, false, 0.);
            fade.advance(0.1);
            assert_eq!(fade.overlay.current(), 1.);
            fade.advance(0.5);
            assert_eq!(fade.overlay.current(), 0.);
        }
    }

    #[test]
    fn bigmap_open_clears_origin_slot() {
        let slots = normalize_bigmap_slots(2, [1., 1., 1., 0., 1., 0., 0.]);
        assert_eq!(slots, [true, true, false, false, true, false, false]);
    }

    #[test]
    fn bigmap_choice_accepts_enabled_area_and_cancel() {
        let slots = normalize_bigmap_slots(1, [1., 1., 0., 1., 0., 0., 1.]);
        assert_eq!(parse_bigmap_choice(&slots, "0"), Ok(0));
        assert_eq!(parse_bigmap_choice(&slots, "3"), Ok(3));
        assert_eq!(parse_bigmap_choice(&slots, "6"), Ok(6));
        assert_eq!(
            parse_bigmap_choice(&slots, "cancel"),
            Ok(BIG_MAP_DEST_CANCEL)
        );
        assert_eq!(parse_bigmap_choice(&slots, "-2"), Ok(BIG_MAP_DEST_CANCEL));
    }

    #[test]
    fn bigmap_choice_rejects_origin_disabled_and_invalid() {
        let slots = normalize_bigmap_slots(1, [1., 1., 0., 0., 0., 0., 0.]);
        // Origin slot (1) was cleared and must be rejected.
        assert!(parse_bigmap_choice(&slots, "1").is_err());
        assert!(parse_bigmap_choice(&slots, "2").is_err());
        assert!(parse_bigmap_choice(&slots, "7").is_err());
        assert!(parse_bigmap_choice(&slots, "bogus").is_err());
    }
}
