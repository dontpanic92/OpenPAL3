//! `Pal4Session` — playthrough-lifetime game state.
//!
//! North-star phase 1: carve the durable / serializable subset of the
//! running PAL4 game out of [`Pal4VmContext`](super::vm_context::Pal4VmContext)
//! into a dedicated, mode-agnostic container so it can later survive a
//! director (game-mode) switch — e.g. story → battle → story — without
//! being rebuilt.
//!
//! For now the session is still owned by `Pal4VmContext` (the story
//! director's `ScriptVm`), and `Pal4VmContext` exposes thin delegating
//! accessors so the scripting surface is untouched. Moving ownership up
//! to the app-lifetime `Pal4App` (so the session is *borrowed* by each
//! director rather than owned by one) is the explicit job of phase 2.
//!
//! Save / load orchestration lives here: the session knows how to fold a
//! [`RuntimeSnapshot`] of the live world into the durable
//! [`Pal4PersistentState`] and persist it, and how to read a slot back
//! into a `RuntimeSnapshot` the director applies to the running context.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::{Rc, Weak};

use radiance::math::{Transform, Vec3};
use radiance_scripting::services::texture_cache::ImguiTextureCache;

use super::combat::{BattleConfig, BattleOutcome, BattleSettlement, EncounterMonster};
use super::gameplay::GameplayCatalog;
use super::menu_state::MiniMapBlock;
use super::save_slots::BrowserMemory;
use super::states::persistent_state::{PAL4_APP_NAME, Pal4PersistentState};

struct ActiveMinimap {
    key: String,
    block: Option<Rc<MiniMapBlock>>,
}

/// Staged combat parameters accumulated by `giAddCombatMonster` and
/// `giConfigCombat*` syscalls prior to `giStartCombat(combat_scene)`.
#[derive(Debug, Clone, Default)]
pub struct StagedCombatSetup {
    /// Entries added by `giAddCombatMonster`.
    pub monsters: Vec<EncounterMonster>,
    /// `bMustWin` from `giConfigCombatParam` (`None` = default must-win; `Some(false)` = scripted loss allowed).
    pub must_win: Option<bool>,
    pub round_limit: i32,
    pub round_limit_monster_id: i32,
    pub round_limit_outcome: Option<i32>,
    pub bgm: Option<String>,
    pub camera: Option<String>,
    pub ground_camera: Option<String>,
    pub vip_monster_id: Option<i32>,
}

/// Complete request to transition from Story mode into Battle mode,
/// armed by `giStartCombat`, a field monster encounter, or the agent API.
#[derive(Debug, Clone)]
pub struct PendingBattleRequest {
    pub config: BattleConfig,
    pub monsters: Vec<EncounterMonster>,
    /// World monster entity names involved in this encounter (1 for normal
    /// encounters, >1 for chain battles), so Story mode can hide them on
    /// Victory or apply cooldown on Flee.
    pub source_monster_names: Vec<String>,
    /// Optional deterministic RNG seed (used by tests / agent API).
    pub seed: Option<u64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SystemAction {
    Save(i32),
    Load(i32),
    Title,
    /// Unconditional return to the start menu after a non-story combat defeat
    /// (`pal4_dump.exe` `0x00579fc8` → `0x005756b0`). Bypasses the pause-menu
    /// `system_available()` gate.
    GameOverTitle,
    FinalMovieLogo,
    Exit,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PendingSceneLoad {
    pub scene: String,
    pub block: String,
    pub sub_block: String,
    pub silent: bool,
    pub wait_for_arena_ready: bool,
}

/// Plain-data snapshot of the live runtime world captured at save time
/// (and produced at load time for the director to re-apply).
///
/// This decouples [`Pal4Session`]'s save / load from `Pal4VmContext`
/// borrows: the director reads these scalars off the running context,
/// hands them to the session to persist, and on load applies the
/// restored values back (scene reload, leader reposition, camera, …).
#[derive(Debug, Clone, Default)]
pub struct RuntimeSnapshot {
    pub scene_name: String,
    pub block_name: String,
    /// Gameplay-data sub-block for `block_name`; empty ≡ same folder.
    pub sub_block_name: String,
    pub leader: usize,
    pub position: Option<Vec3>,
    pub direction: Option<f32>,
    pub camera: Option<Transform>,
    pub camera_target: Option<Vec3>,
    pub(crate) camera_quake: Option<super::camera_quake::CameraQuake>,
    pub player_locked: bool,
    pub script_globals: Vec<u32>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum FieldLocomotion {
    Walk,
    #[default]
    Run,
    Fast,
}

impl FieldLocomotion {
    pub(super) const ALL: [Self; 3] = [Self::Walk, Self::Run, Self::Fast];

    fn next(self) -> Self {
        Self::ALL[(self as usize + 1) % Self::ALL.len()]
    }

    pub(super) fn player_speed(self) -> f32 {
        169.9
            * match self {
                Self::Walk => 0.4,
                Self::Run => 1.,
                Self::Fast => 1.5,
            }
    }

    pub(super) fn pet_speed_cap(self) -> f32 {
        match self {
            Self::Walk => 80.,
            Self::Run => 169.,
            Self::Fast => 249.,
        }
    }
}

struct FieldHint {
    text: String,
    center: [f32; 2],
    remaining: f32,
}

/// Cross-frame coordination channels for an active playthrough.
///
/// These are *transient* (never persisted to disk) per-playthrough
/// flags / queues that the angelscript VM, the loading-overlay
/// driver in [`OpenPAL4Director`](super::director::OpenPAL4Director),
/// and the agent dispatcher in
/// [`Pal4Service`](super::service::Pal4Service) all need to read or
/// write. They used to live on `Pal4VmContext` (VM-owned) which
/// meant every agent-side write had to be threaded through the
/// active director just to reach the right `&mut`; moving them here
/// lets each subsystem touch the session directly.
///
/// All fields use interior mutability so accessors only need
/// `&Pal4Session`. Reset by [`Pal4Session::load_slot`] before a
/// snapshot is handed back so a stale queued world-map pick or
/// pending scene transition from the previous playthrough never
/// leaks into the loaded one.
#[derive(Default)]
pub struct Pal4SessionTransient {
    field_locomotion: Cell<FieldLocomotion>,
    repeat_touch: RefCell<super::repeat_touch::RepeatTouch>,
    poetry: Option<super::poetry::PoetryWindow>,
    reward_busy: Cell<bool>,
    camera_input: RefCell<std::rc::Weak<Cell<bool>>>,
    hint_notice: Option<FieldHint>,
    system_action: Cell<Option<SystemAction>>,
    system_busy: Cell<bool>,
    system_message: String,
    dialog_open: Cell<bool>,
    common_dialog_button: Cell<i32>,
    quest_dialog_accepted: Cell<bool>,
    last_select_dialog_choice: Cell<Option<i32>>,
    inn_dialog_result: Cell<i32>,
    default_dialog_choice: Cell<i32>,
    active_dialog_choices: RefCell<Option<Vec<String>>>,
    menu_tab: Cell<Option<i32>>,
    menu_forced: Cell<bool>,
    help_open: Cell<bool>,
    portable_save: Cell<bool>,
    portable_property_category: Cell<Option<i32>>,
    field_save: Cell<bool>,
    pending_field_save_cue: Cell<bool>,
    pending_earth_ball: Cell<bool>,
    pending_field_skill: Cell<bool>,
    pending_field_signpost: Cell<bool>,
    field_signposts: RefCell<VecDeque<super::scene::FieldSignpost>>,
    pending_ui_sounds: RefCell<Vec<&'static str>>,
    menu_input_cooldown: Cell<u8>,
    menu_host_available: Cell<bool>,
    /// `true` while a `giShowWorldMap` continuation is waiting for
    /// a destination pick. Surfaced via `/v1/state.world_map_open`
    /// so external drivers know they must `POST /v1/world_map/choose`
    /// before the script can advance.
    world_map_open: Cell<bool>,
    /// Per-destination visibility state set by `giWorldMapSetState(name, state)`.
    world_map_states: RefCell<std::collections::HashMap<String, i32>>,
    /// Clicked destination callback name (e.g. `"Q02"`) to execute in `worldMap.csb`.
    world_map_callback: RefCell<Option<String>>,
    /// Buffered world-map destination as `(scene, block)`. Set by
    /// `/v1/world_map/choose`, consumed by the `giShowWorldMap`
    /// continuation. `None` ≡ "no choice yet".
    world_map_choice: RefCell<Option<(String, String)>>,

    /// Items the active script has queued for the next
    /// `giShowSelectDialog` / `giShowCommonDialogInSelectMode`.
    /// Populated by `giSelectDialogAddItem`; cleared when the
    /// matching `*_get_last_select` returns the choice.
    pending_dialog_choices: RefCell<Vec<String>>,
    /// Choice index to return from the next `*_get_last_select`
    /// call. `None` ≡ "use the default (1)" — the legacy stubbed
    /// behaviour. Consumed (taken) on the next read.
    next_dialog_choice: Cell<Option<i32>>,

    /// Deferred scene-transition request, set by callers that want
    /// the loading overlay to cover the synchronous `load_scene`
    /// rather than blocking the game thread mid-frame.
    /// The transition director drains this in its Loading phase.
    pending_scene_load: RefCell<Option<PendingSceneLoad>>,
    /// `true` once the most recent deferred load has been applied
    /// via `load_scene`. Read by the scripted continuations so they
    /// only resume after the new scene is fully loaded.
    last_deferred_load_succeeded: Cell<bool>,
    /// Generation counter incremented on each deferred load
    /// (success or failure). Continuations capture the generation
    /// when they yield and resume only once it has advanced —
    /// independent of the scene name so re-entering the same scene
    /// also unblocks.
    deferred_load_generation: Cell<u64>,

    /// Staged combat setup accumulated by `giAddCombatMonster` and
    /// `giConfigCombat*` before `giStartCombat`.
    staged_combat: RefCell<StagedCombatSetup>,
    /// Pending story → battle transition request. Drained by
    /// `OpenPAL4Director::update` to hand off to `Pal4BattleDirector`.
    pending_battle: RefCell<Option<PendingBattleRequest>>,
    /// Shared Imgui texture cache (installed by `Pal4Service::set_texture_cache`)
    /// so battle directors can upload CEGUI combat portrait atlases.
    texture_cache: RefCell<Option<Rc<RefCell<ImguiTextureCache>>>>,
    /// Generation counter bumped when a battle finishes and returns
    /// control to Story mode (unblocks `giStartCombat` continuations).
    combat_generation: Cell<u64>,
    /// Outcome of the most recently completed battle.
    last_battle_outcome: Cell<Option<BattleOutcome>>,
    /// Full settlement of the most recently completed battle.
    last_battle_settlement: RefCell<Option<BattleSettlement>>,
    /// Names of the world monsters that participated in the most recent
    /// battle (including chained groups), consumed by Story mode on
    /// reactivation to hide/cooldown them.
    completed_encounter_monsters: RefCell<Option<(Vec<String>, BattleOutcome)>>,
    /// Script override of the selected preset's obstruction flag (`giCameraSetCollide`).
    camera_collide_override: Cell<Option<bool>>,
    camera_pose_revision: Cell<u64>,
    /// Inverted so `Default` enables camera distance optimization (`giCameraSetDistOptEnable`).
    camera_dist_opt_disabled: Cell<bool>,
    minimap_exploration_disabled: Cell<bool>,
    minimap_surface_suppressed: Cell<bool>,
    pending_minimap_updates: RefCell<Vec<MinimapUpdate>>,
    minimap: RefCell<Option<ActiveMinimap>>,
    ui_timer: RefCell<super::ui_timer::UiTimer>,
}

#[derive(Debug, PartialEq)]
pub(super) enum MinimapUpdate {
    SelectLevel {
        level: i32,
        x: f32,
        z: f32,
        exploring: bool,
    },
    MechanismPosition {
        x: f32,
        z: f32,
        exploring: bool,
    },
}

/// One active PAL4 playthrough. Owns the serializable game progress and
/// the save / load policy for it.
pub struct Pal4Session {
    state: Pal4PersistentState,
    portrait_field_actions: Weak<Cell<bool>>,
    random_talk_candidates: Vec<String>,
    goods_open_conditions: [i32; 20],
    pub(super) save_browser: Rc<BrowserMemory>,
    pub(super) completed_rounds: Option<i32>,
    pub(super) loaded_movie_unlocks: u32,
    transient: Pal4SessionTransient,
    catalog: Option<Rc<GameplayCatalog>>,
    session_play_seconds: f64,
}

impl Pal4Session {
    pub(super) fn ui_timer(&self) -> std::cell::RefMut<'_, super::ui_timer::UiTimer> {
        self.transient.ui_timer.borrow_mut()
    }

    pub(super) fn ui_timer_displayed(&self) -> Option<i32> {
        self.transient.ui_timer.borrow().displayed()
    }

    pub(super) fn goods_open_condition(&self, id: i32) -> i32 {
        match self.goods_open_conditions.get(id as usize) {
            Some(&condition) => condition,
            None => {
                log::warn!("giGetGoodsOpenCondition: invalid goods condition index {id}");
                0
            }
        }
    }

    pub(super) fn set_goods_open_condition(&mut self, id: i32, condition: i32) {
        if let Some(slot) = self.goods_open_conditions.get_mut(id as usize) {
            *slot = condition;
        } else {
            log::warn!("giSetGoodsOpenCondition: invalid goods condition index {id}");
        }
    }

    pub(super) fn minimap_exploring(&self) -> bool {
        !self.transient.minimap_exploration_disabled.get()
    }

    pub(super) fn minimap_surface_visible(&self, user_visible: bool) -> bool {
        user_visible && !self.transient.minimap_surface_suppressed.get()
    }

    pub(super) fn set_minimap_expmode(&self, mode: i32) {
        match mode {
            0 | 1 => self.transient.minimap_exploration_disabled.set(mode == 1),
            _ => {}
        }
    }

    fn minimap_key(&self) -> String {
        format!(
            "{}/{}",
            self.state.scene_name(),
            self.state.gameplay_block_name()
        )
        .to_ascii_lowercase()
    }

    pub(super) fn minimap_block(&self, vfs: &mini_fs::MiniFs) -> Option<Rc<MiniMapBlock>> {
        let scene = self.state.scene_name();
        let block = self.state.block_name();
        if scene.is_empty() || block.is_empty() {
            return None;
        }
        let key = self.minimap_key();
        let mut active = self.transient.minimap.borrow_mut();
        if let Some(active) = active.as_ref().filter(|active| active.key == key) {
            return active.block.clone();
        }
        let asset = MiniMapBlock::load(vfs, scene, block).map(Rc::new);
        if let (Some(asset), Some(snapshot)) = (&asset, self.state.minimaps.get(&key)) {
            asset.restore(&key, snapshot, self.minimap_exploring());
        }
        *active = Some(ActiveMinimap {
            key,
            block: asset.clone(),
        });
        asset
    }

    pub(super) fn setup_field_minimap(&self, vfs: &mini_fs::MiniFs) {
        match self
            .catalog()
            .scene_type(self.state.scene_name(), self.state.gameplay_block_name())
        {
            Some(ty @ 0..=2) => {
                self.set_minimap_expmode(i32::from(ty != 2));
                self.transient.minimap_surface_suppressed.set(ty == 1);
            }
            None => self.set_minimap_expmode(0),
            _ => {}
        }
        if self.state.minimaps.contains_key(&self.minimap_key()) {
            self.minimap_block(vfs);
        }
    }

    fn snapshot_minimap(&mut self) {
        let exploring = self.minimap_exploring();
        let key = self.minimap_key();
        let Some(active) = self.transient.minimap.get_mut().as_ref() else {
            return;
        };
        if active.key == key
            && let Some(block) = &active.block
        {
            self.state.minimaps.insert(key, block.snapshot(exploring));
        }
    }

    pub(super) fn leave_minimap_block(&mut self) {
        self.snapshot_minimap();
        *self.transient.minimap.get_mut() = None;
    }

    pub(super) fn request_minimap_level(&self, level: i32, position: Vec3) {
        self.transient
            .pending_minimap_updates
            .borrow_mut()
            .push(MinimapUpdate::SelectLevel {
                level,
                x: position.x,
                z: position.z,
                exploring: self.minimap_exploring(),
            });
    }

    pub(super) fn record_mechanism_minimap_position(&self, position: Vec3) {
        self.transient.pending_minimap_updates.borrow_mut().push(
            MinimapUpdate::MechanismPosition {
                x: position.x,
                z: position.z,
                exploring: self.minimap_exploring(),
            },
        );
    }

    pub(super) fn clear_minimap_updates(&self) {
        self.transient.pending_minimap_updates.borrow_mut().clear();
    }

    pub(super) fn take_minimap_updates(&self) -> Vec<MinimapUpdate> {
        self.transient.pending_minimap_updates.take()
    }

    pub(super) fn repeat_touch(&self) -> &RefCell<super::repeat_touch::RepeatTouch> {
        &self.transient.repeat_touch
    }

    pub(super) fn repeat_touch_open(&self) -> bool {
        self.repeat_touch().borrow().busy()
    }

    pub(super) fn effective_field_locomotion(&self) -> FieldLocomotion {
        if self.repeat_touch().borrow().slowed() {
            FieldLocomotion::Walk
        } else {
            self.field_locomotion()
        }
    }

    pub(super) fn field_locomotion(&self) -> FieldLocomotion {
        self.transient.field_locomotion.get()
    }

    pub(super) fn cycle_field_locomotion(&self) {
        if self.repeat_touch().borrow().slowed() {
            return;
        }
        self.transient
            .field_locomotion
            .set(self.field_locomotion().next());
    }

    pub fn set_texture_cache(&self, cache: Rc<RefCell<ImguiTextureCache>>) {
        *self.transient.texture_cache.borrow_mut() = Some(cache);
    }

    pub fn texture_cache(&self) -> Option<Rc<RefCell<ImguiTextureCache>>> {
        self.transient.texture_cache.borrow().clone()
    }

    pub fn player_input_blocked(&self) -> bool {
        self.menu_input_blocked()
            || self.transient.dialog_open.get()
            || self.reward_busy()
            || self.camera_input_blocked()
            || self.repeat_touch_open()
    }

    pub(crate) fn camera_input_blocked(&self) -> bool {
        self.transient
            .camera_input
            .borrow()
            .upgrade()
            .is_some_and(|input| input.get())
    }

    pub(crate) fn bind_camera_input(&self, input: &Rc<Cell<bool>>) {
        self.transient.camera_input.replace(Rc::downgrade(input));
    }

    pub fn camera_collide_enabled(&self) -> bool {
        self.transient
            .camera_collide_override
            .get()
            .unwrap_or(!matches!(self.state.camera_mode(), Some(1..=4)))
    }

    pub fn set_camera_collide_enabled(&self, enabled: bool) {
        self.transient.camera_collide_override.set(Some(enabled));
    }

    pub(super) fn restore_owned_camera_collision(&self, input: &Rc<Cell<bool>>, enabled: bool) {
        if self
            .transient
            .camera_input
            .borrow()
            .ptr_eq(&Rc::downgrade(input))
        {
            self.set_camera_collide_enabled(enabled);
        }
    }

    pub(super) fn camera_pose_revision(&self) -> u64 {
        self.transient.camera_pose_revision.get()
    }

    pub(super) fn reset_camera_obstruction(&self) {
        self.transient
            .camera_pose_revision
            .set(self.camera_pose_revision().wrapping_add(1));
    }

    pub(crate) fn select_camera_mode(&mut self, mode: i32) -> bool {
        if !self.state.set_camera_mode(mode) {
            return false;
        }
        self.transient.camera_collide_override.set(None);
        true
    }

    pub fn camera_dist_opt_enabled(&self) -> bool {
        !self.transient.camera_dist_opt_disabled.get()
    }

    pub fn set_camera_dist_opt_enabled(&self, enabled: bool) {
        self.transient.camera_dist_opt_disabled.set(!enabled);
    }

    pub(crate) fn reward_busy(&self) -> bool {
        self.transient.reward_busy.get()
    }

    pub(super) fn replace_poetry(&mut self, window: Option<super::poetry::PoetryWindow>) {
        self.transient.poetry = window;
    }

    pub(super) fn poetry(&self) -> Option<&super::poetry::PoetryWindow> {
        self.transient.poetry.as_ref()
    }

    pub(super) fn advance_poetry(&mut self, delta: f32) {
        if self
            .transient
            .poetry
            .as_mut()
            .is_some_and(|window| !window.advance(delta))
        {
            self.transient.poetry = None;
        }
    }

    pub(crate) fn set_reward_busy(&self, busy: bool) {
        self.transient.reward_busy.set(busy);
    }

    pub(crate) fn show_reward_notice(&mut self, text: String) {
        self.show_timed_field_notice(text, 1.);
    }

    pub(super) fn show_timed_field_notice(&mut self, text: String, duration: f32) {
        self.show_hint_notice(text, [0.5, 0.15], duration);
    }

    pub(crate) fn show_script_hint(&mut self, text: String, center: [f32; 2]) {
        self.show_hint_notice(text, center, 2.5);
    }

    fn show_hint_notice(&mut self, text: String, center: [f32; 2], remaining: f32) {
        self.transient.hint_notice = Some(FieldHint {
            text,
            center,
            remaining,
        });
    }

    pub(crate) fn reward_notice(&self) -> Option<&str> {
        self.hint_notice().map(|(text, _)| text)
    }

    pub(crate) fn hint_notice(&self) -> Option<(&str, [f32; 2])> {
        let hint = self.transient.hint_notice.as_ref()?;
        Some((&hint.text, hint.center))
    }

    pub(crate) fn advance_hint_notice(&mut self, seconds: f32) {
        if seconds.is_finite()
            && seconds > 0.
            && let Some(hint) = self.transient.hint_notice.as_mut()
        {
            hint.remaining -= seconds;
            if hint.remaining <= 0. {
                self.transient.hint_notice = None;
            }
        }
    }

    pub(crate) fn clear_reward_feedback(&mut self) {
        self.transient.reward_busy.set(false);
        self.transient.hint_notice = None;
    }

    pub fn set_dialog_open(&self, open: bool) {
        self.transient.dialog_open.set(open);
        if !open {
            self.transient.active_dialog_choices.borrow_mut().take();
            self.transient.menu_input_cooldown.set(2);
        }
    }

    pub(super) fn push_random_talk(&mut self, text: String) {
        self.random_talk_candidates.push(text);
    }

    pub(super) fn select_random_talk(
        &self,
        random: &super::random::Pal4CrtRandom,
    ) -> Option<String> {
        let count = self.random_talk_candidates.len();
        if count == 0 {
            return None;
        }
        let draw = super::random::next_effect_rand(&mut random.state()) as usize;
        Some(self.random_talk_candidates[draw % count].clone())
    }

    pub(super) fn release_random_talk(&mut self) {
        self.random_talk_candidates.clear();
    }

    pub fn advance_play_time(&mut self, seconds: f32) {
        self.state.advance_play_time(seconds);
        if seconds.is_finite() && seconds > 0.0 {
            self.session_play_seconds =
                (self.session_play_seconds + seconds as f64).min(i32::MAX as f64);
        }
    }

    pub fn play_seconds(&self, current_session: bool) -> i32 {
        if current_session {
            self.session_play_seconds as i32
        } else {
            self.state.play_seconds() as i32
        }
    }

    pub fn menu_tab(&self) -> Option<i32> {
        self.transient.menu_tab.get()
    }

    pub fn menu_forced(&self) -> bool {
        self.transient.menu_forced.get()
    }

    pub fn menu_input_blocked(&self) -> bool {
        self.menu_tab().is_some()
            || self.transient.help_open.get()
            || self.transient.menu_input_cooldown.get() > 0
    }

    pub fn help_open(&self) -> bool {
        self.transient.help_open.get()
    }

    pub fn set_help_open(&self, open: bool) {
        if self.transient.help_open.replace(open) && !open {
            self.transient.menu_input_cooldown.set(2);
        }
    }

    pub fn advance_menu_input_frame(&self) {
        self.transient
            .menu_input_cooldown
            .set(self.transient.menu_input_cooldown.get().saturating_sub(1));
    }

    pub fn set_menu_host_available(&self, available: bool) {
        self.transient.menu_host_available.set(available);
    }

    pub(crate) fn menu_entry_allowed(&self, tab: i32, forced: bool) -> bool {
        match tab {
            4 if !forced => self.state.player(3).is_some_and(|player| player.in_team),
            0..=6 => self.state.menu_enabled(tab),
            _ => false,
        }
    }

    pub(crate) fn open_menu_grant_allows(&self, tab: i32) -> bool {
        (tab == 4 && !self.menu_forced()) || self.state.menu_enabled(tab)
    }

    pub fn request_menu(&self, tab: i32, forced: bool) -> bool {
        if self.standalone_save_active()
            || self.camera_input_blocked()
            || !self.menu_entry_allowed(tab, forced)
            || !self.transient.menu_host_available.get()
        {
            return false;
        }
        self.transient.menu_tab.set(Some(tab));
        self.transient.menu_forced.set(forced);
        true
    }

    pub fn portable_save_active(&self) -> bool {
        self.transient.portable_save.get()
    }

    pub(crate) fn field_save_active(&self) -> bool {
        self.transient.field_save.get()
    }

    pub(crate) fn standalone_save_active(&self) -> bool {
        self.portable_save_active() || self.field_save_active()
    }

    pub(crate) fn request_field_save(&self) -> bool {
        if self.menu_input_blocked()
            || self.system_busy()
            || self.camera_input_blocked()
            || self.state.player_locked()
            || !self.transient.menu_host_available.get()
        {
            return false;
        }
        self.transient.menu_tab.set(Some(6));
        self.transient.field_save.set(true);
        true
    }

    pub(crate) fn take_field_save_cue(&self) -> bool {
        self.transient.pending_field_save_cue.replace(false)
    }

    pub(crate) fn request_portable_save(&self) -> bool {
        if self.menu_tab() != Some(1) || self.menu_forced() || !self.request_menu(6, false) {
            return false;
        }
        self.transient.portable_save.set(true);
        true
    }

    pub(crate) fn request_portable_save_in_category(&self, category: i32) -> bool {
        if !self.request_portable_save() {
            return false;
        }
        self.transient
            .portable_property_category
            .set(Some(category));
        true
    }

    /// Native Earth-pearl (`0xbfb` / `3067`) activation (`0x0047287e..0x004728a1`,
    /// `0x004735c0`): caches `3067` for the current Property category without
    /// consuming it, queues `WA43.wav`, schedules the current scene's
    /// `.csb::EarthBall()`, and closes the gameplay menu.
    pub(crate) fn request_earth_ball_in_category(&mut self, category: i32) -> bool {
        if self.menu_tab() != Some(1)
            || self.menu_forced()
            || self.system_busy()
            || self.state.player_locked()
            || !self.state.has_equipment(3067)
        {
            return false;
        }
        self.state.record_property_use(category, 3067);
        self.transient.pending_earth_ball.set(true);
        self.queue_ui_sound("WA43");
        self.close_menu();
        true
    }

    pub fn take_pending_earth_ball(&self) -> bool {
        self.transient.pending_earth_ball.replace(false)
    }

    pub(super) fn request_field_skill(&self) {
        self.transient.pending_field_skill.set(true);
    }

    pub(super) fn attach_portrait_field_actions(&mut self, actions: Weak<Cell<bool>>) {
        self.portrait_field_actions = actions;
        self.refresh_portrait_field_actions();
    }

    pub(super) fn set_arena_skill_enabled(&mut self, enabled: bool) {
        if self.portrait_field_actions.strong_count() == 0 {
            return;
        }
        self.state.set_arena_skill_enabled(enabled);
        self.refresh_portrait_field_actions();
    }

    pub(super) fn refresh_portrait_field_actions(&self) {
        if let Some(actions) = self.portrait_field_actions.upgrade()
            && let Some(mode) = self.catalog.as_ref().and_then(|catalog| {
                catalog.scene_type(self.state.scene_name(), self.state.block_name())
            })
        {
            actions.set(!matches!(mode, 0 | 1) && self.state.arena_skill_enabled());
        }
    }

    pub(super) fn take_pending_field_skill(&self) -> bool {
        self.transient.pending_field_skill.replace(false)
    }

    pub(super) fn request_field_signpost(&self) {
        self.transient.pending_field_signpost.set(true);
    }

    pub(super) fn take_pending_field_signpost(&self) -> bool {
        self.transient.pending_field_signpost.replace(false)
    }

    pub(super) fn field_signposts(
        &self,
    ) -> std::cell::RefMut<'_, VecDeque<super::scene::FieldSignpost>> {
        self.transient.field_signposts.borrow_mut()
    }

    pub fn queue_ui_sound(&self, sound: &'static str) {
        self.transient.pending_ui_sounds.borrow_mut().push(sound);
    }

    pub fn take_pending_ui_sounds(&self) -> Vec<&'static str> {
        std::mem::take(&mut *self.transient.pending_ui_sounds.borrow_mut())
    }

    pub(crate) fn request_system_action(&self, action: SystemAction) -> bool {
        if self.menu_tab() != Some(6)
            || self.system_busy()
            || self.menu_forced()
            || (self.standalone_save_active() && !matches!(action, SystemAction::Save(_)))
        {
            return false;
        }
        self.transient.system_action.set(Some(action));
        self.transient.system_busy.set(true);
        true
    }

    pub(crate) fn request_game_over_title(&self) {
        self.transient
            .system_action
            .set(Some(SystemAction::GameOverTitle));
    }

    pub(crate) fn has_pending_game_over_title(&self) -> bool {
        self.transient.system_action.get() == Some(SystemAction::GameOverTitle)
    }

    pub(super) fn request_final_movie_logo(&self) {
        self.transient
            .system_action
            .set(Some(SystemAction::FinalMovieLogo));
    }

    pub(crate) fn take_system_action(&self) -> Option<SystemAction> {
        self.transient.system_action.take()
    }

    pub fn system_busy(&self) -> bool {
        self.transient.system_busy.get()
    }

    pub fn system_message(&self) -> &str {
        &self.transient.system_message
    }

    pub(crate) fn finish_system_action(&mut self, message: String) {
        self.transient.system_busy.set(false);
        self.transient.system_message = message;
    }

    pub fn close_menu(&mut self) {
        if self.standalone_save_active() && self.system_busy() {
            return;
        }
        if self.transient.field_save.replace(false) {
            self.state.restore_party_resources(true);
            self.state.restore_party_resources(false);
            self.transient.pending_field_save_cue.set(true);
        }
        let returning = self.transient.portable_save.replace(false);
        if returning {
            if let Some(category) = self.transient.portable_property_category.take() {
                self.state.record_property_use(category, 3182);
            }
        }
        self.transient
            .menu_tab
            .set(if returning { Some(1) } else { None });
        self.transient.menu_forced.set(false);
        // Cover render-time mouse dismissal and the following controller tick.
        self.transient.menu_input_cooldown.set(2);
    }

    /// Fresh playthrough seeded with the PAL4 save namespace.
    pub fn new() -> Self {
        Self::from_state(Pal4PersistentState::new(PAL4_APP_NAME.to_string()))
    }

    /// Wrap an already-loaded persistent state (e.g. from a save slot).
    pub fn from_state(state: Pal4PersistentState) -> Self {
        let mut goods_open_conditions = [0; 20];
        goods_open_conditions[0] = 1;
        Self {
            loaded_movie_unlocks: state.movie_unlocks,
            state,
            portrait_field_actions: Weak::new(),
            random_talk_candidates: Vec::new(),
            goods_open_conditions,
            save_browser: Rc::default(),
            completed_rounds: None,
            transient: Pal4SessionTransient::default(),
            catalog: None,
            session_play_seconds: 0.0,
        }
    }

    pub fn state(&self) -> &Pal4PersistentState {
        &self.state
    }

    pub fn state_mut(&mut self) -> &mut Pal4PersistentState {
        &mut self.state
    }

    pub fn catalog(&self) -> Rc<GameplayCatalog> {
        self.catalog
            .as_ref()
            .expect("PAL4 gameplay catalog not installed")
            .clone()
    }

    pub fn install_catalog(&mut self, catalog: Rc<GameplayCatalog>) -> anyhow::Result<()> {
        if self.catalog.is_none()
            && self
                .state
                .player(0)
                .is_some_and(|player| player.base_stats.integers.is_empty())
        {
            self.state.initialize_players(&catalog)?;
        }
        self.catalog = Some(catalog);
        Ok(())
    }

    pub fn new_game(&mut self) -> anyhow::Result<()> {
        let catalog = self.catalog();
        let mut state = Pal4PersistentState::new(self.app_name().to_string());
        state.initialize_players(&catalog)?;
        self.state = state;
        self.session_play_seconds = 0.0;
        self.reset_transient();
        Ok(())
    }

    /// Overwrite the entire durable state (used when loading a slot via
    /// an external [`Pal4PersistentState`]).
    pub fn replace_state(&mut self, state: Pal4PersistentState) {
        self.loaded_movie_unlocks |= state.movie_unlocks;
        self.state = state;
        *self.transient.minimap.get_mut() = None;
        self.transient.pending_minimap_updates.get_mut().clear();
        *self.transient.camera_input.get_mut() = std::rc::Weak::new();
        self.transient.camera_collide_override.set(None);
        self.reset_camera_obstruction();
    }

    pub fn app_name(&self) -> &str {
        self.state.app_name()
    }

    fn completed_rounds_path() -> std::path::PathBuf {
        crate::ydirs::save_dir()
            .join(PAL4_APP_NAME)
            .join("completed_rounds.json")
    }

    pub(super) fn completed_rounds(&self) -> anyhow::Result<i32> {
        use anyhow::Context;

        let path = Self::completed_rounds_path();
        self.completed_rounds_at(&path)
            .with_context(|| format!("could not read {}", path.display()))
    }

    pub(super) fn increment_completed_rounds(&mut self) -> anyhow::Result<()> {
        use anyhow::Context;

        let path = Self::completed_rounds_path();
        self.increment_completed_rounds_at(&path)
            .with_context(|| format!("could not update {}", path.display()))
    }

    fn completed_rounds_at(&self, path: &std::path::Path) -> anyhow::Result<i32> {
        if let Some(count) = self.completed_rounds {
            return Ok(count);
        }
        match std::fs::read(path) {
            Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(0),
            Err(error) => Err(error.into()),
        }
    }

    fn increment_completed_rounds_at(&mut self, path: &std::path::Path) -> anyhow::Result<()> {
        let count = self.completed_rounds_at(path)?.wrapping_add(1);
        self.completed_rounds = Some(count);
        Pal4PersistentState::write_save_data(path, &serde_json::to_vec(&count)?)
    }

    fn movie_unlocks_path(&self) -> std::path::PathBuf {
        crate::ydirs::save_dir()
            .join(self.app_name())
            .join("movie_unlocks.json")
    }

    pub(super) fn unlock_movie(&self, flag_id: i32) -> anyhow::Result<()> {
        self.unlock_movie_at(&self.movie_unlocks_path(), flag_id)
    }

    pub(super) fn movie_unlocks(&self) -> anyhow::Result<u32> {
        self.movie_unlocks_at(&self.movie_unlocks_path())
    }

    fn unlock_movie_at(&self, path: &std::path::Path, flag_id: i32) -> anyhow::Result<()> {
        use anyhow::Context;

        let Some(bit) = 1u32.checked_shl(flag_id as u32) else {
            return Ok(());
        };
        let mask = self.movie_unlocks_at(path)? | bit;
        Pal4PersistentState::write_save_data(path, &serde_json::to_vec(&mask)?)
            .with_context(|| format!("could not update {}", path.display()))
    }

    fn movie_unlocks_at(&self, path: &std::path::Path) -> anyhow::Result<u32> {
        use anyhow::Context;

        let profile: u32 = match std::fs::read(path) {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .with_context(|| format!("could not decode {}", path.display()))?,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => 0,
            Err(error) => {
                return Err(error).with_context(|| format!("could not read {}", path.display()));
            }
        };
        Ok(profile | self.loaded_movie_unlocks)
    }

    fn title_quiz_results_path() -> std::path::PathBuf {
        crate::ydirs::save_dir()
            .join(PAL4_APP_NAME)
            .join("title_quiz_results.json")
    }

    pub(super) fn title_quiz_result(test_id: i32) -> anyhow::Result<i32> {
        Self::title_quiz_result_at(&Self::title_quiz_results_path(), test_id)
    }

    pub(super) fn record_title_quiz_pass(category: usize) -> anyhow::Result<()> {
        Self::record_title_quiz_pass_at(&Self::title_quiz_results_path(), category)
    }

    fn title_quiz_result_at(path: &std::path::Path, test_id: i32) -> anyhow::Result<i32> {
        if !(0..3).contains(&test_id) {
            return Ok(0);
        }
        Ok(Self::read_title_quiz_results(path)?[test_id as usize])
    }

    fn read_title_quiz_results(path: &std::path::Path) -> anyhow::Result<[i32; 3]> {
        use anyhow::Context;

        match std::fs::read(path) {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .with_context(|| format!("could not decode {}", path.display())),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok([0; 3]),
            Err(error) => Err(error).with_context(|| format!("could not read {}", path.display())),
        }
    }

    fn record_title_quiz_pass_at(path: &std::path::Path, category: usize) -> anyhow::Result<()> {
        use anyhow::Context;

        anyhow::ensure!(category < 3, "invalid PAL4 title quiz category {category}");
        let mut results = Self::read_title_quiz_results(path)?;
        results[category] = 1;
        Pal4PersistentState::write_save_data(path, &serde_json::to_vec(&results)?)
            .with_context(|| format!("could not update {}", path.display()))
    }

    // === Cross-frame coordination channels (transient) ===============
    //
    // All `&self` — interior mutability on Cell/RefCell. The agent
    // dispatcher, the loading-overlay driver, and the scripting
    // sysfn handlers all touch these through whatever clone of the
    // shared `Rc<RefCell<Pal4Session>>` they happen to hold.

    pub fn world_map_open(&self) -> bool {
        self.transient.world_map_open.get()
    }

    /// Mark the world map as open (called by `giShowWorldMap`'s
    /// continuation entry). Idempotent.
    pub fn open_world_map(&self) {
        self.transient.world_map_open.set(true);
        self.transient.world_map_states.borrow_mut().clear();
        self.transient.world_map_callback.borrow_mut().take();
    }

    pub fn set_world_map_state(&self, name: &str, state: i32) {
        self.transient
            .world_map_states
            .borrow_mut()
            .insert(name.to_ascii_uppercase(), state);
    }

    pub fn world_map_state(&self, name: &str) -> i32 {
        self.transient
            .world_map_states
            .borrow()
            .get(&name.to_ascii_uppercase())
            .copied()
            .unwrap_or(0)
    }

    pub fn buffer_world_map_callback(&self, name: String) {
        *self.transient.world_map_callback.borrow_mut() = Some(name);
    }

    pub fn take_world_map_callback(&self) -> Option<String> {
        let cb = self.transient.world_map_callback.borrow_mut().take();
        if cb.is_some() {
            self.transient.world_map_open.set(false);
        }
        cb
    }

    /// Buffer a `(scene, block)` destination for the next world-map
    /// continuation tick. Wired to `/v1/world_map/choose`. Consumed
    /// on the next tick — agents must re-supply a choice for each
    /// `giShowWorldMap` prompt.
    pub fn buffer_world_map_choice(&self, scene: String, block: String) {
        *self.transient.world_map_choice.borrow_mut() = Some((scene, block));
    }

    /// Take the buffered world-map choice (if any) and mark the
    /// world map closed. Returning `None` ≡ "still waiting, keep
    /// looping". Called from the `giShowWorldMap` continuation.
    pub fn take_world_map_choice(&self) -> Option<(String, String)> {
        let choice = self.transient.world_map_choice.borrow_mut().take();
        if choice.is_some() {
            self.transient.world_map_open.set(false);
        }
        choice
    }

    /// Snapshot of items currently queued for the next select-dialog.
    /// Returns an owned `Vec` (rather than a `Ref`) so callers can
    /// drop the session borrow immediately — the list is short
    /// (a handful of strings) so the clone is cheap.
    pub fn dialog_choices(&self) -> Vec<String> {
        self.transient
            .active_dialog_choices
            .borrow()
            .as_ref()
            .cloned()
            .unwrap_or_else(|| self.transient.pending_dialog_choices.borrow().clone())
    }

    pub fn show_dialog_choices(&self, choices: Vec<String>) {
        *self.transient.active_dialog_choices.borrow_mut() = Some(choices);
    }

    /// Retail stores this value but initializes the choice list's focus independently.
    pub(super) fn set_default_dialog_choice(&self, index: i32) {
        self.transient.default_dialog_choice.set(index);
    }

    /// Append one item to the pending dialog-choice list. Called
    /// from the `giSelectDialogAddItem` sysfn handler.
    pub fn push_dialog_choice(&self, item: String) {
        self.transient
            .pending_dialog_choices
            .borrow_mut()
            .push(item);
    }

    /// Buffer a 1-based choice for the active dialog, as supplied by
    /// `/v1/dialog/choose` (`1` = first item).
    pub fn buffer_dialog_choice(&self, index: i32) {
        self.transient.next_dialog_choice.set(Some(index));
    }

    pub fn poll_dialog_choice(&self, count: usize) -> Option<i32> {
        self.transient
            .next_dialog_choice
            .take()
            .filter(|&index| index > 0 && index as usize <= count)
    }

    pub(super) fn set_common_dialog_button(&self, button: i32) {
        self.transient.common_dialog_button.set(button);
    }

    pub(super) fn common_dialog_accepted(&self) -> bool {
        self.transient.common_dialog_button.get() == 1
    }

    pub(super) fn set_quest_dialog_accepted(&self, accepted: bool) {
        self.transient.quest_dialog_accepted.set(accepted);
    }

    pub(super) fn quest_dialog_accepted(&self) -> bool {
        self.transient.quest_dialog_accepted.get()
    }

    pub(super) fn begin_select_dialog(&self) {
        self.transient.last_select_dialog_choice.set(None);
    }

    pub(super) fn complete_select_dialog(&self, index: i32) {
        self.transient.last_select_dialog_choice.set(Some(index));
        self.transient.pending_dialog_choices.borrow_mut().clear();
        self.transient.default_dialog_choice.set(0);
    }

    pub(super) fn set_inn_dialog_result(&self, result: i32) {
        self.transient.inn_dialog_result.set(result);
    }

    pub(super) fn inn_dialog_result(&self) -> i32 {
        self.transient.inn_dialog_result.get()
    }

    /// Read the last zero-based selection; opening another selection resets it to -1.
    pub(super) fn last_select_dialog_choice(&self) -> i32 {
        self.transient.last_select_dialog_choice.get().unwrap_or(-1)
    }

    /// Arm a deferred scene transition. The director drains this on
    /// the next `update()` once the loading overlay has rendered,
    /// then calls [`take_pending_scene_load`] and runs `load_scene`
    /// synchronously while the overlay is still on screen. Callers
    /// (`giArenaLoad`, `giShowWorldMap`,
    /// `OpenPAL4Director::load_state`) `Yield` a continuation that
    /// resumes once [`deferred_load_generation`] advances. An
    /// overlapping request replaces the previous one — only the
    /// most recently requested transition runs.
    ///
    /// `silent` requests bypass the painted PAINTING / HOLDING
    /// overlay frames — the transition director still routes the
    /// scene swap through its Loading phase (so VM continuations
    /// see the generation bump and the scene cell update
    /// atomically), but no loading layout is rendered. Used by
    /// `giArenaLoad show_loading = 0`, where the original game
    /// intends an instant swap.
    pub fn request_scene_load(&self, request: PendingSceneLoad) {
        self.transient.pending_scene_load.replace(Some(request));
    }

    pub fn has_pending_scene_load(&self) -> bool {
        self.transient.pending_scene_load.borrow().is_some()
    }

    /// Peek at the pending (scene, block) without draining it.
    /// Used by the director to arm the loading overlay's state
    /// machine with the same names the continuation will see; the
    /// actual drain still happens via [`take_pending_scene_load`]
    /// when the overlay flips to LOAD_READY.
    pub fn peek_pending_scene_load(&self) -> Option<PendingSceneLoad> {
        self.transient.pending_scene_load.borrow().clone()
    }

    pub fn take_pending_scene_load(&self) -> Option<PendingSceneLoad> {
        self.transient.pending_scene_load.take()
    }

    /// Bump the generation + success flag after a deferred
    /// `load_scene` finishes. Continuations watching for completion
    /// resume once the generation has advanced past the value they
    /// captured when yielding.
    pub fn note_deferred_load_finished(&self, succeeded: bool) {
        self.transient.last_deferred_load_succeeded.set(succeeded);
        let prev = self.transient.deferred_load_generation.get();
        self.transient
            .deferred_load_generation
            .set(prev.wrapping_add(1));
    }

    pub fn deferred_load_generation(&self) -> u64 {
        self.transient.deferred_load_generation.get()
    }

    pub fn last_deferred_load_succeeded(&self) -> bool {
        self.transient.last_deferred_load_succeeded.get()
    }

    // --- Combat staging & transition channels --------------------------

    pub fn add_staged_combat_monster(&self, monster_id: i32, slot: usize) {
        self.transient
            .staged_combat
            .borrow_mut()
            .monsters
            .push(EncounterMonster::new(monster_id, slot));
    }

    pub fn config_staged_combat_param(
        &self,
        must_win: bool,
        round_limit: i32,
        round_limit_monster_id: i32,
        round_limit_outcome: i32,
    ) {
        let mut s = self.transient.staged_combat.borrow_mut();
        s.must_win = Some(must_win);
        s.round_limit = round_limit;
        s.round_limit_monster_id = round_limit_monster_id;
        if (0..=2).contains(&round_limit_outcome) {
            s.round_limit_outcome = Some(round_limit_outcome);
        }
    }

    pub fn config_staged_combat_bgm(&self, bgm: String) {
        self.transient.staged_combat.borrow_mut().bgm = (!bgm.is_empty()).then_some(bgm);
    }

    pub fn config_staged_combat_camera(&self, camera: String) {
        self.transient.staged_combat.borrow_mut().camera = (!camera.is_empty()).then_some(camera);
    }

    pub fn config_staged_combat_ground_camera(&self, camera: String) {
        self.transient.staged_combat.borrow_mut().ground_camera =
            (!camera.is_empty()).then_some(camera);
    }

    pub fn config_staged_combat_vip_monster(&self, monster_id: i32) {
        self.transient.staged_combat.borrow_mut().vip_monster_id =
            (monster_id != 0).then_some(monster_id);
    }

    /// Consume the staged combat setup and arm a pending battle transition.
    pub fn start_staged_combat(&self, combat_scene: String) -> bool {
        let staged = {
            let mut staged = self.transient.staged_combat.borrow_mut();
            if staged.monsters.is_empty() {
                return false;
            }
            std::mem::take(&mut *staged)
        };
        let defaults = BattleConfig::default();
        let config = BattleConfig {
            combat_scene,
            bgm: staged.bgm,
            camera: staged.camera,
            ground_camera: staged.ground_camera,
            vip_monster_id: staged.vip_monster_id,
            round_limit: staged.round_limit,
            round_limit_monster_id: staged.round_limit_monster_id,
            round_limit_outcome: staged
                .round_limit_outcome
                .unwrap_or(defaults.round_limit_outcome),
            force_manual_entry: staged.must_win.is_some(),
            allow_defeat_continue: staged.must_win == Some(false),
            forbidden_skills: self.state().forbidden_skills().clone(),
            ..defaults
        };
        self.request_battle(PendingBattleRequest {
            config,
            monsters: staged.monsters,
            source_monster_names: Vec::new(),
            seed: None,
        });
        true
    }

    pub fn request_battle(&self, request: PendingBattleRequest) {
        *self.transient.pending_battle.borrow_mut() = Some(request);
    }

    pub fn has_pending_battle(&self) -> bool {
        self.transient.pending_battle.borrow().is_some()
    }

    pub fn take_pending_battle(&self) -> Option<PendingBattleRequest> {
        self.transient.pending_battle.borrow_mut().take()
    }

    pub fn combat_generation(&self) -> u64 {
        self.transient.combat_generation.get()
    }

    pub fn finish_battle(
        &self,
        outcome: BattleOutcome,
        settlement: BattleSettlement,
        source_monster_names: Vec<String>,
    ) {
        self.transient.last_battle_outcome.set(Some(outcome));
        *self.transient.last_battle_settlement.borrow_mut() = Some(settlement);
        if !source_monster_names.is_empty() {
            *self.transient.completed_encounter_monsters.borrow_mut() =
                Some((source_monster_names, outcome));
        }
        let prev = self.transient.combat_generation.get();
        self.transient.combat_generation.set(prev.wrapping_add(1));
    }

    pub fn last_battle_outcome(&self) -> Option<BattleOutcome> {
        self.transient.last_battle_outcome.get()
    }

    pub fn last_battle_settlement(&self) -> Option<BattleSettlement> {
        self.transient.last_battle_settlement.borrow().clone()
    }

    pub fn take_completed_encounter_monsters(&self) -> Option<(Vec<String>, BattleOutcome)> {
        self.transient
            .completed_encounter_monsters
            .borrow_mut()
            .take()
    }

    /// Reset all cross-frame coordination channels. Called by
    /// [`load_slot`](Self::load_slot) before returning the snapshot,
    /// so a stale queued world-map pick / pending load / dialog
    /// choice from the previous playthrough doesn't leak into the
    /// loaded one. The deferred-load generation counter is *not*
    /// reset (it's monotonically increasing across the process
    /// lifetime — resetting it could re-fire a yielded continuation
    /// that already captured a higher baseline).
    fn reset_transient(&mut self) {
        let prev_gen = self.transient.deferred_load_generation.get();
        let prev_combat_gen = self.transient.combat_generation.get();
        let menu_host = self.transient.menu_host_available.get();
        let prev_texture_cache = self.transient.texture_cache.borrow().clone();
        self.transient = Pal4SessionTransient::default();
        self.transient.deferred_load_generation.set(prev_gen);
        self.transient.combat_generation.set(prev_combat_gen);
        self.transient.menu_host_available.set(menu_host);
        *self.transient.texture_cache.borrow_mut() = prev_texture_cache;
    }

    /// Persist the current playthrough to `slot`. Scene / block /
    /// leader / player-locked already live in `state` (the session is
    /// their single source of truth — `Pal4VmContext` writes them here
    /// directly). Fold in the live scene values, script globals, timer,
    /// and effective movie unlock mask at save time. Negative slots
    /// fold in the runtime values without accessing the profile or disk.
    pub fn save_runtime(
        &mut self,
        slot: i32,
        position: Option<Vec3>,
        direction: Option<f32>,
        camera: Option<Transform>,
        script_globals: Vec<u32>,
    ) {
        let result = self.try_save_runtime(slot, position, direction, camera, script_globals);
        if slot >= 0 {
            match result {
                Ok(()) => log::info!("Game saved to slot {slot}"),
                Err(error) => log::error!("Cannot save slot {slot}: {error:#}"),
            }
        }
    }

    pub(crate) fn try_save_runtime(
        &mut self,
        slot: i32,
        position: Option<Vec3>,
        direction: Option<f32>,
        camera: Option<Transform>,
        script_globals: Vec<u32>,
    ) -> anyhow::Result<()> {
        self.state.set_position(position);
        self.state.set_direction(direction);
        self.state.set_camera(camera);
        self.state.set_script_globals(script_globals);
        self.state.ui_timer_save_data = self.transient.ui_timer.borrow().remaining();
        anyhow::ensure!(slot >= 0, "Invalid save slot");
        self.snapshot_minimap();
        self.state.movie_unlocks = self.movie_unlocks()?;
        self.state.try_save(slot)
    }

    /// Load `slot` from disk into this session, returning the
    /// [`RuntimeSnapshot`] the director applies to the running context.
    /// Errors (propagated) when the slot file is missing or malformed —
    /// the caller decides whether that is fatal.
    ///
    /// Also clears the transient coordination channels (see
    /// [`reset_transient`](Self::reset_transient)).
    pub fn load_slot(&mut self, slot: i32) -> anyhow::Result<RuntimeSnapshot> {
        let state = Pal4PersistentState::load(self.app_name(), slot)?;
        Ok(self.restore_saved_state(state))
    }

    pub(crate) fn restore_saved_state(&mut self, state: Pal4PersistentState) -> RuntimeSnapshot {
        let snapshot = RuntimeSnapshot {
            scene_name: state.scene_name().to_string(),
            block_name: state.block_name().to_string(),
            sub_block_name: state.sub_block_name().to_string(),
            leader: state.leader(),
            position: state.position(),
            direction: state.direction(),
            camera: state.camera().cloned(),
            camera_target: state.camera_target(),
            camera_quake: state.camera_quake().cloned(),
            player_locked: state.player_locked(),
            script_globals: state.script_globals().to_vec(),
        };
        // Loading a story slot grants its bits to the active profile without
        // writing the profile file. Explicit unlocks and later saves see the union.
        self.loaded_movie_unlocks |= state.movie_unlocks;
        self.state = state;
        self.reset_transient();
        snapshot
    }
}

impl Default for Pal4Session {
    fn default() -> Self {
        Self::new()
    }
}

/// Shared, app-lifetime handle to the playthrough session.
///
/// Phase 7 (shared-ownership model): the session lives behind a single
/// `Rc<RefCell<Pal4Session>>` owned by `Pal4Service`. Each story
/// director's `Pal4VmContext` holds a *clone* of this handle, so the
/// session is the same object across mode switches and is reachable
/// from app-lifetime code (the agent dispatcher) — no move, no copy.
/// The previous `Pal4SessionPark` (which moved the session in/out) is
/// gone; `Pal4Service` owns the handle directly.
pub type Pal4SessionHandle = Rc<RefCell<Pal4Session>>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arena_skill_ignores_absent_portrait_and_round_trips_through_story_state() {
        let mut session = Pal4Session::new();
        session.set_arena_skill_enabled(false);
        assert!(session.state().arena_skill_enabled());

        let actions = Rc::new(Cell::new(true));
        session.attach_portrait_field_actions(Rc::downgrade(&actions));
        session.set_arena_skill_enabled(false);
        assert!(actions.get(), "without a mode the widget is unchanged");

        let mut save = serde_json::to_value(session.state()).unwrap();
        let restored = serde_json::from_value(save.clone()).unwrap();
        session.restore_saved_state(restored);
        assert!(!session.state().arena_skill_enabled());

        save.as_object_mut().unwrap().remove("arena_skill_disabled");
        let legacy: Pal4PersistentState = serde_json::from_value(save).unwrap();
        assert!(legacy.arena_skill_enabled());

        drop(actions);
        session.set_arena_skill_enabled(true);
        assert!(!session.state().arena_skill_enabled());
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn arena_skill_visibility_follows_authored_scene_type_and_preserves_missing_mode() {
        let root = std::env::var("PAL4_ASSET_ROOT").expect("set PAL4_ASSET_ROOT");
        let vfs = packfs::init_virtual_fs(&root, None);
        let mut session = Pal4Session::new();
        session
            .install_catalog(Rc::new(GameplayCatalog::load(&vfs).unwrap()))
            .unwrap();
        let actions = Rc::new(Cell::new(true));
        session.attach_portrait_field_actions(Rc::downgrade(&actions));

        let set_block = |session: &mut Pal4Session, scene: &str, section: &str| {
            session.state_mut().set_scene(scene.into(), section.into());
            session.refresh_portrait_field_actions();
        };
        set_block(&mut session, "M03", "1");
        assert!(actions.get());
        session.set_arena_skill_enabled(false);
        assert!(!actions.get());
        set_block(&mut session, "M15", "2");
        assert!(!actions.get());
        session.set_arena_skill_enabled(true);
        assert!(actions.get());
        for section in ["Q01", "N01", "missing"] {
            set_block(&mut session, "Q01", section);
            assert!(!actions.get());
        }
        assert!(session.state().arena_skill_enabled());
    }

    #[test]
    fn title_quiz_updates_only_the_passing_profile_category() {
        let path = std::env::temp_dir().join(format!(
            "pal4-title-quiz-{}-{}.json",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        assert_eq!(Pal4Session::title_quiz_result_at(&path, 1).unwrap(), 0);
        assert!(!path.exists());
        std::fs::write(&path, b"[7,0,-9]").unwrap();
        Pal4Session::record_title_quiz_pass_at(&path, 1).unwrap();
        assert_eq!(
            Pal4Session::read_title_quiz_results(&path).unwrap(),
            [7, 1, -9]
        );
        assert_eq!(Pal4Session::title_quiz_result_at(&path, 2).unwrap(), -9);
        assert!(Pal4Session::record_title_quiz_pass_at(&path, 3).is_err());

        std::fs::write(&path, b"invalid").unwrap();
        assert!(Pal4Session::title_quiz_result_at(&path, 0).is_err());
        assert_eq!(Pal4Session::title_quiz_result_at(&path, -1).unwrap(), 0);
        assert_eq!(Pal4Session::title_quiz_result_at(&path, 3).unwrap(), 0);
        assert!(Pal4Session::record_title_quiz_pass_at(&path, 0).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"invalid");
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn movie_unlocks_persist_and_duplicates_rewrite_the_profile() {
        let session = Pal4Session::new();
        let path = std::env::temp_dir().join(format!(
            "pal4-movie-unlocks-{}-{}.json",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        for id in [-1, 32, i32::MIN] {
            session.unlock_movie_at(&path, id).unwrap();
        }
        assert!(!path.exists());

        for id in [0, 1, 5, 31] {
            session.unlock_movie_at(&path, id).unwrap();
        }
        let mask = (1u32 << 31) | (1 << 5) | (1 << 1) | 1;
        assert_eq!(std::fs::read_to_string(&path).unwrap(), mask.to_string());
        let padded = format!(" {mask}\n");
        std::fs::write(&path, &padded).unwrap();
        session.unlock_movie_at(&path, 32).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), padded);
        session.unlock_movie_at(&path, 5).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), mask.to_string());

        std::fs::write(&path, "invalid").unwrap();
        assert!(session.unlock_movie_at(&path, 2).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"invalid");
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn movie_unlocks_merge_when_loading_older_and_newer_story_slots() {
        let dir = std::env::temp_dir().join(format!(
            "pal4-movie-story-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let namespace = dir.to_str().unwrap().to_owned();
        let mut session = Pal4Session::from_state(Pal4PersistentState::new(namespace.clone()));
        let profile_path = session.movie_unlocks_path();
        let slot = |index| Pal4PersistentState::slot_path(&namespace, index);

        session.unlock_movie(5).unwrap();
        session.unlock_movie(31).unwrap();
        session
            .try_save_runtime(1, None, None, None, vec![])
            .unwrap();
        let story_mask = (1u32 << 31) | (1 << 5);
        let mut legacy: serde_json::Value =
            serde_json::from_slice(&std::fs::read(slot(1)).unwrap()).unwrap();
        assert_eq!(legacy["MovieFlag"], story_mask);
        legacy.as_object_mut().unwrap().remove("MovieFlag");
        std::fs::write(slot(0), serde_json::to_vec(&legacy).unwrap()).unwrap();

        // The profile and the loaded slot overlap on bit 5. Loading the
        // legacy slot next must not revoke either source's unlocks.
        let profile_mask = (1u32 << 9) | (1 << 5);
        std::fs::write(&profile_path, profile_mask.to_string()).unwrap();
        session.load_slot(1).unwrap();
        session.load_slot(0).unwrap();
        let merged = profile_mask | story_mask;
        assert_eq!(session.movie_unlocks_at(&profile_path).unwrap(), merged);
        assert_eq!(
            std::fs::read_to_string(&profile_path).unwrap(),
            profile_mask.to_string()
        );
        session
            .try_save_runtime(2, None, None, None, vec![])
            .unwrap();
        assert_eq!(
            Pal4PersistentState::load(&namespace, 2)
                .unwrap()
                .movie_unlocks,
            merged
        );
        session.unlock_movie(2).unwrap();
        assert_eq!(
            std::fs::read_to_string(&profile_path).unwrap(),
            (merged | (1 << 2)).to_string()
        );
        for index in 0..=2 {
            std::fs::remove_file(slot(index)).unwrap();
        }
        std::fs::remove_file(profile_path).unwrap();
        std::fs::remove_dir(dir.join("Save")).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn completed_rounds_persist_across_slot_restore_and_restart() {
        let path = std::env::temp_dir().join(format!(
            "pal4-completed-rounds-{}-{}.json",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let mut session = Pal4Session::new();
        let old_slot = session.state().clone();
        session.increment_completed_rounds_at(&path).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "1");
        session.restore_saved_state(old_slot);
        session.increment_completed_rounds_at(&path).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "2");

        let mut restarted = Pal4Session::new();
        restarted.increment_completed_rounds_at(&path).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "3");
        std::fs::write(&path, i32::MAX.to_string()).unwrap();
        Pal4Session::new()
            .increment_completed_rounds_at(&path)
            .unwrap();
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            i32::MIN.to_string()
        );
        std::fs::write(&path, "invalid").unwrap();
        assert!(
            Pal4Session::new()
                .increment_completed_rounds_at(&path)
                .is_err()
        );
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "invalid");
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn scripted_hint_replaces_reward_at_authored_position_and_renews_expiry() {
        let mut session = Pal4Session::new();
        session.show_reward_notice("reward".into());
        session.advance_hint_notice(0.75);

        session.show_script_hint("first".into(), [0.25, 0.75]);
        session.advance_hint_notice(2.);
        assert_eq!(session.hint_notice(), Some(("first", [0.25, 0.75])));

        session.show_script_hint("second".into(), [0.75, 0.25]);
        session.advance_hint_notice(2.25);
        assert_eq!(session.hint_notice(), Some(("second", [0.75, 0.25])));
        session.advance_hint_notice(0.25);
        assert!(session.hint_notice().is_none());
    }

    #[test]
    fn reward_replaces_scripted_hint_and_restores_reward_position_and_duration() {
        let mut session = Pal4Session::new();
        session.show_script_hint("hint".into(), [0.25, 0.75]);
        session.show_reward_notice("reward".into());
        assert_eq!(session.hint_notice(), Some(("reward", [0.5, 0.15])));
        session.advance_hint_notice(1.);
        assert!(session.hint_notice().is_none());
    }

    #[test]
    fn random_talk_draws_with_replacement_and_preserves_duplicate_candidates() {
        let mut session = Pal4Session::new();
        let random = super::super::random::Pal4CrtRandom::new();
        session.push_random_talk("first".into());
        session.push_random_talk("first".into());
        session.push_random_talk("third".into());
        // Seed 1 produces 41, 18467 and 6334: indices 2, 2 and 1.
        for expected in ["third", "third", "first"] {
            assert_eq!(
                session.select_random_talk(&random).as_deref(),
                Some(expected)
            );
        }
        session.release_random_talk();
        let before = *random.state();
        assert_eq!(session.select_random_talk(&random), None);
        assert_eq!(*random.state(), before);
        session.push_random_talk("replacement".into());
        assert_eq!(
            session.select_random_talk(&random).as_deref(),
            Some("replacement")
        );
        assert_ne!(*random.state(), before, "even a singleton consumes a draw");
    }

    #[test]
    fn goods_open_conditions_are_independent_of_save_snapshots() {
        let mut session = Pal4Session::new();
        let snapshot = session.state().clone();
        assert_eq!(session.goods_open_condition(0), 1);
        assert_eq!(session.goods_open_condition(19), 0);
        session.set_goods_open_condition(19, 7);
        session.set_goods_open_condition(-1, 9);
        session.restore_saved_state(snapshot);
        assert_eq!(session.goods_open_condition(19), 7);
        assert_eq!(session.goods_open_condition(0), 1);
        assert_eq!(session.goods_open_condition(20), 0);
    }

    #[test]
    fn minimap_exploration_mode_ignores_invalid_values_and_resets_on_load() {
        let mut session = Pal4Session::new();
        assert!(session.minimap_exploring());
        session.set_minimap_expmode(1);
        session.set_minimap_expmode(-1);
        assert!(!session.minimap_exploring());
        session.set_minimap_expmode(0);
        assert!(session.minimap_exploring());

        session.set_minimap_expmode(1);
        session.restore_saved_state(session.state().clone());
        assert!(session.minimap_exploring());
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn minimap_interior_suppression_is_independent_of_reveal_mode_and_user_toggle() {
        let root = std::env::var("PAL4_ASSET_ROOT").unwrap();
        let vfs = packfs::init_virtual_fs(&root, None);
        let mut session = Pal4Session::new();
        session
            .install_catalog(Rc::new(GameplayCatalog::load(&vfs).unwrap()))
            .unwrap();

        session.state_mut().set_scene("Q01".into(), "Q01".into());
        session.setup_field_minimap(&vfs);
        assert!(session.minimap_surface_visible(true));

        session.state_mut().set_scene("Q01".into(), "N01".into());
        session.setup_field_minimap(&vfs);
        assert!(!session.minimap_surface_visible(true));
        session.set_minimap_expmode(0);
        assert!(session.minimap_exploring());
        assert!(!session.minimap_surface_visible(true));

        session
            .state_mut()
            .set_scene("Q01".into(), "missing".into());
        session.setup_field_minimap(&vfs);
        assert!(!session.minimap_surface_visible(true));

        session.state_mut().set_scene("M08".into(), "2".into());
        session.setup_field_minimap(&vfs);
        assert!(!session.minimap_surface_visible(false));
        assert!(session.minimap_surface_visible(true));
    }

    #[test]
    fn camera_modes_restore_authored_collision_defaults() {
        let mut session = Pal4Session::new();
        assert!(session.camera_collide_enabled());
        for mode in 0..=5 {
            let expected = matches!(mode, 0 | 5);
            assert!(session.select_camera_mode(mode));
            assert_eq!(session.camera_collide_enabled(), expected);
            session.set_camera_collide_enabled(!expected);
            assert!(!session.select_camera_mode(6));
            assert_eq!(session.camera_collide_enabled(), !expected);
            assert!(session.select_camera_mode(mode));
            assert_eq!(session.camera_collide_enabled(), expected);
        }

        let mut restored = session.state().clone();
        assert!(restored.set_camera_mode(2));
        session.set_camera_collide_enabled(true);
        session.replace_state(restored);
        assert!(!session.camera_collide_enabled());
    }

    #[test]
    fn menu_requests_respect_grants_and_block_closing_input_without_changing_script_lock() {
        let mut session = Pal4Session::new();
        assert!(!session.request_menu(1, false));
        session.set_menu_host_available(true);
        assert!(session.request_menu(1, true));
        assert!(session.menu_forced());
        assert!(session.state().player_locked());
        session.close_menu();
        assert!(session.menu_input_blocked());
        session.advance_menu_input_frame();
        assert!(session.menu_input_blocked());
        session.advance_menu_input_frame();
        assert!(!session.menu_input_blocked());
        assert!(session.state().player_locked());
        assert!(session.request_menu(3, true));
        assert!(session.request_menu(4, true));
        assert!(session.request_menu(5, true));
        assert!(!session.request_menu(7, true));
        session.close_menu();
        let mut session = session;
        session.state_mut().grant_menu(1, false);
        assert!(!session.request_menu(1, true));
    }

    #[test]
    fn system_requests_are_single_flight_and_never_accepted_by_forced_script_menus() {
        let mut session = Pal4Session::new();
        session.set_menu_host_available(true);
        assert!(!session.request_system_action(SystemAction::Save(1)));
        assert!(session.request_menu(6, true));
        assert!(!session.request_system_action(SystemAction::Save(1)));
        assert!(session.request_menu(6, false));
        assert!(session.request_system_action(SystemAction::Save(1)));
        assert!(!session.request_system_action(SystemAction::Exit));
        assert_eq!(session.take_system_action(), Some(SystemAction::Save(1)));
        assert!(session.system_busy());
        session.finish_system_action("saved".into());
        assert!(!session.system_busy());
        assert!(session.request_system_action(SystemAction::Load(100)));
        let state = session.state().clone();
        session.restore_saved_state(state);
        assert!(!session.system_busy());
        assert_eq!(session.take_system_action(), None);
        assert_eq!(session.menu_tab(), None);
        assert_eq!(session.system_message(), "");
    }

    #[test]
    fn field_save_closes_to_adventure_and_recovers_only_the_party() {
        let mut session = Pal4Session::new();
        session.set_menu_host_available(true);
        assert!(!session.request_field_save(), "player is still locked");
        session.state_mut().set_player_locked(false);
        session.state_mut().grant_menu(6, false);
        session.state_mut().set_in_team(0, true);
        {
            let member = session.state_mut().player_mut(0);
            member.hp = 10;
            member.mp = 15;
            member.max_hp = 100;
            member.max_mp = 60;
            member.rage = 21;
        }
        {
            let absent = session.state_mut().player_mut(1);
            absent.in_team = false;
            absent.hp = 8;
            absent.max_hp = 90;
        }
        assert!(session.request_field_save());
        assert!(session.field_save_active());
        assert!(!session.portable_save_active());
        assert_eq!(session.state().player(0).unwrap().hp, 10);
        assert!(!session.request_system_action(SystemAction::Load(1)));
        assert!(!session.request_system_action(SystemAction::Title));
        assert!(session.request_system_action(SystemAction::Save(1)));
        session.close_menu();
        assert!(session.field_save_active());
        assert!(!session.take_field_save_cue());
        assert_eq!(session.take_system_action(), Some(SystemAction::Save(1)));
        session.finish_system_action("saved".into());
        session.close_menu();
        assert_eq!(session.menu_tab(), None);
        let member = session.state().player(0).unwrap();
        assert_eq!((member.hp, member.mp, member.rage), (100, 60, 21));
        assert_eq!(session.state().player(1).unwrap().hp, 8);
        assert!(session.take_field_save_cue());
        assert!(!session.take_field_save_cue());
        session.advance_menu_input_frame();
        session.advance_menu_input_frame();
        session.state_mut().player_mut(0).hp = 3;
        assert!(session.request_field_save());
        session.close_menu();
        assert_eq!(session.take_system_action(), None);
        assert_eq!(session.state().player(0).unwrap().hp, 100);
        assert!(session.take_field_save_cue());
    }

    #[test]
    fn portable_property_use_cache_waits_for_hide_and_does_not_leak_through_restore() {
        let mut session = Pal4Session::new();
        session.set_menu_host_available(true);
        session.state_mut().add_equipment(3182, 2);
        assert!(session.request_menu(1, false));
        assert!(session.request_portable_save_in_category(2));
        session.state_mut().remove_equipment(3182, 1);
        let before_hide = session.state().clone();
        assert!(session.request_system_action(SystemAction::Save(96)));
        session.close_menu();
        assert_eq!(session.state().cached_property(2), 0);
        session.take_system_action();
        session.finish_system_action("save failed".into());
        assert_eq!(session.state().cached_property(2), 0);
        session.close_menu();
        assert_eq!(session.state().cached_property(2), 3182);
        session.restore_saved_state(before_hide);
        session.close_menu();
        assert_eq!(session.state().cached_property(2), 0);
        assert!(!session.portable_save_active());
    }

    #[test]
    fn portable_save_returns_only_when_closed_and_never_survives_state_restoration() {
        for result in ["saved", "save failed"] {
            let mut session = Pal4Session::new();
            session.set_menu_host_available(true);
            assert!(!session.request_portable_save());
            assert!(session.request_menu(1, true));
            assert!(!session.request_portable_save());
            assert!(session.request_menu(1, false));
            let state = serde_json::to_value(session.state()).unwrap();
            assert!(session.request_portable_save());
            assert!(!session.request_menu(2, false));
            assert!(!session.request_menu(6, true));
            assert!(!session.request_system_action(SystemAction::Load(1)));
            assert!(!session.request_system_action(SystemAction::Title));
            assert!(!session.request_system_action(SystemAction::Exit));
            assert!(session.request_system_action(SystemAction::Save(1)));
            session.close_menu();
            assert_eq!(
                session.menu_tab(),
                Some(6),
                "pending save cannot be dismissed"
            );
            session.take_system_action();
            session.finish_system_action(result.into());
            assert_eq!(
                session.menu_tab(),
                Some(6),
                "completion does not hide SaveWindow"
            );
            session.close_menu();
            assert_eq!(session.menu_tab(), Some(1));
            assert!(!session.portable_save_active());
            assert!(session.menu_input_blocked());
            assert_eq!(serde_json::to_value(session.state()).unwrap(), state);
            assert!(session.request_menu(6, false));
            session.close_menu();
            assert_eq!(
                session.menu_tab(),
                None,
                "ordinary System has no return context"
            );
            assert!(session.request_menu(1, false));
            assert!(session.request_portable_save());
            session.restore_saved_state(session.state().clone());
            assert!(!session.portable_save_active());
            assert_eq!(session.menu_tab(), None);
            assert!(session.request_menu(6, false));
            session.close_menu();
            assert_eq!(
                session.menu_tab(),
                None,
                "load must discard the old return context"
            );
        }
    }

    #[test]
    fn save_runtime_folds_scene_derived_values_into_state() {
        // Negative slot makes `Pal4PersistentState::save` a no-op, so
        // this exercises the runtime fold without touching disk.
        // scene/block/leader/player_locked are the session's own state
        // (written live by Pal4VmContext), so they are set directly;
        // position/direction/camera/globals are scene-derived and
        // folded in by `save_runtime`.
        let mut session = Pal4Session::new();
        session
            .state_mut()
            .set_scene("m05".to_string(), "3".to_string());
        session.state_mut().set_leader(2);
        session.state_mut().set_player_locked(true);

        session.save_runtime(
            -1,
            Some(Vec3::new(1.0, 2.0, 3.0)),
            Some(90.0),
            None,
            vec![7, 8, 9],
        );

        let state = session.state();
        assert_eq!(state.scene_name(), "m05");
        assert_eq!(state.block_name(), "3");
        assert_eq!(state.leader(), 2);
        let pos = state.position().expect("position set");
        assert_eq!((pos.x, pos.y, pos.z), (1.0, 2.0, 3.0));
        assert_eq!(state.direction(), Some(90.0));
        assert!(state.player_locked());
        assert_eq!(state.script_globals(), &[7, 8, 9]);
    }

    #[test]
    fn ui_timer_save_data_round_trips_without_restoring_the_live_timer() {
        let mut session = Pal4Session::new();
        session.ui_timer().start(30, "expiry".into());
        assert_eq!(session.state().ui_timer_save_data, 0);
        session.save_runtime(-1, None, None, None, Vec::new());
        assert_eq!(session.ui_timer_displayed(), Some(30));
        assert_eq!(session.state().ui_timer_save_data, 29);

        let saved = serde_json::to_string(session.state()).unwrap();
        session.ui_timer().clear();
        session.restore_saved_state(serde_json::from_str(&saved).unwrap());
        assert_eq!(session.ui_timer_displayed(), None);
        assert_eq!(session.state().ui_timer_save_data, 29);
        let saved_seconds = session.state().ui_timer_save_data;
        session.ui_timer().start(saved_seconds, "expiry".into());
        assert_eq!(session.ui_timer_displayed(), Some(29));
        assert_eq!(session.ui_timer().remaining(), 28);
    }

    #[test]
    fn shared_handle_mutation_is_visible_through_other_clones() {
        // Two clones of the same handle observe each other's writes —
        // this is what lets the active director and app-lifetime code
        // (the agent dispatcher) share one live session.
        let handle: Pal4SessionHandle = Rc::new(RefCell::new(Pal4Session::new()));
        let director_view = handle.clone();
        let app_view = handle.clone();

        director_view.borrow_mut().state_mut().add_money(500);
        director_view
            .borrow_mut()
            .state_mut()
            .set_scene("m07".to_string(), "2".to_string());

        assert_eq!(app_view.borrow().state().money(), 500);
        assert_eq!(app_view.borrow().state().scene_name(), "m07");
        assert_eq!(app_view.borrow().state().block_name(), "2");
    }

    #[test]
    fn session_survives_story_battle_story_round_trip() {
        // Shared-ownership reproduction of the director hand-off: the
        // app-lifetime owner keeps the canonical handle; story A mutates
        // through its clone and is dropped (entering battle); the
        // returning story B gets a fresh clone of the *same* handle and
        // sees the progress.
        let owner: Pal4SessionHandle = Rc::new(RefCell::new(Pal4Session::new()));

        // Story A: clone the handle, accrue durable progress, drop it.
        {
            let story_a = owner.clone();
            story_a.borrow_mut().state_mut().add_money(500);
            story_a
                .borrow_mut()
                .state_mut()
                .set_scene("m07".to_string(), "2".to_string());
        } // story_a's clone dropped (battle); the owner keeps the session.

        // Story B: a fresh clone of the same handle.
        let story_b = owner.clone();
        assert_eq!(
            story_b.borrow().state().money(),
            500,
            "money must survive the story->battle->story round trip"
        );
        assert_eq!(story_b.borrow().state().scene_name(), "m07");
        assert_eq!(story_b.borrow().state().block_name(), "2");
    }

    #[test]
    #[should_panic(expected = "already borrowed")]
    fn nested_borrow_panics_documents_the_hazard() {
        // The cost of the shared model: a held shared borrow across a
        // mutable borrow panics at runtime (instead of failing to
        // compile). Accessors must therefore drop their guards at
        // statement end — this test documents the failure mode.
        let handle: Pal4SessionHandle = Rc::new(RefCell::new(Pal4Session::new()));
        let _held = handle.borrow();
        handle.borrow_mut().state_mut().add_money(1);
    }

    #[test]
    fn transient_channels_round_trip_with_interior_mutability() {
        // All coordination channels are `&self` so the agent
        // dispatcher / VM / overlay driver can write through any
        // clone of the shared session handle without acquiring a
        // mutable borrow. Verify each channel's set / read /
        // consume contract.
        let session = Pal4Session::new();

        // World-map open + choice.
        assert!(!session.world_map_open());
        session.open_world_map();
        assert!(session.world_map_open());
        assert_eq!(session.take_world_map_choice(), None);
        // No choice → take is a no-op on the open flag.
        assert!(session.world_map_open());
        session.buffer_world_map_choice("m01".to_string(), "2".to_string());
        let choice = session.take_world_map_choice();
        assert_eq!(choice, Some(("m01".to_string(), "2".to_string())));
        // Taking a choice clears the open flag.
        assert!(!session.world_map_open());

        // Dialog choices.
        session.push_dialog_choice("yes".to_string());
        session.push_dialog_choice("no".to_string());
        assert_eq!(
            session.dialog_choices(),
            vec!["yes".to_string(), "no".to_string()]
        );
        session.buffer_dialog_choice(7);
        assert_eq!(session.poll_dialog_choice(7), Some(7));
        assert_eq!(session.dialog_choices().len(), 2);

        // Deferred scene load.
        let gen0 = session.deferred_load_generation();
        assert!(!session.has_pending_scene_load());
        let request = PendingSceneLoad {
            scene: "Q01".into(),
            block: "N01".into(),
            silent: true,
            wait_for_arena_ready: true,
            ..Default::default()
        };
        session.request_scene_load(request.clone());
        assert!(session.has_pending_scene_load());
        assert_eq!(session.peek_pending_scene_load(), Some(request.clone()));
        assert_eq!(session.take_pending_scene_load(), Some(request));
        assert!(!session.has_pending_scene_load());
        session.note_deferred_load_finished(true);
        assert!(session.last_deferred_load_succeeded());
        assert_eq!(session.deferred_load_generation(), gen0.wrapping_add(1));
    }

    #[test]
    fn load_slot_clears_transient_but_preserves_generation() {
        // load_slot must drop stale queued coordination so a queued
        // world-map pick / pending scene transition from before the
        // load doesn't fire against the freshly restored state.
        // The deferred-load *generation* counter, however, is
        // monotonic for the process: resetting it could re-fire a
        // continuation that captured a higher baseline.
        //
        // The slot doesn't actually exist on disk; we expect
        // load_slot to error and we then verify reset_transient
        // separately (via a fresh test) — but the success path is
        // exercised by the live PAL4 smoke. Here we test the
        // private reset_transient directly.
        let mut session = Pal4Session::new();
        session.open_world_map();
        session.buffer_dialog_choice(3);
        session.set_dialog_open(true);
        session.set_common_dialog_button(1);
        session.set_quest_dialog_accepted(true);
        session.request_scene_load(PendingSceneLoad {
            scene: "m07".into(),
            block: "1".into(),
            ..Default::default()
        });
        session.note_deferred_load_finished(true);
        let gen_before = session.deferred_load_generation();

        session.reset_transient();

        assert!(!session.world_map_open());
        assert_eq!(session.take_world_map_choice(), None);
        assert!(!session.has_pending_scene_load());
        assert!(!session.last_deferred_load_succeeded());
        // Generation preserved across reset.
        assert_eq!(session.deferred_load_generation(), gen_before);
        assert!(!session.common_dialog_accepted());
        assert!(!session.quest_dialog_accepted());
        assert!(!session.player_input_blocked());
    }

    #[test]
    fn dialogs_block_player_input_without_freezing_the_vm_and_preserve_index_conventions() {
        let session = Pal4Session::new();
        let locked = session.state().player_locked();
        session.set_dialog_open(true);
        assert!(session.player_input_blocked());
        assert!(!session.menu_input_blocked());
        session.buffer_dialog_choice(3);
        assert_eq!(session.poll_dialog_choice(2), None);
        session.buffer_dialog_choice(2);
        assert_eq!(session.poll_dialog_choice(2), Some(2));
        session.complete_select_dialog(1);
        assert_eq!(session.poll_dialog_choice(2), None);
        assert_eq!(session.last_select_dialog_choice(), 1);
        session.set_dialog_open(false);
        assert!(session.player_input_blocked());
        session.advance_menu_input_frame();
        assert!(session.player_input_blocked());
        session.advance_menu_input_frame();
        assert!(!session.player_input_blocked());
        assert_eq!(session.state().player_locked(), locked);
    }

    #[test]
    fn select_dialog_reads_keep_the_result_and_leave_pending_input_alone() {
        let session = Pal4Session::new();
        session.push_dialog_choice("first".into());
        session.push_dialog_choice("second".into());
        session.set_default_dialog_choice(-1);
        session.begin_select_dialog();
        session.buffer_dialog_choice(2);
        assert_eq!(session.last_select_dialog_choice(), -1);
        assert_eq!(session.poll_dialog_choice(2), Some(2));
        assert_eq!(session.transient.default_dialog_choice.get(), -1);
        assert_eq!(session.dialog_choices().len(), 2);

        session.complete_select_dialog(1);
        assert_eq!(session.last_select_dialog_choice(), 1);
        assert_eq!(session.last_select_dialog_choice(), 1);
        assert_eq!(session.transient.default_dialog_choice.get(), 0);
        assert!(session.dialog_choices().is_empty());

        session.begin_select_dialog();
        assert_eq!(session.last_select_dialog_choice(), -1);
    }

    #[test]
    fn play_time_round_trips_without_rewinding_the_current_session_clock() {
        let mut session = Pal4Session::new();
        session.advance_play_time(3600.5);
        let json = serde_json::to_string(session.state()).unwrap();
        session.advance_play_time(60.5);
        session.replace_state(serde_json::from_str(&json).unwrap());
        assert_eq!(session.play_seconds(false), 3600);
        assert_eq!(session.play_seconds(true), 3661);
        session.reset_transient();
        for invalid in [f32::NAN, f32::INFINITY, -1.0] {
            session.advance_play_time(invalid);
        }
        assert_eq!(session.play_seconds(true), 3661);
        let restored = Pal4Session::from_state(serde_json::from_str(&json).unwrap());
        assert_eq!(restored.play_seconds(false), 3600);
        assert_eq!(restored.play_seconds(true), 0);
    }
}
