use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    ffi::CString,
    os::raw::c_char,
    rc::Rc,
};

use crosscom::ComRc;
use encoding::{DecoderTrap, Encoding};
use imgui::{Image, TextureId};
use lua50_32_sys::lua_State;
use radiance::{
    audio::{AudioEngine, AudioMemorySource, AudioSourceState, Codec},
    comdef::ISceneManager,
    input::{InputEngine, Key},
    math::Vec3,
    radiance::UiManager,
    rendering::{ComponentFactory, Sprite, VideoPlayer},
    utils::{act_drop::ActDrop, interp_value::InterpValue},
};

use crate::scripting::lua50_32::Lua5032Vm;

use super::{
    asset_loader::{strip_swd_tags, AssetLoader},
    scene::Swd5Scene,
};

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
    camera_mode: i32,
    vm_finished: bool,
    pending_script: Option<String>,
    fight_team: Vec<i32>,
    inventory: HashMap<i32, i32>,
    role_weapons: HashMap<i32, i32>,
    story_fade_time: f32,
    rng_state: u64,

    bgm_source: Box<dyn AudioMemorySource>,
    sound_sources: HashMap<i32, RefCell<Box<dyn AudioMemorySource>>>,
    story_msg: Option<StoryMsg>,
    story_pic: Option<Sprite>,
    /// Character name-card shown by `intromsg`. Unlike `story_pic`
    /// (a full-screen 4:3 backdrop) this is a small sprite blitted at
    /// a scripted position, and it is dismissed by the same keypress
    /// that closes the message box it accompanies.
    intro_pic: Option<IntroPic>,
    talk_msg: Option<TalkMsg>,
    mission_msg: Option<String>,
    select_msg: Option<SelectMsg>,
    last_select_answer: i32,

    movie_texture: Option<TextureId>,
    actdrop: ActDrop,
    anykey_down: bool,

    follow_cam_yaw: f32,
    follow_cam_pitch: f32,
    follow_cam_dist: f32,
    active_trigger: Option<String>,
    interact_prompt: Option<(i32, String)>,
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
        let bgm_source = audio_engine.create_source();
        let video_player = component_factory.create_video_player();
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
            camera_mode: 0,
            vm_finished: false,
            pending_script: None,
            fight_team: vec![1],
            inventory: HashMap::new(),
            role_weapons: HashMap::new(),
            story_fade_time: 0.,
            rng_state: 0x5EED_CAFE_1234_5678,
            bgm_source,
            sound_sources: HashMap::new(),
            story_msg: None,
            story_pic: None,
            intro_pic: None,
            talk_msg: None,
            mission_msg: None,
            select_msg: None,
            last_select_answer: 1,
            movie_texture: None,
            actdrop: ActDrop::new(),
            anykey_down: false,
            follow_cam_yaw: 0.,
            follow_cam_pitch: 22.,
            follow_cam_dist: 45.,
            active_trigger: None,
            interact_prompt: None,
        }
    }

    pub fn queue_script(&mut self, function: String) {
        self.pending_script = Some(function);
    }

    pub fn take_pending_script(&mut self) -> Option<String> {
        self.pending_script.take()
    }

    pub fn sleep(&mut self, sleep_sec: f32) {
        self.sleep_sec = sleep_sec;
        self.anykey_down = false;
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
        if !self.vm_finished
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
                    if has_fn(&lower) {
                        Some(lower)
                    } else {
                        None
                    }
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
            return Some((talk.name.clone(), talk.text.clone()));
        }

        if let Some(mission) = self.mission_msg.as_ref() {
            return Some(("Mission".to_string(), mission.clone()));
        }

        self.story_msg
            .as_ref()
            .map(|story| (String::new(), story.text.clone()))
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
            scene.finish_role_anims();
        }
    }

    pub fn update(&mut self, delta_sec: f32) {
        if self.is_sleeping() {
            self.sleep_sec -= delta_sec;
            self.anykey_down = self.anykey_down || self.anykey_down();
        }

        if let Some(scene) = self.scene.as_mut() {
            scene.update(delta_sec);
        }

        self.actdrop.update(self.ui.ui(), delta_sec);

        self.update_audio();
        self.update_story_pic();
        self.update_intro_pic();
        self.update_storymsg();
        self.update_talkmsg();
        self.update_missionmsg();
        self.update_selectmsg();
        self.update_interact_prompt();
        self.update_video();
    }

    fn update_interact_prompt(&self) {
        let Some((_, ref name)) = self.interact_prompt else {
            return;
        };
        let ui = self.ui.ui();
        let (origin, box_size) = calc_43_box(ui);
        let width = 260.0_f32.min(box_size[0] * 0.45);
        let height = 38.0;
        let pos = [
            origin[0] + (box_size[0] - width) * 0.5,
            origin[1] + box_size[1] - height - 24.0,
        ];
        let bg = ui.push_style_color(imgui::StyleColor::WindowBg, [0.06, 0.08, 0.14, 0.85]);
        ui.window("interact_prompt")
            .position(pos, imgui::Condition::Always)
            .size([width, height], imgui::Condition::Always)
            .movable(false)
            .resizable(false)
            .collapsible(false)
            .title_bar(false)
            .no_inputs()
            .build(|| {
                ui.text(format!("[Space / F] Talk: {name}"));
            });
        bg.pop();
    }

    fn update_storymsg(&mut self) {
        if self.anykey_down() {
            self.story_msg = None;
        }

        let ui = self.ui.ui();
        if let Some(story_msg) = &self.story_msg {
            ui.window("story_msg")
                .position(story_msg.position, imgui::Condition::Always)
                .size([-1., -1.], imgui::Condition::Always)
                .movable(false)
                .resizable(false)
                .collapsible(false)
                .title_bar(false)
                .draw_background(false)
                .build(|| {
                    ui.text(story_msg.text.as_str());
                });
        }
    }

    fn update_talkmsg(&mut self) {
        if self.anykey_down() {
            self.talk_msg = None;
        }

        let ui = self.ui.ui();
        if let Some(talk_msg) = &self.talk_msg {
            let (origin, box_size) = calc_43_box(ui);
            let width = box_size[0] * 0.84;
            let height = box_size[1] * 0.22;
            let pos = [
                origin[0] + (box_size[0] - width) * 0.5,
                origin[1] + box_size[1] - height - box_size[1] * 0.05,
            ];

            let bg = ui.push_style_color(imgui::StyleColor::WindowBg, [0.05, 0.06, 0.10, 0.80]);
            ui.window("talk_msg")
                .position(pos, imgui::Condition::Always)
                .size([width, height], imgui::Condition::Always)
                .movable(false)
                .resizable(false)
                .collapsible(false)
                .title_bar(false)
                .scroll_bar(false)
                .build(|| {
                    if !talk_msg.name.is_empty() {
                        let color =
                            ui.push_style_color(imgui::StyleColor::Text, [1.0, 0.88, 0.45, 1.0]);
                        ui.text(talk_msg.name.as_str());
                        color.pop();
                        ui.separator();
                    }
                    ui.text_wrapped(talk_msg.text.as_str());
                });
            bg.pop();
        }
    }

    fn update_missionmsg(&mut self) {
        if self.anykey_down() {
            self.mission_msg = None;
        }

        let ui = self.ui.ui();
        if let Some(mission_msg) = &self.mission_msg {
            let (origin, box_size) = calc_43_box(ui);
            let width = box_size[0] * 0.72;
            let height = box_size[1] * 0.14;
            let pos = [
                origin[0] + (box_size[0] - width) * 0.5,
                origin[1] + box_size[1] * 0.40,
            ];

            let bg = ui.push_style_color(imgui::StyleColor::WindowBg, [0.10, 0.07, 0.04, 0.88]);
            ui.window("mission_msg")
                .position(pos, imgui::Condition::Always)
                .size([width, height], imgui::Condition::Always)
                .movable(false)
                .resizable(false)
                .collapsible(false)
                .title_bar(false)
                .scroll_bar(false)
                .build(|| {
                    ui.text_wrapped(mission_msg.as_str());
                });
            bg.pop();
        }
    }

    fn update_selectmsg(&mut self) {
        if self.select_msg.is_none() {
            return;
        }

        let mut chosen_answer: Option<i32> = None;
        if self.anykey_down() {
            if let Some(sel) = self.select_msg.as_ref() {
                chosen_answer = Some(
                    sel.choices
                        .get(sel.selected)
                        .or_else(|| sel.choices.first())
                        .map_or(1, |(id, _)| *id),
                );
            }
        } else {
            let input = self.input_engine.borrow();
            let up = input.get_key_state(Key::Up).pressed();
            let down = input.get_key_state(Key::Down).pressed();
            drop(input);
            if let Some(sel) = self.select_msg.as_mut() {
                if !sel.choices.is_empty() {
                    if up {
                        sel.selected = if sel.selected == 0 {
                            sel.choices.len() - 1
                        } else {
                            sel.selected - 1
                        };
                    } else if down {
                        sel.selected = (sel.selected + 1) % sel.choices.len();
                    }
                }
            }
        }

        if let Some(sel) = self.select_msg.as_ref() {
            let ui = self.ui.ui();
            let (origin, box_size) = calc_43_box(ui);
            let width = box_size[0] * 0.65;
            let height = box_size[1] * 0.30;
            let pos = [
                origin[0] + (box_size[0] - width) * 0.5,
                origin[1] + (box_size[1] - height) * 0.5,
            ];
            let bg = ui.push_style_color(imgui::StyleColor::WindowBg, [0.06, 0.08, 0.14, 0.90]);
            ui.window("select_msg")
                .position(pos, imgui::Condition::Always)
                .size([width, height], imgui::Condition::Always)
                .movable(false)
                .resizable(false)
                .collapsible(false)
                .title_bar(false)
                .build(|| {
                    if !sel.prompt.is_empty() {
                        ui.text_wrapped(sel.prompt.as_str());
                        ui.separator();
                    }
                    for (idx, (answer_id, label)) in sel.choices.iter().enumerate() {
                        let prefix = if idx == sel.selected { "> " } else { "  " };
                        if ui.button(format!("{prefix}{label}")) {
                            chosen_answer = Some(*answer_id);
                        }
                    }
                });
            bg.pop();
        }

        if let Some(answer) = chosen_answer {
            self.last_select_answer = answer;
            self.select_msg = None;
            self.anykey_down = true;
        }
    }

    fn update_audio(&mut self) {
        for sound in self.sound_sources.values() {
            let mut sound = sound.borrow_mut();
            sound.update();
        }

        self.sound_sources.retain(|_, s| {
            let sound = s.borrow();
            sound.state() != AudioSourceState::Stopped
        });

        self.bgm_source.update();
    }

    fn update_story_pic(&mut self) {
        if let Some(sprite) = &self.story_pic {
            let (start, size) = calc_43_box(&self.ui.ui());

            let style = self
                .ui
                .ui()
                .push_style_var(imgui::StyleVar::WindowPadding([0., 0.]));

            self.ui
                .ui()
                .window("story_pic")
                .position(start, imgui::Condition::Always)
                .size(size, imgui::Condition::Always)
                .movable(false)
                .resizable(false)
                .collapsible(false)
                .title_bar(false)
                .draw_background(false)
                .scroll_bar(false)
                .nav_focus(false)
                .focused(false)
                .mouse_inputs(false)
                .build(|| {
                    Image::new(sprite.imgui_texture_id(), size).build(self.ui.ui());
                });

            style.pop();
        }
    }

    /// Draw the `intromsg` name-card, if one is up. Dismissed by the
    /// same any-key press that closes story / talk messages, so the
    /// card stays visible for exactly the line it introduces.
    fn update_intro_pic(&mut self) {
        if self.anykey_down() {
            self.intro_pic = None;
        }

        let intro_pic = match &self.intro_pic {
            Some(p) => p,
            None => return,
        };

        let (origin, box_size) = calc_43_box(self.ui.ui());
        let scale = box_size[0] / 960.;
        let position = [
            origin[0] + intro_pic.position[0] * scale,
            origin[1] + intro_pic.position[1] * scale,
        ];
        let size = [
            intro_pic.sprite.width() as f32 * scale,
            intro_pic.sprite.height() as f32 * scale,
        ];

        let style = self
            .ui
            .ui()
            .push_style_var(imgui::StyleVar::WindowPadding([0., 0.]));

        self.ui
            .ui()
            .window("intro_pic")
            .position(position, imgui::Condition::Always)
            .size(size, imgui::Condition::Always)
            .movable(false)
            .resizable(false)
            .collapsible(false)
            .title_bar(false)
            .draw_background(false)
            .scroll_bar(false)
            .nav_focus(false)
            .focused(false)
            .mouse_inputs(false)
            .build(|| {
                Image::new(intro_pic.sprite.imgui_texture_id(), size).build(self.ui.ui());
            });

        style.pop();
    }

    fn update_video(&mut self) {
        if self.video_player.get_state() == radiance::video::VideoStreamState::Playing {
            if self
                .input_engine
                .borrow()
                .get_key_state(Key::Escape)
                .pressed()
            {
                self.video_player.stop();
                return;
            }

            let source_size = self.video_player.get_source_size().unwrap();
            self.movie_texture = crate::utils::play_movie(
                self.ui.ui(),
                &mut self.video_player,
                self.movie_texture,
                source_size,
                false,
            );
        }
    }

    fn anykey_down(&mut self) -> bool {
        self.input_engine
            .borrow()
            .get_key_state(Key::Space)
            .pressed()
            || self
                .input_engine
                .borrow()
                .get_key_state(Key::Escape)
                .pressed()
            || self
                .input_engine
                .borrow()
                .get_key_state(Key::GamePadSouth)
                .pressed()
    }

    fn isfon(&mut self, f: f64) -> i32 {
        self.flags.contains(&(f as i32)) as i32
    }

    fn fon(&mut self, f: f64) {
        self.flags.insert(f as i32);
    }

    fn foff(&mut self, f: f64) {
        self.flags.remove(&(f as i32));
    }

    fn lock_player(&mut self, f: f64) {
        self.player_locked = f != 0.;
    }

    fn dark(&mut self, speed: f64) {
        self.actdrop
            .set_darkness(InterpValue::new(0., 1., 0.1 * speed as f32));
    }

    fn undark(&mut self, speed: f64) {
        self.actdrop
            .set_darkness(InterpValue::new(1., 0., 0.1 * speed as f32));
    }

    fn chang_map(&mut self, map_id: f64, x: f64, y: f64, z: f64) {
        let map_id = map_id as i32;
        let player_pos = Vec3::new(x as f32, y as f32, z as f32);
        self.active_trigger = None;

        if self.current_map_id == map_id && self.scene.is_some() {
            if let Some(scene) = self.scene.as_mut() {
                scene.spawn_or_move_role(&self.asset_loader, self.main_role_id, player_pos);
            }
            self.role_locations
                .insert(self.main_role_id, (map_id, player_pos));
            return;
        }

        let scene = Swd5Scene::load(&self.asset_loader, map_id);
        match scene {
            Ok(mut scene) => {
                // Place main role and any roles previously assigned to this map.
                scene.spawn_or_move_role(&self.asset_loader, self.main_role_id, player_pos);
                self.role_locations
                    .insert(self.main_role_id, (map_id, player_pos));
                for (&role_id, &(role_map, pos)) in &self.role_locations {
                    if role_id != self.main_role_id && role_map == map_id {
                        scene.spawn_or_move_role(&self.asset_loader, role_id, pos);
                    }
                }

                self.scene_manager.pop_scene();
                self.scene_manager.push_scene(scene.scene.clone());

                self.scene = Some(scene);
                self.current_map_id = map_id;
            }
            Err(e) => log::error!("chang_map {}: {:?}", map_id, e),
        }
    }

    fn iscamera_run(&mut self) -> i32 {
        self.scene
            .as_ref()
            .map_or(0, |s| s.is_camera_running() as i32)
    }

    fn camera_mode(&mut self, mode: f64) {
        self.camera_mode = mode as i32;
    }

    fn story_music_off(&mut self, _f1: f64, _f2: f64) {
        self.bgm_source.stop();
    }

    fn story_music(&mut self, music_id: f64, _f2: f64, _f3: f64, _f4: f64, _f5: f64, _f6: f64) {
        let data = self.asset_loader.load_music(music_id as i32);
        match data {
            Ok(data) => {
                self.bgm_source.set_data(data, Codec::Mp3);
                self.bgm_source.play(true);
            }
            Err(_) => return,
        }
    }

    fn chang_role_map(&mut self, role_id: f64, map_id: f64, x: f64, y: f64, z: f64) {
        let role_id = role_id as i32;
        let map_id = map_id as i32;
        let pos = Vec3::new(x as f32, y as f32, z as f32);
        self.role_locations.insert(role_id, (map_id, pos));
        if map_id == self.current_map_id {
            if let Some(scene) = self.scene.as_mut() {
                scene.spawn_or_move_role(&self.asset_loader, role_id, pos);
            }
        }
    }

    fn set_motion(&mut self, role_id: f64, motion_id: f64) {
        if let Some(scene) = self.scene.as_mut() {
            scene.set_role_motion(&self.asset_loader, role_id as i32, motion_id as i32);
        }
    }

    fn isrole_motion(&mut self, role_id: f64) -> i32 {
        self.scene
            .as_ref()
            .map_or(0, |s| s.is_role_motion_playing(role_id as i32) as i32)
    }

    fn set_walks(&mut self, role_id: f64, speed: f64) {
        if let Some(scene) = self.scene.as_mut() {
            scene.set_role_walk_speed(role_id as i32, speed as f32);
        }
    }

    fn hide_role(&mut self, role_id: f64, visible: f64) {
        if let Some(scene) = self.scene.as_mut() {
            scene.set_role_visible(role_id as i32, visible != 0.);
        }
    }

    fn set_dir(&mut self, role_id: f64, dir: f64, isslow: f64) {
        if let Some(scene) = self.scene.as_mut() {
            scene.set_role_dir(role_id as i32, dir as f32, isslow != 0.);
        }
    }

    fn isrole_rot(&mut self, role_id: f64) -> i32 {
        self.scene
            .as_ref()
            .map_or(0, |s| s.is_role_rotating(role_id as i32) as i32)
    }

    fn role_goto(&mut self, role_id: f64, x: f64, y: f64, z: f64, _mode: f64) {
        let role_id = role_id as i32;
        let target = Vec3::new(x as f32, y as f32, z as f32);
        self.role_locations
            .insert(role_id, (self.current_map_id, target));
        if let Some(scene) = self.scene.as_mut() {
            scene.role_goto(role_id, target);
        }
    }

    fn isrole_goto(&mut self, role_id: f64) -> i32 {
        self.scene
            .as_ref()
            .map_or(0, |s| s.is_role_moving(role_id as i32) as i32)
    }

    fn stop_role_goto(&mut self, role_id: f64) {
        if let Some(scene) = self.scene.as_mut() {
            scene.stop_role_goto(role_id as i32);
        }
    }

    fn set_role_pos(&mut self, role_id: f64, x: f64, y: f64, z: f64) {
        let role_id = role_id as i32;
        let pos = Vec3::new(x as f32, y as f32, z as f32);
        self.role_locations
            .insert(role_id, (self.current_map_id, pos));
        if let Some(scene) = self.scene.as_mut() {
            scene.set_role_pos(role_id, pos);
        }
    }

    fn get_role_pos_vec(&self, role_id: i32) -> Vec3 {
        if let Some(pos) = self.scene.as_ref().and_then(|s| s.get_role_pos(role_id)) {
            return pos;
        }
        self.role_locations
            .get(&role_id)
            .map_or(Vec3::new(0., 0., 0.), |(_, pos)| *pos)
    }

    fn get_role_nowdir(&mut self, role_id: f64) -> f64 {
        self.scene
            .as_ref()
            .map_or(0., |s| s.get_role_dir(role_id as i32) as f64)
    }

    fn get_role_changedir(&mut self, role_id: f64, target_role_id: f64) -> f64 {
        self.scene.as_ref().map_or(0., |s| {
            s.angle_between_roles(role_id as i32, target_role_id as i32) as f64
        })
    }

    fn set_role_watch_role(&mut self, role_id: f64, target_role_id: f64, _mode: f64) {
        if let Some(scene) = self.scene.as_mut() {
            scene.set_role_watch_role(role_id as i32, target_role_id as i32);
        }
    }

    fn set_role_watch_move(&mut self, _role_id: f64, _mode: f64) {}

    fn set_role_watch_back(&mut self, _role_id: f64) {}

    fn use_role_weapon(&mut self, _role_id: f64, _enabled: f64) {}

    fn set_role_weapon(&mut self, role_id: f64, weapon_id: f64) {
        self.role_weapons.insert(role_id as i32, weapon_id as i32);
    }

    fn get_role_weapon(&mut self, role_id: f64) -> i32 {
        self.role_weapons
            .get(&(role_id as i32))
            .copied()
            .unwrap_or(0)
    }

    fn is_role_weapon(&mut self, role_id: f64) -> i32 {
        self.role_weapons
            .get(&(role_id as i32))
            .is_some_and(|&w| w > 0) as i32
    }

    fn hide_trap(&mut self, trap_id: f64, visible: f64) {
        if let Some(scene) = self.scene.as_mut() {
            scene.hide_trap(trap_id as i32, visible != 0.);
        }
    }

    fn set_trap_pos(&mut self, trap_id: f64, x: f64, y: f64, z: f64) {
        if let Some(scene) = self.scene.as_mut() {
            scene.set_trap_pos(trap_id as i32, Vec3::new(x as f32, y as f32, z as f32));
        }
    }

    fn get_trap_pos_vec(&self, trap_id: i32) -> Vec3 {
        self.scene
            .as_ref()
            .map_or(Vec3::new(0., 0., 0.), |s| s.get_trap_pos(trap_id))
    }

    fn set_trap_dir(&mut self, trap_id: f64, dir: f64, _isslow: f64) {
        if let Some(scene) = self.scene.as_mut() {
            scene.set_trap_dir(trap_id as i32, dir as f32);
        }
    }

    fn set_trap_motion(&mut self, trap_id: f64, motion_id: f64) {
        if let Some(scene) = self.scene.as_mut() {
            scene.set_trap_motion(trap_id as i32, motion_id as i32);
        }
    }

    fn is_trap_motion(&mut self, _trap_id: f64) -> i32 {
        0
    }

    fn get_trap_changedir(&mut self, role_id: f64, trap_id: f64) -> f64 {
        self.scene.as_ref().map_or(0., |s| {
            s.angle_role_to_trap(role_id as i32, trap_id as i32) as f64
        })
    }

    fn add_fight_team(&mut self, role_id: f64) {
        let id = role_id as i32;
        if !self.fight_team.contains(&id) {
            self.fight_team.push(id);
        }
    }

    fn move_fight_team(&mut self, role_id: f64) {
        let id = role_id as i32;
        self.fight_team.retain(|&r| r != id);
    }

    fn isin_fight_team(&mut self, role_id: f64) -> i32 {
        self.fight_team.contains(&(role_id as i32)) as i32
    }

    fn additem(&mut self, item_id: f64, count: f64) {
        let id = item_id as i32;
        let delta = (count as i32).max(0);
        *self.inventory.entry(id).or_insert(0) += delta;
    }

    fn deleteitem(&mut self, item_id: f64, count: f64) {
        let id = item_id as i32;
        let delta = (count as i32).max(0);
        if let Some(entry) = self.inventory.get_mut(&id) {
            *entry = (*entry - delta).max(0);
        }
    }

    fn checkitem(&mut self, item_id: f64) -> i32 {
        self.inventory.get(&(item_id as i32)).copied().unwrap_or(0)
    }

    fn item_name_big5(&self, item_id: i32) -> CString {
        let name = format!("Item#{item_id}");
        CString::new(name).unwrap_or_default()
    }

    fn scene_music(&mut self, music_id: f64, f2: f64, f3: f64, f4: f64) {
        self.story_music(music_id, f2, f3, f4, 0., 0.);
    }

    fn story_fadetime(&mut self, time: f64) {
        self.story_fade_time = time as f32;
    }

    fn random(&mut self, bound: f64) -> i32 {
        let n = bound as i32;
        if n <= 0 {
            return 0;
        }
        // Simple deterministic xorshift64* PRNG for script ambient variety.
        let mut x = self.rng_state;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.rng_state = x;
        let r = x.wrapping_mul(0x2545_F491_4F6C_DD1D);
        (r % n as u64) as i32
    }

    fn restore_team(&mut self) {}

    fn restore_passion(&mut self) {}

    fn set_fightmode(&mut self, _a: f64, _b: f64) {}

    fn call_fight(&mut self, battle_id: f64) {
        log::warn!(
            "call_fight({}) skipped (combat not yet implemented)",
            battle_id as i32
        );
    }

    fn npcmsg(&mut self, _role_id: f64, name: *const c_char, text: *const c_char) {
        self.talkmsg(name, text);
    }

    fn showmsg(&mut self, text: *const c_char) {
        let text = strip_swd_tags(&decode_big5(text));
        self.talk_msg = Some(TalkMsg {
            name: String::new(),
            text,
        });
    }

    fn mapmsg(&mut self, map_id: f64, _mode: f64) {
        log::info!("mapmsg(map_id={})", map_id as i32);
    }

    fn selmsg(&mut self, _count: f64, prompt: *const c_char) {
        let prompt = strip_swd_tags(&decode_big5(prompt));
        self.select_msg = Some(SelectMsg {
            prompt,
            choices: Vec::new(),
            selected: 0,
        });
    }

    fn setselect(&mut self, answer_id: f64, label: *const c_char) {
        let label = strip_swd_tags(&decode_big5(label));
        let sel = self.select_msg.get_or_insert_with(|| SelectMsg {
            prompt: String::new(),
            choices: Vec::new(),
            selected: 0,
        });
        sel.choices.push((answer_id as i32, label));
    }

    fn getselectanwser(&mut self) -> i32 {
        self.last_select_answer
    }

    fn get_mainrole(&mut self) -> i32 {
        self.main_role_id
    }

    fn role_name_big5(&self, role_id: i32) -> CString {
        let name = self
            .asset_loader
            .load_role_name(role_id)
            .unwrap_or_default();
        let bytes = encoding::all::BIG5_2003
            .encode(&name, encoding::EncoderTrap::Ignore)
            .unwrap_or_default();
        CString::new(bytes).unwrap_or_default()
    }

    fn missionmsg(&mut self, mission_id: f64, _mode: f64) {
        let id = mission_id as i32;
        let text = self
            .asset_loader
            .load_mission_text(id)
            .unwrap_or_else(|| format!("Mission #{id}"));
        self.mission_msg = Some(text);
    }

    fn play_sound(&mut self, sound_id: f64, _volume: f64) {
        let sound_id = sound_id as i32;
        let data = self.asset_loader.load_sound(sound_id);
        match data {
            Ok(data) => {
                let mut source = self.audio_engine.create_source();
                source.set_data(data, Codec::Mp3);
                source.play(false);

                self.sound_sources.insert(sound_id, RefCell::new(source));
            }
            Err(_) => return,
        }
    }

    fn stop_sound(&mut self, sound_id: f64) {
        let sound_id = sound_id as i32;
        self.sound_sources
            .remove(&sound_id)
            .map(|source| source.borrow_mut().stop());
    }

    fn storymsg(&mut self, text: *const c_char) {
        let text = strip_swd_tags(&decode_big5(text));
        let [width, height] = self.ui.ui().io().display_size;

        self.story_msg = Some(StoryMsg {
            text,
            position: [width / 2. - 300., height / 2. - 200.],
        });
    }

    fn talkmsg(&mut self, name: *const c_char, text: *const c_char) {
        let name = strip_swd_tags(&decode_big5(name));
        let text = strip_swd_tags(&decode_big5(text));

        self.talk_msg = Some(TalkMsg { name, text });
    }

    fn storymsgpos(&mut self, text: *const c_char, x: f64, y: f64) {
        let text = strip_swd_tags(&decode_big5(text));
        let (start, size) = calc_43_box(self.ui.ui());
        let x = x as f32 / 960. * size[0];
        let y = y as f32 / 720. * size[1];

        self.story_msg = Some(StoryMsg {
            text,
            position: [x + start[0], y + start[1]],
        });
    }

    fn openstorypic(&mut self, pic_id: f64) {
        let data = self.asset_loader.load_story_pic(pic_id as i32);
        match data {
            Ok(sprite) => {
                self.story_pic = Some(sprite);
            }
            Err(e) => log::error!("openstorypic: {:?}", e),
        }
    }

    fn closestorypic(&mut self) {
        self.story_pic = None;
    }

    /// Show a character introduction name-card at `(x, y)`.
    ///
    /// `pic_id` indexes the same global ATP resource table
    /// `openstorypic` uses (id 9002 -> `intro001` ->
    /// `/Texture/Texture/intro001.png`); the SWDHC scripts call this
    /// right after `dark_out`, just before the character's first
    /// `talkinfo` line. `x` / `y` are in the game's 960x720 design
    /// space, same as `storymsgpos`.
    fn intromsg(&mut self, pic_id: f64, x: f64, y: f64) {
        match self.asset_loader.load_story_pic(pic_id as i32) {
            Ok(sprite) => {
                self.intro_pic = Some(IntroPic {
                    sprite,
                    position: [x as f32, y as f32],
                })
            }
            Err(e) => log::error!("intromsg: {:?}", e),
        }
    }

    fn set_camera_src_pos(&mut self, x: f64, y: f64, z: f64) {
        if let Some(scene) = self.scene.as_mut() {
            scene.set_camera_lookat(x as f32, y as f32, z as f32);
        }
    }

    fn set_camera_pos(&mut self, x: f64, y: f64, z: f64) {
        // `camerainfo` passes `(0, 0, 0)` when using orbit mode (`set_view_camera`).
        if x == 0. && y == 0. && z == 0. {
            return;
        }
        if let Some(scene) = self.scene.as_mut() {
            scene.set_camera_pos(x as f32, y as f32, z as f32);
        }
    }

    fn chang_camera_view(&mut self, dx: f64, dy: f64, dis: f64, time: f64) {
        if let Some(scene) = self.scene.as_mut() {
            scene.start_camera_view(dx as f32, dy as f32, dis as f32, time as f32);
        }
    }

    fn chang_camera_rot(&mut self, dx: f64, dy: f64, speed: f64) {
        if let Some(scene) = self.scene.as_mut() {
            scene.start_camera_rot(dx as f32, dy as f32, speed as f32);
        }
    }

    fn set_role_face_motion(&mut self, _role: f64, _face_motion: f64) {}

    fn play_movie(&mut self, id: f64) {
        let reader = self.asset_loader.load_movie_data(id as u32);
        match reader {
            Ok(reader) => {
                self.video_player.play(
                    self.component_factory.clone(),
                    self.audio_engine.clone(),
                    reader,
                    radiance::video::Codec::Bik,
                    false,
                );
            }
            Err(e) => log::error!("play_movie: {:?}", e),
        }
    }

    fn is_play_movie(&mut self) -> f64 {
        (self.video_player.get_state() == radiance::video::VideoStreamState::Playing) as u32 as f64
    }

    fn anykey(&mut self) -> i32 {
        (self.anykey_down || self.anykey_down()) as i32
    }
}

macro_rules! def_func {
    ($vm: ident, $fn_name: ident $(, [$state: ident])? $(, $param_names: ident : $param_types: ident)* $(-> $ret_type: ident)?) => {
        paste::paste! {
            extern "C" fn $fn_name(state: *mut lua_State) -> i32 {
                unsafe {
                    let v = lua50_32_sys::lua_touserdata(state, lua50_32_sys::LUA_GLOBALSINDEX - 1);

                    let context = &*(v as *const RefCell<SWD5Context>);
                    $(let $state = state;)?
                    $(let $param_names = lua50_32_sys::[<lua_to $param_types>](state, 1);lua50_32_sys::lua_remove(state, 1);)*

                    let mut context = context.borrow_mut();
                    let _ret = context.$fn_name(
                        $($state,)?
                        $($param_names),*
                    );

                    $(lua50_32_sys::[<lua_push $ret_type>](state, _ret.into());)?

                    let _log_str = format!(concat!("{}(", $(concat!("{", stringify!($param_names), ":?},"), )* ")"),
                        stringify!($fn_name),
                        $($param_names=$param_names),*);

                    $(stringify!($ret_type); let _log_str = format!("{} -> {}", _log_str, _ret);)?

                    if stringify!($fn_name) != "anykey" {
                        log::warn!("{}", _log_str);
                    }
                }

                let _ret = 0;
                $(stringify!($ret_type); let _ret = 1;)?

                _ret
            }

            $vm.register(stringify!($fn_name), Some($fn_name));
        }
    };
}

pub fn create_lua_vm(
    asset_loader: &Rc<AssetLoader>,
    context: Rc<RefCell<SWD5Context>>,
) -> anyhow::Result<Lua5032Vm<SWD5Context>> {
    let script = asset_loader.load_main_script()?;
    let vm = Lua5032Vm::new(script, "initiatelua", context)?;

    def_func!(vm, isfon, f: number -> number);
    def_func!(vm, fon, f: number);
    def_func!(vm, foff, f: number);
    def_func!(vm, lock_player, f: number);
    def_func!(vm, dark, speed: number);
    def_func!(vm, undark, speed: number);
    vm.register("sleep", Some(sleep));
    def_func!(vm, chang_map, map: number, x: number, y: number, z: number);
    def_func!(vm, iscamera_run -> number);
    def_func!(vm, camera_mode, f: number);
    def_func!(vm, story_music_off, f1: number, f2: number);
    def_func!(vm, story_music, music_id: number, f2: number, f3: number, f4: number, f5: number, f6: number);
    def_func!(vm, chang_role_map, role_id: number, map_id: number, x: number, y: number, z: number);
    def_func!(vm, set_motion, role_id: number, motion_id: number);
    def_func!(vm, isrole_motion, role_id: number -> number);
    def_func!(vm, set_walks, role_id: number, speed: number);
    def_func!(vm, hide_role, role_id: number, visible: number);
    vm.register("set_dir", Some(set_dir_lua));
    def_func!(vm, isrole_rot, role_id: number -> number);
    def_func!(vm, role_goto, role_id: number, x: number, y: number, z: number, mode: number);
    def_func!(vm, isrole_goto, role_id: number -> number);
    def_func!(vm, stop_role_goto, role_id: number);
    def_func!(vm, set_role_pos, role_id: number, x: number, y: number, z: number);
    vm.register("get_role_pos", Some(get_role_pos_lua));
    def_func!(vm, get_role_nowdir, role_id: number -> number);
    def_func!(vm, get_role_changedir, role_id: number, target_role_id: number -> number);
    vm.register("set_role_watch_role", Some(set_role_watch_role_lua));
    def_func!(vm, set_role_watch_move, role_id: number, mode: number);
    def_func!(vm, set_role_watch_back, role_id: number);
    def_func!(vm, use_role_weapon, role_id: number, enabled: number);
    def_func!(vm, set_role_weapon, role_id: number, weapon_id: number);
    def_func!(vm, get_role_weapon, role_id: number -> number);
    def_func!(vm, is_role_weapon, role_id: number -> number);
    def_func!(vm, hide_trap, trap_id: number, visible: number);
    def_func!(vm, set_trap_pos, trap_id: number, x: number, y: number, z: number);
    vm.register("get_trap_pos", Some(get_trap_pos_lua));
    def_func!(vm, set_trap_dir, trap_id: number, dir: number, isslow: number);
    def_func!(vm, set_trap_motion, trap_id: number, motion_id: number);
    def_func!(vm, is_trap_motion, trap_id: number -> number);
    def_func!(vm, get_trap_changedir, role_id: number, trap_id: number -> number);
    def_func!(vm, add_fight_team, role_id: number);
    def_func!(vm, move_fight_team, role_id: number);
    def_func!(vm, isin_fight_team, role_id: number -> number);
    def_func!(vm, additem, item_id: number, count: number);
    def_func!(vm, deleteitem, item_id: number, count: number);
    def_func!(vm, checkitem, item_id: number -> number);
    vm.register("get_item_name", Some(get_item_name_lua));
    def_func!(vm, scene_music, music_id: number, f2: number, f3: number, f4: number);
    def_func!(vm, story_fadetime, time: number);
    def_func!(vm, random, bound: number -> number);
    def_func!(vm, restore_team);
    def_func!(vm, restore_passion);
    def_func!(vm, set_fightmode, a: number, b: number);
    def_func!(vm, call_fight, battle_id: number);
    def_func!(vm, npcmsg, role_id: number, name: string, text: string);
    def_func!(vm, showmsg, text: string);
    def_func!(vm, mapmsg, map_id: number, mode: number);
    def_func!(vm, selmsg, count: number, prompt: string);
    def_func!(vm, setselect, answer_id: number, label: string);
    def_func!(vm, getselectanwser -> number);
    def_func!(vm, get_mainrole -> number);
    vm.register("get_rolename", Some(get_rolename));
    def_func!(vm, play_sound, sound_id: number, volume: number);
    def_func!(vm, storymsg, text: string);
    def_func!(vm, storymsgpos, text: string, x: number, y: number);
    def_func!(vm, talkmsg, name: string, text: string);
    def_func!(vm, missionmsg, mission_id: number, mode: number);
    def_func!(vm, anykey -> number);
    def_func!(vm, openstorypic, pic_id: number);
    def_func!(vm, intromsg, pic_id: number, x: number, y: number);
    def_func!(vm, stop_sound, sound_id: number);
    def_func!(vm, closestorypic);
    def_func!(vm, play_movie, id: number);
    def_func!(vm, is_play_movie -> number);
    def_func!(vm, set_camera_src_pos, x: number, y: number, z: number);
    def_func!(vm, set_camera_pos, x: number, y: number, z: number);
    def_func!(vm, chang_camera_view, dx: number, dy: number, dis: number, time: number);
    def_func!(vm, chang_camera_rot, dx: number, dy: number, speed: number);
    def_func!(vm, set_role_face_motion, role: number, face_motion: number);

    Ok(vm)
}

/// Names registered into the Lua global table by [`create_lua_vm`],
/// plus the Lua 5.0 standard-library entries opened by
/// [`Lua5032Vm::new`]. `/v1/script/globals` filters these out so the
/// response carries only the game's own plot state.
///
/// Keep in sync with the `def_func!` / `vm.register` calls above.
pub const RESERVED_GLOBAL_NAMES: &[&str] = &[
    // Host functions registered by `create_lua_vm`.
    "isfon",
    "fon",
    "foff",
    "lock_player",
    "dark",
    "undark",
    "sleep",
    "chang_map",
    "iscamera_run",
    "camera_mode",
    "story_music_off",
    "story_music",
    "chang_role_map",
    "set_motion",
    "isrole_motion",
    "set_walks",
    "hide_role",
    "set_dir",
    "isrole_rot",
    "role_goto",
    "isrole_goto",
    "stop_role_goto",
    "set_role_pos",
    "get_role_pos",
    "get_role_nowdir",
    "get_role_changedir",
    "set_role_watch_role",
    "set_role_watch_move",
    "set_role_watch_back",
    "use_role_weapon",
    "set_role_weapon",
    "get_role_weapon",
    "is_role_weapon",
    "hide_trap",
    "set_trap_pos",
    "get_trap_pos",
    "set_trap_dir",
    "set_trap_motion",
    "is_trap_motion",
    "get_trap_changedir",
    "add_fight_team",
    "move_fight_team",
    "isin_fight_team",
    "additem",
    "deleteitem",
    "checkitem",
    "get_item_name",
    "scene_music",
    "story_fadetime",
    "random",
    "restore_team",
    "restore_passion",
    "set_fightmode",
    "call_fight",
    "npcmsg",
    "showmsg",
    "mapmsg",
    "selmsg",
    "setselect",
    "getselectanwser",
    "get_mainrole",
    "get_rolename",
    "play_sound",
    "storymsg",
    "storymsgpos",
    "talkmsg",
    "missionmsg",
    "anykey",
    "openstorypic",
    "intromsg",
    "stop_sound",
    "closestorypic",
    "play_movie",
    "is_play_movie",
    "set_camera_src_pos",
    "set_camera_pos",
    "chang_camera_view",
    "chang_camera_rot",
    "set_role_face_motion",
    // Lua 5.0 stdlib (base / table / io / string / math / debug / loadlib).
    "_G",
    "_LOADED",
    "_REQUIREDNAME",
    "_TRACEBACK",
    "_VERSION",
    "LUA_PATH",
    "assert",
    "collectgarbage",
    "coroutine",
    "debug",
    "dofile",
    "error",
    "gcinfo",
    "getfenv",
    "getmetatable",
    "io",
    "ipairs",
    "loadfile",
    "loadlib",
    "loadstring",
    "math",
    "newproxy",
    "next",
    "os",
    "pairs",
    "pcall",
    "print",
    "rawequal",
    "rawget",
    "rawset",
    "require",
    "select",
    "setfenv",
    "setmetatable",
    "string",
    "table",
    "tonumber",
    "tostring",
    "type",
    "unpack",
    "xpcall",
];

extern "C" fn sleep(state: *mut lua_State) -> i32 {
    unsafe {
        let delay = lua50_32_sys::lua_tonumber(state, 1);
        lua50_32_sys::lua_remove(state, 1);
        lua50_32_sys::lua_pushnumber(state, delay);
        lua50_32_sys::lua_yield(state, 1)
    }
}

extern "C" fn get_rolename(state: *mut lua_State) -> i32 {
    unsafe {
        let v = lua50_32_sys::lua_touserdata(state, lua50_32_sys::LUA_GLOBALSINDEX - 1);
        let context = &*(v as *const RefCell<SWD5Context>);
        let role_id = lua50_32_sys::lua_tonumber(state, 1) as i32;
        lua50_32_sys::lua_remove(state, 1);
        let name = context.borrow().role_name_big5(role_id);
        lua50_32_sys::lua_pushstring(state, name.as_ptr());
        log::warn!("get_rolename({}) -> {:?}", role_id, name);
    }
    1
}

extern "C" fn set_dir_lua(state: *mut lua_State) -> i32 {
    unsafe {
        let v = lua50_32_sys::lua_touserdata(state, lua50_32_sys::LUA_GLOBALSINDEX - 1);
        let context = &*(v as *const RefCell<SWD5Context>);
        let nargs = lua50_32_sys::lua_gettop(state);
        let role_id = lua50_32_sys::lua_tonumber(state, 1);
        let dir = lua50_32_sys::lua_tonumber(state, 2);
        let isslow = if nargs >= 3 {
            lua50_32_sys::lua_tonumber(state, 3)
        } else {
            0.
        };
        lua50_32_sys::lua_settop(state, 0);
        context.borrow_mut().set_dir(role_id, dir, isslow);
    }
    0
}

extern "C" fn set_role_watch_role_lua(state: *mut lua_State) -> i32 {
    unsafe {
        let v = lua50_32_sys::lua_touserdata(state, lua50_32_sys::LUA_GLOBALSINDEX - 1);
        let context = &*(v as *const RefCell<SWD5Context>);
        let nargs = lua50_32_sys::lua_gettop(state);
        let role_id = lua50_32_sys::lua_tonumber(state, 1);
        let target_id = lua50_32_sys::lua_tonumber(state, 2);
        let mode = if nargs >= 3 {
            lua50_32_sys::lua_tonumber(state, 3)
        } else {
            0.
        };
        lua50_32_sys::lua_settop(state, 0);
        context
            .borrow_mut()
            .set_role_watch_role(role_id, target_id, mode);
    }
    0
}

extern "C" fn get_role_pos_lua(state: *mut lua_State) -> i32 {
    unsafe {
        let v = lua50_32_sys::lua_touserdata(state, lua50_32_sys::LUA_GLOBALSINDEX - 1);
        let context = &*(v as *const RefCell<SWD5Context>);
        let role_id = lua50_32_sys::lua_tonumber(state, 1) as i32;
        lua50_32_sys::lua_settop(state, 0);
        let pos = context.borrow().get_role_pos_vec(role_id);
        lua50_32_sys::lua_pushnumber(state, pos.x as f64);
        lua50_32_sys::lua_pushnumber(state, pos.y as f64);
        lua50_32_sys::lua_pushnumber(state, pos.z as f64);
    }
    3
}

extern "C" fn get_trap_pos_lua(state: *mut lua_State) -> i32 {
    unsafe {
        let v = lua50_32_sys::lua_touserdata(state, lua50_32_sys::LUA_GLOBALSINDEX - 1);
        let context = &*(v as *const RefCell<SWD5Context>);
        let trap_id = lua50_32_sys::lua_tonumber(state, 1) as i32;
        lua50_32_sys::lua_settop(state, 0);
        let pos = context.borrow().get_trap_pos_vec(trap_id);
        lua50_32_sys::lua_pushnumber(state, pos.x as f64);
        lua50_32_sys::lua_pushnumber(state, pos.y as f64);
        lua50_32_sys::lua_pushnumber(state, pos.z as f64);
    }
    3
}

extern "C" fn get_item_name_lua(state: *mut lua_State) -> i32 {
    unsafe {
        let v = lua50_32_sys::lua_touserdata(state, lua50_32_sys::LUA_GLOBALSINDEX - 1);
        let context = &*(v as *const RefCell<SWD5Context>);
        let item_id = lua50_32_sys::lua_tonumber(state, 1) as i32;
        lua50_32_sys::lua_settop(state, 0);
        let name = context.borrow().item_name_big5(item_id);
        lua50_32_sys::lua_pushstring(state, name.as_ptr());
    }
    1
}

/// Rejection message for a `/v1/script/eval` call naming a function
/// outside [`SWD5Context::EVAL_ALLOW_LIST`].
pub(crate) fn eval_rejection_message(function: &str) -> String {
    format!(
        "'{function}' is not in the SWD5 script_eval allow-list ({})",
        SWD5Context::EVAL_ALLOW_LIST.join(", ")
    )
}

fn decode_big5(s: *const c_char) -> String {
    let str = unsafe { std::ffi::CStr::from_ptr(s) };
    let str = encoding::all::BIG5_2003.decode(str.to_bytes(), DecoderTrap::Ignore);
    match str {
        Ok(str) => str,
        Err(str) => format!("{:?}", str),
    }
}

struct StoryMsg {
    text: String,
    position: [f32; 2],
}

/// A `intromsg` character name-card: an `interface\CharIntro\introNNN`
/// sprite resolved through the shared ATP resource index, plus the
/// script-supplied position in the game's 960x720 design space.
struct IntroPic {
    sprite: Sprite,
    /// Top-left corner, in 960x720 design-space units.
    position: [f32; 2],
}

struct TalkMsg {
    /// Speaker name parsed from the script. Drawn in the message box
    /// and surfaced to the agent snapshot as `dialog.avatar`.
    name: String,
    text: String,
}

struct SelectMsg {
    prompt: String,
    choices: Vec<(i32, String)>,
    selected: usize,
}

fn calc_43_box(ui: &imgui::Ui) -> ([f32; 2], [f32; 2]) {
    let [width, height] = ui.io().display_size;

    let start = if width > height {
        let x = (width - height * 4. / 3.) / 2.;
        [x, 0.]
    } else {
        let y = (height - width * 3. / 4.) / 2.;
        [0., y]
    };

    let size = if width > height {
        [height * 4. / 3., height]
    } else {
        [width, width * 3. / 4.]
    };

    (start, size)
}
