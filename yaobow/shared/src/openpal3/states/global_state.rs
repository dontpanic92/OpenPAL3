use std::{
    cell::{Ref, RefCell, RefMut},
    collections::HashMap,
    rc::Rc,
    sync::Arc,
};

use crate::openpal3::{
    asset_manager::AssetManager,
    audio_mix::{AudioChannel, Pal3AudioMix, mixed_source},
    combat::{
        audio_playback::CombatAudioBank,
        battle::BattleState,
        encounters::EncounterApproach,
        ending_group::{DefeatPresentation, DefeatStep, EndingEvent},
        ending_music::{EndingMusicState, EndingMusicStep, EndingMusicTask},
        ending_ui::EndingUiInput,
        lifecycle::{self, BattleId, BattleReturn, LifecycleError, StoryBattleLifecycle},
        settlement::{BattleSettlement, SettlementFailure},
        setup::generate_ordinary_enemy_slots,
    },
    scene::EncounterRoleOwner,
};

use super::persistent_state::PersistentState;
use common::store_ext::StoreExt2;
use radiance::{
    audio::{AudioEngine, AudioMemorySource, AudioSource, AudioSourceState, Codec as AudioCodec},
    rendering::VideoPlayer,
    video::Codec as VideoCodec,
};
use regex::Regex;

struct AdventureInput {
    enabled: bool,
    role_input_counter: Option<i32>,
}

impl AdventureInput {
    fn new(native_pal3: bool) -> Self {
        Self {
            enabled: true,
            role_input_counter: native_pal3.then_some(1),
        }
    }

    fn enabled(&self) -> bool {
        self.enabled && self.role_input_counter.is_none_or(|count| count > 0)
    }

    fn role_input(&mut self, value: i32) {
        if let Some(count) = &mut self.role_input_counter {
            *count = if value != 0 {
                count.wrapping_add(1)
            } else {
                count.wrapping_sub(1)
            };
            // RoleInput supersedes the legacy command override, not the
            // counter. EOF/movie/dialog releases must not reset that counter.
            self.enabled = true;
        } else {
            self.enabled = value != 0;
        }
    }
}

pub struct GlobalState {
    audio_engine: Rc<dyn AudioEngine>,
    persistent_state: Rc<RefCell<PersistentState>>,
    fop_state: FopState,
    adv_input: AdventureInput,
    role_controlled: i32,

    asset_mgr: Rc<AssetManager>,
    bgm_source: Box<dyn AudioMemorySource>,
    sound_sources: Vec<Rc<RefCell<Box<dyn AudioMemorySource>>>>,
    combat_audio: CombatAudioBank,
    ending_music: EndingMusicState,
    story_battle: StoryBattleLifecycle,
    encounter_owner: Option<(BattleId, EncounterRoleOwner)>,
    crt_rng_seed: u32,
    default_scene_bgm: HashMap<String, String>,
    default_combat_bgm: HashMap<String, String>,
    current_bgm: Option<String>,
    pre_combat_bgm: Option<String>,
    video_player: Box<VideoPlayer>,
    audio_mix: Arc<Pal3AudioMix>,
    #[cfg(not(vita))]
    rendering_engine: Option<Rc<RefCell<dyn radiance::rendering::RenderingEngine>>>,

    pass_through_wall: bool,
}

impl GlobalState {
    pub fn new(
        asset_mgr: Rc<AssetManager>,
        audio_engine: Rc<dyn AudioEngine>,
        persistent_state: Rc<RefCell<PersistentState>>,
    ) -> Self {
        let audio_mix = Arc::new(Pal3AudioMix::load());
        let bgm_source = mixed_source(
            audio_engine.create_source(),
            audio_mix.clone(),
            AudioChannel::Music,
        );
        let video_player = asset_mgr.component_factory().create_video_player();
        let sound_sources = vec![];
        let music_path = "/basedata/basedata/datascript/music.txt";
        let music_text = asset_mgr.vfs().read_to_end_from_gbk(music_path).unwrap();
        let default_scene_bgm = parse_music_section(&music_text, "scene");
        let default_combat_bgm = parse_music_section(&music_text, "combat");

        let role_controlled = if asset_mgr.game().is_pal3_family() {
            persistent_state.borrow().role_controlled()
        } else {
            0
        };
        Self {
            persistent_state,
            audio_engine,
            fop_state: FopState::new(),
            adv_input: AdventureInput::new(asset_mgr.game().is_pal3_family()),
            role_controlled,
            asset_mgr,
            bgm_source,
            sound_sources,
            combat_audio: CombatAudioBank::default(),
            ending_music: Default::default(),
            story_battle: StoryBattleLifecycle::default(),
            encounter_owner: None,
            crt_rng_seed: if cfg!(test) { 6 } else { rand::random() },
            default_scene_bgm,
            default_combat_bgm,
            current_bgm: None,
            pre_combat_bgm: None,
            video_player,
            audio_mix,
            #[cfg(not(vita))]
            rendering_engine: None,
            pass_through_wall: false,
        }
    }

    #[cfg(not(vita))]
    pub fn set_rendering_engine(
        &mut self,
        rendering_engine: Rc<RefCell<dyn radiance::rendering::RenderingEngine>>,
    ) {
        self.rendering_engine = Some(rendering_engine);
    }

    #[cfg(not(vita))]
    pub fn rendering_engine(
        &self,
    ) -> Option<Rc<RefCell<dyn radiance::rendering::RenderingEngine>>> {
        self.rendering_engine.clone()
    }

    pub fn adv_input_enabled(&self) -> bool {
        self.adv_input.enabled()
    }

    pub fn role_input_counter(&self) -> i32 {
        self.adv_input
            .role_input_counter
            .unwrap_or(i32::from(self.adv_input.enabled))
    }

    pub fn apply_role_input(&mut self, value: i32) {
        self.adv_input.role_input(value);
    }

    pub fn story_battle(&self) -> &StoryBattleLifecycle {
        &self.story_battle
    }
    pub fn story_battle_mut(&mut self) -> &mut StoryBattleLifecycle {
        &mut self.story_battle
    }

    pub fn request_story_battle(&mut self, enemies: [i32; 6]) -> Result<BattleId, LifecycleError> {
        self.request_battle(enemies, None)
    }

    /// Submit an already validated formation. World encounter admission is separate.
    pub(crate) fn request_battle(
        &mut self,
        enemies: [i32; 6],
        owner: Option<EncounterRoleOwner>,
    ) -> Result<BattleId, LifecycleError> {
        if owner.is_some() && !self.asset_mgr.game().is_pal3_family() {
            return Err(LifecycleError::UnsupportedEncounterOwner);
        }
        let restore_input = self.adv_input_enabled();
        let id = self.story_battle.request(enemies, restore_input)?;
        self.encounter_owner = owner.map(|owner| (id, owner));
        self.adv_input.enabled = false;
        Ok(id)
    }

    /// Native 0x407560 ordinary world-encounter submission: generates the
    /// formation from the EXE CRT RNG stream, resets battle settings, and binds
    /// the captured world monster owner so victory/return retires it.
    pub(crate) fn request_ordinary_encounter(
        &mut self,
        count: u8,
        palette: [u32; 3],
        approach: EncounterApproach,
        owner: EncounterRoleOwner,
    ) -> Result<BattleId, LifecycleError> {
        if !self.asset_mgr.game().is_pal3_family() {
            return Err(LifecycleError::UnsupportedEncounterOwner);
        }
        if self.story_battle.suspended() {
            return Err(LifecycleError::Busy);
        }
        let mut next_seed = self.crt_rng_seed;
        let enemies = generate_ordinary_enemy_slots(count, palette, &mut next_seed)
            .map_err(|_| LifecycleError::InvalidEnemy)?;
        let restore_input = self.adv_input_enabled();
        let id = self
            .story_battle
            .request_ordinary(enemies, approach, restore_input)?;
        self.crt_rng_seed = next_seed;
        self.encounter_owner = Some((id, owner));
        self.adv_input.enabled = false;
        Ok(id)
    }

    pub(crate) fn next_chest_rng(&mut self) -> u16 {
        self.crt_rng_seed = self.crt_rng_seed.wrapping_mul(214013).wrapping_add(2531011);
        ((self.crt_rng_seed >> 16) & 0x7fff) as u16
    }

    pub fn take_battle_return(
        &mut self,
        id: BattleId,
    ) -> Result<Option<BattleReturn>, LifecycleError> {
        let action = self.story_battle.take_return(id)?;
        if let Some(action) = action {
            if let Some((owner_id, owner)) = self.encounter_owner.take() {
                if owner_id == id {
                    owner.finish(action);
                }
            }
            self.stop_combat_travel_sounds();
        }
        if let Some(BattleReturn::ContinueStory { restore_input }) = action {
            self.adv_input.enabled = restore_input;
        }
        Ok(action)
    }

    pub fn settle_story_battle(
        &mut self,
        id: BattleId,
        battle: &BattleState,
        reward_group_available: bool,
    ) -> Result<BattleReturn, lifecycle::SettlementError<SettlementFailure>> {
        let outcome = self
            .story_battle
            .settlement_outcome(id)
            .map_err(lifecycle::SettlementError::Lifecycle)?;
        let data = self.asset_mgr.stats_data();
        let plan = BattleSettlement::prepare(
            battle,
            &self.persistent_state.borrow(),
            &data,
            outcome,
            reward_group_available,
        )
        .map_err(lifecycle::SettlementError::Commit)?;
        self.commit_story_battle_settlement(id, plan)
    }

    pub(crate) fn commit_story_battle_settlement(
        &mut self,
        id: BattleId,
        plan: BattleSettlement,
    ) -> Result<BattleReturn, lifecycle::SettlementError<SettlementFailure>> {
        let persistent = self.persistent_state.clone();
        self.story_battle
            .settle(id, || plan.commit(&mut persistent.borrow_mut()).map(|_| ()))
    }

    pub fn set_adv_input_enabled(&mut self, adv_input_enabled: bool) {
        self.adv_input.enabled = adv_input_enabled
    }

    pub fn role_controlled(&self) -> i32 {
        if self.asset_mgr.game().is_pal3_family() {
            self.persistent_state.borrow().role_controlled()
        } else {
            self.role_controlled
        }
    }

    pub fn set_role_controlled(&mut self, role_controlled: i32) {
        self.role_controlled = role_controlled;
        if self.asset_mgr.game().is_pal3_family() {
            self.persistent_state
                .borrow_mut()
                .set_role_controlled(role_controlled);
        }
    }

    pub fn play_bgm(&mut self, name: &str) {
        let data = self.asset_mgr.load_music_data(name);
        self.bgm_source.set_data(data, AudioCodec::Mp3);
        self.bgm_source.play(true);
        self.current_bgm = Some(name.to_owned());
    }

    pub fn combat_bgm(&self, scene_name: &str) -> Option<&str> {
        self.default_combat_bgm
            .get(&scene_name.to_lowercase())
            .map(String::as_str)
            .filter(|name| !name.is_empty() && !name.eq_ignore_ascii_case("NONE"))
    }

    /// Native PAL3 `0x53e680` (`SoundMgr::PlayCombatMusic`): looks up the
    /// current scene name under the `combat` section of `music.txt` and plays
    /// `music/<track>.mp3` on the looping BGM stream.
    pub fn play_combat_bgm(&mut self, scene_name: &str) -> bool {
        let Some(name) = self.combat_bgm(scene_name).map(str::to_owned) else {
            return false;
        };
        self.play_temporary_bgm(&name)
    }

    pub(crate) fn play_temporary_bgm(&mut self, name: &str) -> bool {
        let Ok(data) = self.asset_mgr.try_load_music_data(name) else {
            return false;
        };
        if self.pre_combat_bgm.is_none() {
            self.pre_combat_bgm = self.current_bgm.clone();
        }
        self.bgm_source.set_data(data, AudioCodec::Mp3);
        self.bgm_source.play(true);
        true
    }

    /// Restore adventure BGM after returning from battle (matching native
    /// `SoundMgr` resuming scene/script stream 0/2 when combat stream 1 stops).
    pub fn restore_adventure_bgm(&mut self) {
        self.bgm_source.stop();
        if let Some(name) = self.pre_combat_bgm.take() {
            if let Ok(data) = self.asset_mgr.try_load_music_data(&name) {
                self.bgm_source.set_data(data, AudioCodec::Mp3);
                self.bgm_source.play(true);
                self.current_bgm = Some(name);
                return;
            }
        }
        self.current_bgm = None;
        let has_scene = {
            let p_state = self.persistent_state.borrow();
            p_state.scene_name().is_some() && p_state.sub_scene_name().is_some()
        };
        if has_scene {
            self.play_default_bgm();
        }
    }

    pub fn play_default_bgm(&mut self) {
        if self.bgm_source.state() != AudioSourceState::Stopped {
            return;
        }

        let (scene_name, sub_scene_name) = {
            let p_state = self.persistent_state.borrow();
            (
                p_state.scene_name().unwrap().to_lowercase(),
                p_state.sub_scene_name().unwrap().to_lowercase(),
            )
        };

        if let Some(name) = self
            .default_scene_bgm
            .get(&format!("{}_{}", scene_name, sub_scene_name))
            .or(self.default_scene_bgm.get(&scene_name))
        {
            let name = name.to_string();
            if name != "NONE" {
                self.play_bgm(&name);
            } else {
                self.bgm_source.stop();
                self.current_bgm = None;
            }
        }
    }

    pub fn bgm_source(&mut self) -> &mut dyn AudioSource {
        self.bgm_source.as_mut()
    }

    #[cfg(test)]
    pub fn current_bgm(&self) -> Option<&str> {
        self.current_bgm.as_deref()
    }

    pub fn advance_ending_music(
        &mut self,
        task: &mut EndingMusicTask,
        now: f32,
        manage_music: bool,
        cancelled: bool,
        group_valid: bool,
    ) -> anyhow::Result<EndingMusicStep> {
        let step = task.advance_to(
            now,
            manage_music,
            cancelled,
            group_valid,
            &mut self.ending_music,
        )?;
        // This host currently has one BGM stream. The other native stream
        // slots are empty, not sound-effect voices or the user's volume mixer.
        step.apply(&mut [Some(self.bgm_source.as_mut()), None, None]);
        Ok(step)
    }

    /// Applies audio in native callback order; the UI owner consumes the
    /// returned UI steps and still owns the camera/other presentation groups.
    pub fn advance_defeat_ending(
        &mut self,
        ending: &mut DefeatPresentation,
        now: f32,
        input: EndingUiInput,
        manage_music: bool,
        group_valid: bool,
    ) -> anyhow::Result<DefeatStep> {
        let step = ending.advance_to(
            now,
            input,
            manage_music,
            group_valid,
            &mut self.ending_music,
        )?;
        for event in &step.events {
            match event {
                EndingEvent::Music(music) => {
                    music.apply(&mut [Some(self.bgm_source.as_mut()), None, None]);
                }
                EndingEvent::Ui(ui) => ui.play_audio(self)?,
            }
        }
        Ok(step)
    }

    pub fn video_player(&mut self) -> &mut VideoPlayer {
        self.video_player.as_mut()
    }

    pub fn play_movie(&mut self, name: &str) -> Option<(u32, u32)> {
        if self.asset_mgr.game() == crate::GameType::PAL3 {
            crate::openpal3::movie_gallery::record_movie(name);
        }
        let reader = self.asset_mgr.load_movie_data(name);
        let factory = self.asset_mgr.component_factory();
        self.video_player.play(
            factory,
            self.audio_engine.clone(),
            reader,
            VideoCodec::Bik,
            false,
        )
    }

    pub fn asset_mgr(&self) -> Rc<AssetManager> {
        self.asset_mgr.clone()
    }

    pub fn persistent_state(&self) -> Ref<'_, PersistentState> {
        self.persistent_state.borrow()
    }

    pub fn menu_state(&self) -> crosscom::ComRc<crate::openpal3::comdef::IPal3MenuState> {
        crate::openpal3::menu_state::Pal3MenuState::create_with_persisted_audio(
            self.persistent_state.clone(),
            Some(self.asset_mgr.stats_data()),
            self.audio_mix.clone(),
            self.asset_mgr.scene_names(),
        )
    }

    pub fn persistent_state_mut(&mut self) -> RefMut<'_, PersistentState> {
        self.persistent_state.borrow_mut()
    }

    pub fn add_sound_source(&mut self, source: Rc<RefCell<Box<dyn AudioMemorySource>>>) {
        self.sound_sources.push(source);
    }

    pub fn create_sound_source(&self) -> Box<dyn AudioMemorySource> {
        mixed_source(
            self.audio_engine.create_source(),
            self.audio_mix.clone(),
            AudioChannel::Sound,
        )
    }

    pub fn play_combat_sound(&mut self, name: &str) -> std::io::Result<()> {
        self.play_combat_sound_with_looping(name, false)
    }

    pub fn play_combat_sound_with_looping(
        &mut self,
        name: &str,
        looping: bool,
    ) -> std::io::Result<()> {
        self.play_sound_with_count(name, if looping { 0 } else { 1 })
    }

    pub fn play_sound_with_count(&mut self, name: &str, count: u32) -> std::io::Result<()> {
        let assets = &self.asset_mgr;
        let engine = &self.audio_engine;
        let mix = &self.audio_mix;
        let source = self.combat_audio.play_with_count(
            name,
            count,
            |name| assets.load_snd_data(name),
            || mixed_source(engine.create_source(), mix.clone(), AudioChannel::Sound),
        )?;
        self.remove_stopped_sound_sources();
        if !self
            .sound_sources
            .iter()
            .any(|playing| Rc::ptr_eq(playing, &source))
        {
            self.add_sound_source(source);
        }
        Ok(())
    }

    pub fn stop_combat_sound(&mut self, name: &str) {
        self.combat_audio.stop(name);
    }

    pub fn stop_combat_travel_sounds(&mut self) {
        for name in ["we011", "we011b", "we012"] {
            self.stop_combat_sound(name);
        }
    }

    pub fn remove_sound_source(&mut self, source: Rc<RefCell<Box<dyn AudioMemorySource>>>) {
        self.sound_sources
            .iter()
            .position(|s| Rc::ptr_eq(s, &source))
            .map(|p| self.sound_sources.remove(p));
    }

    pub fn fop_state_mut(&mut self) -> &mut FopState {
        &mut self.fop_state
    }

    pub fn update(&mut self, _delta_sec: f32) {
        if self.bgm_source.state() == AudioSourceState::Playing {
            self.bgm_source.update();
        }

        self.remove_stopped_sound_sources();
        for source in &mut self.sound_sources {
            if source.borrow().state() == AudioSourceState::Playing {
                source.borrow_mut().update();
            }
        }
    }

    fn remove_stopped_sound_sources(&mut self) {
        self.sound_sources
            .retain(|s| s.borrow().state() != AudioSourceState::Stopped);
    }

    pub fn pass_through_wall(&self) -> bool {
        self.pass_through_wall
    }

    pub fn pass_through_wall_mut(&mut self) -> &mut bool {
        &mut self.pass_through_wall
    }
}

pub enum Fop {
    And,
    Or,
    Keep,
}

pub struct FopState {
    lhs: Option<bool>,
    op: Option<Fop>,
    native_pal3: bool,
}

impl FopState {
    pub fn new() -> Self {
        Self {
            lhs: None,
            op: None,
            native_pal3: false,
        }
    }

    pub(crate) fn new_native() -> Self {
        Self {
            lhs: Some(false),
            op: None,
            native_pal3: true,
        }
    }

    pub fn push_value(&mut self, value: bool) {
        self.lhs = match (&self.lhs, &self.op) {
            (Some(lhs), Some(Fop::And)) => Some(*lhs && value),
            (Some(lhs), Some(Fop::Or)) => Some(*lhs || value),
            (_, Some(Fop::Keep)) => self.lhs,
            (_, _) => Some(value),
        }
    }

    pub fn set_op(&mut self, op: Fop) {
        self.op = Some(op);
    }

    pub fn reset(&mut self) {
        if !self.native_pal3 {
            self.lhs = None;
        }
        self.op = None;
    }

    pub(crate) fn set_operation(&mut self, op: i32) {
        match op {
            0 => self.reset(),
            1 => self.set_op(Fop::And),
            2 => self.set_op(Fop::Or),
            _ if self.native_pal3 => self.set_op(Fop::Keep),
            _ => panic!("Fop {} not supported", op),
        }
    }

    pub(crate) fn clear_value(&mut self) {
        self.lhs = Some(false);
    }

    pub(crate) fn negate_value(&mut self) {
        self.lhs = Some(!self.lhs.unwrap_or(false));
    }

    pub fn value(&self) -> Option<bool> {
        self.lhs
    }
}

fn parse_music_section(mapping: &str, section: &str) -> HashMap<String, String> {
    let mut entries = HashMap::new();
    let begin_regex = Regex::new(&format!(r"(?i)BEGIN,\s*{}", regex::escape(section))).unwrap();
    let end_regex = Regex::new(r"END").unwrap();
    let music_mapping_regex = Regex::new(r"(.+?)\s*\$(.+?)&").unwrap();
    let mut state = 0;
    for line in mapping.split('\n') {
        match state {
            0 => {
                if begin_regex.is_match(line) {
                    state = 1;
                }
            }
            1 => {
                if end_regex.is_match(line) {
                    state = 2;
                } else if let Some(c) = music_mapping_regex.captures_iter(line).next() {
                    entries.insert(c[1].trim().to_lowercase(), c[2].trim().to_string());
                }
            }
            _ => {}
        }
    }

    entries
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::Deserialize;

    #[test]
    fn adventure_control_reads_menu_leader_changes_for_both_titles() {
        use crate::openpal3::{menu_state::Pal3MenuState, scene::mechanism_tests::UnusedFactory};
        use radiance::audio::{AudioCustomDecoderSource, AudioEngine};

        struct SilentAudio;
        struct SilentSource;
        impl AudioEngine for SilentAudio {
            fn create_source(&self) -> Box<dyn AudioMemorySource> {
                Box::new(SilentSource)
            }
            fn create_custom_decoder_source(&self) -> Box<dyn AudioCustomDecoderSource> {
                unreachable!()
            }
        }
        impl AudioSource for SilentSource {
            fn update(&mut self) {}
            fn play(&mut self, _: bool) {}
            fn restart(&mut self) {}
            fn pause(&mut self) {}
            fn resume(&mut self) {}
            fn stop(&mut self) {}
            fn state(&self) -> AudioSourceState {
                AudioSourceState::Stopped
            }
        }
        impl AudioMemorySource for SilentSource {
            fn set_data(&mut self, _: Vec<u8>, _: AudioCodec) {}
        }

        struct Fixture(std::path::PathBuf);
        impl Drop for Fixture {
            fn drop(&mut self) {
                let _ = std::fs::remove_file(self.0.join("music.txt"));
                let _ = std::fs::remove_dir(&self.0);
            }
        }
        let fixture = Fixture(
            std::env::temp_dir().join(format!("yaobow-menu-leader-{}", std::process::id())),
        );
        std::fs::create_dir(&fixture.0).unwrap();
        std::fs::write(fixture.0.join("music.txt"), "").unwrap();
        for game in [crate::GameType::PAL3, crate::GameType::PAL3A] {
            let vfs = mini_fs::MiniFs::new(true).mount(
                "/basedata/basedata/datascript",
                mini_fs::LocalFs::new(&fixture.0),
            );
            let assets = Rc::new(AssetManager::new_for_game(
                Rc::new(UnusedFactory),
                Rc::new(vfs),
                game,
            ));
            let persistent = Rc::new(RefCell::new(PersistentState::new(game.app_name().into())));
            persistent.borrow_mut().party_mut().set_in_team(1, true);
            let mut global = GlobalState::new(assets, Rc::new(SilentAudio), persistent.clone());
            let menu = Pal3MenuState::create(persistent, None);
            assert_eq!(global.role_controlled(), 0);
            assert!(menu.set_controlled_role(1));
            assert_eq!(global.role_controlled(), 1);
            global.set_role_controlled(0);
            assert_eq!(menu.controlled_role(), 0);
        }
    }

    #[test]
    fn parse_music_section_reads_scene_and_combat_tables() {
        let sample = "\
BEGIN, scene
q01 $PI01&
m01 $PI02&
END
BEGIN, combat
m01 $PI10&
m12 $PI11&
END
";
        let scenes = parse_music_section(sample, "scene");
        let combat = parse_music_section(sample, "combat");
        assert_eq!(scenes.get("q01").map(String::as_str), Some("PI01"));
        assert_eq!(scenes.get("m01").map(String::as_str), Some("PI02"));
        assert_eq!(combat.get("m01").map(String::as_str), Some("PI10"));
        assert_eq!(combat.get("m12").map(String::as_str), Some("PI11"));
        assert!(!combat.contains_key("q01"));
    }

    #[test]
    fn native_fop_preserves_accumulator_across_operator_changes() {
        let mut first = FopState::new_native();
        let mut second = FopState::new_native();
        assert_eq!(first.value(), Some(false));
        first.set_operation(2);
        first.push_value(true);
        second.set_operation(1);
        second.push_value(true);
        assert_eq!(second.value(), Some(false));
        first.set_operation(0);
        assert_eq!(first.value(), Some(true));
        first.set_operation(-1);
        first.push_value(false);
        assert_eq!(first.value(), Some(true));
        first.clear_value();
        first.negate_value();
        first.push_value(false);
        assert_eq!(first.value(), Some(true));
        assert_eq!(second.value(), Some(false));
    }

    #[test]
    fn legacy_fop_keeps_unset_initial_value_and_reset() {
        let mut condition = FopState::new();
        assert_eq!(condition.value(), None);
        condition.set_operation(1);
        condition.push_value(true);
        assert_eq!(condition.value(), Some(true));
        condition.set_operation(0);
        assert_eq!(condition.value(), None);
    }

    #[test]
    #[ignore = "requires PAL3_SCRIPT_CONDITIONS_ORACLE from local original executable"]
    fn original_context_conditions_match() {
        #[derive(Deserialize)]
        struct Oracle {
            cases: Vec<Case>,
        }
        #[derive(Deserialize)]
        struct Case {
            steps: Vec<Step>,
        }
        #[derive(Deserialize)]
        struct Step {
            owner: usize,
            action: Action,
            snapshot: Vec<Snapshot>,
        }
        #[derive(Deserialize)]
        #[serde(tag = "kind", rename_all = "snake_case")]
        enum Action {
            Operator { value: i32 },
            Push { value: bool },
            Clear,
            Not,
            Branch,
        }
        #[derive(Deserialize)]
        struct Snapshot {
            value: bool,
        }

        let oracle: Oracle = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_SCRIPT_CONDITIONS_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        assert!(!oracle.cases.is_empty());
        for case in oracle.cases {
            let mut contexts = [FopState::new_native(), FopState::new_native()];
            for step in case.steps {
                let context = &mut contexts[step.owner];
                match step.action {
                    Action::Operator { value } => context.set_operation(value),
                    Action::Push { value } => context.push_value(value),
                    Action::Clear => context.clear_value(),
                    Action::Not => context.negate_value(),
                    Action::Branch => {}
                }
                assert_eq!(step.snapshot.len(), contexts.len());
                for (context, expected) in contexts.iter().zip(step.snapshot) {
                    assert_eq!(context.value(), Some(expected.value));
                }
            }
        }
    }

    #[test]
    fn role_input_nesting_survives_transient_command_releases() {
        let mut input = AdventureInput::new(true);
        for (value, expected) in [(0, false), (0, false), (1, false), (1, true)] {
            input.role_input(value);
            assert_eq!(input.enabled(), expected);
            input.enabled = false;
            assert!(!input.enabled());
            input.enabled = true;
            assert_eq!(input.enabled(), expected);
        }
        input.role_input(1);
        input.enabled = false;
        input.role_input(0);
        assert!(input.enabled());
    }

    #[test]
    fn role_input_keeps_legacy_boolean_behavior_outside_pal3() {
        let mut input = AdventureInput::new(false);
        for (value, expected) in [(0, false), (0, false), (1, true), (0, false)] {
            input.role_input(value);
            assert_eq!(input.enabled(), expected);
        }
        input.enabled = true;
        assert!(input.enabled());
    }

    #[test]
    #[ignore = "requires PAL3_INPUT_OWNERSHIP_ORACLE from local original executable"]
    fn original_role_input_counter_sequences_match() {
        #[derive(Deserialize)]
        struct Step {
            argument: Option<i32>,
            count: i32,
        }
        #[derive(Deserialize)]
        struct Counter {
            initial: i32,
            steps: Vec<Step>,
        }
        #[derive(Deserialize)]
        struct Oracle {
            counters: Vec<Counter>,
        }
        let oracle: Oracle = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_INPUT_OWNERSHIP_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        assert!(!oracle.counters.is_empty());
        for (index, case) in oracle.counters.iter().enumerate() {
            let mut input = AdventureInput {
                enabled: true,
                role_input_counter: Some(case.initial),
            };
            for step in &case.steps {
                if let Some(value) = step.argument {
                    input.role_input(value);
                }
                assert_eq!(
                    input.role_input_counter,
                    Some(step.count),
                    "counter {index}"
                );
                assert_eq!(input.enabled(), step.count > 0, "input {index}");
            }
        }
    }
}
