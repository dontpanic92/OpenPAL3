use std::{cell::RefCell, ffi::CString, os::raw::c_char};

use fileformats::swd5::mapsdat::MapMusic;
use radiance::{audio::Codec, math::Vec3};

use super::super::prompt_text::{StoryPosition, plain_text};
use super::super::scene::Swd5Scene;
use super::SWD5Context;
use super::ui::{
    BIG_MAP_AREA_COUNT, BIG_MAP_DEST_PENDING, BigMapState, IntroPic, SelectMsg, StoryMsg, TalkMsg,
    decode_big5,
};

fn swd5_camera_seconds(milliseconds: f64) -> f32 {
    (milliseconds.max(0.) / 1000.) as f32
}

impl SWD5Context {
    pub(super) fn isfon(&mut self, f: f64) -> i32 {
        self.flags.contains(&(f as i32)) as i32
    }

    pub(super) fn fon(&mut self, f: f64) {
        self.flags.insert(f as i32);
    }

    pub(super) fn foff(&mut self, f: f64) {
        self.flags.remove(&(f as i32));
    }

    pub(super) fn lock_player(&mut self, f: f64) {
        self.player_locked = f != 0.;
    }

    pub(super) fn isopenmainmenu(&mut self, allowed: f64) {
        self.main_menu_allowed = allowed != 0.;
    }

    pub(super) fn dark(&mut self, speed: f64) {
        self.screen_fade
            .start(self.asset_loader.game(), true, speed);
    }

    pub(super) fn undark(&mut self, speed: f64) {
        self.screen_fade
            .start(self.asset_loader.game(), false, speed);
    }

    pub(super) fn chang_map(&mut self, map_id: f64, x: f64, y: f64, z: f64) {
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
                scene.spawn_or_move_role(&self.asset_loader, self.main_role_id, player_pos);
                self.role_locations
                    .insert(self.main_role_id, (map_id, player_pos));
                self.apply_field_placements(&mut scene, map_id);

                self.scene_manager.pop_scene();
                self.scene_manager.push_scene(scene.scene.clone());

                self.scene = Some(scene);
                self.current_map_id = map_id;
                self.enter_map_music(map_id);
            }
            Err(e) => log::error!("chang_map {}: {:?}", map_id, e),
        }
    }

    pub(super) fn iscamera_run(&mut self) -> i32 {
        self.scene
            .as_ref()
            .map_or(0, |s| s.is_camera_running() as i32)
    }

    pub(super) fn camera_mode(&mut self, mode: f64) {
        self.camera_mode = mode as i32;
    }

    pub(super) fn stop_bgm(&mut self) {
        self.music.reset();
    }

    pub(super) fn story_music_off(&mut self, story_only: f64, fade: f64) {
        self.music.story_off(story_only != 0., fade != 0.);
    }

    pub(super) fn scene_music_off(&mut self, fade: f64) {
        self.music.scene_off(fade != 0.);
    }

    pub(super) fn story_music(
        &mut self,
        music_id: f64,
        plays: f64,
        _f3: f64,
        _f4: f64,
        _f5: f64,
        fade_on_map_change: f64,
    ) {
        let id = music_id as i32;
        if id > 0 {
            self.music.play_story(
                &self.asset_loader,
                id,
                plays as u32,
                fade_on_map_change != 0.,
                self.system_ui.music_volume(),
            );
        }
    }

    pub(super) fn play_bgm(&mut self, id: i32, plays: u32) {
        self.music.play_story(
            &self.asset_loader,
            id,
            plays,
            false,
            self.system_ui.music_volume(),
        );
    }

    pub(super) fn chang_role_map(&mut self, role_id: f64, map_id: f64, x: f64, y: f64, z: f64) {
        let role_id = role_id as i32;
        let map_id = map_id as i32;
        let pos = Vec3::new(x as f32, y as f32, z as f32);
        self.role_locations.insert(role_id, (map_id, pos));
        if let Some(scene) = self.scene.as_mut() {
            if map_id == self.current_map_id {
                scene.place_field_object(&self.asset_loader, role_id, pos);
            } else {
                scene.remove_field_trap(role_id);
            }
        }
    }

    pub(super) fn apply_field_placements(&self, scene: &mut Swd5Scene, map_id: i32) {
        for (&id, &(destination, pos)) in &self.role_locations {
            if id == self.main_role_id {
                continue;
            }
            if destination == map_id {
                scene.place_field_object(&self.asset_loader, id, pos);
            } else {
                scene.remove_field_trap(id);
            }
        }
    }

    pub(super) fn set_motion(&mut self, role_id: f64, motion_id: f64) {
        if let Some(scene) = self.scene.as_mut() {
            scene.set_role_motion(&self.asset_loader, role_id as i32, motion_id as i32);
        }
    }

    pub(super) fn isrole_motion(&mut self, role_id: f64) -> i32 {
        self.scene
            .as_ref()
            .map_or(0, |s| s.is_role_motion_playing(role_id as i32) as i32)
    }

    pub(super) fn set_walks(&mut self, role_id: f64, speed: f64) {
        if let Some(scene) = self.scene.as_mut() {
            scene.set_role_move_rate(role_id as i32, speed as i64 as i32);
        }
    }

    pub(super) fn hide_role(&mut self, role_id: f64, visible: f64) {
        if let Some(scene) = self.scene.as_mut() {
            scene.set_role_visible(role_id as i32, visible != 0.);
        }
    }

    pub(super) fn set_dir(&mut self, role_id: f64, dir: f64, isslow: f64) {
        if let Some(scene) = self.scene.as_mut() {
            scene.set_role_dir(role_id as i32, dir as f32, isslow != 0.);
        }
    }

    pub(super) fn isrole_rot(&mut self, role_id: f64) -> i32 {
        self.scene
            .as_ref()
            .map_or(0, |s| s.is_role_rotating(role_id as i32) as i32)
    }

    pub(super) fn role_goto(&mut self, role_id: f64, x: f64, y: f64, z: f64, mode: f64) {
        let role_id = role_id as i32;
        let target = Vec3::new(x as f32, y as f32, z as f32);
        self.role_locations
            .insert(role_id, (self.current_map_id, target));
        if let Some(scene) = self.scene.as_mut() {
            scene.role_goto(
                role_id,
                target,
                mode as i64 as i32 == 0 && role_id != self.main_role_id,
            );
        }
    }

    pub(super) fn isrole_goto(&mut self, role_id: f64) -> i32 {
        self.scene
            .as_ref()
            .map_or(0, |s| s.is_role_moving(role_id as i32) as i32)
    }

    pub(super) fn stop_role_goto(&mut self, role_id: f64) {
        if let Some(scene) = self.scene.as_mut() {
            scene.stop_role_goto(&self.asset_loader, role_id as i32);
        }
    }

    pub(super) fn set_role_pos(&mut self, role_id: f64, x: f64, y: f64, z: f64) {
        let role_id = role_id as i32;
        let pos = Vec3::new(x as f32, y as f32, z as f32);
        self.role_locations
            .insert(role_id, (self.current_map_id, pos));
        if let Some(scene) = self.scene.as_mut() {
            scene.set_role_pos(role_id, pos);
        }
    }

    pub(super) fn get_role_pos_vec(&self, role_id: i32) -> Vec3 {
        if let Some(pos) = self.scene.as_ref().and_then(|s| s.get_role_pos(role_id)) {
            return pos;
        }
        self.role_locations
            .get(&role_id)
            .map_or(Vec3::new(0., 0., 0.), |(_, pos)| *pos)
    }

    pub(super) fn get_role_nowdir(&mut self, role_id: f64) -> f64 {
        self.scene
            .as_ref()
            .map_or(0., |s| s.get_role_dir(role_id as i32) as f64)
    }

    pub(super) fn get_role_changedir(&mut self, role_id: f64, target_role_id: f64) -> f64 {
        self.scene.as_ref().map_or(0., |s| {
            s.angle_between_roles(role_id as i32, target_role_id as i32) as f64
        })
    }

    pub(super) fn set_role_watch_role(&mut self, role_id: f64, target_role_id: f64, _mode: f64) {
        if let Some(scene) = self.scene.as_mut() {
            scene.set_role_watch_role(role_id as i32, target_role_id as i32);
        }
    }

    pub(super) fn set_role_watch_move(&mut self, role_id: f64, mode: f64) {
        if let Some(scene) = self.scene.as_mut() {
            scene.set_role_watch_move(self.asset_loader.game(), role_id as i32, mode as i32);
        }
    }

    pub(super) fn set_role_watch_back(&mut self, role_id: f64) {
        if let Some(scene) = self.scene.as_mut() {
            scene.set_role_watch_back(role_id as i32);
        }
    }

    pub(super) fn use_role_weapon(&mut self, role_id: f64, enabled: f64, hand: f64) {
        let secondary = self.asset_loader.game() == crate::GameType::SWDCF && hand != 0.;
        if let Some(scene) = self.scene.as_mut() {
            scene.use_role_weapon(role_id as i32, enabled != 0., secondary);
        }
    }

    pub(super) fn set_role_weapon(&mut self, role_id: f64, weapon_id: f64, hand: f64) {
        let (role_id, weapon_id) = (role_id as i32, weapon_id as i32);
        if weapon_id == 0 {
            return;
        }
        let secondary = self.asset_loader.game() == crate::GameType::SWDCF && hand != 0.;
        if !secondary {
            self.role_weapons.insert(role_id, weapon_id);
        }
        if let Some(scene) = self.scene.as_mut() {
            scene.set_role_weapon(&self.asset_loader, role_id, weapon_id, secondary);
        }
    }

    pub(super) fn get_role_weapon(&mut self, role_id: f64) -> i32 {
        self.role_weapons
            .get(&(role_id as i32))
            .copied()
            .unwrap_or(0)
    }

    pub(super) fn is_role_weapon(&mut self, role_id: f64) -> i32 {
        self.role_weapons
            .get(&(role_id as i32))
            .is_some_and(|&w| w > 0) as i32
    }

    pub(super) fn hide_trap(&mut self, trap_id: f64, flag: f64) {
        if let Some(scene) = self.scene.as_mut() {
            scene.set_trap_visible(trap_id as i32, flag == 0.);
        }
    }

    pub(super) fn set_trap_pos(&mut self, trap_id: f64, x: f64, y: f64, z: f64) {
        if let Some(scene) = self.scene.as_mut() {
            scene.set_trap_pos(trap_id as i32, Vec3::new(x as f32, y as f32, z as f32));
        }
    }

    pub(super) fn get_trap_pos_vec(&self, trap_id: i32) -> Vec3 {
        self.scene
            .as_ref()
            .map_or(Vec3::new(0., 0., 0.), |s| s.get_trap_pos(trap_id))
    }

    pub(super) fn set_trap_dir(&mut self, trap_id: f64, dir: f64, _isslow: f64) {
        if let Some(scene) = self.scene.as_mut() {
            scene.set_trap_dir(trap_id as i32, dir as i32 as f32);
        }
    }

    pub(super) fn set_trap_motion(&mut self, trap_id: f64, motion_id: f64) {
        if let Some(scene) = self.scene.as_ref() {
            scene.set_trap_motion(&self.asset_loader, trap_id as i32, motion_id as i32);
        }
    }

    pub(super) fn is_trap_motion(&mut self, trap_id: f64) -> i32 {
        i32::from(
            self.scene
                .as_ref()
                .is_some_and(|scene| scene.is_trap_motion(trap_id as i32)),
        )
    }

    pub(super) fn get_trap_changedir(&mut self, role_id: f64, trap_id: f64) -> f64 {
        self.scene.as_ref().map_or(0., |s| {
            s.angle_role_to_trap(self.asset_loader.game(), role_id as i32, trap_id as i32)
        })
    }

    pub(super) fn add_fight_team(&mut self, role_id: f64) {
        let id = role_id as i32;
        if !self.fight_team.contains(&id) {
            self.fight_team.push(id);
        }
    }

    pub(super) fn move_fight_team(&mut self, role_id: f64) {
        let id = role_id as i32;
        self.fight_team.retain(|&r| r != id);
    }

    pub(super) fn isin_fight_team(&mut self, role_id: f64) -> i32 {
        self.fight_team.contains(&(role_id as i32)) as i32
    }

    pub(super) fn additem(&mut self, item_id: f64, count: f64) {
        let id = item_id as i32;
        let delta = (count as i32).max(0);
        *self.inventory.entry(id).or_insert(0) += delta;
    }

    pub(super) fn deleteitem(&mut self, item_id: f64, count: f64) {
        let id = item_id as i32;
        let delta = (count as i32).max(0);
        if let Some(entry) = self.inventory.get_mut(&id) {
            *entry = (*entry - delta).max(0);
        }
    }

    pub(super) fn checkitem(&mut self, item_id: f64) -> i32 {
        self.inventory.get(&(item_id as i32)).copied().unwrap_or(0)
    }

    pub(super) fn item_name_big5(&self, item_id: i32) -> CString {
        let name = format!("Item#{item_id}");
        CString::new(name).unwrap_or_default()
    }

    pub(super) fn scene_music(&mut self, map_id: f64, first: f64, second: f64, mode: f64) {
        let map_id = map_id as u16;
        if self.asset_loader.map_name(i32::from(map_id)).is_some() {
            self.map_music_overrides.insert(
                map_id,
                MapMusic {
                    first: first as u16,
                    second: second as u16,
                    mode: mode as u16,
                },
            );
        }
    }

    pub(super) fn enter_map_music(&mut self, map_id: i32) {
        let music = u16::try_from(map_id).ok().and_then(|map_id| {
            self.map_music_overrides
                .get(&map_id)
                .copied()
                .or_else(|| self.asset_loader.map_music(map_id))
        });
        self.music.enter_map(music);
    }

    pub(super) fn story_fadetime(&mut self, time: f64) {
        self.story_fade_time = time as f32;
    }

    pub(super) fn random(&mut self, bound: f64) -> i32 {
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

    pub(super) fn restore_team(&mut self) {}

    pub(super) fn restore_passion(&mut self) {}

    pub(super) fn set_fightmode(&mut self, _a: f64, _b: f64) {}

    pub(super) fn call_fight(&mut self, battle_id: f64) {
        log::warn!(
            "call_fight({}) skipped (combat not yet implemented)",
            battle_id as i32
        );
    }

    pub(super) fn npcmsg(&mut self, _role_id: f64, name: *const c_char, text: *const c_char) {
        self.talkmsg(name, text);
    }

    pub(super) fn showmsg(&mut self, text: *const c_char) {
        let text = decode_big5(text);
        self.talk_msg = Some(TalkMsg {
            name: String::new(),
            text,
        });
    }

    pub(super) fn mapmsg(&mut self, map_id: f64, _mode: f64) {
        log::trace!("mapmsg({}) skipped (not implemented)", map_id as i32);
    }

    pub(super) fn selmsg(&mut self, _count: f64, prompt: *const c_char) {
        let prompt = plain_text(&decode_big5(prompt));
        self.select_msg = Some(SelectMsg {
            prompt,
            choices: Vec::new(),
            selected: 0,
        });
    }

    pub(super) fn setselect(&mut self, answer_id: f64, label: *const c_char) {
        let label = plain_text(&decode_big5(label));
        let sel = self.select_msg.get_or_insert_with(|| SelectMsg {
            prompt: String::new(),
            choices: Vec::new(),
            selected: 0,
        });
        sel.choices.push((answer_id as i32, label));
    }

    pub(super) fn getselectanwser(&mut self) -> i32 {
        self.last_select_answer
    }

    pub(super) fn get_mainrole(&mut self) -> i32 {
        self.main_role_id
    }

    pub(super) fn role_name_big5(&self, role_id: i32) -> CString {
        let name = self
            .asset_loader
            .load_role_name(role_id)
            .unwrap_or_default();
        let (cow, _, had_errors) = encoding_rs::BIG5.encode(&name);
        let bytes = if !had_errors {
            cow.into_owned()
        } else {
            let mut out = Vec::with_capacity(name.len());
            let mut buf = [0u8; 4];
            for ch in name.chars() {
                let (b, _, err) = encoding_rs::BIG5.encode(ch.encode_utf8(&mut buf));
                if !err {
                    out.extend_from_slice(&b);
                }
            }
            out
        };
        CString::new(bytes).unwrap_or_default()
    }

    pub(super) fn missionmsg(&mut self, mission_id: f64, _mode: f64) {
        let id = mission_id as i32;
        let text = self
            .asset_loader
            .load_mission_text(id)
            .unwrap_or_else(|| format!("Mission #{id}"));
        self.mission_msg = Some(text);
    }

    pub(super) fn play_sound(&mut self, sound_id: f64, _volume: f64) {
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

    pub(super) fn stop_sound(&mut self, sound_id: f64) {
        let sound_id = sound_id as i32;
        self.sound_sources
            .remove(&sound_id)
            .map(|source| source.borrow_mut().stop());
    }

    pub(super) fn storymsg(&mut self, text: *const c_char) {
        self.story_msg = Some(StoryMsg {
            text: decode_big5(text),
            position: StoryPosition::Default,
        });
    }

    pub(super) fn talkmsg(&mut self, name: *const c_char, text: *const c_char) {
        let name = decode_big5(name);
        let text = decode_big5(text);

        self.talk_msg = Some(TalkMsg { name, text });
    }

    pub(super) fn storymsgpos(&mut self, text: *const c_char, x: f64, y: f64) {
        self.story_msg = Some(StoryMsg {
            text: decode_big5(text),
            position: StoryPosition::Positioned([x.trunc() as f32, y.trunc() as f32]),
        });
    }

    pub(super) fn storymsganypos(&mut self, text: *const c_char, x: f64, y: f64) {
        self.story_msg = Some(StoryMsg {
            text: decode_big5(text),
            position: StoryPosition::Anywhere([x.trunc() as f32, y.trunc() as f32]),
        });
    }

    pub(super) fn openstorypic(&mut self, pic_id: f64) {
        let data = self.asset_loader.load_story_pic(pic_id as i32);
        match data {
            Ok(sprite) => {
                self.story_pic = Some(sprite);
            }
            Err(e) => log::error!("openstorypic: {:?}", e),
        }
    }

    pub(super) fn closestorypic(&mut self) {
        self.story_pic = None;
    }

    /// Show a character introduction name-card at `(x, y)`.
    ///
    /// `pic_id` indexes the same global ATP resource table
    /// `openstorypic` uses (id 9002 -> `intro001` ->
    /// `/Texture/Texture/intro001.png`); the SWDHC scripts call this
    /// right after `dark_out`, just before the character's first
    /// `talkinfo` line. `x` / `y` are in the game's 960x720 design
    /// space.
    pub(super) fn intromsg(&mut self, pic_id: f64, x: f64, y: f64) {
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

    pub(super) fn set_camera_src_pos(&mut self, x: f64, y: f64, z: f64) {
        if let Some(scene) = self.scene.as_mut() {
            scene.set_camera_lookat(x as f32, y as f32, z as f32);
        }
    }

    pub(super) fn set_camera_pos(&mut self, x: f64, y: f64, z: f64) {
        // `camerainfo` passes `(0, 0, 0)` when using orbit mode (`set_view_camera`).
        if x == 0. && y == 0. && z == 0. {
            return;
        }
        if let Some(scene) = self.scene.as_mut() {
            scene.set_camera_pos(x as f32, y as f32, z as f32);
        }
    }

    pub(super) fn chang_camera_view(&mut self, dx: f64, dy: f64, dis: f64, time: f64) {
        if let Some(scene) = self.scene.as_mut() {
            scene.start_camera_view(dx as f32, dy as f32, dis as f32, time.trunc() as f32);
        }
    }

    pub(super) fn chang_camera_pos(&mut self, x: f64, y: f64, z: f64, time: f64) {
        if let Some(scene) = self.scene.as_mut() {
            scene.start_camera_position(
                Vec3::new(x as f32, y as f32, z as f32),
                swd5_camera_seconds(time),
            );
        }
    }

    pub(super) fn camera_return(&mut self) {
        self.camera_mode = 0;
        if let Some(scene) = self.scene.as_mut()
            && let Some(position) = scene.get_role_pos(self.main_role_id)
        {
            (
                self.follow_cam_yaw,
                self.follow_cam_pitch,
                self.follow_cam_dist,
            ) = scene.camera_orbit();
            scene.set_follow_camera(
                position,
                self.follow_cam_yaw,
                self.follow_cam_pitch,
                self.follow_cam_dist,
            );
        }
    }

    pub(super) fn chang_camera_rot(&mut self, dx: f64, dy: f64, speed: f64) {
        if let Some(scene) = self.scene.as_mut() {
            scene.start_camera_rot(dx as f32, dy as f32, speed as f32);
        }
    }

    pub(super) fn set_role_face_motion(&mut self, role: f64, face_motion: f64) {
        if let Some(scene) = self.scene.as_mut() {
            scene.set_role_face_motion(&self.asset_loader, role as i32, face_motion as i32);
        }
    }

    pub(super) fn set_role_face(&mut self, role: f64, face: f64) {
        let role = role as i32;
        let face = face as i32;
        let result = self
            .scene
            .as_mut()
            .ok_or_else(|| anyhow::anyhow!("No scene is loaded"))
            .and_then(|scene| scene.set_role_face(&self.asset_loader, role, face));
        if let Err(error) = result {
            log::warn!("set_role_face({role}, {face}): {error:#}");
        }
    }

    pub(super) fn play_movie(&mut self, id: f64) {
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

    pub(super) fn is_play_movie(&mut self) -> f64 {
        (self.video_player.get_state() == radiance::video::VideoStreamState::Playing) as u32 as f64
    }

    pub(super) fn anykey(&mut self) -> i32 {
        if self.script_owns_dialog_dismissal() {
            let pressed = std::mem::take(&mut self.anykey_down);
            self.anykey_waiting = !pressed;
            if pressed {
                self.story_msg = None;
                self.talk_msg = None;
                self.intro_pic = None;
            }
            return pressed as i32;
        }
        let pressed = self.anykey_down || self.anykey_down();
        self.anykey_waiting = !pressed;
        pressed as i32
    }

    pub(super) fn resetkeypress(&mut self) {
        self.anykey_down = false;
    }

    pub(super) fn bigmap_open(&mut self, origin: f64, raw_slots: [f64; BIG_MAP_AREA_COUNT]) {
        let origin = origin as i32;
        let slots = super::normalize_bigmap_slots(origin, raw_slots);

        let bg_sprite = self.asset_loader.load_story_pic(9751).ok();
        let flag_sprite = self.asset_loader.load_story_pic(9753).ok();
        let name_sprites =
            std::array::from_fn(|i| self.asset_loader.load_story_pic(9765 + i as i32).ok());
        let selected = slots.iter().position(|&on| on).unwrap_or(0);

        self.big_map_dest = BIG_MAP_DEST_PENDING;
        self.big_map = Some(BigMapState {
            origin,
            slots,
            bg_sprite,
            flag_sprite,
            name_sprites,
            selected,
        });
    }

    pub(super) fn bigmap_close(&mut self) {
        self.big_map = None;
    }

    pub(super) fn bigmap_getdest(&mut self) -> i32 {
        self.big_map_dest
    }
}
