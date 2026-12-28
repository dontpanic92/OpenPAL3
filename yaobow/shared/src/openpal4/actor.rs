use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use crosscom::ComRc;
use radiance::{
    comdef::{
        IAnimationEventObserver, IAnimationEventObserverImpl, IArmatureComponent,
        IArmatureComponentExt, IComponentImpl, IEntity,
    },
    components::mesh::{
        event::AnimationEvent,
        skinned_mesh::{AnimKeyFrame, AnimationState, ArmatureComponent},
    },
};

use crate::{compat::rw::animation::RenderWareArmatureExt, loaders::dff::DffMaterialDraw};

use super::{
    asset_loader::AssetLoader,
    comdef::{IPal4ActorAnimationController, IPal4ActorAnimationControllerImpl},
};

thread_local! {
    static WEAPON_TRAIL_SEQUENCE: Cell<u64> = const { Cell::new(0) };
}

pub(super) fn next_weapon_trail_sequence() -> u64 {
    WEAPON_TRAIL_SEQUENCE.with(|sequence| {
        let next = sequence.get() + 1;
        sequence.set(next);
        next
    })
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Pal4ActorAnimation {
    Idle,
    Walk,
    Run,
    Unknown,
}

#[derive(Clone, Copy)]
enum FiniteScriptAction {
    Playing,
    LatchedLastCycle,
    Counted,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ScriptActionHold {
    None,
    Armed,
    Disarmed,
}

pub struct Pal4ActorAnimationController {
    actor_name: String,
    asset_loader: Rc<AssetLoader>,
    armature: ComRc<IArmatureComponent>,
    animation_config: RefCell<Pal4ActorAnimationConfig>,
    finite_script_action: Cell<Option<FiniteScriptAction>>,
    script_action_hold: Cell<ScriptActionHold>,
    action_hold_marker_seen: Cell<bool>,

    current: RefCell<Pal4ActorAnimation>,
    field_monster_clip: Cell<Option<&'static str>>,
    default_clip: Cell<Option<&'static str>>,
    default_keyframes: RefCell<Vec<Vec<AnimKeyFrame>>>,
    default_events: RefCell<Vec<AnimationEvent>>,
    weapon_entities: RefCell<Vec<ComRc<IEntity>>>,
    weapons_visible: Cell<bool>,
    weapon_visibility_revision: Rc<Cell<u64>>,
    combat_events: RefCell<Option<Rc<RefCell<Vec<String>>>>>,
    field_footsteps: RefCell<Option<super::floor_audio::FieldFootsteps>>,
    emotion: RefCell<Option<(String, DffMaterialDraw)>>,
    leg_material: RefCell<Option<(String, DffMaterialDraw)>>,
}

ComObject_Pal4ActorAnimationController!(super::Pal4ActorAnimationController);

impl Pal4ActorAnimationController {
    pub fn create(
        actor_name: String,
        asset_loader: Rc<AssetLoader>,
        armature: ComRc<IArmatureComponent>,
    ) -> ComRc<IPal4ActorAnimationController> {
        let controller = ComRc::<IPal4ActorAnimationController>::from_object(Self {
            actor_name,
            asset_loader,
            armature: armature.clone(),
            animation_config: RefCell::new(Pal4ActorAnimationConfig::OneTime),
            finite_script_action: Cell::new(None),
            script_action_hold: Cell::new(ScriptActionHold::None),
            action_hold_marker_seen: Cell::new(false),
            current: RefCell::new(Pal4ActorAnimation::Unknown),
            field_monster_clip: Cell::new(None),
            default_clip: Cell::new(None),
            default_keyframes: RefCell::new(Vec::new()),
            default_events: RefCell::new(Vec::new()),
            weapon_entities: RefCell::new(Vec::new()),
            weapons_visible: Cell::new(true),
            weapon_visibility_revision: Rc::new(Cell::new(0)),
            combat_events: RefCell::new(None),
            field_footsteps: RefCell::new(None),
            emotion: RefCell::new(None),
            leg_material: RefCell::new(None),
        });

        armature.add_animation_event_observer(
            controller
                .clone()
                .query_interface::<IAnimationEventObserver>()
                .unwrap(),
        );

        controller
    }

    pub(super) fn bind_emotion(&self, binding: Option<(String, DffMaterialDraw)>) {
        self.emotion.replace(binding);
    }

    pub(super) fn bind_leg_material(&self, binding: Option<(String, DffMaterialDraw)>) {
        self.leg_material.replace(binding);
    }

    pub(super) fn set_leg_texture(&self, replacement: Option<&str>) -> bool {
        self.leg_material
            .borrow()
            .as_ref()
            .is_some_and(|(default, draw)| {
                self.apply_actor_texture(draw, replacement.unwrap_or(default))
            })
    }

    fn apply_actor_texture(&self, draw: &DffMaterialDraw, name: &str) -> bool {
        let Some(texture) = self.asset_loader.resolve_actor_replacement_texture(
            &self.actor_name,
            name,
            draw.uses_straight_alpha(),
        ) else {
            return false;
        };
        draw.set_base_texture(texture);
        true
    }

    pub(super) fn set_emotion(&self, name: &str) -> bool {
        self.emotion
            .borrow()
            .as_ref()
            .is_some_and(|(_, draw)| self.apply_actor_texture(draw, name))
    }

    pub(super) fn reset_emotion(&self) -> bool {
        let emotion = self.emotion.borrow();
        let Some((default, draw)) = emotion.as_ref() else {
            return false;
        };
        if !default.is_empty() {
            self.apply_actor_texture(draw, default);
        }
        true
    }
}

impl IPal4ActorAnimationControllerImpl for Pal4ActorAnimationController {
    fn unhold(&self) {
        if self.finite_script_action.get().is_some() {
            return;
        }
        // Finish the released tail as a one-shot.
        self.animation_config
            .replace(Pal4ActorAnimationConfig::OneTime);
        self.armature.set_looping(false);
        self.armature.set_repeat_count(1);
        self.armature.play();
    }

    fn animation_completed(&self) -> bool {
        if self.finite_script_action.get().is_some() {
            return false;
        }
        // A Looping armature has no natural completion point — its
        // tick wraps back to 0 every `length` seconds. Reporting
        // "not completed" would wedge the script forever. Treat
        // any looping (or already-finished) state as "done";
        // playback continues visually. Player EndAction uses the model-cycle
        // flag instead of this generic animation-completed query.
        if self
            .armature
            .inner::<radiance::components::mesh::skinned_mesh::ArmatureComponent>()
            .animation_looping()
        {
            return true;
        }
        matches!(
            self.armature.animation_state(),
            AnimationState::Stopped | AnimationState::NoAnimation
        )
    }

    fn play_default(&self) {
        self.set_weapons_visible(true);
        self.play_animation(
            self.default_keyframes.borrow().clone(),
            self.default_events.borrow().clone(),
            Pal4ActorAnimationConfig::Looping,
        );

        self.current.replace(Pal4ActorAnimation::Idle);
        self.field_monster_clip.set(self.default_clip.get());
    }

    fn play_by_id(&self, anim: i32, config: i32) {
        self.play(animation_from_i32(anim), animation_config_from_i32(config));
    }

    fn current_id(&self) -> i32 {
        animation_to_i32(self.current())
    }
}

impl Pal4ActorAnimationController {
    pub(super) fn set_field_footsteps(&self, footsteps: super::floor_audio::FieldFootsteps) {
        *self.field_footsteps.borrow_mut() = Some(footsteps);
    }

    pub(super) fn model_asset(&self) -> (&str, &Rc<AssetLoader>) {
        (&self.actor_name, &self.asset_loader)
    }

    /// Inherent counterpart to the formerly-IDL `play_animation`.
    pub fn play_animation(
        &self,
        keyframes: Vec<Vec<AnimKeyFrame>>,
        events: Vec<AnimationEvent>,
        config: Pal4ActorAnimationConfig,
    ) {
        self.play_animation_with_blend(keyframes, events, config, None);
    }

    fn play_animation_with_blend(
        &self,
        keyframes: Vec<Vec<AnimKeyFrame>>,
        events: Vec<AnimationEvent>,
        config: Pal4ActorAnimationConfig,
        blend_duration: Option<f32>,
    ) {
        self.finite_script_action.set(None);
        self.script_action_hold.set(ScriptActionHold::None);
        self.action_hold_marker_seen.set(false);
        if self.combat_events.take().is_some() {
            self.armature.set_hold_end(false);
            self.armature.stop();
        }
        self.field_monster_clip.set(None);
        self.animation_config.replace(config);
        if let Some(duration) = blend_duration {
            self.armature
                .inner::<ArmatureComponent>()
                .set_animation_with_start_pose_blend(keyframes, events, duration);
        } else {
            self.armature.set_animation(keyframes, events);
        }

        match config {
            Pal4ActorAnimationConfig::OneTime | Pal4ActorAnimationConfig::PauseOnHold => {
                self.armature.set_looping(false);
                self.armature.set_repeat_count(1);
            }
            Pal4ActorAnimationConfig::Repeat(count) => {
                self.armature.set_looping(false);
                self.armature.set_repeat_count(count.max(1));
            }
            Pal4ActorAnimationConfig::Looping => self.armature.set_looping(true),
        }

        self.current.replace(Pal4ActorAnimation::Unknown);
    }

    pub(super) fn play_script_action(&self, action: &str, flag: i32) -> anyhow::Result<()> {
        let clip = self
            .asset_loader
            .load_actor_animation_alias(&self.actor_name, action)?;
        self.play_animation(
            clip.keyframes,
            clip.events,
            Pal4ActorAnimationConfig::from_script_flag(flag),
        );
        self.field_monster_clip.set(field_monster_clip(action));
        if flag == -1 {
            self.armature.set_looping(true);
            self.script_action_hold.set(ScriptActionHold::Armed);
        } else if flag > 0 {
            self.armature
                .inner::<ArmatureComponent>()
                .set_renderware_script_cycles(flag as u32);
            self.finite_script_action
                .set(Some(FiniteScriptAction::Playing));
        }
        Ok(())
    }

    pub(super) fn play_script_repeat_action(&self, action: &str) -> anyhow::Result<()> {
        let result = self.play_script_action(action, 1);
        if result.is_err() {
            self.rearm_retained_script_action(1);
        }
        result
    }

    pub(super) fn rearm_retained_script_action(&self, flag: i32) -> bool {
        if !matches!(
            self.armature.animation_state(),
            AnimationState::Playing | AnimationState::Paused
        ) {
            return false;
        }
        if flag <= 0 {
            self.armature.set_looping(true);
            self.finite_script_action.set(None);
            if flag == -1 {
                self.script_action_hold.set(ScriptActionHold::Armed);
            }
            return true;
        }
        let armature = self.armature.inner::<ArmatureComponent>();
        let completed = armature.renderware_actor_cycle_completed();
        armature.set_renderware_script_cycles(flag as u32);
        if completed && flag == 1 {
            self.finite_script_action
                .set(Some(FiniteScriptAction::LatchedLastCycle));
        } else {
            if completed {
                self.armature.set_repeat_count(flag as u32 - 1);
            }
            self.finite_script_action
                .set(Some(FiniteScriptAction::Playing));
        }
        true
    }

    pub(super) fn play_npc_pause_idle(&self) -> anyhow::Result<()> {
        let request = |clip| {
            if self.field_monster_clip.get() == Some(clip) {
                Ok(())
            } else {
                self.play_script_action(clip, 0)
            }
        };
        request("C01").or_else(|_| request("Z01"))
    }

    pub(super) fn finish_script_action(&self) {
        self.field_monster_clip.set(None);
        self.select_field_monster_clip(["C01", "Z01"], Pal4ActorAnimation::Idle, false);
    }

    pub(super) fn unhold_standalone_script_action(&self) {
        let script_hold = self.script_action_hold.get();
        if script_hold == ScriptActionHold::Armed {
            self.script_action_hold.set(ScriptActionHold::Disarmed);
        }
        if script_hold != ScriptActionHold::None
            || *self.animation_config.borrow() == Pal4ActorAnimationConfig::PauseOnHold
        {
            // Drop the hold listener without disabling this clip's native rewind.
            self.release_action_hold_with_rewind();
        }
    }

    pub(super) fn release_action_hold_with_rewind(&self) {
        if self.finite_script_action.get().is_none()
            && matches!(
                self.armature.animation_state(),
                AnimationState::Playing | AnimationState::Paused
            )
        {
            self.animation_config
                .replace(Pal4ActorAnimationConfig::Looping);
            self.armature.set_looping(true);
            self.armature.play();
        }
    }

    pub(super) fn finish_script_action_at_model_end(&self) -> bool {
        // EndAction polls the model's cycle, not the DoAction task's budget.
        let ended = self
            .armature
            .inner::<ArmatureComponent>()
            .renderware_actor_cycle_completed()
            || matches!(
                self.armature.animation_state(),
                AnimationState::NoAnimation | AnimationState::Stopped
            );
        if ended {
            self.finish_script_action();
        }
        ended
    }

    pub(super) fn play_end_move_idle(&self) -> anyhow::Result<()> {
        self.play_script_ground_idle()
    }

    pub(super) fn play_script_ground_idle(&self) -> anyhow::Result<()> {
        self.play_script_action("C01", 0)
            .or_else(|_| self.play_script_action("Z01", 0))?;
        self.current.replace(Pal4ActorAnimation::Idle);
        Ok(())
    }

    pub(super) fn play_script_ground_move(
        &self,
        primary: &str,
        animation: Pal4ActorAnimation,
    ) -> anyhow::Result<()> {
        let current = self.field_monster_clip.get();
        if current != Some(primary) && current != Some("Z02") {
            self.play_script_action(primary, 0)
                .or_else(|_| self.play_script_action("Z02", 0))?;
        }
        self.current.replace(animation);
        Ok(())
    }

    pub(super) fn play_npc_flight_clip(&self, flying: bool) -> anyhow::Result<()> {
        self.play_script_action(if flying { "C02" } else { "C01" }, 0)?;
        self.current.replace(if flying {
            Pal4ActorAnimation::Walk
        } else {
            Pal4ActorAnimation::Idle
        });
        Ok(())
    }

    pub(super) fn prepare_timed_player_move(&self) -> anyhow::Result<()> {
        if self.field_monster_clip.get() != Some("C01") {
            self.play_script_position_idle()?;
        }
        Ok(())
    }

    pub(super) fn play_script_position_idle(&self) -> anyhow::Result<()> {
        self.play_script_action("C01", 0)?;
        self.current.replace(Pal4ActorAnimation::Idle);
        Ok(())
    }

    pub(super) fn play_script_facing_turn(&self) -> anyhow::Result<()> {
        self.play_script_action("C02", 0)
            .or_else(|_| self.play_script_action("Z02", 0))?;
        self.current.replace(Pal4ActorAnimation::Walk);
        Ok(())
    }

    pub(super) fn blend_script_turn_to_idle(&self) -> anyhow::Result<()> {
        let animation = self
            .asset_loader
            .load_actor_animation_alias(&self.actor_name, "C01")
            .or_else(|_| {
                self.asset_loader
                    .load_actor_animation_alias(&self.actor_name, "Z01")
            })?;
        self.play_animation_with_blend(
            animation.keyframes,
            animation.events,
            Pal4ActorAnimationConfig::Looping,
            Some(0.2),
        );
        self.current.replace(Pal4ActorAnimation::Idle);
        Ok(())
    }

    pub(super) fn play_combat_animation(
        &self,
        keyframes: Vec<Vec<AnimKeyFrame>>,
        mut events: Vec<AnimationEvent>,
        markers: Rc<RefCell<Vec<String>>>,
    ) {
        // Start with a fresh marker clock and publish the final pose even
        // when a single update crosses the end of this one-shot clip.
        self.armature.stop();
        events.retain(|event| event.tick.is_finite());
        events.sort_by(|left, right| left.tick.total_cmp(&right.tick));
        self.play_animation(keyframes, events, Pal4ActorAnimationConfig::OneTime);
        self.armature.set_hold_end(true);
        self.combat_events.replace(Some(markers));
    }

    pub(super) fn combat_animation_playing(&self) -> bool {
        self.combat_events.borrow().is_some()
            && self.armature.animation_state() == AnimationState::Playing
    }

    pub(super) fn combat_animation_finished(&self) -> bool {
        match self.armature.animation_state() {
            AnimationState::Playing => false,
            AnimationState::Paused => self.combat_events.borrow().is_some(),
            AnimationState::Stopped | AnimationState::NoAnimation => true,
        }
    }

    /// Completion check for a synchronous `giPlayerDoAction` / `giNpcDoAction`
    /// call. Mirrors native `ActorDoAction::update` (`0x5df5f0`):
    /// - `flag == -1`: completes when the script hold marker is recorded.
    /// - `flag > 0`: completes after the finite task's default action handoff.
    /// Nonterminating actions are handled by the host's waiter.
    pub fn do_action_sync_completed(&self, flag: i32) -> bool {
        if flag == -1 {
            self.action_hold_marker_seen.get()
        } else if flag > 0 {
            self.finite_script_action.get().is_none()
        } else {
            true
        }
    }

    /// Inherent counterpart to the formerly-IDL `set_default`.
    pub fn set_default(&self, keyframes: Vec<Vec<AnimKeyFrame>>, events: Vec<AnimationEvent>) {
        self.default_keyframes.replace(keyframes);
        self.default_events.replace(events);
        self.default_clip.set(None);
    }

    pub(super) fn set_named_default(
        &self,
        name: &str,
        keyframes: Vec<Vec<AnimKeyFrame>>,
        events: Vec<AnimationEvent>,
    ) {
        let clip = if keyframes.is_empty() {
            None
        } else {
            field_monster_clip(name)
        };
        self.set_default(keyframes, events);
        self.default_clip.set(clip);
    }

    /// Registers attached weapon entities so `.amf` `wphide`/`wpshow` events
    /// (`pal4_dump.exe` `0x5565fe` / `0x55662e`) can toggle weapon visibility.
    pub fn set_weapon_entities(&self, weapons: Vec<ComRc<IEntity>>) {
        self.weapon_entities.replace(weapons);
    }

    pub fn set_weapons_visible(&self, visible: bool) {
        let mut changed = self.weapons_visible.replace(visible) != visible;
        for weapon in self.weapon_entities.borrow().iter() {
            if weapon.visible() != visible {
                weapon.set_visible(visible);
                changed = true;
            }
        }
        if changed {
            self.weapon_visibility_revision
                .set(next_weapon_trail_sequence());
        }
    }

    pub(crate) fn weapon_visibility_revision(&self) -> Rc<Cell<u64>> {
        self.weapon_visibility_revision.clone()
    }

    pub(crate) fn visible_weapon_revision(&self) -> Option<u64> {
        self.weapons_visible
            .get()
            .then(|| self.weapon_visibility_revision.get())
    }

    /// Inherent counterpart to the formerly-IDL `play`.
    pub fn play(&self, animation: Pal4ActorAnimation, config: Pal4ActorAnimationConfig) {
        let anim = match animation {
            Pal4ActorAnimation::Walk => self
                .asset_loader
                .load_animation(&self.actor_name, "C02")
                .map(|clip| ("C02", clip)),
            Pal4ActorAnimation::Run => self
                .asset_loader
                .load_run_animation_with_clip(&self.actor_name),
            _ => {
                self.play_default();
                return;
            }
        };

        if let Ok((clip, anim)) = anim {
            self.play_animation(anim.keyframes, anim.events, config);
            self.field_monster_clip.set(Some(clip));
            self.current.replace(animation);
        } else {
            log::error!(
                "Failed to load animation: {:?} for {}",
                animation,
                self.actor_name
            );
            self.play_default();
        }
    }

    /// Inherent counterpart to the formerly-IDL `current`.
    pub fn current(&self) -> Pal4ActorAnimation {
        self.current.borrow().clone()
    }

    pub(super) fn start_field_monster_idle(&self, blend: bool) {
        self.select_field_monster_clip(["C01", "Z01"], Pal4ActorAnimation::Idle, blend);
    }

    pub(super) fn play_yaw_arc_animation(&self, turning: bool) {
        let (primary, fallback, animation, blend) = if turning {
            ("C02", "Z02", Pal4ActorAnimation::Walk, None)
        } else {
            ("C01", "Z01", Pal4ActorAnimation::Idle, Some(0.2))
        };
        match self
            .asset_loader
            .load_actor_animation_alias(&self.actor_name, primary)
            .or_else(|_| {
                self.asset_loader
                    .load_actor_animation_alias(&self.actor_name, fallback)
            }) {
            Ok(clip) => {
                self.play_animation_with_blend(
                    clip.keyframes,
                    clip.events,
                    Pal4ActorAnimationConfig::Looping,
                    blend,
                );
                self.current.replace(animation);
            }
            Err(error) => log::warn!(
                "Could not load PAL4 turn animation ({primary}/{fallback}) for '{}': {error:#}",
                self.actor_name
            ),
        }
    }

    pub(super) fn start_field_monster_run(&self) {
        self.select_field_monster_clip(["Z02", "C03"], Pal4ActorAnimation::Run, false);
    }

    fn select_field_monster_clip(
        &self,
        clips: [&'static str; 2],
        action: Pal4ActorAnimation,
        blend: bool,
    ) {
        let current = self.field_monster_clip.get();
        if !blend && current.is_some_and(|clip| clips.contains(&clip)) {
            return;
        }
        for clip in clips {
            if current == Some(clip) {
                return;
            }
            match self
                .asset_loader
                .load_actor_animation_alias(&self.actor_name, clip)
            {
                Ok(animation) => {
                    self.play_animation_with_blend(
                        animation.keyframes,
                        animation.events,
                        Pal4ActorAnimationConfig::Looping,
                        blend.then_some(0.5),
                    );
                    self.current.replace(action);
                    self.field_monster_clip.set(Some(clip));
                    if !blend {
                        self.armature
                            .inner::<ArmatureComponent>()
                            .publish_start_pose();
                    }
                    return;
                }
                Err(error) if clip == clips[1] => log::warn!(
                    "Could not start field actor animation ({:?}) for '{}': {error:#}",
                    clips,
                    self.actor_name
                ),
                Err(_) => {}
            }
        }
    }

    pub(super) fn initialize_field_monster_animation(&self) {
        let (clip, animation) = match self
            .asset_loader
            .load_actor_start_animation(&self.actor_name)
        {
            Ok(animation) => animation,
            Err(error) => {
                log::warn!(
                    "Could not load initial PAL4 field monster animation for '{}': {error:#}",
                    self.actor_name
                );
                return;
            }
        };
        self.play_animation(
            animation.keyframes,
            animation.events,
            Pal4ActorAnimationConfig::Looping,
        );
        let clip = field_monster_clip(&clip);
        self.field_monster_clip.set(clip);
        if matches!(clip, Some("C01" | "Z01")) {
            self.current.replace(Pal4ActorAnimation::Idle);
        } else if matches!(clip, Some("C03" | "Z02")) {
            self.current.replace(Pal4ActorAnimation::Run);
        }
        self.armature
            .inner::<ArmatureComponent>()
            .publish_start_pose();
    }

    pub(super) fn initialize_authored_default_animation(&self) -> anyhow::Result<()> {
        let (name, animation) = self
            .asset_loader
            .load_actor_start_animation(&self.actor_name)?;
        self.set_named_default(&name, animation.keyframes, animation.events);
        self.play_default();
        self.armature
            .inner::<ArmatureComponent>()
            .publish_start_pose();
        Ok(())
    }

    /// Play a custom action by name (e.g. "C03"). Mirrors `play()` but
    /// loads the keyframes and AMF events for `act_name` instead of a
    /// hard-coded animation enum. Field script actions use `play_script_action`.
    pub fn play_action(&self, act_name: &str, config: Pal4ActorAnimationConfig) {
        match self.asset_loader.load_animation(&self.actor_name, act_name) {
            Ok(anim) => {
                self.play_animation(anim.keyframes, anim.events, config);
                self.current.replace(Pal4ActorAnimation::Unknown);
                self.field_monster_clip.set(field_monster_clip(act_name));
            }
            Err(e) => {
                log::error!(
                    "Failed to load action '{}' for actor '{}': {:#}",
                    act_name,
                    self.actor_name,
                    e
                );
                self.play_default();
            }
        }
    }
}

fn field_monster_clip(name: &str) -> Option<&'static str> {
    ["C01", "Z01", "C02", "Z02", "C03"]
        .into_iter()
        .find(|clip| clip.eq_ignore_ascii_case(name))
}

/// Extension trait exposing `Pal4ActorAnimationController`'s formerly-IDL
/// accessors on a `ComRc<IPal4ActorAnimationController>` handle.
pub trait IPal4ActorAnimationControllerExt {
    fn set_default(&self, keyframes: Vec<Vec<AnimKeyFrame>>, events: Vec<AnimationEvent>);
    fn set_weapon_entities(&self, weapons: Vec<ComRc<IEntity>>);
    fn set_weapons_visible(&self, visible: bool);
    fn play(&self, animation: Pal4ActorAnimation, config: Pal4ActorAnimationConfig);
    fn play_action(&self, act_name: &str, config: Pal4ActorAnimationConfig);
    fn current(&self) -> Pal4ActorAnimation;
    fn do_action_sync_completed(&self, flag: i32) -> bool;
    fn play_animation(
        &self,
        keyframes: Vec<Vec<AnimKeyFrame>>,
        events: Vec<AnimationEvent>,
        config: Pal4ActorAnimationConfig,
    );
}

impl IPal4ActorAnimationControllerExt for ComRc<IPal4ActorAnimationController> {
    fn set_default(&self, keyframes: Vec<Vec<AnimKeyFrame>>, events: Vec<AnimationEvent>) {
        self.inner::<Pal4ActorAnimationController>()
            .set_default(keyframes, events)
    }
    fn set_weapon_entities(&self, weapons: Vec<ComRc<IEntity>>) {
        self.inner::<Pal4ActorAnimationController>()
            .set_weapon_entities(weapons)
    }
    fn set_weapons_visible(&self, visible: bool) {
        self.inner::<Pal4ActorAnimationController>()
            .set_weapons_visible(visible)
    }
    fn play(&self, animation: Pal4ActorAnimation, config: Pal4ActorAnimationConfig) {
        self.inner::<Pal4ActorAnimationController>()
            .play(animation, config)
    }
    fn play_action(&self, act_name: &str, config: Pal4ActorAnimationConfig) {
        self.inner::<Pal4ActorAnimationController>()
            .play_action(act_name, config)
    }
    fn current(&self) -> Pal4ActorAnimation {
        self.inner::<Pal4ActorAnimationController>().current()
    }
    fn do_action_sync_completed(&self, flag: i32) -> bool {
        self.inner::<Pal4ActorAnimationController>()
            .do_action_sync_completed(flag)
    }
    fn play_animation(
        &self,
        keyframes: Vec<Vec<AnimKeyFrame>>,
        events: Vec<AnimationEvent>,
        config: Pal4ActorAnimationConfig,
    ) {
        {
            let c = self.inner::<Pal4ActorAnimationController>();
            c.play_animation(keyframes, events, config)
        }
    }
}

impl IAnimationEventObserverImpl for Pal4ActorAnimationController {
    fn on_animation_event(&self, event_name: &str) {
        if matches!(event_name, "FL" | "FR")
            && let Some(footsteps) = self.field_footsteps.borrow_mut().as_mut()
        {
            footsteps.on_marker(event_name, &self.asset_loader);
        }
        let lower = event_name.to_ascii_lowercase();
        if (lower.starts_with("ef") || lower.starts_with("atk"))
            && let Some(markers) = self.combat_events.borrow().as_ref()
        {
            markers.borrow_mut().push(event_name.to_owned());
        }
        let hold_armed = match self.script_action_hold.get() {
            ScriptActionHold::None => {
                *self.animation_config.borrow() == Pal4ActorAnimationConfig::PauseOnHold
            }
            ScriptActionHold::Armed => true,
            ScriptActionHold::Disarmed => false,
        };
        if lower == "hold" && hold_armed {
            self.action_hold_marker_seen.set(true);
            self.armature.pause();
        } else if lower == "wphide" {
            // Original PAL4 `cbProcMsgTask` (`0x5565fe`): hide attached weapon models.
            self.set_weapons_visible(false);
        } else if lower == "wpshow" {
            // Original PAL4 `cbProcMsgTask` (`0x55662e`): show attached weapon models.
            self.set_weapons_visible(true);
        }
    }
}

impl IComponentImpl for Pal4ActorAnimationController {
    fn on_loading(&self) {}

    fn on_updating(&self, _: f32) {
        if self.script_action_hold.get() == ScriptActionHold::Armed
            && self.action_hold_marker_seen.get()
        {
            self.script_action_hold.set(ScriptActionHold::Disarmed);
        }
        if let Some(footsteps) = self.field_footsteps.borrow_mut().as_mut() {
            footsteps.update();
        }
        match self.finite_script_action.get() {
            Some(FiniteScriptAction::LatchedLastCycle) => {
                self.finite_script_action
                    .set(Some(FiniteScriptAction::Counted));
            }
            Some(FiniteScriptAction::Playing)
                if self
                    .armature
                    .inner::<ArmatureComponent>()
                    .animation_repeat_count()
                    == 0 =>
            {
                self.finite_script_action
                    .set(Some(FiniteScriptAction::Counted));
            }
            Some(FiniteScriptAction::Counted) => {
                match self
                    .asset_loader
                    .load_animation(&self.actor_name, "C01")
                    .map(|clip| ("C01", clip))
                    .or_else(|_| {
                        self.asset_loader
                            .load_animation(&self.actor_name, "Z01")
                            .map(|clip| ("Z01", clip))
                    }) {
                    Ok((name, clip)) => {
                        self.play_animation(
                            clip.keyframes,
                            clip.events,
                            Pal4ActorAnimationConfig::Looping,
                        );
                        self.current.replace(Pal4ActorAnimation::Idle);
                        self.field_monster_clip.set(Some(name));
                        self.armature
                            .inner::<ArmatureComponent>()
                            .publish_start_pose();
                    }
                    Err(error) => {
                        log::warn!(
                            "Could not return PAL4 actor '{}' to C01/Z01: {error:#}",
                            self.actor_name
                        );
                        self.armature.set_looping(true);
                        self.armature.play();
                    }
                }
                self.finite_script_action.set(None);
            }
            _ => {}
        }
    }

    fn on_unloading(&self) {
        self.reset_emotion();
        self.emotion.borrow_mut().take();
        self.leg_material.borrow_mut().take();
        self.finite_script_action.set(None);
        self.script_action_hold.set(ScriptActionHold::None);
        self.action_hold_marker_seen.set(false);
    }
}

pub(crate) fn animation_to_i32(a: Pal4ActorAnimation) -> i32 {
    match a {
        Pal4ActorAnimation::Idle => 0,
        Pal4ActorAnimation::Walk => 1,
        Pal4ActorAnimation::Run => 2,
        Pal4ActorAnimation::Unknown => 3,
    }
}

pub(crate) fn animation_from_i32(v: i32) -> Pal4ActorAnimation {
    match v {
        0 => Pal4ActorAnimation::Idle,
        1 => Pal4ActorAnimation::Walk,
        2 => Pal4ActorAnimation::Run,
        _ => Pal4ActorAnimation::Unknown,
    }
}

pub(crate) fn animation_config_from_i32(v: i32) -> Pal4ActorAnimationConfig {
    match v {
        0 => Pal4ActorAnimationConfig::OneTime,
        1 => Pal4ActorAnimationConfig::Looping,
        2 => Pal4ActorAnimationConfig::PauseOnHold,
        _ => Pal4ActorAnimationConfig::OneTime,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pal4ActorAnimationConfig {
    OneTime,
    Looping,
    PauseOnHold,
    /// Play `count` complete cycles (`count >= 1`), then stop.
    Repeat(u32),
}

impl Pal4ActorAnimationConfig {
    /// Map the native `play_times` integer from `giPlayerDoAction` /
    /// `giPlayerCurrentDoAction` / `giNpcDoAction` (`pal4_dump.exe`
    /// `0x5df5f0`): `-1` pauses on `"hold"`, `1` plays once, `n > 1`
    /// repeats `n` cycles, and `0` (or `< -1`) loops indefinitely.
    pub fn from_script_flag(flag: i32) -> Self {
        match flag {
            -1 => Self::PauseOnHold,
            1 => Self::OneTime,
            n if n > 1 => Self::Repeat(n as u32),
            _ => Self::Looping,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires original PAL4 actors; set PAL4_ASSET_ROOT"]
    fn npc_do_action_sync_uses_the_stock_c07_hold_and_delays_finite_handoff() {
        use crate::openpal4::{object_blend::tests::eft_fixture_loader, scene};
        let archive = std::path::PathBuf::from(std::env::var_os("PAL4_ASSET_ROOT").unwrap())
            .join("gamedata/PALActor.cpk");
        let loader = eft_fixture_loader(mini_fs::MiniFs::new(false).mount(
            "/gamedata/PALActor",
            packfs::cpk::CpkFs::new(archive).unwrap(),
        ));
        let hold = loader
            .load_amf("261", "C07")
            .into_iter()
            .find(|event| event.name.eq_ignore_ascii_case("hold"))
            .unwrap()
            .tick;
        let npc = loader.load_actor("MN001", "261", None).unwrap();
        let controller = scene::actor_animation_controller(&npc).unwrap();
        let actor = controller.inner::<Pal4ActorAnimationController>();
        let field = radiance::scene::CoreScene::create();
        field.add_entity(npc);
        field.load();
        let armature = actor.armature.inner::<ArmatureComponent>();

        actor.play_script_action("C07", -1).unwrap();
        assert!(hold > 0. && armature.animation_length() > hold);
        field.update(hold * 0.5);
        assert!(!actor.do_action_sync_completed(-1));
        field.update(hold * 0.5);
        assert_eq!(armature.animation_state(), AnimationState::Paused);
        assert!(actor.do_action_sync_completed(-1));
        assert_ne!(actor.current(), Pal4ActorAnimation::Idle);

        actor.play_script_action("C07", 2).unwrap();
        let end = armature.animation_length();
        field.update(end);
        assert!(!actor.do_action_sync_completed(2));
        field.update(end);
        assert!(!actor.do_action_sync_completed(2));
        field.update(0.01);
        assert!(actor.do_action_sync_completed(2));
        assert_eq!(actor.current(), Pal4ActorAnimation::Idle);
        assert_eq!(armature.animation_tick(), 0.);
    }

    #[test]
    #[ignore = "requires original PAL4 actors; set PAL4_ASSET_ROOT"]
    fn current_player_end_action_publishes_idle_at_stock_z03_model_end() {
        use crate::openpal4::{object_blend::tests::eft_fixture_loader, scene};
        let archive = std::path::PathBuf::from(std::env::var_os("PAL4_ASSET_ROOT").unwrap())
            .join("gamedata/PALActor.cpk");
        let loader = eft_fixture_loader(mini_fs::MiniFs::new(false).mount(
            "/gamedata/PALActor",
            packfs::cpk::CpkFs::new(archive).unwrap(),
        ));
        let entity = loader.load_actor("player", "101", None).unwrap();
        let controller = scene::actor_animation_controller(&entity).unwrap();
        let actor = controller.inner::<Pal4ActorAnimationController>();
        let field = radiance::scene::CoreScene::create();
        field.add_entity(entity);
        field.load();

        let armature = actor.armature.inner::<ArmatureComponent>();
        for count in [1, 2] {
            actor.play_script_action("z03", count).unwrap();
            actor.release_action_hold_with_rewind();
            assert!(!actor.finish_script_action_at_model_end());
            let end = armature.animation_length();
            assert!(end > 0.);
            field.update(end * 0.5);
            assert!(!actor.finish_script_action_at_model_end());
            field.update(end * 0.5);
            assert!(!actor.do_action_sync_completed(count));
            assert!(actor.finish_script_action_at_model_end());
            assert_eq!(actor.current(), Pal4ActorAnimation::Idle);
            assert_eq!(armature.animation_state(), AnimationState::Playing);
            assert_eq!(armature.animation_tick(), 0.);
        }
    }

    #[test]
    #[ignore = "requires original PAL4 actors; set PAL4_ASSET_ROOT"]
    fn current_player_end_action_releases_the_stock_c07_hold() {
        use crate::openpal4::{object_blend::tests::eft_fixture_loader, scene};
        let archive = std::path::PathBuf::from(std::env::var_os("PAL4_ASSET_ROOT").unwrap())
            .join("gamedata/PALActor.cpk");
        let loader = eft_fixture_loader(mini_fs::MiniFs::new(false).mount(
            "/gamedata/PALActor",
            packfs::cpk::CpkFs::new(archive).unwrap(),
        ));
        let hold = loader
            .load_amf("103", "C07")
            .into_iter()
            .find(|event| event.name.eq_ignore_ascii_case("hold"))
            .unwrap()
            .tick;
        let entity = loader.load_actor("player", "103", None).unwrap();
        let controller = scene::actor_animation_controller(&entity).unwrap();
        let actor = controller.inner::<Pal4ActorAnimationController>();
        let field = radiance::scene::CoreScene::create();
        field.add_entity(entity);
        field.load();

        actor.play_script_action("C07", -1).unwrap();
        let armature = actor.armature.inner::<ArmatureComponent>();
        assert!(hold > 0. && armature.animation_length() > hold);
        field.update(hold);
        assert_eq!(armature.animation_state(), AnimationState::Paused);
        actor.release_action_hold_with_rewind();
        assert_eq!(armature.animation_state(), AnimationState::Playing);
        assert!(!actor.finish_script_action_at_model_end());
        field.update(armature.animation_length() - hold + 0.01);
        assert!(actor.finish_script_action_at_model_end());
        assert_eq!(actor.current(), Pal4ActorAnimation::Idle);
    }

    #[test]
    #[ignore = "requires original PAL4 actor 201; set PAL4_ASSET_ROOT"]
    fn scripted_actor_action_rejects_unlisted_animation_files() {
        use crate::openpal4::{object_blend::tests::eft_fixture_loader, scene};

        let archive = std::path::PathBuf::from(std::env::var_os("PAL4_ASSET_ROOT").unwrap())
            .join("gamedata/PALActor.cpk");
        let loader = eft_fixture_loader(mini_fs::MiniFs::new(false).mount(
            "/gamedata/PALActor",
            packfs::cpk::CpkFs::new(archive).unwrap(),
        ));
        let entity = loader.load_actor("actor", "201", None).unwrap();
        let controller = scene::actor_animation_controller(&entity).unwrap();
        let actor = controller.inner::<Pal4ActorAnimationController>();
        assert!(loader.load_animation("201", "C03").is_ok());
        actor.play_script_action("c02", 0).unwrap();
        let armature = actor.armature.inner::<ArmatureComponent>();
        let length = armature.animation_length();
        assert!(length > 0.);
        assert!(actor.play_script_action("C03", 0).is_err());
        assert_eq!(armature.animation_length(), length);
    }

    #[test]
    #[ignore = "requires original PAL4 actor 201; set PAL4_ASSET_ROOT"]
    fn field_monster_move_keeps_current_phase_when_tab_has_neither_clip() {
        use crate::openpal4::{object_blend::tests::eft_fixture_loader, scene};

        let archive = std::path::PathBuf::from(std::env::var_os("PAL4_ASSET_ROOT").unwrap())
            .join("gamedata/PALActor.cpk");
        let loader = eft_fixture_loader(mini_fs::MiniFs::new(false).mount(
            "/gamedata/PALActor",
            packfs::cpk::CpkFs::new(archive).unwrap(),
        ));
        let entity = loader.load_actor("monster", "201", None).unwrap();
        let controller = scene::actor_animation_controller(&entity).unwrap();
        let actor = controller.inner::<Pal4ActorAnimationController>();
        let field = radiance::scene::CoreScene::create();
        field.add_entity(entity);
        field.load();
        actor.start_field_monster_idle(false);
        field.update(0.125);
        let armature = actor.armature.inner::<ArmatureComponent>();
        let phase = armature.animation_tick();
        assert!(phase > 0.);
        assert!(loader.load_animation("201", "C03").is_ok());

        actor.start_field_monster_run();
        assert_eq!(actor.current(), Pal4ActorAnimation::Idle);
        assert_eq!(armature.animation_tick(), phase);
    }

    #[test]
    #[ignore = "requires original PAL4 actor B08; set PAL4_ASSET_ROOT"]
    fn scripted_turn_rejects_unlisted_fallback_but_blends_to_authored_idle() {
        use crate::openpal4::{object_blend::tests::eft_fixture_loader, scene};

        let archive = std::path::PathBuf::from(std::env::var_os("PAL4_ASSET_ROOT").unwrap())
            .join("gamedata/PALActor.cpk");
        let loader = eft_fixture_loader(mini_fs::MiniFs::new(false).mount(
            "/gamedata/PALActor",
            packfs::cpk::CpkFs::new(archive).unwrap(),
        ));
        let entity = loader.load_actor("turner", "B08", None).unwrap();
        let controller = scene::actor_animation_controller(&entity).unwrap();
        let actor = controller.inner::<Pal4ActorAnimationController>();
        let field = radiance::scene::CoreScene::create();
        field.add_entity(entity);
        field.load();
        actor.play_script_action("Z01", 0).unwrap();
        field.update(0.125);
        let clock = actor.armature.inner::<ArmatureComponent>();
        let phase = clock.animation_tick();
        assert!(phase > 0.);
        assert!(loader.load_animation("B08", "Z02").is_ok());

        actor.play_yaw_arc_animation(true);
        assert_eq!(clock.animation_tick(), phase);
        assert_ne!(actor.current(), Pal4ActorAnimation::Walk);
        actor.play_yaw_arc_animation(false);
        assert_eq!(actor.current(), Pal4ActorAnimation::Idle);
        actor.blend_script_turn_to_idle().unwrap();
    }

    #[test]
    #[ignore = "requires original PAL4 actors; set PAL4_ASSET_ROOT"]
    fn timed_player_move_keeps_c01_phase_but_replaces_z01() {
        use crate::openpal4::{object_blend::tests::eft_fixture_loader, scene};
        let archive = std::path::PathBuf::from(std::env::var_os("PAL4_ASSET_ROOT").unwrap())
            .join("gamedata/PALActor.cpk");
        let loader = eft_fixture_loader(mini_fs::MiniFs::new(false).mount(
            "/gamedata/PALActor",
            packfs::cpk::CpkFs::new(archive).unwrap(),
        ));
        let entity = loader.load_actor("player", "101", Some("C01")).unwrap();
        let controller = scene::actor_animation_controller(&entity).unwrap();
        let actor = controller.inner::<Pal4ActorAnimationController>();
        let armature = actor.armature.inner::<ArmatureComponent>();
        let field = radiance::scene::CoreScene::create();
        field.add_entity(entity);
        field.load();
        field.update(0.125);
        let phase = armature.animation_tick();
        assert!(phase > 0.);
        actor.prepare_timed_player_move().unwrap();
        assert_eq!(armature.animation_tick(), phase);

        actor.play_script_action("Z01", 0).unwrap();
        field.update(0.125);
        actor.prepare_timed_player_move().unwrap();
        assert_eq!(actor.field_monster_clip.get(), Some("C01"));
        assert_eq!(armature.animation_tick(), 0.);
    }

    #[test]
    #[ignore = "requires original PAL4 actors; set PAL4_ASSET_ROOT"]
    fn indexed_player_end_action_releases_the_stock_j01_after_explicit_unhold() {
        use crate::openpal4::{object_blend::tests::eft_fixture_loader, scene};
        let archive = std::path::PathBuf::from(std::env::var_os("PAL4_ASSET_ROOT").unwrap())
            .join("gamedata/PALActor.cpk");
        let loader = eft_fixture_loader(mini_fs::MiniFs::new(false).mount(
            "/gamedata/PALActor",
            packfs::cpk::CpkFs::new(archive).unwrap(),
        ));
        let hold = loader
            .load_amf("103", "J01")
            .into_iter()
            .find(|event| event.name.eq_ignore_ascii_case("hold"))
            .unwrap()
            .tick;
        let entity = loader.load_actor("player", "103", None).unwrap();
        let controller = scene::actor_animation_controller(&entity).unwrap();
        let actor = controller.inner::<Pal4ActorAnimationController>();
        let field = radiance::scene::CoreScene::create();
        field.add_entity(entity);
        field.load();

        actor.play_script_action("J01", -1).unwrap();
        let armature = actor.armature.inner::<ArmatureComponent>();
        let tail = armature.animation_length() - hold;
        assert!(hold > 0. && tail > 0.);
        field.update(hold);
        assert_eq!(armature.animation_state(), AnimationState::Paused);
        actor.unhold_standalone_script_action();
        actor.release_action_hold_with_rewind();
        assert!(!actor.finish_script_action_at_model_end());
        field.update(tail * 0.5);
        assert!(!actor.finish_script_action_at_model_end());
        field.update(tail * 0.5 + 0.01);
        assert!(actor.finish_script_action_at_model_end());
        assert_eq!(actor.current(), Pal4ActorAnimation::Idle);
        assert_eq!(armature.animation_state(), AnimationState::Playing);
        assert_eq!(armature.animation_tick(), 0.);
    }

    #[test]
    #[ignore = "requires original PAL4 actors; set PAL4_ASSET_ROOT"]
    fn standalone_player_unhold_preserves_stock_action_rewind_and_finite_handoff() {
        assert_standalone_unhold("player", "103", "J01", "J02");
    }

    #[test]
    #[ignore = "requires original PAL4 actors; set PAL4_ASSET_ROOT"]
    fn standalone_npc_unhold_preserves_stock_c07_rewind_and_finite_handoff() {
        assert_standalone_unhold("MN001", "261", "C07", "C07");
    }

    fn assert_standalone_unhold(name: &str, model: &str, held_clip: &str, finite_clip: &str) {
        use crate::openpal4::{object_blend::tests::eft_fixture_loader, scene};
        let archive = std::path::PathBuf::from(std::env::var_os("PAL4_ASSET_ROOT").unwrap())
            .join("gamedata/PALActor.cpk");
        let loader = eft_fixture_loader(mini_fs::MiniFs::new(false).mount(
            "/gamedata/PALActor",
            packfs::cpk::CpkFs::new(archive).unwrap(),
        ));
        let hold_tick = |clip| {
            loader
                .load_amf(model, clip)
                .into_iter()
                .find(|event| event.name.eq_ignore_ascii_case("hold"))
                .unwrap()
                .tick
        };
        let entity = loader.load_actor(name, model, None).unwrap();
        let controller = scene::actor_animation_controller(&entity).unwrap();
        let actor = controller.inner::<Pal4ActorAnimationController>();
        let field = radiance::scene::CoreScene::create();
        field.add_entity(entity);
        field.load();
        let armature = actor.armature.inner::<ArmatureComponent>();

        let hold = hold_tick(held_clip);
        for (at, state) in [
            (hold * 0.5, AnimationState::Playing),
            (hold, AnimationState::Paused),
        ] {
            actor.play_script_action(held_clip, -1).unwrap();
            field.update(at);
            assert_eq!(armature.animation_state(), state);
            let tick = armature.animation_tick();
            actor.unhold_standalone_script_action();
            actor.unhold_standalone_script_action();
            assert_eq!(armature.animation_tick(), tick);
            assert_eq!(armature.animation_state(), AnimationState::Playing);
            field.update(armature.animation_length() - tick + 0.01);
            assert_eq!(armature.animation_tick(), 0.);
            field.update(hold + 0.01);
            assert_eq!(armature.animation_state(), AnimationState::Playing);
            assert!(armature.animation_tick() > hold);
            assert_ne!(actor.current(), Pal4ActorAnimation::Idle);
        }

        actor.play_script_action(finite_clip, 1).unwrap();
        let hold = hold_tick(finite_clip);
        field.update(hold);
        actor.unhold_standalone_script_action();
        assert_eq!(armature.animation_tick(), hold);
        let end = armature.animation_length();
        field.update(end - hold + 0.01);
        assert_eq!(armature.animation_tick(), end);
        assert!(!actor.do_action_sync_completed(1));
        field.update(0.01);
        assert!(actor.do_action_sync_completed(1));
        assert_eq!(actor.current(), Pal4ActorAnimation::Idle);
    }

    #[cfg(vulkan)]
    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn lingsha_leg_texture_requires_a_marker_and_restores_the_authored_base() {
        use super::super::{object_blend::tests::eft_fixture_loader_with_factory, scene};
        use mini_fs::{MiniFs, RamFs, StoreExt};
        use radiance::{comdef::IEntityExt, rendering::HeadlessSceneRenderer};
        use std::io::Read;

        let archive = std::path::PathBuf::from(std::env::var_os("PAL4_ASSET_ROOT").unwrap())
            .join("gamedata/PALActor.cpk");
        let stock_vfs = || {
            MiniFs::new(false).mount(
                "/gamedata/PALActor",
                packfs::cpk::CpkFs::new(&archive).unwrap(),
            )
        };
        let renderer = HeadlessSceneRenderer::try_new(32, 32).unwrap();
        let stock = eft_fixture_loader_with_factory(stock_vfs(), renderer.factory());
        for model in ["103", "104"] {
            let actor = stock.load_actor("Lingsha", model, None).unwrap();
            let controller = scene::actor_animation_controller(&actor).unwrap();
            let controller = controller.inner::<Pal4ActorAnimationController>();
            assert!(!controller.set_leg_texture(Some("103_2 (ss)")));
            assert!(!controller.set_leg_texture(None));
        }

        let vfs = stock_vfs();
        let path = "/gamedata/PALActor/103/103.dff";
        let mut dff = Vec::new();
        vfs.open(path).unwrap().read_to_end(&mut dff).unwrap();
        let source = b"Object173Shape\0";
        let offset = dff
            .windows(source.len())
            .position(|part| part == source)
            .unwrap();
        dff[offset..offset + source.len()].copy_from_slice(b"LEGFixtureDraw\0");
        let mut tagged = RamFs::new();
        tagged.touch("103.dff", dff);
        let loader = eft_fixture_loader_with_factory(
            vfs.mount("/gamedata/PALActor/103", tagged),
            renderer.factory(),
        );
        let actor = loader.load_actor("Lingsha", "103", None).unwrap();
        let controller = scene::actor_animation_controller(&actor).unwrap();
        let controller = controller.inner::<Pal4ActorAnimationController>();
        actor.load();
        actor.update(0.0);

        let textures = || {
            let mut pending = vec![actor.clone()];
            let mut names = Vec::new();
            while let Some(entity) = pending.pop() {
                pending.extend(entity.children());
                if let Some(rendering) = entity.get_rendering_component() {
                    names.extend(
                        rendering
                            .render_objects()
                            .iter()
                            .map(|draw| draw.as_dyn().material_texture_name().map(str::to_owned)),
                    );
                }
            }
            names
        };
        let initial = textures();
        assert!(controller.set_leg_texture(Some("103_2 (ss)")));
        let injured = textures();
        assert_eq!(initial.len(), injured.len());
        let changed: Vec<_> = initial
            .iter()
            .zip(&injured)
            .enumerate()
            .filter(|(_, (old, new))| old != new)
            .collect();
        let [(index, (base, replacement))] = changed.as_slice() else {
            panic!("expected one leg draw to change, got {changed:?}");
        };
        assert!(base.as_deref().unwrap().ends_with(":103_2|"));
        assert!(replacement.as_deref().unwrap().ends_with(":103_2 (ss)"));
        assert!(!controller.set_leg_texture(Some("missing_stock_leg_texture")));
        assert_eq!(textures(), injured);
        assert!(controller.set_leg_texture(None));
        let healed = textures();
        assert!(healed[*index].as_deref().unwrap().ends_with(":103_2"));
        assert!(
            initial
                .iter()
                .zip(&healed)
                .enumerate()
                .all(|(i, (a, b))| i == *index || a == b)
        );
    }

    #[cfg(vulkan)]
    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn stock_actor_emotion_changes_only_the_bound_face_draw() {
        use super::super::object_blend::tests::eft_fixture_loader_with_factory;
        use radiance::{
            comdef::{IEntityExt, ISkinnedMeshComponent},
            rendering::HeadlessSceneRenderer,
        };

        let actors = std::path::PathBuf::from(std::env::var_os("PAL4_ASSET_ROOT").unwrap())
            .join("gamedata/PALActor");
        let renderer = HeadlessSceneRenderer::try_new(32, 32).unwrap();
        let loader = eft_fixture_loader_with_factory(
            mini_fs::MiniFs::new(false).mount("/gamedata/PALActor", mini_fs::LocalFs::new(&actors)),
            renderer.factory(),
        );
        let actor = loader.load_actor("test NPC", "339", None).unwrap();
        let controller = super::super::scene::actor_animation_controller(&actor).unwrap();
        let controller = controller.inner::<Pal4ActorAnimationController>();
        actor.load();
        actor.update(0.0);

        let draws = |entity: &ComRc<IEntity>| {
            let mut pending = vec![entity.clone()];
            let mut result = Vec::new();
            while let Some(entity) = pending.pop() {
                pending.extend(entity.children());
                if let Some(rendering) = entity.get_rendering_component() {
                    result.extend(rendering.render_objects().iter().map(|draw| {
                        (
                            entity.clone(),
                            draw.as_dyn().material_texture_name().map(str::to_owned),
                            draw.as_vulkan().unwrap().clone(),
                        )
                    }));
                }
            }
            result
        };
        let before = draws(&actor);
        assert!(controller.set_emotion("339_fn"));
        let changed = draws(&actor);
        assert_eq!(before.len(), changed.len());
        let mut face = None;
        for ((_, old_name, old), (entity, new_name, new)) in before.iter().zip(&changed) {
            if old_name == new_name {
                assert!(Rc::ptr_eq(old, new));
                continue;
            }
            assert!(
                face.replace(entity.clone()).is_none(),
                "more than one draw changed"
            );
            assert!(old_name.as_deref().unwrap().ends_with(":339|"));
            assert!(new_name.as_deref().unwrap().ends_with(":339_fn"));
            assert_eq!(old.material().key(), new.material().key());
            assert_eq!(old.material().params().tint, new.material().params().tint);
            assert_eq!(old.vertices().data(), new.vertices().data());
        }
        let face = face.expect("no face draw changed");

        assert!(!controller.set_emotion("missing_stock_expression"));
        assert!(draws(&face)[0].1.as_deref().unwrap().ends_with(":339_fn"));
        assert!(controller.reset_emotion());
        assert!(draws(&face)[0].1.as_deref().unwrap().ends_with(":339"));

        assert!(controller.set_emotion("339_fn"));
        let mesh_id = ISkinnedMeshComponent::uuid();
        let face_mesh = face.get_component(mesh_id).unwrap();
        actor.unload();
        assert!(!controller.set_emotion("339_fn"));
        assert!(!controller.reset_emotion());
        face.add_component(mesh_id, face_mesh);
        face.load();
        assert!(draws(&face)[0].1.as_deref().unwrap().ends_with(":339"));

        let unbound = loader.load_actor("unmarked actor", "311", None).unwrap();
        let unbound = super::super::scene::actor_animation_controller(&unbound).unwrap();
        let unbound = unbound.inner::<Pal4ActorAnimationController>();
        assert!(!unbound.set_emotion("311_1"));
        assert!(!unbound.reset_emotion());
    }

    #[test]
    fn script_flag_maps_native_repeat_and_loop_semantics() {
        assert_eq!(
            Pal4ActorAnimationConfig::from_script_flag(-1),
            Pal4ActorAnimationConfig::PauseOnHold
        );
        assert_eq!(
            Pal4ActorAnimationConfig::from_script_flag(0),
            Pal4ActorAnimationConfig::Looping
        );
        assert_eq!(
            Pal4ActorAnimationConfig::from_script_flag(-2),
            Pal4ActorAnimationConfig::Looping
        );
        assert_eq!(
            Pal4ActorAnimationConfig::from_script_flag(1),
            Pal4ActorAnimationConfig::OneTime
        );
        assert_eq!(
            Pal4ActorAnimationConfig::from_script_flag(3),
            Pal4ActorAnimationConfig::Repeat(3)
        );
    }
}
