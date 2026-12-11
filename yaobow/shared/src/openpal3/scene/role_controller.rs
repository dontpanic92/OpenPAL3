use crate::openpal3::asset_manager::AssetManager;
use crate::openpal3::comdef::IRoleController;
use common::store_ext::StoreExt2;
use crosscom::ComRc;
use dashmap::DashMap;
use dashmap::mapref::one::Ref;
use fileformats::mv3::{MV3_TICKS_PER_SECOND, Mv3Model, read_mv3};
use mini_fs::{MiniFs, StoreExt};
use radiance::comdef::{
    IAnimatedMeshComponent, IAnimatedMeshComponentExt, IComponent, IComponentImpl, IEntity,
    IEntityExt, IStaticMeshComponent,
};
use radiance::components::mesh::event::AnimationEvent;
use radiance::components::mesh::{
    AnimatedMeshComponent, Geometry, MorphAnimationState, MorphTarget, StaticMeshComponent,
    TexCoord,
};
use radiance::math::{Mat44, Vec3};
use radiance::rendering::{ComponentFactory, MaterialDef, Pal3ActorMaterialDef};
use radiance::scene::CoreEntity;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::io::Cursor;
use std::path::Path;
use std::rc::Rc;

use super::error::EntityError;
use super::scene::Nav;
use super::script_action::{ScriptAction, ScriptActionPhase};
use super::script_movement::{
    ScriptMotionMode, ScriptMotionPose, ScriptStraightMotion, ScriptVelocity,
};
use super::{ScriptFollowPlanner, ScriptRoute};

#[derive(PartialEq, Copy, Clone, Debug)]
pub enum RoleAnimationRepeatMode {
    Repeat(i32),
    Loop,
    Hold,
}

#[derive(PartialEq, Copy, Clone, Debug)]
pub enum RoleState {
    PlayingAnimation,
    AnimationFinished,
    AnimationHolding,
    Idle,
    Walking,
    Running,
}

pub fn create_mv3_entity(
    asset_mgr: Rc<AssetManager>,
    role_name: &str,
    idle_anim: &str,
    name: String,
    visible: bool,
) -> Result<ComRc<IEntity>, EntityError> {
    let entity = CoreEntity::create(name, visible);

    entity.add_component(
        IRoleController::uuid(),
        crosscom::ComRc::from_object(RoleController::new(
            entity.clone(),
            asset_mgr.clone(),
            role_name,
            idle_anim,
        )?),
    );

    if let Some(shadow) = asset_mgr.build_role_shadow() {
        entity.attach(shadow);
    }

    Ok(entity)
}

pub struct RoleController {
    entity: ComRc<IEntity>,
    model_name: RefCell<String>,
    asset_mgr: Rc<AssetManager>,
    animations: DashMap<String, ComRc<IAnimatedMeshComponent>>,
    active_anim_name: RefCell<String>,
    playback_id: Cell<u64>,
    model_alpha: Cell<Option<f32>>,
    weapon_meshes: RefCell<Vec<ComRc<IStaticMeshComponent>>>,
    idle_anim_name: String,
    walking_anim_name: String,
    running_anim_name: String,
    anim_repeat_mode: RefCell<RoleAnimationRepeatMode>,
    presence: Rc<Cell<u32>>,
    state: RefCell<RoleState>,
    auto_play_idle: RefCell<bool>,
    nav_layer: RefCell<usize>,
    proc_id: RefCell<i32>,
    // Patrol path loaded from the .scn role record (0x84/0x88 path, 0x80 mode,
    // 0x150 speed). Empty when the role has no path. Driven by the ADV director,
    // which has scene/nav access for ground-snapping.
    patrol_path: RefCell<Vec<Vec3>>,
    patrol_index: RefCell<usize>,
    patrol_forward: RefCell<bool>,
    patrol_mode: RefCell<u32>,
    patrol_speed: RefCell<f32>,
    script_action: RefCell<Option<ScriptAction>>,
    // Native role+500 survives RoleStop independently of the current clip.
    script_held: Cell<bool>,
    script_movement: RefCell<Option<ScriptStraightMotion>>,
    script_follow_planner: RefCell<Option<Rc<dyn ScriptFollowPlanner>>>,
    script_height_navigation: RefCell<Option<Rc<Nav>>>,
    script_pose: Cell<Option<ScriptMotionPose>>,
    script_kind: Cell<u8>,
    script_walk_speed_override: Cell<u32>,
}

/// Captures an actual role instance, never an authored ID to look up after battle.
pub struct EncounterRoleOwner {
    controller: ComRc<IRoleController>,
}

impl EncounterRoleOwner {
    pub(super) fn new(controller: ComRc<IRoleController>) -> Self {
        Self { controller }
    }

    /// Consume only after successful settlement and committed return selection.
    pub fn finish(self, action: crate::openpal3::combat::lifecycle::BattleReturn) {
        use crate::openpal3::combat::encounters::EncounterOwnerState;

        let role = self.controller.inner::<RoleController>();
        let previous = role.presence();
        let mut state = EncounterOwnerState { presence: previous };
        state.apply_return(action);
        if state.presence != previous {
            role.set_native_presence(state.presence);
        }
    }
}

ComObject_RoleController!(super::RoleController);

impl RoleController {
    pub fn new(
        entity: ComRc<IEntity>,
        asset_mgr: Rc<AssetManager>,
        role_name: &str,
        idle_anim: &str,
    ) -> Result<Self, EntityError> {
        let idle_anim = idle_anim;
        let anim = asset_mgr
            .load_role_anim_first(entity.clone(), role_name, &[idle_anim, "c01", "z1"])
            .ok_or(EntityError::EntityAnimationNotFound)?;

        Ok(Self::new_from_idle_animation(
            entity, asset_mgr, role_name, anim.0, anim.1,
        ))
    }

    pub fn new_from_idle_animation(
        entity: ComRc<IEntity>,
        asset_mgr: Rc<AssetManager>,
        role_name: &str,
        idle_anim_name: &str,
        idle_anim: ComRc<IAnimatedMeshComponent>,
    ) -> Self {
        let animations = DashMap::new();
        if !idle_anim_name.trim().is_empty() {
            animations.insert(idle_anim_name.to_string(), idle_anim);
        }

        let walking_anim =
            asset_mgr.load_role_anim_first(entity.clone(), role_name, &["c02", "z3"]);
        let running_anim =
            asset_mgr.load_role_anim_first(entity.clone(), role_name, &["c03", "c02", "z3"]);

        let walking_anim_name = walking_anim
            .map(|(name, _)| name)
            .unwrap_or(idle_anim_name)
            .to_string();

        let running_anim_name = running_anim
            .map(|(name, _)| name)
            .unwrap_or(walking_anim_name.as_str())
            .to_string();

        let controller = Self {
            entity,
            model_name: RefCell::new(role_name.to_string()),
            asset_mgr: asset_mgr.clone(),
            animations,
            active_anim_name: RefCell::new(idle_anim_name.to_string()),
            playback_id: Cell::new(0),
            model_alpha: Cell::new(None),
            weapon_meshes: RefCell::new(Vec::new()),
            idle_anim_name: idle_anim_name.to_string(),
            walking_anim_name,
            running_anim_name,
            anim_repeat_mode: RefCell::new(RoleAnimationRepeatMode::Repeat(1)),
            presence: Rc::new(Cell::new(0)),
            state: RefCell::new(RoleState::Idle),
            auto_play_idle: RefCell::new(true),
            nav_layer: RefCell::new(0),
            proc_id: RefCell::new(0),
            patrol_path: RefCell::new(vec![]),
            patrol_index: RefCell::new(0),
            patrol_forward: RefCell::new(true),
            patrol_mode: RefCell::new(0),
            patrol_speed: RefCell::new(0.),
            script_action: RefCell::new(None),
            script_held: Cell::new(false),
            script_movement: RefCell::new(None),
            script_follow_planner: RefCell::new(None),
            script_height_navigation: RefCell::new(None),
            script_pose: Cell::new(None),
            script_kind: Cell::new(0),
            script_walk_speed_override: Cell::new(0),
        };
        if asset_mgr.game().is_pal3_family() {
            // Native roles bind their initial clip even when authored absent.
            controller.set_active(true);
            controller.set_native_presence(0);
        }
        controller
    }

    pub fn get_role_controller(entity: ComRc<IEntity>) -> Option<ComRc<IRoleController>> {
        entity
            .get_component(IRoleController::uuid())?
            .query_interface::<IRoleController>()
    }

    pub fn is_active(&self) -> bool {
        self.presence.get() != 0
    }

    pub(crate) fn presence(&self) -> u32 {
        self.presence.get()
    }

    pub(crate) fn presence_handle(&self) -> Rc<Cell<u32>> {
        self.presence.clone()
    }

    pub fn collision_bounds(&self) -> Option<(Vec3, Vec3)> {
        let name = self.active_anim_name.borrow();
        self.animation_bounds(name.as_str())
    }

    pub fn animation_bounds(&self, name: &str) -> Option<(Vec3, Vec3)> {
        self.animations
            .get(name)
            .and_then(|animation| animation.inner::<AnimatedMeshComponent>().model_bounds())
    }

    pub fn active_animation(&self) -> ComRc<IAnimatedMeshComponent> {
        self.active_anim().value().clone()
    }

    pub fn active_animation_name(&self) -> String {
        self.active_anim_name.borrow().clone()
    }

    /// Actor-local transform for unreflected POL attachment geometry.
    pub fn attachment_transform(&self, name: &str) -> Option<Mat44> {
        self.active_animation()
            .inner::<AnimatedMeshComponent>()
            .attachment_transform(name)
    }

    pub fn playback_id(&self) -> u64 {
        self.playback_id.get()
    }

    pub fn model_alpha(&self) -> Option<f32> {
        self.model_alpha.get()
    }

    pub fn supports_model_alpha(&self) -> bool {
        self.animations.iter().all(|animation| {
            animation
                .inner::<AnimatedMeshComponent>()
                .supports_alpha_override()
        }) && self.weapon_meshes.borrow().iter().all(|mesh| {
            mesh.inner::<StaticMeshComponent>()
                .supports_alpha_override()
        })
    }

    pub(crate) fn bind_weapon_meshes(&self, meshes: Vec<ComRc<IStaticMeshComponent>>) -> bool {
        if !self.weapon_meshes.borrow().is_empty() {
            return false;
        }
        for mesh in &meshes {
            if !mesh
                .inner::<StaticMeshComponent>()
                .set_alpha_override(self.model_alpha.get())
            {
                for previous in &meshes {
                    previous
                        .inner::<StaticMeshComponent>()
                        .set_alpha_override(None);
                }
                return false;
            }
        }
        self.weapon_meshes.replace(meshes);
        true
    }

    /// Shared by cached body clips and bound weapons, never arbitrary children.
    pub fn set_model_alpha(&self, alpha: Option<f32>) -> bool {
        if alpha.is_some_and(|value| !value.is_finite() || !self.supports_model_alpha()) {
            return false;
        }
        for animation in self.animations.iter() {
            if !animation
                .inner::<AnimatedMeshComponent>()
                .set_alpha_override(alpha)
            {
                for previous in self.animations.iter() {
                    previous
                        .inner::<AnimatedMeshComponent>()
                        .set_alpha_override(self.model_alpha.get());
                }
                return false;
            }
        }
        for mesh in self.weapon_meshes.borrow().iter() {
            if !mesh
                .inner::<StaticMeshComponent>()
                .set_alpha_override(alpha)
            {
                for previous in self.weapon_meshes.borrow().iter() {
                    previous
                        .inner::<StaticMeshComponent>()
                        .set_alpha_override(self.model_alpha.get());
                }
                for previous in self.animations.iter() {
                    previous
                        .inner::<AnimatedMeshComponent>()
                        .set_alpha_override(self.model_alpha.get());
                }
                return false;
            }
        }
        self.model_alpha.set(alpha);
        true
    }

    pub fn set_active(&self, active: bool) {
        self.presence.set(u32::from(active));
        if let Some(action) = self.script_action.borrow().as_ref() {
            self.active_anim()
                .inner::<AnimatedMeshComponent>()
                .set_playback_paused(!active || action.phase == ScriptActionPhase::Held);
        } else if active || self.asset_mgr.game().is_pal3_family() {
            self.active_anim()
                .inner::<AnimatedMeshComponent>()
                .set_playback_paused(!active);
        }
        if active {
            if self.script_action.borrow().is_some() {
                self.active_anim()
                    .inner::<AnimatedMeshComponent>()
                    .restore_rendering();
            } else {
                let anim_name = { self.active_anim_name.borrow().clone() };
                let mode = *self.anim_repeat_mode.borrow();
                self.play_anim(&anim_name, mode);
            }
        } else {
            self.entity.set_rendering_component(None);
        }

        self.entity.set_visible(active);
    }

    pub(crate) fn set_script_presence(&self, presence: i32) {
        if self.asset_mgr.game().is_pal3_family() {
            self.set_native_presence(presence as u32);
        } else {
            self.set_active(presence != 0);
        }
    }

    pub(crate) fn set_native_presence(&self, presence: u32) {
        let was_active = self.is_active();
        self.presence.set(presence);
        let active = self.is_active();
        if active == was_active {
            return;
        }
        let held = self
            .script_action
            .borrow()
            .as_ref()
            .is_some_and(|action| action.phase == ScriptActionPhase::Held);
        let animation = self.active_anim();
        let component = animation.inner::<AnimatedMeshComponent>();
        component.set_playback_paused(!active || held);
        if !active {
            self.entity.set_rendering_component(None);
        } else if !was_active {
            component.restore_rendering();
        }
        self.entity.set_visible(active);
    }

    pub fn proc_id(&self) -> i32 {
        *self.proc_id.borrow()
    }

    pub fn set_proc_id(&self, proc_id: i32) {
        *self.proc_id.borrow_mut() = proc_id;
    }

    pub fn play_anim(&self, anim_name: &str, repeat_mode: RoleAnimationRepeatMode) {
        self.try_play_anim(anim_name, repeat_mode);
    }

    pub(crate) fn script_action_waits(repeat: i32) -> bool {
        ScriptAction::waits(repeat)
    }

    pub(crate) fn play_script_action(&self, name: &str, repeat: i32) {
        if repeat == 0 {
            return;
        }
        self.script_held.set(false);
        let mode = match repeat {
            -1 => RoleAnimationRepeatMode::Loop,
            -2 => RoleAnimationRepeatMode::Hold,
            _ => RoleAnimationRepeatMode::Repeat(repeat.max(1)),
        };
        let loaded = self.try_play_anim(name, mode);
        let anim = self.active_anim();
        let component = anim.inner::<AnimatedMeshComponent>();
        component.set_playback_rate(1.);
        component.set_hold_enabled(false);
        component.set_playback_paused(!self.is_active());
        component.set_capture_animation_events(true);
        let duration = if loaded {
            component.morph_animation_length().unwrap_or(0.)
        } else {
            0.
        };
        self.script_action
            .replace(Some(ScriptAction::new(repeat, duration)));
        self.state.replace(RoleState::PlayingAnimation);
    }

    pub(crate) fn script_task_active(&self) -> bool {
        if !self.is_active() {
            return false;
        }
        if let Some(action) = self.script_action.borrow().as_ref() {
            if matches!(
                action.phase,
                ScriptActionPhase::Playing | ScriptActionPhase::Continuing
            ) {
                return action.busy();
            }
            return self
                .script_movement
                .borrow()
                .as_ref()
                .is_some_and(|work| work.active());
        }
        if let Some(work) = self.script_movement.borrow().as_ref() {
            return work.active();
        }
        matches!(self.state(), RoleState::Running | RoleState::Walking)
    }

    pub(crate) fn end_script_action(&self) {
        if self.script_held.replace(false) {
            self.script_action
                .borrow_mut()
                .get_or_insert_with(|| ScriptAction::new(-2, 0.))
                .resume();
            let anim = self.active_anim();
            let component = anim.inner::<AnimatedMeshComponent>();
            component.set_capture_animation_events(true);
            component.set_playback_paused(!self.is_active());
            self.continue_anim();
        } else {
            self.stop_script_work();
        }
    }

    pub(crate) fn start_script_back_step(&self, distance: f32) {
        let transform = self.entity.transform();
        let transform = transform.borrow();
        let matrix = transform.matrix();
        let direction = Vec3::normalized(&Vec3::new(matrix[0][2], -0., matrix[2][2]));
        let logical = transform.position();
        let position = self.script_pose.get().map_or(logical, |pose| {
            Vec3::new(logical.x, pose.physical.y, logical.z)
        });
        self.script_movement
            .borrow_mut()
            .get_or_insert_with(|| {
                ScriptStraightMotion::new(ScriptVelocity {
                    current: Vec3::new_zeros(),
                    desired: Vec3::new_zeros(),
                    acceleration: Vec3::new_zeros(),
                })
            })
            .request_back_step(position, direction, distance);
    }

    pub(crate) fn cancel_script_movement(&self) {
        if let Some(movement) = self.script_movement.borrow_mut().as_mut() {
            movement.stop();
        }
    }

    /// Installs ordinary work2; path requests and monster replanning are external.
    pub fn start_script_route(&self, route: ScriptRoute, speed: f32, force: f32) {
        self.script_movement
            .borrow_mut()
            .get_or_insert_with(|| {
                ScriptStraightMotion::new(ScriptVelocity {
                    current: Vec3::new_zeros(),
                    desired: Vec3::new_zeros(),
                    acceleration: Vec3::new_zeros(),
                })
            })
            .request_route(route, speed, force);
    }

    /// Requires a verified scene planner; no SCE or monster caller is enabled here.
    pub fn start_script_follow(
        &self,
        target: Vec3,
        layer: u32,
        forced: bool,
        settings: [f32; 2],
        planner: Rc<dyn ScriptFollowPlanner>,
    ) -> anyhow::Result<()> {
        let pose = self
            .script_pose
            .get()
            .ok_or_else(|| anyhow::anyhow!("PAL3 follow requires an initialized physical pose"))?;
        anyhow::ensure!(
            self.script_height_navigation.borrow().is_some(),
            "PAL3 follow requires bound ground navigation"
        );
        let logical = self.entity.transform().borrow().position();
        let position = Vec3::new(logical.x, pose.physical.y, logical.z);
        let mut initial = ScriptStraightMotion::new(ScriptVelocity {
            current: Vec3::new_zeros(),
            desired: Vec3::new_zeros(),
            acceleration: Vec3::new_zeros(),
        });
        let mut movement = self.script_movement.borrow_mut();
        movement.as_mut().unwrap_or(&mut initial).request_follow(
            position,
            target,
            self.nav_layer() as u32,
            layer,
            forced,
            settings,
            planner.as_ref(),
        )?;
        if movement.is_none() {
            *movement = Some(initial);
        }
        self.script_follow_planner.replace(Some(planner));
        Ok(())
    }

    pub(super) fn set_script_height_navigation(&self, nav: Rc<Nav>) {
        self.script_height_navigation.replace(Some(nav));
    }

    pub(super) fn set_script_movement_source(&self, kind: u8, walk_speed_override: u32) {
        self.script_kind.set(kind);
        self.script_walk_speed_override.set(walk_speed_override);
    }

    #[cfg(test)]
    pub(super) fn script_movement_source(&self) -> (u8, u32) {
        (
            self.script_kind.get(),
            self.script_walk_speed_override.get(),
        )
    }

    pub(super) fn set_script_pose(&self, pose: ScriptMotionPose) {
        self.entity
            .transform()
            .borrow_mut()
            .set_position(&pose.logical);
        self.script_pose.set(Some(pose));
    }

    pub(crate) fn place_script_grid(&self, cell: (i32, i32)) -> Option<Vec3> {
        let target = self
            .script_height_navigation
            .borrow()
            .as_ref()?
            .role_grid_position(self.nav_layer(), cell)?;
        self.place_script_position(target)
    }

    pub(super) fn place_script_position(&self, target: Vec3) -> Option<Vec3> {
        let navigation = self.script_height_navigation.borrow();
        let nav = navigation.as_ref()?;
        let logical = self.entity.transform().borrow().position();
        let mut pose = self.script_pose.get().unwrap_or(ScriptMotionPose {
            physical: Vec3::new(logical.x, 0., logical.z),
            ground: Vec3::new_zeros(),
            logical,
            previous: Vec3::new_zeros(),
        });
        pose.place(target, false, |position| {
            nav.role_ground_height(self.nav_layer(), position)
        });
        self.set_script_pose(pose);
        Some(pose.logical)
    }

    pub(crate) fn stop_script_work(&self) {
        self.cancel_script_movement();
        if let Some(mut pose) = self.script_pose.get() {
            pose.previous = pose.physical;
            self.script_pose.set(Some(pose));
        }
        self.clear_script_action();
        if !self.select_script_locomotion(0) {
            self.idle();
        }
        self.state.replace(RoleState::Idle);
    }

    pub(crate) fn select_script_locomotion(&self, mode: i32) -> bool {
        let (preferred, fallback, rate) = super::script_movement::locomotion_animation(
            &self.model_name(),
            self.script_kind.get(),
            mode,
        );
        let state = self.state();
        let mut selected = false;
        for name in preferred.into_iter().chain(std::iter::once(fallback)) {
            if self.active_animation_name() == name {
                selected = true;
                break;
            }
            if !self.prepare_anim(name) {
                continue;
            }
            let animation = self.animations.get(name).unwrap().value().clone();
            let previous = self.active_animation();
            if self.play_anim_mesh_internal(
                name.into(),
                animation,
                RoleAnimationRepeatMode::Loop,
                true,
            ) {
                previous
                    .inner::<AnimatedMeshComponent>()
                    .set_capture_animation_events(false);
                selected = true;
                break;
            }
        }
        let animation = self.active_animation();
        let component = animation.inner::<AnimatedMeshComponent>();
        component.set_playback_rate(rate);
        if selected {
            let action = self.script_action.borrow();
            component.set_capture_animation_events(action.is_some());
            component.set_playback_paused(
                !self.is_active()
                    || action
                        .as_ref()
                        .is_some_and(|action| action.phase == ScriptActionPhase::Held),
            );
        }
        self.state.replace(state);
        selected
    }

    fn advance_script_movement(&self, delta_sec: f32) {
        let forward = {
            let transform = self.entity.transform();
            let transform = transform.borrow();
            let matrix = transform.matrix();
            Vec3::new(matrix[0][2], matrix[1][2], matrix[2][2])
        };
        let logical = self.entity.transform().borrow().position();
        let native_pose = self.script_pose.get();
        let mut pose = native_pose.unwrap_or(ScriptMotionPose {
            physical: logical,
            ground: logical,
            logical,
            previous: logical,
        });
        pose.physical.x = logical.x;
        pose.physical.z = logical.z;
        pose.logical = logical;
        let held = self
            .script_action
            .borrow()
            .as_ref()
            .is_some_and(|action| action.phase == ScriptActionPhase::Held);
        let navigation = self.script_height_navigation.borrow();
        let nav = navigation.as_ref();
        let follow_planner = self.script_follow_planner.borrow().clone();
        let mut candidate = None;
        let mut rolled_back;
        {
            let mut movement = self.script_movement.borrow_mut();
            let Some(movement) = movement.as_mut() else {
                return;
            };
            rolled_back = movement.advance_with_follow_navigation(
                &mut pose,
                if self.script_kind.get() == 0xff {
                    ScriptMotionMode::Party
                } else {
                    ScriptMotionMode::Npc
                },
                delta_sec,
                native_pose.is_none() || nav.is_none(),
                !held,
                forward,
                self.nav_layer() as u32,
                follow_planner.as_deref(),
                |position| {
                    candidate = Some(position);
                    true
                },
                |position| nav.unwrap().role_ground_height(self.nav_layer(), position),
            );
            if native_pose.is_none() {
                if let Some(mut position) = candidate {
                    if let Some(nav) = nav {
                        position.y = nav.role_ground_height(self.nav_layer(), &position);
                        if !held && (f64::from(position.y) - f64::from(logical.y)).abs() > 45. {
                            movement.retire();
                            rolled_back = true;
                            position = logical;
                        }
                    }
                    pose.logical = position;
                }
            }
        }
        if native_pose.is_some() {
            self.set_script_pose(pose);
        } else if candidate.is_some() {
            self.entity
                .transform()
                .borrow_mut()
                .set_position(&pose.logical);
        }
        if rolled_back {
            self.idle();
        }
    }

    fn clear_script_action(&self) {
        if self.script_action.borrow_mut().take().is_some() {
            let anim = self.active_anim();
            let component = anim.inner::<AnimatedMeshComponent>();
            component.set_capture_animation_events(false);
            component.set_playback_paused(false);
        }
    }

    pub fn prepare_anim(&self, anim_name: &str) -> bool {
        let name = anim_name.to_lowercase();
        if name.is_empty() {
            return false;
        }
        if self.animations.contains_key(&name) {
            return true;
        }
        let rendering = self.entity.get_rendering_component();
        let animation =
            self.asset_mgr
                .load_role_anim(self.entity.clone(), &self.model_name(), &name);
        self.entity.set_rendering_component(rendering);
        let Some(animation) = animation else {
            return false;
        };
        self.animations.insert(name, animation);
        true
    }

    pub fn try_play_anim(&self, anim_name: &str, repeat_mode: RoleAnimationRepeatMode) -> bool {
        let anim_name = anim_name.to_lowercase();
        if anim_name.is_empty() {
            return false;
        }
        let cached = self
            .animations
            .get(&anim_name)
            .map(|anim| anim.value().clone());
        if let Some(anim) = cached {
            return self.play_anim_mesh_internal(anim_name, anim, repeat_mode, false);
        }
        let rendering = self.entity.get_rendering_component();
        if let Some(anim) =
            self.asset_mgr
                .load_role_anim(self.entity.clone(), &self.model_name(), &anim_name)
        {
            if self.play_anim_mesh_internal(anim_name, anim, repeat_mode, false) {
                return true;
            }
        }
        self.entity.set_rendering_component(rendering);
        false
    }

    pub fn play_anim_mesh(
        &self,
        anim_name: String,
        anim: ComRc<IAnimatedMeshComponent>,
        repeat_mode: RoleAnimationRepeatMode,
    ) {
        if !self.play_anim_mesh_internal(anim_name, anim, repeat_mode, false) {
            if let Some(previous) = self.animations.get(self.active_anim_name.borrow().as_str()) {
                previous.inner::<AnimatedMeshComponent>().on_loading();
            }
            log::warn!("Role animation rejected model alpha");
        }
    }

    fn play_anim_mesh_internal(
        &self,
        anim_name: String,
        anim: ComRc<IAnimatedMeshComponent>,
        repeat_mode: RoleAnimationRepeatMode,
        preserve_script_action: bool,
    ) -> bool {
        if !anim
            .inner::<AnimatedMeshComponent>()
            .set_alpha_override(self.model_alpha.get())
        {
            return false;
        }
        if !preserve_script_action {
            self.clear_script_action();
        }
        if self.asset_mgr.game().is_pal3_family() {
            anim.inner::<AnimatedMeshComponent>()
                .set_playback_paused(!self.is_active());
        }
        self.animations.insert(anim_name.clone(), anim.clone());
        *self.active_anim_name.borrow_mut() = anim_name;
        *self.anim_repeat_mode.borrow_mut() = repeat_mode;
        *self.state.borrow_mut() = RoleState::PlayingAnimation;

        // The MV3 "hold" marker is an SCE-driven pause point used only by the
        // `RoleShowAction` hold mode (`-2`), which freezes the actor mid-action
        // until `RoleEndAction` resumes it. Looping/repeating actions (idle,
        // walk, run) must ignore the marker, otherwise they stutter at it on
        // every cycle and never reach their final frames cleanly.
        anim.set_hold_enabled(matches!(repeat_mode, RoleAnimationRepeatMode::Hold));

        // Looping clips (idle/walk/run) wrap rather than end: their final
        // keyframe is a loop-seam frame (often a distinct pose from frame 0 in
        // run cycles), so it must not be presented as a resting frame or the
        // actor flashes a wrong pose each cycle. Only one-shot/hold playback
        // settles on the true final frame.
        anim.set_loop_playback(matches!(repeat_mode, RoleAnimationRepeatMode::Loop));

        self.entity.add_component(
            IAnimatedMeshComponent::uuid(),
            anim.query_interface::<IComponent>().unwrap(),
        );
        self.replay_anim();
        true
    }

    pub fn continue_anim(&self) {
        self.active_anim().value().play(false);
        *self.state.borrow_mut() = RoleState::PlayingAnimation;
    }

    pub fn replay_anim(&self) {
        self.playback_id.set(self.playback_id.get().wrapping_add(1));
        self.active_anim().value().play(true);
    }

    pub(crate) fn replay_anim_preserving_events(&self) {
        self.playback_id.set(self.playback_id.get().wrapping_add(1));
        self.state.replace(RoleState::PlayingAnimation);
        self.active_anim()
            .inner::<AnimatedMeshComponent>()
            .replay_preserving_animation_events();
    }

    pub fn run(&self) {
        if *self.state.borrow() != RoleState::Running {
            let name = self.running_anim_name.clone();
            self.play_anim(&name, RoleAnimationRepeatMode::Loop);
            *self.state.borrow_mut() = RoleState::Running;
        }
    }

    pub fn idle(&self) {
        self.clear_script_action();
        if *self.state.borrow() != RoleState::Idle {
            let name = self.idle_anim_name.clone();
            self.play_anim(&name, RoleAnimationRepeatMode::Loop);
            *self.state.borrow_mut() = RoleState::Idle;
        }
    }

    pub fn walk(&self) {
        if *self.state.borrow() != RoleState::Walking {
            let name = self.walking_anim_name.clone();
            self.play_anim(&name, RoleAnimationRepeatMode::Loop);
            *self.state.borrow_mut() = RoleState::Walking;
        }
    }

    pub fn set_auto_play_idle(&self, auto_play_idle: bool) {
        *self.auto_play_idle.borrow_mut() = auto_play_idle;
    }

    pub fn auto_play_idle(&self) -> bool {
        *self.auto_play_idle.borrow()
    }

    pub fn state(&self) -> RoleState {
        *self.state.borrow()
    }

    pub fn repeat_mode(&self) -> RoleAnimationRepeatMode {
        *self.anim_repeat_mode.borrow()
    }

    pub fn nav_layer(&self) -> usize {
        *self.nav_layer.borrow()
    }

    pub fn model_name(&self) -> String {
        self.model_name.borrow().clone()
    }

    pub fn switch_idle_model(&self, model: &str) -> bool {
        if self.state() != RoleState::Idle {
            return false;
        }
        let previous = self.entity.get_rendering_component();
        let Some(animation) =
            self.asset_mgr
                .load_role_anim(self.entity.clone(), model, &self.idle_anim_name)
        else {
            self.entity.set_rendering_component(previous);
            return false;
        };
        if !self.play_anim_mesh_internal(
            self.idle_anim_name.clone(),
            animation,
            RoleAnimationRepeatMode::Loop,
            false,
        ) {
            self.entity.set_rendering_component(previous);
            return false;
        }
        self.animations
            .retain(|name, _| name == &self.idle_anim_name);
        *self.model_name.borrow_mut() = model.to_string();
        self.state.replace(RoleState::Idle);
        if !self.is_active() {
            self.entity.set_rendering_component(None);
        }
        true
    }

    pub fn switch_nav_layer(&self) -> usize {
        *self.nav_layer.borrow_mut() = (self.nav_layer() + 1) % 2;
        self.nav_layer()
    }

    pub fn set_nav_layer(&self, layer: usize) {
        *self.nav_layer.borrow_mut() = layer;
    }

    /// Install a patrol path (scene `.scn` role fields). `mode` is the raw 0x80
    /// path-mode value; its low byte selects loop (0) vs ping-pong (non-zero).
    /// A path with fewer than two waypoints is ignored.
    pub fn set_patrol(&self, path: Vec<Vec3>, mode: u32, speed: f32) {
        if path.len() < 2 {
            return;
        }
        *self.patrol_path.borrow_mut() = path;
        *self.patrol_index.borrow_mut() = 0;
        *self.patrol_forward.borrow_mut() = true;
        *self.patrol_mode.borrow_mut() = mode;
        *self.patrol_speed.borrow_mut() = speed;
    }

    pub fn has_patrol(&self) -> bool {
        self.patrol_path.borrow().len() >= 2
    }

    pub fn patrol_speed(&self) -> f32 {
        *self.patrol_speed.borrow()
    }

    /// Current patrol target waypoint, if any.
    pub fn patrol_target(&self) -> Option<Vec3> {
        let path = self.patrol_path.borrow();
        path.get(*self.patrol_index.borrow()).copied()
    }

    /// Whether the patrol loops (`true`) or ping-pongs (`false`). Loop when the
    /// path-mode low byte is zero.
    fn patrol_loops(&self) -> bool {
        (*self.patrol_mode.borrow() & 0xff) == 0
    }

    /// Advance to the next patrol waypoint, honoring loop vs ping-pong.
    pub fn advance_patrol(&self) {
        let len = self.patrol_path.borrow().len();
        if len < 2 {
            return;
        }
        let mut index = self.patrol_index.borrow_mut();
        if self.patrol_loops() {
            *index = (*index + 1) % len;
        } else {
            let mut forward = self.patrol_forward.borrow_mut();
            if *forward {
                if *index + 1 >= len - 1 {
                    *index = len - 1;
                    *forward = false;
                } else {
                    *index += 1;
                }
            } else if *index <= 1 {
                *index = 0;
                *forward = true;
            } else {
                *index -= 1;
            }
        }
    }

    fn active_anim(&self) -> Ref<'_, String, ComRc<IAnimatedMeshComponent>> {
        self.animations
            .get(&*self.active_anim_name.borrow())
            .unwrap()
    }
}

impl IComponentImpl for RoleController {
    fn on_loading(&self) -> crosscom::Void {
        if !self.idle_anim_name.trim().is_empty() && self.is_active() {
            self.idle();
        }
    }

    fn on_unloading(&self) {
        if self.asset_mgr.game().is_pal3_family() {
            // Native 412680 drops the path/follow owner, not retained work/velocity.
            self.set_native_presence(0);
            self.script_follow_planner.take();
            self.script_height_navigation.take();
            if let Some(movement) = self.script_movement.borrow_mut().as_mut() {
                movement.release_scene_route();
            }
        }
    }

    fn on_updating(&self, delta_sec: f32) -> crosscom::Void {
        if self.is_active() {
            let native = {
                let mut action = self.script_action.borrow_mut();
                action.as_mut().map(|action| {
                    let previous = action.phase;
                    let anim = self.active_anim();
                    action.advance(delta_sec, || {
                        anim.inner::<AnimatedMeshComponent>().pop_animation_event()
                    });
                    (previous, action.phase, action.repeat)
                })
            };
            if let Some((previous, phase, repeat)) = native {
                match phase {
                    ScriptActionPhase::Finished => {
                        if previous != ScriptActionPhase::Finished
                            && (repeat != -2 || previous == ScriptActionPhase::Continuing)
                        {
                            self.cancel_script_movement();
                        }
                        self.state.replace(RoleState::AnimationFinished);
                        if self.auto_play_idle() {
                            self.idle();
                        }
                    }
                    ScriptActionPhase::Held => {
                        self.script_held.set(true);
                        self.active_anim()
                            .inner::<AnimatedMeshComponent>()
                            .set_playback_paused(true);
                        self.state.replace(RoleState::AnimationHolding);
                    }
                    _ => {
                        self.state.replace(RoleState::PlayingAnimation);
                        if repeat != -2
                            && phase == ScriptActionPhase::Playing
                            && self.active_anim().value().morph_animation_state()
                                == MorphAnimationState::Finished
                        {
                            self.replay_anim();
                        }
                    }
                }
                if previous != phase
                    || !matches!(phase, ScriptActionPhase::Held | ScriptActionPhase::Finished)
                {
                    return;
                }
            }
            self.advance_script_movement(delta_sec);
            if native.is_some() {
                return;
            }
            if self.active_anim().value().morph_animation_state() == MorphAnimationState::Finished {
                self.state.replace(RoleState::AnimationFinished);
                let mode = *self.anim_repeat_mode.borrow();
                match mode {
                    RoleAnimationRepeatMode::Loop => {
                        self.replay_anim();
                    }
                    RoleAnimationRepeatMode::Repeat(count) => {
                        if count - 1 > 0 {
                            *self.anim_repeat_mode.borrow_mut() =
                                RoleAnimationRepeatMode::Repeat(count - 1);
                            self.replay_anim();
                        } else {
                            if *self.auto_play_idle.borrow() {
                                self.idle();
                            }
                        }
                    }
                    RoleAnimationRepeatMode::Hold => {
                        if *self.auto_play_idle.borrow() {
                            self.idle();
                        }
                    }
                }
            } else if self.active_anim().value().morph_animation_state()
                == MorphAnimationState::Holding
            {
                let mode = *self.anim_repeat_mode.borrow();
                match mode {
                    RoleAnimationRepeatMode::Loop | RoleAnimationRepeatMode::Repeat(_) => {
                        self.continue_anim();
                    }
                    RoleAnimationRepeatMode::Hold => {
                        self.state.replace(RoleState::AnimationHolding);
                    }
                }
            }
        }
    }
}

pub fn create_animated_mesh_from_mv3<P: AsRef<Path>>(
    entity: ComRc<IEntity>,
    component_factory: &Rc<dyn ComponentFactory>,
    vfs: &MiniFs,
    path: P,
) -> anyhow::Result<ComRc<IAnimatedMeshComponent>> {
    let mv3file = read_mv3(&mut Cursor::new(vfs.read_to_end(&path)?))?;
    let mut frames = vec![];

    for model_index in 0..mv3file.models.len() {
        let model = &mv3file.models[model_index];
        let mut texture_path = path.as_ref().to_owned();
        texture_path.pop();
        let texture_index = if model_index < mv3file.texture_count as usize {
            model_index
        } else {
            0
        };

        texture_path.push(
            mv3file.textures[texture_index].names[0]
                .to_string()
                .unwrap(),
        );

        // MV3 actor textures (PAL3 roles) typically rely on alpha cutout
        // for hair / eye fringes. Keep the default `BlendMode::AlphaTest`.
        // Use the dynamically-lit material so scene lights (`.lgt`) shade the
        // actor per-pixel; the geometry builder supplies per-frame normals.
        let material = Pal3ActorMaterialDef::create(texture_path.to_str().unwrap(), |name| {
            vfs.open(name).ok()
        });
        for mesh_index in 0..model.mesh_count as usize {
            frames.push(create_geometry_frames(model, mesh_index, &material))
        }
    }

    let anim_timestamps: Vec<u32> = mv3file.models[0]
        .frames
        .iter()
        .map(|f| f.timestamp)
        .collect();

    let mut morph_targets: Vec<MorphTarget> = Vec::<MorphTarget>::with_capacity(frames.len());
    for frame_index in 0..mv3file.models[0].frame_count as usize {
        let mut geometries = vec![];
        for mesh_index in 0..frames.len() {
            geometries.push(frames[mesh_index][frame_index].clone());
        }

        morph_targets.push(MorphTarget::new(
            geometries,
            anim_timestamps[frame_index] as f32 / MV3_TICKS_PER_SECOND,
            component_factory.clone(),
        ));
    }

    let mut hold_time = 0.;
    let mut events = Vec::with_capacity(mv3file.action_desc.len());
    for anim in mv3file.action_desc {
        let name = anim.name.as_str()?;
        if name.starts_with("hold") {
            hold_time = anim.tick as f32 / MV3_TICKS_PER_SECOND;
        }
        events.push(AnimationEvent::new(
            name.to_owned(),
            anim.tick as f32 / MV3_TICKS_PER_SECOND,
        ));
    }

    let animated_mesh = AnimatedMeshComponent::new(entity, component_factory.clone());
    if !mv3file.unknown_data.is_empty() {
        match super::actor_tags::ActorTags::decode(&mv3file.unknown_data) {
            Ok(tags) => animated_mesh
                .set_attachment_sampler(Rc::new(move |name, time| tags.sample(name, time))),
            Err(error) => log::warn!(
                "MV3 attachments unavailable in {}: {error:#}",
                path.as_ref().display()
            ),
        }
    }
    // MV3 bounds are already in world units, unlike its packed frame vertices.
    // Reflect X/Z exactly as the frame parser does.
    if let Some(first) = mv3file.models.first() {
        let mut min = Vec3::new(-first.aabb_max[0], first.aabb_min[1], -first.aabb_max[2]);
        let mut max = Vec3::new(-first.aabb_min[0], first.aabb_max[1], -first.aabb_min[2]);
        for model in mv3file.models.iter().skip(1) {
            min.x = min.x.min(-model.aabb_max[0]);
            min.y = min.y.min(model.aabb_min[1]);
            min.z = min.z.min(-model.aabb_max[2]);
            max.x = max.x.max(-model.aabb_min[0]);
            max.y = max.y.max(model.aabb_max[1]);
            max.z = max.z.max(-model.aabb_min[2]);
        }
        animated_mesh.set_model_bounds((min, max));
    }
    animated_mesh.set_morph_targets(morph_targets, hold_time);
    animated_mesh.set_animation_events(events);
    // gbVisNode's eight-slot ring leaves one slot empty and rejects new overflow.
    animated_mesh.set_animation_event_capacity(7);

    Ok(ComRc::from_object(animated_mesh))
}

#[cfg(test)]
pub(crate) mod actor_animation_tests {
    use super::*;
    use crate::openpal3::combat::{
        actor_animation::{ActorAnimation, ActorAnimationError},
        battle::{BattleState, PhysicalActor},
        blink_travel::ActorBlinkTravel,
        commands::{AttackMarkers, BattleCommands},
        reaction_presentation::HitReaction,
        timeline::Opening,
    };
    use crate::openpal3::states::stats::{Attributes, Resources};

    struct AlphaObject(Cell<Option<f32>>, Cell<bool>);

    impl radiance::rendering::RenderObject for AlphaObject {
        fn update_vertices(
            &self,
            _: &dyn Fn(std::cell::RefMut<radiance::rendering::VertexBuffer>),
        ) {
        }

        fn set_alpha_override(&self, alpha: Option<f32>) -> bool {
            if alpha.is_some() && self.1.get() {
                return false;
            }
            self.0.set(alpha);
            true
        }
    }

    #[derive(Default)]
    struct AlphaFactory(RefCell<Vec<Rc<AlphaObject>>>);

    impl ComponentFactory for AlphaFactory {
        fn supports_alpha_override(&self, material: &MaterialDef) -> bool {
            material.program() == radiance::rendering::ShaderProgram::Pal3Actor
        }

        fn create_texture(
            &self,
            _: &radiance::rendering::TextureDef,
        ) -> Box<dyn radiance::rendering::Texture> {
            unreachable!()
        }

        fn create_imgui_texture(
            &self,
            _: &[u8],
            _: u32,
            _: u32,
            _: u32,
            _: Option<imgui::TextureId>,
        ) -> (Box<dyn radiance::rendering::Texture>, imgui::TextureId) {
            unreachable!()
        }

        fn remove_imgui_texture(&self, _: Option<imgui::TextureId>) {
            unreachable!()
        }

        fn create_render_object(
            &self,
            _: radiance::rendering::VertexBuffer,
            _: Vec<u32>,
            _: &MaterialDef,
            _: bool,
        ) -> radiance::rendering::RenderObjectHandle {
            let object = Rc::new(AlphaObject(Cell::new(None), Cell::new(false)));
            self.0.borrow_mut().push(object.clone());
            radiance::rendering::RenderObjectHandle::from_dyn(object)
        }

        fn create_rendering_component(
            &self,
            objects: Vec<radiance::rendering::RenderObjectHandle>,
        ) -> radiance::rendering::RenderingComponent {
            super::super::mechanism_tests::UnusedFactory.create_rendering_component(objects)
        }

        fn create_video_player(&self) -> Box<radiance::rendering::VideoPlayer> {
            unreachable!()
        }

        fn create_render_target(
            &self,
            _: u32,
            _: u32,
        ) -> Box<dyn radiance::rendering::RenderTarget> {
            unreachable!()
        }
    }

    fn alpha_clip(
        entity: ComRc<IEntity>,
        factory: Rc<dyn ComponentFactory>,
        program: radiance::rendering::ShaderProgram,
    ) -> ComRc<IAnimatedMeshComponent> {
        let component = AnimatedMeshComponent::new(entity, factory.clone());
        let geometry = Geometry::new(
            &[Vec3::new(0., 0., 0.)],
            None,
            &[],
            vec![0],
            MaterialDef::builder(program).build(),
        );
        component.set_morph_targets(
            vec![MorphTarget::new(
                vec![geometry.clone(), geometry],
                0.,
                factory,
            )],
            0.,
        );
        ComRc::from_object(component)
    }

    #[test]
    fn model_alpha_survives_cached_and_new_clips_and_does_not_touch_shadow_children() {
        use radiance::rendering::ShaderProgram;
        let factory = Rc::new(AlphaFactory::default());
        let assets = Rc::new(AssetManager::new(
            factory.clone(),
            Rc::new(MiniFs::new(true)),
        ));
        let entity = CoreEntity::create("alpha actor".into(), true);
        let idle = alpha_clip(entity.clone(), factory.clone(), ShaderProgram::Pal3Actor);
        let role = RoleController::new_from_idle_animation(
            entity.clone(),
            assets,
            "test",
            "idle",
            idle.clone(),
        );
        role.set_active(true);
        role.set_auto_play_idle(false);
        entity.load();
        let shadow = CoreEntity::create("shadow".into(), true);
        let _shadow_clip = alpha_clip(
            shadow.clone(),
            factory.clone(),
            ShaderProgram::TexturedNoLight,
        );
        let shadow_objects = factory.0.borrow()[factory.0.borrow().len() - 2..].to_vec();
        entity.attach(shadow);
        let first_objects =
            factory.0.borrow()[factory.0.borrow().len() - 4..factory.0.borrow().len() - 2].to_vec();
        assert!(role.set_model_alpha(Some(-0.25)));
        assert_eq!(role.model_alpha(), Some(-0.25));
        assert!(
            first_objects
                .iter()
                .all(|object| object.0.get() == Some(-0.25))
        );
        assert!(shadow_objects.iter().all(|object| object.0.get().is_none()));
        assert!(!role.set_model_alpha(Some(f32::NAN)));
        assert_eq!(role.model_alpha(), Some(-0.25));
        let other = alpha_clip(entity.clone(), factory.clone(), ShaderProgram::Pal3Actor);
        role.play_anim_mesh("other".into(), other.clone(), RoleAnimationRepeatMode::Loop);
        let check_current = |expected| {
            let objects = factory.0.borrow();
            assert!(
                objects[objects.len() - 2..]
                    .iter()
                    .all(|object| object.0.get() == expected)
            );
        };
        check_current(Some(-0.25));
        assert!(role.set_model_alpha(Some(0.44)));
        assert!(role.try_play_anim("idle", RoleAnimationRepeatMode::Loop));
        check_current(Some(0.44));
        idle.inner::<AnimatedMeshComponent>().on_loading();
        check_current(Some(0.44));
        let playback_id = role.playback_id();
        let unsupported = alpha_clip(
            entity.clone(),
            factory.clone(),
            ShaderProgram::TexturedNoLight,
        );
        role.play_anim_mesh(
            "unsupported".into(),
            unsupported,
            RoleAnimationRepeatMode::Loop,
        );
        assert_eq!(role.active_animation_name(), "idle");
        assert_eq!(role.playback_id(), playback_id);
        check_current(Some(0.44));
        assert!(role.set_model_alpha(Some(0.44)));
        assert!(role.set_model_alpha(None));
        assert!(role.try_play_anim("other", RoleAnimationRepeatMode::Loop));
        check_current(None);
        assert!(shadow_objects.iter().all(|object| object.0.get().is_none()));
        entity.unload();
    }

    #[test]
    fn model_alpha_preflight_rejects_mixed_materials_without_partial_updates() {
        use radiance::rendering::ShaderProgram;
        let factory = Rc::new(AlphaFactory::default());
        let entity = CoreEntity::create("unsupported alpha".into(), true);
        let clip = alpha_clip(entity.clone(), factory.clone(), ShaderProgram::Pal3Actor);
        let component = clip.inner::<AnimatedMeshComponent>();
        let unsupported = Geometry::new(
            &[Vec3::new(0., 0., 0.)],
            None,
            &[],
            vec![0],
            MaterialDef::builder(ShaderProgram::TexturedNoLight).build(),
        );
        component.set_morph_targets(
            vec![MorphTarget::new(
                vec![
                    Geometry::new(
                        &[Vec3::new(0., 0., 0.)],
                        None,
                        &[],
                        vec![0],
                        MaterialDef::builder(ShaderProgram::Pal3Actor).build(),
                    ),
                    unsupported,
                ],
                0.,
                factory.clone(),
            )],
            0.,
        );
        assert!(!component.set_alpha_override(Some(0.5)));
        assert!(
            factory
                .0
                .borrow()
                .iter()
                .all(|object| object.0.get().is_none())
        );
        assert!(component.set_alpha_override(None));
    }

    #[test]
    fn model_alpha_includes_hidden_weapon_nodes_reloads_and_rolls_back_backend_failure() {
        use radiance::rendering::ShaderProgram;
        let factory = Rc::new(AlphaFactory::default());
        let assets = Rc::new(AssetManager::new(
            factory.clone(),
            Rc::new(MiniFs::new(true)),
        ));
        let entity = CoreEntity::create("weapon alpha".into(), true);
        let idle = alpha_clip(entity.clone(), factory.clone(), ShaderProgram::Pal3Actor);
        let role =
            RoleController::new_from_idle_animation(entity.clone(), assets, "test", "idle", idle);
        role.set_active(true);
        role.set_auto_play_idle(false);
        entity.load();
        assert!(role.set_model_alpha(Some(0.44)));
        let body_objects = factory.0.borrow()[factory.0.borrow().len() - 2..].to_vec();
        let meshes: Vec<ComRc<IStaticMeshComponent>> = (0..2)
            .map(|index| {
                let node = CoreEntity::create(format!("weapon-{index}"), false);
                let geometry = Geometry::new(
                    &[Vec3::new(0., 0., 0.)],
                    None,
                    &[],
                    vec![0],
                    MaterialDef::builder(ShaderProgram::Pal3Actor).build(),
                );
                ComRc::from_object(StaticMeshComponent::new(
                    node,
                    vec![geometry.clone(), geometry],
                    factory.clone(),
                ))
            })
            .collect();
        assert!(role.bind_weapon_meshes(meshes.clone()));
        for mesh in &meshes {
            mesh.inner::<StaticMeshComponent>().on_loading();
        }
        let weapon_objects = factory.0.borrow()[factory.0.borrow().len() - 4..].to_vec();
        assert!(
            body_objects
                .iter()
                .chain(&weapon_objects)
                .all(|object| object.0.get() == Some(0.44))
        );
        let playback = role.playback_id();
        assert!(role.set_model_alpha(Some(0.)));
        assert!(
            body_objects
                .iter()
                .chain(&weapon_objects)
                .all(|object| object.0.get() == Some(0.))
        );
        meshes[1].inner::<StaticMeshComponent>().on_loading();
        let current_objects = factory.0.borrow()[factory.0.borrow().len() - 2..].to_vec();
        let current_weapon = &current_objects[1];
        assert_eq!(current_weapon.0.get(), Some(0.));
        current_weapon.1.set(true);
        assert!(!role.set_model_alpha(Some(0.75)));
        assert_eq!(role.model_alpha(), Some(0.));
        assert!(
            body_objects
                .iter()
                .chain(&weapon_objects)
                .chain(&current_objects)
                .all(|object| object.0.get() == Some(0.))
        );
        current_weapon.1.set(false);
        assert!(role.set_model_alpha(None));
        // The retired pre-reload weapon object is deliberately not mutated.
        assert!(body_objects.iter().all(|object| object.0.get().is_none()));
        assert!(
            weapon_objects[..2]
                .iter()
                .all(|object| object.0.get().is_none())
        );
        assert!(
            weapon_objects[2..]
                .iter()
                .all(|object| object.0.get() == Some(0.))
        );
        assert!(
            current_objects
                .iter()
                .all(|object| object.0.get().is_none())
        );
        assert_eq!(role.playback_id(), playback);
        entity.unload();
    }

    fn blink_actor(
        program: radiance::rendering::ShaderProgram,
    ) -> (ComRc<IEntity>, ComRc<IRoleController>, Rc<AlphaFactory>) {
        let factory = Rc::new(AlphaFactory::default());
        let assets = Rc::new(AssetManager::new(
            factory.clone(),
            Rc::new(MiniFs::new(true)),
        ));
        let entity = CoreEntity::create("blink body".into(), true);
        let idle = alpha_clip(entity.clone(), factory.clone(), program);
        let controller: ComRc<IRoleController> = ComRc::from_object(
            RoleController::new_from_idle_animation(entity.clone(), assets, "test", "z04", idle),
        );
        entity.add_component(
            IRoleController::uuid(),
            controller.query_interface::<IComponent>().unwrap(),
        );
        let role = controller.inner::<RoleController>();
        role.set_active(true);
        role.set_auto_play_idle(false);
        entity.load();
        let attack = alpha_clip(entity.clone(), factory.clone(), program);
        role.play_anim_mesh("attack".into(), attack, RoleAnimationRepeatMode::Repeat(1));
        (entity, controller, factory)
    }

    pub(crate) fn blink_melee_fixture() -> (ComRc<IEntity>, ComRc<IRoleController>) {
        let (entity, controller, factory) =
            blink_actor(radiance::rendering::ShaderProgram::Pal3Actor);
        let role = controller.inner::<RoleController>();
        for name in ["z01", "z02", "z03", "z05", "z17", "z18", "z141", "z142"] {
            let clip = alpha_clip(
                entity.clone(),
                factory.clone(),
                radiance::rendering::ShaderProgram::Pal3Actor,
            );
            if name == "z02" {
                clip.inner::<AnimatedMeshComponent>()
                    .set_animation_events(vec![
                        AnimationEvent::new("work".into(), 0.),
                        AnimationEvent::new("work1".into(), 0.),
                    ]);
            }
            role.play_anim_mesh(name.into(), clip, RoleAnimationRepeatMode::Loop);
        }
        assert!(role.try_play_anim("z04", RoleAnimationRepeatMode::Loop));
        (entity, controller)
    }

    pub(crate) fn alpha_test_factory() -> Rc<dyn ComponentFactory> {
        Rc::new(AlphaFactory::default())
    }

    struct WeaponAlphaFixture {
        entity: ComRc<IEntity>,
        controller: ComRc<IRoleController>,
        factory: Rc<AlphaFactory>,
        nodes: Vec<ComRc<IEntity>>,
        shadow: ComRc<IEntity>,
    }

    fn weapon_alpha_fixture() -> WeaponAlphaFixture {
        use radiance::rendering::ShaderProgram;
        let (entity, controller, factory) = blink_actor(ShaderProgram::Pal3Actor);
        let role = controller.inner::<RoleController>();
        assert!(role.set_model_alpha(Some(0.2)));
        let mut meshes = Vec::new();
        let mut nodes = Vec::new();
        for index in 0..2 {
            let node = CoreEntity::create(format!("status weapon {index}"), index == 0);
            let geometry = Geometry::new(
                &[Vec3::new(0., 0., 0.)],
                None,
                &[],
                vec![0],
                MaterialDef::builder(ShaderProgram::Pal3Actor).build(),
            );
            let mesh: ComRc<IStaticMeshComponent> = ComRc::from_object(StaticMeshComponent::new(
                node.clone(),
                vec![geometry],
                factory.clone(),
            ));
            node.add_component(
                IStaticMeshComponent::uuid(),
                mesh.query_interface::<IComponent>().unwrap(),
            );
            node.load();
            entity.attach(node.clone());
            nodes.push(node);
            meshes.push(mesh);
        }
        assert!(role.bind_weapon_meshes(meshes));
        let shadow = CoreEntity::create("status shadow".into(), true);
        let _shadow_clip = alpha_clip(
            shadow.clone(),
            factory.clone(),
            ShaderProgram::TexturedNoLight,
        );
        entity.attach(shadow.clone());
        WeaponAlphaFixture {
            entity,
            controller,
            factory,
            nodes,
            shadow,
        }
    }

    impl WeaponAlphaFixture {
        fn assert_rendered_alpha(&self, expected: Option<f32>) {
            use radiance::rendering::RenderObject;
            for node in std::iter::once(&self.entity)
                .chain(&self.nodes)
                .chain(std::iter::once(&self.shadow))
            {
                let rendering = node.get_rendering_component().unwrap();
                assert!(!rendering.render_objects().is_empty());
                for handle in rendering.render_objects() {
                    let objects = self.factory.0.borrow();
                    let object = objects
                        .iter()
                        .find(|object| {
                            std::ptr::eq(
                                Rc::as_ptr(object).cast::<()>(),
                                (handle.as_dyn() as *const dyn RenderObject).cast::<()>(),
                            )
                        })
                        .unwrap();
                    assert_eq!(
                        object.0.get(),
                        if node.name() == "status shadow" {
                            None
                        } else {
                            expected
                        }
                    );
                }
            }
            assert!(self.nodes[0].visible());
            assert!(!self.nodes[1].visible());
        }
    }

    fn assert_status_opacity(invulnerable: bool, active: bool, expected: Option<f32>) {
        use crate::openpal3::combat::reaction_presentation::restore_status_opacity;
        let fixture = weapon_alpha_fixture();
        let role = fixture.controller.inner::<RoleController>();
        role.set_active(active);
        let playback = role.playback_id();
        restore_status_opacity(&fixture.entity, invulnerable).unwrap();
        assert_eq!(role.model_alpha(), expected);
        assert_eq!(role.playback_id(), playback);
        assert_eq!(role.is_active(), active);
        if !active {
            role.set_active(true);
        }
        fixture.assert_rendered_alpha(expected);
        fixture.entity.unload();
    }

    #[test]
    fn opaque_restore_does_not_require_alpha_backend_or_restart_animation() {
        use crate::openpal3::combat::status_opacity::ActorOpacityRestore;
        let (entity, controller, _) =
            blink_actor(radiance::rendering::ShaderProgram::TexturedNoLight);
        let role = controller.inner::<RoleController>();
        assert!(!role.supports_model_alpha());
        let playback = role.playback_id();
        let mut restore = ActorOpacityRestore::new(entity.clone(), 0.).unwrap();
        restore.advance_to(0., false).unwrap();
        assert!(restore.active());
        restore.advance_to(0.1, true).unwrap();
        assert!(!restore.active());
        assert_eq!(role.model_alpha(), None);
        assert_eq!(role.playback_id(), playback);
        entity.unload();
    }

    #[test]
    fn opacity_restore_updates_body_and_both_weapons_across_clip_changes_and_backend_retry() {
        use crate::openpal3::combat::status_opacity::ActorOpacityRestore;
        let fixture = weapon_alpha_fixture();
        let role = fixture.controller.inner::<RoleController>();
        let mut restore = ActorOpacityRestore::new(fixture.entity.clone(), 17.).unwrap();
        for object in fixture.factory.0.borrow().iter() {
            object.1.set(true);
        }
        assert!(restore.advance_to(17.5, true).is_err());
        assert_eq!(role.model_alpha(), Some(0.2));
        fixture.assert_rendered_alpha(Some(0.2));
        for object in fixture.factory.0.borrow().iter() {
            object.1.set(false);
        }
        // A failed first dispatch must not capture the old starting property.
        assert!(role.set_model_alpha(Some(0.3)));
        restore.advance_to(17.5, true).unwrap();
        assert_eq!(role.model_alpha(), Some(0.65));
        fixture.assert_rendered_alpha(Some(0.65));
        assert!(role.try_play_anim("z04", RoleAnimationRepeatMode::Loop));
        let playback = role.playback_id();
        for (now, active) in [(18., true), (18.001, true), (18.002, false)] {
            restore.advance_to(now, true).unwrap();
            assert_eq!(role.model_alpha(), None);
            assert_eq!(restore.active(), active);
            assert_eq!(role.playback_id(), playback);
            fixture.assert_rendered_alpha(None);
        }
        assert!(role.set_model_alpha(Some(0.4)));
        restore.advance_to(19., false).unwrap();
        assert_eq!(role.model_alpha(), Some(0.4));
        fixture.assert_rendered_alpha(Some(0.4));
        fixture.entity.unload();
    }

    #[test]
    fn status_opacity_preserves_condition23_and_updates_hidden_weapons_without_shadow_or_playback_changes()
     {
        for invulnerable in [false, true] {
            for active in [false, true] {
                assert_status_opacity(invulnerable, active, invulnerable.then_some(0.44));
            }
        }
    }

    #[test]
    #[ignore = "requires PAL3_STATUS_ALPHA_ORACLE; original status helper, controlled renderer"]
    fn status_opacity_matches_native_condition23_helper() {
        let native: serde_json::Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_STATUS_ALPHA_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        for case in native["helpers"].as_array().unwrap() {
            let request = &case["request"];
            let expected = request["enabled"]
                .as_bool()
                .unwrap()
                .then(|| request["alpha"].as_f64().unwrap() as f32);
            assert_status_opacity(
                case["invulnerable"].as_bool().unwrap(),
                case["actor_enabled"].as_bool().unwrap(),
                expected,
            );
        }
    }

    #[test]
    fn actor_blink_applies_body_fade_teleport_and_rest_yaw_without_fading_shadow() {
        use radiance::rendering::ShaderProgram;
        let (entity, controller, factory) = blink_actor(ShaderProgram::Pal3Actor);
        let shadow = CoreEntity::create("blink shadow".into(), true);
        let _shadow_clip = alpha_clip(
            shadow.clone(),
            factory.clone(),
            ShaderProgram::TexturedNoLight,
        );
        let shadow_objects = factory.0.borrow()[factory.0.borrow().len() - 2..].to_vec();
        entity.attach(shadow);
        let role = controller.inner::<RoleController>();
        let playback = role.playback_id();
        let target = Vec3::new(100., 0., 0.);
        let mut travel = ActorBlinkTravel::new(entity.clone(), 2, target, 37.).unwrap();
        assert_eq!(role.playback_id(), playback);
        let first = travel.advance(0.2, true, false).unwrap();
        assert!(first.travel.start_animation);
        assert_eq!(role.active_animation_name(), "z04");
        assert_eq!(role.model_alpha(), Some(0.5));
        assert_eq!(entity.transform().borrow().position().x, 0.);
        let body_objects = factory.0.borrow()[factory.0.borrow().len() - 2..].to_vec();
        assert!(
            body_objects
                .iter()
                .all(|object| object.0.get() == Some(0.5))
        );
        travel.advance(0.125, true, false).unwrap();
        assert!(travel.advance(f64::NAN, true, false).is_err());
        let jumped = travel.advance(0.125, true, false).unwrap();
        assert!(!jumped.travel.finished);
        assert_eq!(entity.transform().borrow().position().x, target.x);
        assert_eq!(role.model_alpha(), Some(-0.125));
        let transform = entity.transform();
        let transform = transform.borrow();
        let yaw = transform.matrix()[0][2]
            .atan2(transform.matrix()[2][2])
            .to_degrees();
        assert!((yaw - 37.).abs() < 0.0002);
        drop(transform);
        travel.advance(0.25, true, false).unwrap();
        let done = travel.advance(0.25, true, false).unwrap();
        assert!(done.travel.finished);
        assert_eq!(done.travel.stop_sound, Some("we014"));
        assert_eq!(role.model_alpha(), None);
        assert!(body_objects.iter().all(|object| object.0.get().is_none()));
        assert!(shadow_objects.iter().all(|object| object.0.get().is_none()));
        entity.unload();
    }

    #[test]
    fn actor_blink_rejects_stale_playback_and_reinitializes_from_current_model_state() {
        use radiance::rendering::ShaderProgram;
        let (entity, controller, _) = blink_actor(ShaderProgram::Pal3Actor);
        let role = controller.inner::<RoleController>();
        let mut travel =
            ActorBlinkTravel::new(entity.clone(), 2, Vec3::new(100., 0., 0.), 37.).unwrap();
        // A direct mesh restart does not change the role token.
        role.active_animation().play(true);
        assert!(travel.advance(0.2, true, false).is_err());
        assert_eq!(role.model_alpha(), None);
        travel.reinitialize().unwrap();
        travel.advance(0.2, true, false).unwrap();
        assert!(role.try_play_anim("attack", RoleAnimationRepeatMode::Repeat(1)));
        assert!(travel.advance(0.1, true, false).is_err());
        assert_eq!(role.model_alpha(), Some(0.5));
        entity
            .transform()
            .borrow_mut()
            .set_position(&Vec3::new(80., 0., 0.));
        travel.reinitialize().unwrap();
        assert_eq!(role.model_alpha(), Some(0.5));
        assert!(
            travel
                .advance(0.1, true, false)
                .unwrap()
                .travel
                .start_animation
        );
        assert_eq!(role.model_alpha(), Some(0.25));
        assert_eq!(entity.transform().borrow().position().x, 80.);
        role.set_auto_play_idle(true);
        assert!(travel.advance(0.1, true, false).is_err());
        assert_eq!(role.model_alpha(), Some(0.25));
        role.set_auto_play_idle(false);
        travel.reinitialize().unwrap();
        travel.advance(0.2, true, false).unwrap();
        assert_eq!(entity.transform().borrow().position().x, 100.);
        assert!(role.model_alpha().unwrap() < 0.);
        travel.reinitialize().unwrap();
        let snap = travel.advance(0., true, false).unwrap();
        assert!(snap.travel.finished);
        assert!(!snap.travel.start_animation);
        assert_eq!(role.model_alpha(), None);
        entity.unload();
    }

    #[test]
    fn actor_blink_preflights_alpha_but_near_snap_does_not_require_a_fade_backend() {
        use radiance::rendering::ShaderProgram;
        let (entity, controller, _) = blink_actor(ShaderProgram::TexturedNoLight);
        let role = controller.inner::<RoleController>();
        let playback = role.playback_id();
        assert!(ActorBlinkTravel::new(entity.clone(), 2, Vec3::new(100., 0., 0.), 37.,).is_err());
        assert_eq!(role.playback_id(), playback);
        assert_eq!(role.active_animation_name(), "attack");
        assert_eq!(role.model_alpha(), None);
        let mut near =
            ActorBlinkTravel::new(entity.clone(), 2, Vec3::new(1.5, 0., 0.), 37.).unwrap();
        let step = near.advance(0.2, true, true).unwrap();
        assert!(step.travel.finished);
        assert!(!step.travel.start_animation);
        assert!(step.particle.is_none());
        assert_eq!(entity.transform().borrow().position().x, 1.5);
        assert_eq!(role.playback_id(), playback);
        entity.unload();
    }

    #[test]
    fn actor_blink_failed_alpha_does_not_advance_phase_and_disabled_cleanup_keeps_status_cap() {
        use radiance::rendering::ShaderProgram;
        let (entity, controller, factory) = blink_actor(ShaderProgram::Pal3Actor);
        let role = controller.inner::<RoleController>();
        let mut travel =
            ActorBlinkTravel::new(entity.clone(), 2, Vec3::new(100., 0., 0.), 37.).unwrap();
        travel.advance(0.2, true, false).unwrap();
        let body_objects = factory.0.borrow()[factory.0.borrow().len() - 2..].to_vec();
        body_objects[1].1.set(true);
        assert!(travel.advance(0.25, true, false).is_err());
        assert_eq!(role.model_alpha(), Some(0.5));
        assert_eq!(entity.transform().borrow().position().x, 0.);
        assert!(
            body_objects
                .iter()
                .all(|object| object.0.get() == Some(0.5))
        );
        body_objects[1].1.set(false);
        travel.advance(0.25, true, false).unwrap();
        assert_eq!(role.model_alpha(), Some(-0.125));
        assert_eq!(entity.transform().borrow().position().x, 100.);
        let step = travel.advance(0., false, true).unwrap();
        assert!(step.travel.finished);
        assert_eq!(step.travel.stop_sound, Some("we014"));
        assert_eq!(role.model_alpha(), Some(0.44));
        drop(travel);
        assert_eq!(role.model_alpha(), Some(0.44));
        entity.unload();
    }

    #[test]
    fn long_kui_reaction_callback_preserves_blink_alpha_until_its_group_owner_resets_it() {
        use radiance::rendering::ShaderProgram;
        let (entity, controller, factory) = blink_actor(ShaderProgram::Pal3Actor);
        let role = controller.inner::<RoleController>();
        for name in ["z05", "z17", "z18", "z141", "z142"] {
            let clip = alpha_clip(entity.clone(), factory.clone(), ShaderProgram::Pal3Actor);
            role.play_anim_mesh(name.into(), clip, RoleAnimationRepeatMode::Repeat(1));
        }
        for (hp, defending, clip, idle) in [
            (100, false, "z05", "z04"),
            (1, false, "z05", "z17"),
            (100, true, "z142", "z141"),
            (0, false, "z05", "z18"),
        ] {
            entity
                .transform()
                .borrow_mut()
                .set_position(&Vec3::new(0., 0., 0.));
            assert!(role.try_play_anim("attack", RoleAnimationRepeatMode::Repeat(1)));
            assert!(role.set_model_alpha(None));
            let mut blink =
                ActorBlinkTravel::new(entity.clone(), 2, Vec3::new(100., 0., 0.), 37.).unwrap();
            blink.advance(0.2, true, false).unwrap();
            assert_eq!(role.model_alpha(), Some(0.5));
            let mut actor = PhysicalActor::new(
                1,
                Attributes {
                    hp: 100,
                    ..Default::default()
                },
                Resources {
                    hp,
                    ..Default::default()
                },
            );
            actor.vitals.defending = defending;
            actor.vitals.enabled = hp > 0;
            let mut actors = std::array::from_fn(|_| None);
            actors[2] = Some(actor);
            let battle = BattleState::new(actors, Opening::Normal, 6, 0);
            let mut reaction = HitReaction::start(&battle, 2, entity.clone()).unwrap();
            assert_eq!(role.active_animation_name(), clip);
            assert_eq!(role.model_alpha(), Some(0.5));
            assert!(blink.advance(0., true, false).is_err());
            let started = reaction.advance(&battle, true).unwrap();
            assert_eq!(
                started.sound,
                Some(if defending { "we020" } else { "we017" })
            );
            assert_eq!(started.footstep_volume, Some(0.25));
            assert!(!started.over);
            entity.update(0.1);
            entity.update(0.1);
            let over = reaction.advance(&battle, true).unwrap();
            assert!(over.over);
            assert!(!over.hidden);
            assert!(over.sound.is_none());
            assert_eq!(over.footstep_volume, Some(0.01));
            assert!(reaction.advance(&battle, true).unwrap().finished);
            assert_eq!(role.active_animation_name(), idle);
            assert_eq!(role.model_alpha(), Some(0.5));
            assert_eq!(entity.transform().borrow().position().x, 0.);
            if hp > 0 {
                blink.reinitialize().unwrap();
                blink.advance(0.1, true, false).unwrap();
                assert_eq!(role.model_alpha(), Some(0.25));
            }
        }
        entity.unload();
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH and PAL3_BLINK_TRAVEL_ORACLE; controlled alpha backend"]
    fn shipped_actor_blink_binding_matches_original_motion_and_alpha_frames() {
        let factory = Rc::new(AlphaFactory::default());
        let assets = Rc::new(AssetManager::new(
            factory,
            Rc::new(packfs::init_virtual_fs(
                Path::new(&std::env::var("PAL3_ASSET_PATH").unwrap()),
                None,
            )),
        ));
        // Model101 verifies the binding, not Long Kui's still-unverified model/weapon setup.
        let entity = create_mv3_entity(assets, "101", "c01", "blink asset".into(), true).unwrap();
        let controller = RoleController::get_role_controller(entity.clone()).unwrap();
        let role = controller.inner::<RoleController>();
        role.set_active(true);
        role.set_auto_play_idle(false);
        entity.load();
        let oracle: serde_json::Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_BLINK_TRAVEL_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        for case in oracle["cases"].as_array().unwrap() {
            let vector = |value: &serde_json::Value| {
                Vec3::new(
                    -(value[0].as_f64().unwrap() as f32),
                    value[1].as_f64().unwrap() as f32,
                    -(value[2].as_f64().unwrap() as f32),
                )
            };
            assert!(role.try_play_anim("c01", RoleAnimationRepeatMode::Loop));
            let first_alpha = case["frames"][0]["alpha_before"].as_f64().unwrap() as f32;
            assert!(role.set_model_alpha((first_alpha != 1.).then_some(first_alpha)));
            entity
                .transform()
                .borrow_mut()
                .clear_rotation()
                .set_position(&vector(&case["start"]));
            let mut travel = ActorBlinkTravel::new(
                entity.clone(),
                case["slot"].as_u64().unwrap() as usize,
                vector(&case["target"]),
                case["rest_yaw"].as_f64().unwrap() as f32,
            )
            .unwrap();
            for frame in case["frames"].as_array().unwrap() {
                let delta = frame["delta"].as_f64().unwrap();
                let step = travel
                    .advance(
                        delta,
                        frame["enabled"].as_bool().unwrap(),
                        case["condition23"].as_bool().unwrap(),
                    )
                    .unwrap();
                assert_eq!(
                    step.travel.finished,
                    frame["done"].as_bool().unwrap(),
                    "{case}"
                );
                assert_eq!(
                    role.model_alpha().is_some(),
                    frame["transparent"].as_bool().unwrap(),
                    "{case}"
                );
                assert!(
                    (role.model_alpha().unwrap_or(1.)
                        - frame["alpha_after"].as_f64().unwrap() as f32)
                        .abs()
                        < 0.000002,
                    "{case}"
                );
                let transform = entity.transform();
                let transform = transform.borrow();
                assert!(
                    Vec3::norm(&Vec3::sub(
                        &transform.position(),
                        &vector(&frame["position"])
                    )) < 0.0002,
                    "{case}"
                );
                let yaw = transform.matrix()[0][2]
                    .atan2(transform.matrix()[2][2])
                    .to_degrees();
                let expected_yaw = frame["yaw"].as_f64().unwrap() as f32;
                let difference = (yaw - expected_yaw + 180.).rem_euclid(360.) - 180.;
                assert!(difference.abs() < 0.0002, "{case}: {yaw}/{expected_yaw}");
                drop(transform);
                entity.update(delta as f32);
            }
        }
        entity.unload();
    }

    #[test]
    #[ignore = "requires original game assets via PAL3_ASSET_PATH"]
    fn shipped_actor_model_alpha_survives_preparation_and_idle_attack_clip_switches() {
        let factory = Rc::new(AlphaFactory::default());
        let assets = Rc::new(AssetManager::new(
            factory.clone(),
            Rc::new(packfs::init_virtual_fs(
                Path::new(&std::env::var("PAL3_ASSET_PATH").unwrap()),
                None,
            )),
        ));
        let entity = create_mv3_entity(assets, "101", "c01", "alpha asset".into(), true).unwrap();
        let controller = RoleController::get_role_controller(entity.clone()).unwrap();
        let role = controller.inner::<RoleController>();
        role.set_active(true);
        role.set_auto_play_idle(false);
        entity.load();
        assert!(role.set_model_alpha(Some(0.5)));
        let current = entity.get_rendering_component().unwrap();
        assert!(role.prepare_anim("z04"));
        assert!(role.prepare_anim("z01"));
        assert!(Rc::ptr_eq(
            &current,
            &entity.get_rendering_component().unwrap()
        ));
        for clip in ["z04", "z01", "z04"] {
            let first = factory.0.borrow().len();
            assert!(role.try_play_anim(clip, RoleAnimationRepeatMode::Loop));
            let objects = factory.0.borrow();
            assert!(objects.len() > first);
            assert!(
                objects[first..]
                    .iter()
                    .all(|object| object.0.get() == Some(0.5))
            );
        }
        assert!(role.set_model_alpha(None));
        let first = factory.0.borrow().len();
        assert!(role.try_play_anim("c01", RoleAnimationRepeatMode::Loop));
        assert!(
            factory.0.borrow()[first..]
                .iter()
                .all(|object| object.0.get().is_none())
        );
        entity.unload();
    }

    pub(crate) fn fixture() -> (ComRc<IRoleController>, ComRc<IAnimatedMeshComponent>) {
        fixture_for_entity(CoreEntity::create("battle-test".into(), true))
    }

    pub(crate) fn fixture_for_entity(
        entity: ComRc<IEntity>,
    ) -> (ComRc<IRoleController>, ComRc<IAnimatedMeshComponent>) {
        fixture_for_game(entity, crate::GameType::PAL3)
    }

    pub(crate) fn fixture_for_game(
        entity: ComRc<IEntity>,
        game: crate::GameType,
    ) -> (ComRc<IRoleController>, ComRc<IAnimatedMeshComponent>) {
        let factory: Rc<dyn ComponentFactory> =
            Rc::new(super::super::mechanism_tests::UnusedFactory);
        let assets = Rc::new(AssetManager::new_for_game(
            factory.clone(),
            Rc::new(MiniFs::new(true)),
            game,
        ));
        let clip = AnimatedMeshComponent::new(entity.clone(), factory.clone());
        clip.set_morph_targets(
            vec![
                MorphTarget::new(vec![], 0., factory.clone()),
                MorphTarget::new(vec![], 1., factory),
            ],
            0.5,
        );
        clip.set_animation_events(vec![
            AnimationEvent::new("work".into(), 0.25),
            AnimationEvent::new("work1".into(), 0.5),
        ]);
        let mesh = ComRc::<IAnimatedMeshComponent>::from_object(clip);
        let role =
            RoleController::new_from_idle_animation(entity, assets, "test", "attack", mesh.clone());
        role.set_active(true);
        role.set_auto_play_idle(false);
        (ComRc::from_object(role), mesh)
    }

    fn clock_clip(entity: ComRc<IEntity>) -> ComRc<IAnimatedMeshComponent> {
        let (_, clip) = fixture_for_entity(entity);
        clip.inner::<AnimatedMeshComponent>()
            .set_attachment_sampler(Rc::new(|_, time| {
                let mut matrix = Mat44::new_identity();
                matrix[0][3] = time;
                Some(matrix)
            }));
        clip
    }

    #[test]
    fn script_locomotion_preserves_action_and_work_and_scales_only_the_body_clock() {
        for game in [crate::GameType::PAL3, crate::GameType::PAL3A] {
            let entity = CoreEntity::create("locomotion".into(), true);
            let (controller, _) = fixture_for_game(entity.clone(), game);
            let role = controller.inner::<RoleController>();
            let clip = clock_clip(entity);
            role.animations.insert("z4".into(), clip.clone());
            role.play_script_action("attack", 2);
            role.on_updating(0.125);
            role.start_script_back_step(75.);
            let action = format!("{:?}", role.script_action.borrow());
            let work = format!("{:?}", role.script_movement.borrow());
            let state = role.state();
            assert!(role.select_script_locomotion(2));
            assert_eq!(format!("{:?}", role.script_action.borrow()), action);
            assert_eq!(format!("{:?}", role.script_movement.borrow()), work);
            assert_eq!(role.state(), state);
            let component = clip.inner::<AnimatedMeshComponent>();
            component.on_updating(0.125);
            component.on_updating(0.);
            assert_eq!(
                role.attachment_transform("clock").unwrap()[0][3],
                0.125 * 2.4
            );
            role.on_updating(0.125);
            assert_eq!(role.script_action.borrow().as_ref().unwrap().elapsed, 0.25);
            let playback = role.playback_id();
            assert!(role.select_script_locomotion(1));
            assert_eq!(role.playback_id(), playback);
            assert!(!component.set_playback_rate(f32::NAN));
            assert!(!component.set_playback_rate(-1.));
            component.on_updating(0.125);
            component.on_updating(0.);
            assert_eq!(
                role.attachment_transform("clock").unwrap()[0][3],
                0.125 * 2.4 + 0.125
            );
            role.play_script_action("z4", 2);
            component.on_updating(0.125);
            component.on_updating(0.);
            assert_eq!(role.attachment_transform("clock").unwrap()[0][3], 0.125);
        }
    }

    #[test]
    fn script_locomotion_keeps_held_actions_and_new_clips_paused() {
        for game in [crate::GameType::PAL3, crate::GameType::PAL3A] {
            let entity = CoreEntity::create("held locomotion".into(), true);
            let (controller, attack) = fixture_for_game(entity.clone(), game);
            let clip = clock_clip(entity);
            let role = controller.inner::<RoleController>();
            role.animations.insert("z4".into(), clip.clone());
            attack
                .inner::<AnimatedMeshComponent>()
                .set_animation_events(vec![AnimationEvent::new("hold".into(), 0.)]);
            role.play_script_action("attack", -2);
            attack.inner::<AnimatedMeshComponent>().on_updating(0.);
            role.on_updating(0.);
            role.start_script_back_step(75.);
            let action = format!("{:?}", role.script_action.borrow());
            assert!(role.select_script_locomotion(2));
            clip.inner::<AnimatedMeshComponent>().on_updating(5.);
            assert_eq!(role.attachment_transform("clock").unwrap()[0][3], 0.);
            assert_eq!(format!("{:?}", role.script_action.borrow()), action);
            assert!(role.script_held.get());
            assert!(role.script_task_active());
        }
    }

    #[test]
    fn script_stop_selects_native_default_once_and_missing_preferred_uses_cached_fallback() {
        for game in [crate::GameType::PAL3, crate::GameType::PAL3A] {
            for name in ["z0", "z1"] {
                let entity = CoreEntity::create("stop clock".into(), true);
                let (controller, _) = fixture_for_game(entity.clone(), game);
                let clip = clock_clip(entity);
                let role = controller.inner::<RoleController>();
                role.animations.insert(name.into(), clip.clone());
                role.start_script_back_step(75.);
                role.stop_script_work();
                assert_eq!(role.active_animation_name(), name);
                let component = clip.inner::<AnimatedMeshComponent>();
                component.on_updating(0.125);
                component.on_updating(0.);
                let playback = role.playback_id();
                role.stop_script_work();
                assert_eq!(role.playback_id(), playback);
                assert_eq!(role.attachment_transform("clock").unwrap()[0][3], 0.125);
                assert!(!role.script_task_active());
            }
        }
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH; original MV3/MSH clips, CPU rendering only"]
    fn original_locomotion_clips_use_native_prefix_selection_and_cached_stop_clock() {
        let vfs = Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3_ASSET_PATH").unwrap(),
            None,
        ));
        for game in [crate::GameType::PAL3, crate::GameType::PAL3A] {
            let assets = Rc::new(AssetManager::new_for_game(
                Rc::new(AlphaFactory::default()),
                vfs.clone(),
                game,
            ));
            for (model, default, running) in [("101", "c01", "c03"), ("252", "z1", "z3")] {
                let entity =
                    create_mv3_entity(assets.clone(), model, default, "clip asset".into(), true)
                        .unwrap();
                let owner = RoleController::get_role_controller(entity).unwrap();
                let role = owner.inner::<RoleController>();
                role.set_native_presence(1);
                role.set_script_movement_source(if model == "101" { 0xff } else { 1 }, 0);
                assert!(role.select_script_locomotion(2), "{model}");
                assert_eq!(role.active_animation_name(), running, "{model}");
                let clip = role.active_animation();
                let component = clip.inner::<AnimatedMeshComponent>();
                component.set_attachment_sampler(Rc::new(|_, time| {
                    let mut matrix = Mat44::new_identity();
                    matrix[0][3] = time;
                    Some(matrix)
                }));
                component.on_updating(0.015625);
                component.on_updating(0.);
                let rate = if model == "101" { 1. } else { 2.4 };
                assert_eq!(
                    role.attachment_transform("clock").unwrap()[0][3],
                    0.015625 * rate
                );
                role.stop_script_work();
                assert_eq!(role.active_animation_name(), default, "{model}");
                let clip = role.active_animation();
                let component = clip.inner::<AnimatedMeshComponent>();
                component.set_attachment_sampler(Rc::new(|_, time| {
                    let mut matrix = Mat44::new_identity();
                    matrix[0][3] = time;
                    Some(matrix)
                }));
                component.on_updating(0.015625);
                component.on_updating(0.);
                let playback = role.playback_id();
                role.stop_script_work();
                assert_eq!(role.playback_id(), playback, "{model}");
                assert_eq!(
                    role.attachment_transform("clock").unwrap()[0][3],
                    0.015625,
                    "{model}"
                );
            }
        }
    }

    #[test]
    fn pal3_role_active_preserves_clip_clock_and_queued_movement() {
        for game in [crate::GameType::PAL3, crate::GameType::PAL3A] {
            let (controller, mesh) =
                fixture_for_game(CoreEntity::create("presence".into(), true), game);
            let role = controller.inner::<RoleController>();
            let component = mesh.inner::<AnimatedMeshComponent>();
            component.set_attachment_sampler(Rc::new(|_, time| {
                let mut matrix = Mat44::new_identity();
                matrix[0][3] = time;
                Some(matrix)
            }));
            role.walk();
            role.start_script_back_step(75.);
            component.on_updating(0.125);
            role.on_updating(0.125);
            let playback = role.playback_id();
            let position = role.entity.transform().borrow().position();
            let time = role.attachment_transform("clock").unwrap()[0][3];
            component.set_playback_paused(true);
            for presence in [255, 256, -1, i32::MIN] {
                role.set_script_presence(presence);
                component.on_updating(10.);
                assert_eq!(role.presence(), presence as u32);
                assert_eq!(role.playback_id(), playback);
                assert_eq!(role.attachment_transform("clock").unwrap()[0][3], time);
            }
            component.set_playback_paused(false);
            role.set_script_presence(0);
            component.on_updating(10.);
            role.on_updating(10.);
            assert_eq!(role.entity.transform().borrow().position().z, position.z);
            assert_eq!(role.attachment_transform("clock").unwrap()[0][3], time);
            assert!(!role.entity.visible());
            role.set_script_presence(256);
            component.on_updating(0.125);
            role.on_updating(0.125);
            assert_eq!(role.playback_id(), playback);
            assert_eq!(
                role.attachment_transform("clock").unwrap()[0][3],
                time + 0.125
            );
            assert_eq!(
                role.entity.transform().borrow().position().z,
                position.z + 8.75
            );
            assert!(role.entity.visible());

            role.set_script_presence(0);
            role.play_anim("attack", RoleAnimationRepeatMode::Loop);
            component.on_updating(10.);
            assert_eq!(
                role.attachment_transform("clock").unwrap()[0][3],
                time + 0.125
            );
            role.set_active(true);
            component.on_updating(0.125);
            component.on_updating(0.);
            assert_eq!(role.attachment_transform("clock").unwrap()[0][3], 0.125);
        }
    }

    #[test]
    fn pal3_role_active_does_not_release_a_held_action() {
        for game in [crate::GameType::PAL3, crate::GameType::PAL3A] {
            let (controller, mesh) =
                fixture_for_game(CoreEntity::create("held-presence".into(), true), game);
            let role = controller.inner::<RoleController>();
            let component = mesh.inner::<AnimatedMeshComponent>();
            component.set_animation_events(vec![AnimationEvent::new("hold".into(), 0.2)]);
            role.play_script_action("attack", -2);
            component.on_updating(0.3);
            component.on_updating(0.);
            role.on_updating(0.3);
            role.on_updating(0.);
            assert_eq!(
                role.script_action.borrow().as_ref().unwrap().phase,
                ScriptActionPhase::Held
            );
            let playback = role.playback_id();
            for presence in [0, 256, -1] {
                role.set_script_presence(presence);
                component.on_updating(20.);
                role.on_updating(20.);
                assert_eq!(role.playback_id(), playback);
                assert_eq!(
                    role.script_action.borrow().as_ref().unwrap().phase,
                    ScriptActionPhase::Held
                );
                assert!(component.pop_animation_event().is_none());
            }
        }
    }

    #[test]
    fn pal3a_role_active_preserves_raw_presence_and_owned_movement() {
        let (controller, _) = fixture_for_game(
            CoreEntity::create("pal3a-presence".into(), true),
            crate::GameType::PAL3A,
        );
        let role = controller.inner::<RoleController>();
        role.start_script_back_step(75.);
        let playback = role.playback_id();
        role.set_script_presence(0);
        assert!(!role.entity.visible());
        role.set_script_presence(256);
        assert_eq!(role.presence(), 256);
        assert_eq!(role.playback_id(), playback);
        assert!(role.script_task_active());
        assert!(role.entity.visible());
    }

    #[test]
    #[ignore = "requires PAL3_ROLE_PRESENCE_ORACLE; original SCE RoleActive controls"]
    fn original_role_active_raw_values_preserve_live_actor_work() {
        let native: serde_json::Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_ROLE_PRESENCE_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        assert_eq!(native["cases"].as_array().unwrap().len(), 120);
        for case in native["cases"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|case| case["present"] == true)
        {
            let (controller, _) = fixture();
            let role = controller.inner::<RoleController>();
            role.set_native_presence(case["initial"].as_u64().unwrap() as u32);
            role.set_proc_id(321);
            role.set_nav_layer(1);
            if case["work"] == 3 {
                role.start_script_back_step(75.);
            }
            let playback = role.playback_id();
            let state = role.state();
            let movement = role.script_movement.borrow().is_some();
            role.set_script_presence(case["value"].as_i64().unwrap() as i32);
            assert_eq!(
                role.presence(),
                case["after"].as_u64().unwrap() as u32,
                "{case}"
            );
            assert_eq!(role.playback_id(), playback, "{case}");
            assert_eq!(role.state(), state, "{case}");
            assert_eq!(role.script_movement.borrow().is_some(), movement, "{case}");
            assert_eq!(role.proc_id(), 321, "{case}");
            assert_eq!(role.nav_layer(), 1, "{case}");
        }
    }

    fn script_height_navigation(ground: f32) -> Rc<Nav> {
        use crate::openpal3::loaders::nav_loader::{NavFile, NavMap, NavMapPoint};

        Rc::new(Nav::new(
            NavFile {
                version: 1,
                maps: [999., ground]
                    .into_iter()
                    .map(|height| NavMap {
                        layer_triggers: None,
                        min_coord: Vec3::new(-1000., 0., -1000.),
                        max_coord: Vec3::new(1016., 0., 1016.),
                        width: 167,
                        height: 167,
                        map: vec![
                            vec![
                                NavMapPoint {
                                    height,
                                    distance_to_border: 2
                                };
                                167
                            ];
                            167
                        ],
                    })
                    .collect(),
                unknown2: vec![],
            },
            true,
        ))
    }

    fn placement_navigation() -> Rc<Nav> {
        use crate::openpal3::loaders::nav_loader::{NavFile, NavMap, NavMapPoint};
        Rc::new(Nav::new(
            NavFile {
                version: 2,
                maps: vec![NavMap {
                    layer_triggers: None,
                    min_coord: Vec3::new(-192., 0., -192.),
                    max_coord: Vec3::new(579.25, 0., 583.75),
                    width: 64,
                    height: 64,
                    map: vec![
                        vec![
                            NavMapPoint {
                                height: 10.,
                                distance_to_border: 2
                            };
                            64
                        ];
                        64
                    ],
                }],
                unknown2: vec![],
            },
            true,
        ))
    }

    #[test]
    fn explicit_script_stop_resets_candidate_to_physical_pose_without_republishing() {
        for game in [crate::GameType::PAL3, crate::GameType::PAL3A] {
            let entity = CoreEntity::create("stop".into(), true);
            let (controller, _) = fixture_for_game(entity.clone(), game);
            let role = controller.inner::<RoleController>();
            role.set_script_pose(ScriptMotionPose {
                physical: Vec3::new(10., 0., 20.),
                ground: Vec3::new(10., 10., 20.),
                logical: Vec3::new(10., 11., 20.),
                previous: Vec3::new(99., 0., 99.),
            });
            role.start_script_back_step(75.);
            role.stop_script_work();
            let pose = role.script_pose.get().unwrap();
            assert_eq!(
                [pose.previous.x, pose.previous.y, pose.previous.z],
                [10., 0., 20.]
            );
            assert_eq!(pose.ground.y, 10.);
            assert_eq!(pose.logical.y, 11.);
            assert_eq!(entity.transform().borrow().position().y, 11.);
            assert!(!role.script_movement.borrow().as_ref().unwrap().active());
        }
    }

    #[test]
    fn script_grid_placement_keeps_physical_height_and_inactive_action_and_movement_work() {
        for game in [crate::GameType::PAL3, crate::GameType::PAL3A] {
            let entity = CoreEntity::create("placement".into(), true);
            let (controller, _) = fixture_for_game(entity.clone(), game);
            let role = controller.inner::<RoleController>();
            role.set_script_height_navigation(placement_navigation());
            role.set_script_pose(ScriptMotionPose {
                physical: Vec3::new(100., 30., 200.),
                ground: Vec3::new_zeros(),
                logical: Vec3::new(100., -45.5, 200.),
                previous: Vec3::new_zeros(),
            });
            role.play_script_action("attack", 2);
            role.start_script_back_step(75.);
            role.set_native_presence(0);
            let playback = role.playback_id();
            let action = format!("{:?}", role.script_action.borrow());
            let work = format!("{:?}", role.script_movement.borrow());
            for (cell, expected) in [
                ((22, 22), Vec3::new(78., 11., 78.)),
                ((-1, 22), Vec3::new(-198., 11., 78.)),
                ((64, 0), Vec3::new(582., 1., -186.)),
                ((0, 0), Vec3::new(-186., 11., -186.)),
            ] {
                let actual = role.place_script_grid(cell).unwrap();
                assert_eq!(
                    [actual.x, actual.y, actual.z],
                    [expected.x, expected.y, expected.z]
                );
                let pose = role.script_pose.get().unwrap();
                assert_eq!(pose.physical.y, 30.);
                assert_eq!(pose.previous.y, 30.);
                assert_eq!(pose.ground.y, expected.y - 1.);
                assert_eq!(entity.transform().borrow().position().y, expected.y);
                assert_eq!(role.playback_id(), playback);
                assert_eq!(format!("{:?}", role.script_action.borrow()), action);
                assert_eq!(format!("{:?}", role.script_movement.borrow()), work);
                assert_eq!(role.presence(), 0);
                role.on_updating(1.);
                assert_eq!(entity.transform().borrow().position().y, expected.y);
            }
        }
    }

    #[test]
    fn script_pose_backsteps_publish_lift_and_never_use_rendered_height_as_physical_y() {
        for game in [crate::GameType::PAL3, crate::GameType::PAL3A] {
            let entity = CoreEntity::create("physical-backstep".into(), true);
            let (controller, _) = fixture_for_game(entity.clone(), game);
            let role = controller.inner::<RoleController>();
            role.set_script_height_navigation(placement_navigation());
            role.set_script_pose(ScriptMotionPose {
                physical: Vec3::new(10., 0., 30.),
                ground: Vec3::new(10., 10., 30.),
                logical: Vec3::new(10., 11., 30.),
                previous: Vec3::new_zeros(),
            });
            role.start_script_back_step(75.);
            role.on_updating(0.125);
            let pose = role.script_pose.get().unwrap();
            assert_eq!(pose.physical.y, 0.);
            assert_eq!(pose.previous.y, 0.);
            assert_eq!(pose.ground.y, 10.);
            assert_eq!(pose.logical.y, 11.);
            assert_eq!(entity.transform().borrow().position().y, 11.);
            assert!(role.script_task_active());
        }
    }

    #[test]
    #[ignore = "requires PAL3_ROUTE_GROUND_OWNER_ORACLE from original work2 actor frames"]
    fn script_route_owner_updates_match_original_ground_frames_for_both_titles() {
        use crate::openpal3::loaders::nav_loader::{NavFile, NavMap, NavMapPoint};
        let native: serde_json::Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_ROUTE_GROUND_OWNER_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        let point = |v: &serde_json::Value| {
            Vec3::new(
                v[0].as_f64().unwrap() as f32,
                v[1].as_f64().unwrap() as f32,
                v[2].as_f64().unwrap() as f32,
            )
        };
        let bits = |v: Vec3| [v.x.to_bits(), v.y.to_bits(), v.z.to_bits()];
        for game in [crate::GameType::PAL3, crate::GameType::PAL3A] {
            for (index, case) in native["cases"]
                .as_array()
                .unwrap()
                .iter()
                .chain(native["snaps"].as_array().unwrap())
                .enumerate()
                .filter(|(_, case)| case["accept"] == true)
            {
                let entity = CoreEntity::create("native-route-owner".into(), true);
                let (controller, _) = fixture_for_game(entity.clone(), game);
                let role = controller.inner::<RoleController>();
                let state = &case["requested"]["state"];
                let step = case["step"].as_f64().unwrap() as f32;
                role.set_script_height_navigation(Rc::new(Nav::new(
                    NavFile {
                        version: 2,
                        maps: vec![NavMap {
                            layer_triggers: None,
                            min_coord: Vec3::new(-192., 0., -192.),
                            max_coord: Vec3::new(579.25, 0., 583.75),
                            width: 64,
                            height: 64,
                            map: (0..64)
                                .map(|z| {
                                    vec![
                                        NavMapPoint {
                                            height: if z >= 22 { 10. + step } else { 10. },
                                            distance_to_border: 2,
                                        };
                                        64
                                    ]
                                })
                                .collect(),
                        }],
                        unknown2: vec![],
                    },
                    true,
                )));
                role.set_script_movement_source(if case["primary"] == 2 { 0xff } else { 1 }, 0);
                role.set_script_pose(ScriptMotionPose {
                    physical: point(&state["position"]),
                    ground: point(&state["ground"]),
                    logical: point(&state["logical"]),
                    previous: point(&state["previous"]),
                });
                role.script_movement
                    .replace(Some(ScriptStraightMotion::new(ScriptVelocity {
                        current: point(&state["velocity"]),
                        desired: point(&state["desired"]),
                        acceleration: point(&state["acceleration"]),
                    })));
                let route: Vec<_> = case["route"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(point)
                    .collect();
                role.start_script_route(
                    ScriptRoute::new(&route).unwrap(),
                    state["speed"].as_f64().unwrap() as f32,
                    state["force"].as_f64().unwrap() as f32,
                );
                for (frame_index, frame) in case["frames"].as_array().unwrap().iter().enumerate() {
                    let forward = point(&frame["forward"]);
                    {
                        let transform = entity.transform();
                        let mut transform = transform.borrow_mut();
                        let mut matrix = transform.matrix().clone();
                        matrix[0][0] = forward.z;
                        matrix[2][0] = -forward.x;
                        matrix[0][2] = forward.x;
                        matrix[1][2] = forward.y;
                        matrix[2][2] = forward.z;
                        transform.set_matrix(matrix);
                    }
                    role.on_updating(case["delta"].as_f64().unwrap() as f32);
                    let pose = role.script_pose.get().unwrap();
                    let expected = &frame["after"]["state"];
                    for (actual, name) in [
                        (pose.physical, "position"),
                        (pose.ground, "ground"),
                        (pose.logical, "logical"),
                        (pose.previous, "previous"),
                    ] {
                        assert_eq!(
                            bits(actual),
                            bits(point(&expected[name])),
                            "{} {name}: route {index} frame {frame_index}",
                            game.config_key()
                        );
                    }
                    assert_eq!(
                        bits(entity.transform().borrow().position()),
                        bits(pose.logical)
                    );
                    assert_eq!(role.script_task_active(), expected["movement"] == 2);
                    let movement = role.script_movement.borrow();
                    let movement = movement.as_ref().unwrap();
                    for (actual, name) in [
                        (movement.velocity.current, "velocity"),
                        (movement.velocity.desired, "desired"),
                        (movement.velocity.acceleration, "acceleration"),
                    ] {
                        assert_eq!(
                            bits(actual),
                            bits(point(&expected[name])),
                            "{} {name}: route {index} frame {frame_index}",
                            game.config_key()
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn follow_requires_bound_pose_and_navigation_without_installing_empty_work() {
        use super::super::script_movement::TestFollowPlanner;
        for game in [crate::GameType::PAL3, crate::GameType::PAL3A] {
            let entity = CoreEntity::create("follow-gates".into(), true);
            let (controller, _) = fixture_for_game(entity, game);
            let role = controller.inner::<RoleController>();
            let planner = Rc::new(TestFollowPlanner {
                terrain: "clear".into(),
                clearance: 2,
                events: Default::default(),
            });
            assert!(
                role.start_script_follow(
                    Vec3::new(78., 0., 78.),
                    0,
                    false,
                    [80., 800.],
                    planner.clone()
                )
                .is_err()
            );
            role.set_script_height_navigation(script_height_navigation(0.));
            assert!(
                role.start_script_follow(
                    Vec3::new(78., 0., 78.),
                    0,
                    false,
                    [80., 800.],
                    planner.clone()
                )
                .is_err()
            );
            role.set_script_pose(ScriptMotionPose {
                physical: Vec3::new(18., 0., 18.),
                ground: Vec3::new(18., 0., 18.),
                logical: Vec3::new(18., 1., 18.),
                previous: Vec3::new(18., 0., 18.),
            });
            assert!(
                role.start_script_follow(
                    Vec3::new(78., 0., 78.),
                    1,
                    false,
                    [80., 800.],
                    planner.clone()
                )
                .is_err()
            );
            assert!(role.script_movement.borrow().is_none());
            assert!(role.script_follow_planner.borrow().is_none());
            assert!(planner.events.borrow().is_empty());
        }
    }

    #[test]
    fn unloading_releases_follow_navigation_and_invalidates_retained_role_for_both_titles() {
        use super::super::script_movement::TestFollowPlanner;
        use crate::openpal3::combat::lifecycle::BattleReturn;

        for (game, action, overflow) in [crate::GameType::PAL3, crate::GameType::PAL3A]
            .into_iter()
            .flat_map(|game| {
                [
                    BattleReturn::ContinueStory {
                        restore_input: true,
                    },
                    BattleReturn::ContinueStory {
                        restore_input: false,
                    },
                    BattleReturn::GameOver,
                ]
                .map(|action| (game, action))
            })
            .flat_map(|(game, action)| [false, true].map(|overflow| (game, action, overflow)))
        {
            let entity = CoreEntity::create("unloaded-follow-owner".into(), true);
            let (controller, mesh) = fixture_for_game(entity.clone(), game);
            entity.add_component(
                IRoleController::uuid(),
                controller.query_interface::<IComponent>().unwrap(),
            );
            entity.load();
            let role = controller.inner::<RoleController>();
            role.set_native_presence(255);
            let nav = script_height_navigation(0.);
            let old_nav = Rc::downgrade(&nav);
            role.set_script_height_navigation(nav);
            let position = Vec3::new(18., 0., 18.);
            role.set_script_pose(ScriptMotionPose {
                physical: position,
                ground: position,
                logical: Vec3::new(18., 1., 18.),
                previous: position,
            });
            let planner = Rc::new(TestFollowPlanner {
                terrain: "open".into(),
                clearance: 3,
                events: RefCell::new(Vec::new()),
            });
            let old_planner = Rc::downgrade(&planner);
            let encounter = super::EncounterRoleOwner::new(controller.clone());
            role.start_script_follow(
                Vec3::new(78., 0., 78.),
                0,
                true,
                [80., 800.],
                planner.clone(),
            )
            .unwrap();
            drop(planner);
            let mut animation = ActorAnimation::start(controller.clone(), "attack").unwrap();
            let component = mesh.inner::<AnimatedMeshComponent>();
            if overflow {
                component.set_animation_event_capacity(7);
                component.set_animation_events(
                    (0..8)
                        .map(|_| AnimationEvent::new("work".into(), 0.25))
                        .collect(),
                );
            }
            component.on_updating(0.5);
            component.on_updating(0.5);
            assert_eq!(component.animation_events_overflowed(), overflow);
            assert!(role.script_task_active());
            let transform = entity.transform().borrow().matrix().clone();
            entity.unload();
            assert!(old_planner.upgrade().is_none());
            assert!(old_nav.upgrade().is_none());
            assert_eq!(role.presence(), 0);
            assert!(!role.script_task_active());
            encounter.finish(action);
            assert_eq!(role.presence(), 0);
            assert!(!role.script_task_active());
            assert!(matches!(
                animation.poll(),
                Err(crate::openpal3::combat::actor_animation::ActorAnimationError::Invalidated)
            ));
            role.on_updating(1.);
            assert_eq!(
                entity.transform().borrow().matrix().floats(),
                transform.floats()
            );
            assert!(
                role.start_script_follow(
                    Vec3::new(78., 0., 78.),
                    0,
                    true,
                    [80., 800.],
                    Rc::new(TestFollowPlanner {
                        terrain: "open".into(),
                        clearance: 3,
                        events: RefCell::new(Vec::new()),
                    }),
                )
                .is_err()
            );
            assert!(role.script_follow_planner.borrow().is_none());
        }
    }

    #[test]
    #[ignore = "requires PAL3_TRACKED_ROUTE_ORACLE from original refresh frames"]
    fn controller_follow_requests_bind_synchronous_refresh_for_both_titles() {
        use super::super::script_movement::{ScriptFollowPath, TestFollowPlanner};
        use crate::openpal3::loaders::nav_loader::{NavFile, NavMap, NavMapPoint};
        struct RetainFirst {
            first: Cell<bool>,
            grid: TestFollowPlanner,
        }
        impl ScriptFollowPlanner for RetainFirst {
            fn visible(&self, position: Vec3, target: Vec3, layer: u32) -> bool {
                !self.first.replace(false) && self.grid.visible(position, target, layer)
            }
            fn rebuild(
                &self,
                position: Vec3,
                target: Vec3,
                layer: u32,
            ) -> anyhow::Result<ScriptFollowPath> {
                self.grid.rebuild(position, target, layer)
            }
        }
        let native: serde_json::Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_TRACKED_ROUTE_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        let point = |v: &serde_json::Value| {
            Vec3::new(
                v[0].as_f64().unwrap() as f32,
                v[1].as_f64().unwrap() as f32,
                v[2].as_f64().unwrap() as f32,
            )
        };
        let raw = |v: &serde_json::Value| {
            Vec3::new(
                f32::from_bits(v[0].as_u64().unwrap() as u32),
                f32::from_bits(v[1].as_u64().unwrap() as u32),
                f32::from_bits(v[2].as_u64().unwrap() as u32),
            )
        };
        let bits = |v: Vec3| [v.x.to_bits(), v.y.to_bits(), v.z.to_bits()];
        for game in [crate::GameType::PAL3, crate::GameType::PAL3A] {
            for case in native["frames"].as_array().unwrap() {
                let entity = CoreEntity::create("tracked-owner".into(), true);
                let (controller, _) = fixture_for_game(entity.clone(), game);
                let role = controller.inner::<RoleController>();
                role.set_script_height_navigation(Rc::new(Nav::new(
                    NavFile {
                        version: 2,
                        maps: vec![NavMap {
                            layer_triggers: None,
                            min_coord: Vec3::new_zeros(),
                            max_coord: Vec3::new(96., 0., 96.),
                            width: 8,
                            height: 8,
                            map: vec![
                                vec![
                                    NavMapPoint {
                                        height: 0.,
                                        distance_to_border: 3
                                    };
                                    8
                                ];
                                8
                            ],
                        }],
                        unknown2: vec![],
                    },
                    true,
                )));
                let position = point(&case["position"]);
                role.set_script_pose(ScriptMotionPose {
                    physical: position,
                    ground: position,
                    logical: Vec3::new(position.x, 1., position.z),
                    previous: position,
                });
                role.set_script_movement_source(if case["primary"] == 2 { 0xff } else { 1 }, 0);
                {
                    let forward = point(&case["forward"]);
                    let transform = entity.transform();
                    let mut transform = transform.borrow_mut();
                    let mut matrix = transform.matrix().clone();
                    matrix[0][2] = forward.x;
                    matrix[1][2] = forward.y;
                    matrix[2][2] = forward.z;
                    transform.set_matrix(matrix);
                }
                role.start_script_route(
                    ScriptRoute::new(
                        &case["path"]
                            .as_array()
                            .unwrap()
                            .iter()
                            .map(point)
                            .collect::<Vec<_>>(),
                    )
                    .unwrap(),
                    80.,
                    800.,
                );
                {
                    let mut movement = role.script_movement.borrow_mut();
                    let movement = movement.as_mut().unwrap();
                    movement.velocity.current = raw(&case["before"]["velocity"]);
                    movement.velocity.desired = raw(&case["before"]["saved_velocity"]);
                    movement.velocity.acceleration = raw(&case["before"]["acceleration"]);
                }
                let planner = Rc::new(RetainFirst {
                    first: Cell::new(true),
                    grid: TestFollowPlanner {
                        terrain: case["terrain"].as_str().unwrap().into(),
                        clearance: 3,
                        events: Default::default(),
                    },
                });
                role.start_script_follow(
                    point(&case["target"]),
                    0,
                    false,
                    [80., 800.],
                    planner.clone(),
                )
                .unwrap();
                role.advance_script_movement(case["delta"].as_f64().unwrap() as f32);
                let movement = role.script_movement.borrow();
                let movement = movement.as_ref().unwrap();
                for (actual, key) in [
                    (movement.velocity.current, "velocity"),
                    (movement.velocity.desired, "saved_velocity"),
                    (movement.velocity.acceleration, "acceleration"),
                ] {
                    assert_eq!(
                        bits(actual),
                        bits(raw(&case["after"][key])),
                        "{} {key}: {case}",
                        game.config_key()
                    );
                }
                assert_eq!(movement.active(), case["after"]["work"] == 2, "{case}");
                let expected: Vec<_> = case["events"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter_map(|e| {
                        let kind = e["kind"].as_str().unwrap();
                        ["visibility", "plan"].contains(&kind).then_some(kind)
                    })
                    .collect();
                assert_eq!(*planner.grid.events.borrow(), expected, "{case}");
                let candidate = case["candidates"]
                    .as_array()
                    .unwrap()
                    .first()
                    .map(raw)
                    .unwrap_or(position);
                assert_eq!(
                    bits(role.script_pose.get().unwrap().physical),
                    bits(candidate),
                    "{case}"
                );
                assert_eq!(entity.transform().borrow().position().y, 1.);
            }
        }
    }

    #[test]
    fn script_route_installation_preserves_held_action_and_playing_action_pauses_work() {
        for game in [crate::GameType::PAL3, crate::GameType::PAL3A] {
            let entity = CoreEntity::create("held-route-owner".into(), true);
            let (controller, mesh) = fixture_for_game(entity.clone(), game);
            let role = controller.inner::<RoleController>();
            mesh.inner::<AnimatedMeshComponent>()
                .set_animation_events(vec![AnimationEvent::new("hold".into(), 0.)]);
            role.play_script_action("attack", -2);
            mesh.inner::<AnimatedMeshComponent>().on_updating(0.);
            role.on_updating(0.);
            let action = format!("{:?}", role.script_action.borrow());
            role.start_script_route(
                ScriptRoute::new(&[Vec3::new_zeros(), Vec3::new(0., 0., 100.)]).unwrap(),
                80.,
                800.,
            );
            assert_eq!(format!("{:?}", role.script_action.borrow()), action);
            assert!(role.script_task_active());
            role.on_updating(0.125);
            assert_eq!(entity.transform().borrow().position().z, 10.);
            assert_eq!(format!("{:?}", role.script_action.borrow()), action);
            role.play_script_action("attack", 1);
            let position = entity.transform().borrow().position();
            role.on_updating(0.125);
            assert_eq!(entity.transform().borrow().position().z, position.z);
            assert!(role.script_movement.borrow().as_ref().unwrap().active());
            role.stop_script_work();
            assert!(!role.script_task_active());
            assert!(role.script_action.borrow().is_none());
        }
    }

    #[test]
    #[ignore = "requires PAL3_SCRIPT_ROLE_SET_POS_ORACLE from registered original SCE21 controls"]
    fn script_grid_placement_matches_original_registered_role_set_pos() {
        let native: serde_json::Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_SCRIPT_ROLE_SET_POS_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        let point = |v: &serde_json::Value| {
            Vec3::new(
                f32::from_bits(v[0].as_u64().unwrap() as u32),
                f32::from_bits(v[1].as_u64().unwrap() as u32),
                f32::from_bits(v[2].as_u64().unwrap() as u32),
            )
        };
        for game in [crate::GameType::PAL3, crate::GameType::PAL3A] {
            for case in native["cases"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|case| case["present"] == true)
            {
                let entity = CoreEntity::create("native-placement".into(), true);
                let (controller, _) = fixture_for_game(entity.clone(), game);
                let role = controller.inner::<RoleController>();
                role.set_script_height_navigation(placement_navigation());
                role.set_script_pose(ScriptMotionPose {
                    physical: Vec3::new(100., 30., 200.),
                    ground: Vec3::new_zeros(),
                    logical: Vec3::new(100., -45.5, 200.),
                    previous: Vec3::new_zeros(),
                });
                if case["work"] == 8 {
                    role.start_script_back_step(75.);
                }
                role.set_native_presence(case["gate"].as_u64().unwrap() as u32);
                let work = format!("{:?}", role.script_movement.borrow());
                role.place_script_grid((
                    case["target"][0].as_i64().unwrap() as i32,
                    case["target"][1].as_i64().unwrap() as i32,
                ))
                .unwrap();
                let pose = role.script_pose.get().unwrap();
                for (actual, expected) in [
                    (pose.physical, point(&case["physical"])),
                    (pose.logical, point(&case["logical"])),
                    (pose.previous, point(&case["previous"])),
                ] {
                    assert_eq!(
                        [actual.x.to_bits(), actual.y.to_bits(), actual.z.to_bits()],
                        [
                            expected.x.to_bits(),
                            expected.y.to_bits(),
                            expected.z.to_bits()
                        ],
                        "{case}"
                    );
                }
                assert_eq!(format!("{:?}", role.script_movement.borrow()), work);
            }
        }
    }

    #[test]
    fn script_back_step_resamples_height_and_retires_only_beyond_native_limit() {
        for game in [crate::GameType::PAL3, crate::GameType::PAL3A] {
            let title = game.config_key();
            for height in [-45.5, 79.24999, 79.25, 124.25, 169.25, 169.25002] {
                for delta in [0., 0.125] {
                    let entity = CoreEntity::create("height-step".into(), true);
                    let (controller, _) = fixture_for_game(entity.clone(), game);
                    let role = controller.inner::<RoleController>();
                    let start = Vec3::new(10., height, 30.);
                    entity.transform().borrow_mut().set_position(&start);
                    role.set_nav_layer(1);
                    role.set_script_height_navigation(script_height_navigation(124.25));
                    role.start_script_back_step(75.);
                    role.on_updating(delta);
                    let after = entity.transform().borrow().position();
                    if (124.25_f32 - height).abs() > 45. {
                        assert_eq!([after.x, after.y, after.z], [start.x, start.y, start.z]);
                        assert!(!role.script_task_active());
                        role.on_updating(10.);
                        assert_eq!(entity.transform().borrow().position().y, height);
                    } else {
                        assert_eq!(after.y, 124.25, "{title} height={height} delta={delta}");
                        assert!(role.script_task_active());
                    }
                }
            }
        }
    }

    #[test]
    fn script_back_step_samples_zero_ground_outside_bound_navigation() {
        for game in [crate::GameType::PAL3, crate::GameType::PAL3A] {
            for height in [20., 100.] {
                let entity = CoreEntity::create("outside-height".into(), true);
                let (controller, _) = fixture_for_game(entity.clone(), game);
                let role = controller.inner::<RoleController>();
                entity
                    .transform()
                    .borrow_mut()
                    .set_position(&Vec3::new(999., height, 0.))
                    .look_at(&Vec3::new(998., height, 0.));
                role.set_nav_layer(1);
                role.set_script_height_navigation(script_height_navigation(height));
                role.start_script_back_step(75.);
                role.on_updating(0.125);
                let position = entity.transform().borrow().position();
                if height > 45. {
                    assert_eq!([position.x, position.y], [999., height]);
                    assert!(!role.script_task_active());
                } else {
                    assert!(position.x > 1000.);
                    assert_eq!(position.y, 0.);
                    assert!(role.script_task_active());
                }
            }
        }
    }

    #[test]
    fn script_back_step_height_sampling_waits_for_presence_but_held_actions_bypass_limit() {
        for game in [crate::GameType::PAL3, crate::GameType::PAL3A] {
            let entity = CoreEntity::create("height-held".into(), true);
            let (controller, mesh) = fixture_for_game(entity.clone(), game);
            let role = controller.inner::<RoleController>();
            entity
                .transform()
                .borrow_mut()
                .set_position(&Vec3::new(10., -45.5, 30.));
            role.set_nav_layer(1);
            role.set_script_height_navigation(script_height_navigation(124.25));
            role.start_script_back_step(75.);
            role.set_native_presence(0);
            role.on_updating(0.125);
            assert_eq!(entity.transform().borrow().position().y, -45.5);
            role.set_native_presence(1);
            role.stop_script_work();
            role.on_updating(0.125);
            assert_eq!(entity.transform().borrow().position().y, -45.5);
            mesh.inner::<AnimatedMeshComponent>()
                .set_animation_events(vec![AnimationEvent::new("hold".into(), 0.)]);
            role.play_script_action("attack", -2);
            mesh.inner::<AnimatedMeshComponent>().on_updating(0.);
            role.on_updating(0.);
            role.start_script_back_step(75.);
            role.on_updating(0.);
            assert_eq!(entity.transform().borrow().position().y, 124.25);
            assert!(role.script_movement.borrow().as_ref().unwrap().active());
        }
    }

    #[test]
    fn script_back_step_live_retirement_preserves_velocity_owner_and_stop_preserves_acceleration() {
        for game in [crate::GameType::PAL3, crate::GameType::PAL3A] {
            for (kind, retired_z, retired_velocity) in [(0, 2., 80.), (0xff, -8., 0.)] {
                let entity = CoreEntity::create("retirement".into(), true);
                let (controller, _) = fixture_for_game(entity.clone(), game);
                let role = controller.inner::<RoleController>();
                role.set_script_height_navigation(placement_navigation());
                role.set_script_movement_source(kind, 0);
                role.set_script_pose(ScriptMotionPose {
                    physical: Vec3::new_zeros(),
                    ground: Vec3::new(0., 10., 0.),
                    logical: Vec3::new(0., 11., 0.),
                    previous: Vec3::new_zeros(),
                });
                let mut motion = ScriptStraightMotion::new(ScriptVelocity {
                    current: Vec3::new_zeros(),
                    desired: Vec3::new_zeros(),
                    acceleration: Vec3::new_zeros(),
                });
                motion
                    .request(Vec3::new_zeros(), Vec3::new(0., 0., 75.), 80., 800.)
                    .unwrap();
                role.script_movement.replace(Some(motion));
                role.on_updating(0.125);
                assert_eq!(role.script_pose.get().unwrap().physical.z, 10.);
                let mut matrix = Mat44::new_identity();
                matrix[0][0] = -1.;
                matrix[2][2] = -1.;
                entity
                    .transform()
                    .borrow_mut()
                    .set_matrix(matrix)
                    .set_position(&Vec3::new(0., 11., 10.));
                role.start_script_back_step(10.);
                role.on_updating(0.5);
                assert_eq!(role.script_pose.get().unwrap().physical.z, -8.);
                role.on_updating(0.125);
                assert_eq!(role.script_pose.get().unwrap().physical.z, retired_z);
                assert!(!role.script_task_active());
                assert_eq!(
                    role.script_movement
                        .borrow()
                        .as_ref()
                        .unwrap()
                        .velocity
                        .current
                        .z,
                    retired_velocity
                );
                role.stop_script_work();
                let motion = role.script_movement.borrow();
                let motion = motion.as_ref().unwrap();
                assert_eq!(motion.velocity.current.z, 0.);
                assert_eq!(motion.velocity.desired.z, 0.);
                assert_eq!(motion.velocity.acceleration.z, 80.);
            }
        }
    }

    #[test]
    #[ignore = "requires PAL3_ROLE_MOTION_REPLACEMENT_ORACLE from original replacement frames"]
    fn script_back_step_unified_owner_matches_native_replacement_frames() {
        use serde_json::Value;
        let native: Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_ROLE_MOTION_REPLACEMENT_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        let point = |v: &Value| {
            Vec3::new(
                v[0].as_f64().unwrap() as f32,
                v[1].as_f64().unwrap() as f32,
                v[2].as_f64().unwrap() as f32,
            )
        };
        let bits = |v: Vec3| [v.x.to_bits(), v.y.to_bits(), v.z.to_bits()];
        for game in [crate::GameType::PAL3, crate::GameType::PAL3A] {
            let mut count = 0;
            for case in native["cases"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|case| case["accept"] == true)
            {
                count += 1;
                let entity = CoreEntity::create("replacement".into(), true);
                let (controller, _) = fixture_for_game(entity.clone(), game);
                let role = controller.inner::<RoleController>();
                role.set_script_height_navigation(placement_navigation());
                role.set_script_movement_source(if case["primary"] == 2 { 0xff } else { 0 }, 0);
                let initial = &case["before"]["state"];
                let pose = ScriptMotionPose {
                    physical: point(&initial["position"]),
                    ground: point(&initial["ground"]),
                    logical: point(&initial["logical"]),
                    previous: point(&initial["previous"]),
                };
                role.set_script_pose(pose);
                let (speed, force) = if case["mode"] == 2 {
                    (200., 1200.)
                } else if case["primary"] == 2 {
                    (100., 800.)
                } else {
                    (80., 800.)
                };
                let mut motion = ScriptStraightMotion::new(ScriptVelocity {
                    current: point(&initial["velocity"]),
                    desired: point(&initial["desired"]),
                    acceleration: point(&initial["acceleration"]),
                });
                motion
                    .request(pose.physical, Vec3::new(80., 0., 150.), speed, force)
                    .unwrap();
                role.script_movement.replace(Some(motion));
                let check = |expected: &Value| {
                    let pose = role.script_pose.get().unwrap();
                    let motion = role.script_movement.borrow();
                    let motion = motion.as_ref().unwrap();
                    let state = &expected["state"];
                    for (actual, field) in [
                        (pose.physical, "position"),
                        (pose.ground, "ground"),
                        (pose.logical, "logical"),
                        (pose.previous, "previous"),
                        (motion.velocity.current, "velocity"),
                        (motion.velocity.desired, "desired"),
                        (motion.velocity.acceleration, "acceleration"),
                    ] {
                        assert_eq!(
                            bits(actual),
                            bits(point(&state[field])),
                            "{} {field}: {case}",
                            game.config_key()
                        );
                    }
                    assert_eq!(motion.active(), state["movement"] != 0, "{case}");
                    assert_eq!(
                        bits(entity.transform().borrow().position()),
                        bits(pose.logical),
                        "{case}"
                    );
                };
                check(&case["requested"]);
                for frame in case["frames"].as_array().unwrap() {
                    match frame["event"].as_str() {
                        Some("back") => {
                            let logical = entity.transform().borrow().position();
                            let mut matrix = Mat44::new_identity();
                            matrix[0][0] = -1.;
                            matrix[0][2] = -0.;
                            matrix[2][2] = -1.;
                            entity
                                .transform()
                                .borrow_mut()
                                .set_matrix(matrix)
                                .set_position(&logical);
                            role.start_script_back_step(10.);
                        }
                        Some("near" | "far") => {
                            let physical = role.script_pose.get().unwrap().physical;
                            role.script_movement
                                .borrow_mut()
                                .as_mut()
                                .unwrap()
                                .request(physical, point(&frame["point"]), speed, force)
                                .unwrap();
                        }
                        Some("same") => {
                            let physical = role.script_pose.get().unwrap().physical;
                            let cell = &frame["point"];
                            role.script_movement
                                .borrow_mut()
                                .as_mut()
                                .unwrap()
                                .request_grid(
                                    physical,
                                    Vec3::new(-192., 0., -192.),
                                    (
                                        cell[0].as_i64().unwrap() as i32,
                                        cell[1].as_i64().unwrap() as i32,
                                    ),
                                    speed,
                                    force,
                                )
                                .unwrap();
                        }
                        Some("stop") => role.stop_script_work(),
                        None => {}
                        _ => unreachable!(),
                    }
                    check(&frame["issued"]);
                    role.on_updating(case["delta"].as_f64().unwrap() as f32);
                    check(&frame["after"]);
                }
            }
            assert_eq!(count, 72);
        }
    }

    #[test]
    #[ignore = "requires PAL3_ROLE_POSE_TRANSITION_ORACLE from local original pose controls"]
    fn script_back_step_height_matches_original_pose_transitions() {
        let native: serde_json::Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_ROLE_POSE_TRANSITION_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        let point = |value: &serde_json::Value| {
            Vec3::new(
                value[0].as_f64().unwrap() as f32,
                value[1].as_f64().unwrap() as f32,
                value[2].as_f64().unwrap() as f32,
            )
        };
        for game in [crate::GameType::PAL3, crate::GameType::PAL3A] {
            let title = game.config_key();
            for case in native["cases"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|case| {
                    case["locked"] == false
                        && case["selected"] == false
                        && case["accept"] == true
                        && matches!(case["operation"].as_str(), Some("idle" | "stop" | "back"))
                })
                .chain(
                    native["held"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .filter(|case| case["locked"] == false && case["accept"] == true),
                )
            {
                let entity = CoreEntity::create("native-height".into(), true);
                let (controller, mesh) = fixture_for_game(entity.clone(), game);
                let role = controller.inner::<RoleController>();
                let before = point(&case["before"]["state"]["logical"]);
                role.set_script_pose(ScriptMotionPose {
                    physical: point(&case["before"]["state"]["position"]),
                    ground: point(&case["before"]["state"]["ground"]),
                    logical: before,
                    previous: point(&case["before"]["state"]["previous"]),
                });
                entity
                    .transform()
                    .borrow_mut()
                    .set_position(&before)
                    .look_at(&Vec3::new(before.x + 1., before.y, before.z + 1.));
                role.set_nav_layer(1);
                role.set_script_height_navigation(script_height_navigation(123.25));
                let operation = case["operation"].as_str().unwrap();
                if operation == "held_back" {
                    mesh.inner::<AnimatedMeshComponent>()
                        .set_animation_events(vec![AnimationEvent::new("hold".into(), 0.)]);
                    role.play_script_action("attack", -2);
                    mesh.inner::<AnimatedMeshComponent>().on_updating(0.);
                    role.on_updating(0.);
                }
                if matches!(operation, "back" | "held_back") {
                    role.start_script_back_step(75.);
                } else if operation == "stop" {
                    role.stop_script_work();
                }
                for frame in case["frames"].as_array().unwrap() {
                    role.on_updating(case["delta"].as_f64().unwrap() as f32);
                    let actual = entity.transform().borrow().position();
                    let expected = point(&frame["state"]["logical"]);
                    assert!((actual.x - expected.x).abs() < 0.00002, "{title}: {case}");
                    assert_eq!(actual.y, expected.y, "{title}: {case}");
                    assert!((actual.z - expected.z).abs() < 0.00002, "{title}: {case}");
                    let pose = role.script_pose.get().unwrap();
                    for (actual, field) in [
                        (pose.physical, "position"),
                        (pose.ground, "ground"),
                        (pose.logical, "logical"),
                        (pose.previous, "previous"),
                    ] {
                        let expected = point(&frame["state"][field]);
                        assert!((actual.x - expected.x).abs() < 0.00002, "{field}: {case}");
                        assert_eq!(actual.y, expected.y, "{field}: {case}");
                        assert!((actual.z - expected.z).abs() < 0.00002, "{field}: {case}");
                    }
                    assert_eq!(
                        role.script_movement
                            .borrow()
                            .as_ref()
                            .is_some_and(|work| work.active()),
                        frame["state"]["movement"] == 8,
                        "{title}: {case}",
                    );
                }
            }
        }
    }

    #[test]
    fn script_back_step_is_actor_owned_pauses_when_inactive_and_stop_cancels_it() {
        let (controller, _) = fixture();
        let role = controller.inner::<RoleController>();
        let position = || role.entity.transform().borrow().position();
        role.walk();
        let playback = role.playback_id();
        role.start_script_back_step(75.);
        assert_eq!(position().z, 0.);
        assert_eq!(role.playback_id(), playback);
        assert!(role.script_task_active());
        role.on_updating(0.125);
        assert_eq!(position().z, 8.75);
        role.set_active(false);
        role.on_updating(10.);
        assert_eq!(position().z, 8.75);
        assert!(!role.script_task_active());
        role.set_active(true);
        assert!(role.script_task_active());
        role.on_updating(0.125);
        assert_eq!(position().z, 17.5);
        role.start_script_back_step(1.);
        role.on_updating(1.);
        assert_eq!(position().z, 35.5);
        assert!(role.script_task_active());
        role.on_updating(0.);
        assert!(!role.script_task_active());
        role.start_script_back_step(75.);
        role.stop_script_work();
        role.on_updating(1.);
        assert_eq!(position().z, 35.5);
        assert!(!role.script_task_active());
    }

    #[test]
    fn script_back_step_waits_through_actions_and_held_end_cancels_remaining_work() {
        let (controller, mesh) = fixture();
        let role = controller.inner::<RoleController>();
        let component = mesh.inner::<AnimatedMeshComponent>();
        let position = || role.entity.transform().borrow().position();
        role.play_script_action("attack", 1);
        role.start_script_back_step(75.);
        role.on_updating(0.5);
        assert_eq!(position().z, 0.);
        role.on_updating(0.5);
        assert_eq!(position().z, 0.);
        assert!(!role.script_task_active());
        role.on_updating(1.);
        assert_eq!(position().z, 0.);

        component.set_animation_events(vec![AnimationEvent::new("hold".into(), 0.)]);
        role.play_script_action("attack", -2);
        role.start_script_back_step(75.);
        component.on_updating(0.);
        role.on_updating(0.125);
        assert!(role.state() == RoleState::AnimationHolding);
        assert!(role.script_task_active());
        assert_eq!(position().z, 0.);
        role.on_updating(0.125);
        assert_eq!(position().z, 8.75);
        role.end_script_action();
        role.on_updating(0.125);
        assert_eq!(position().z, 8.75);
        component.set_animation_events(vec![AnimationEvent::new("over".into(), 0.)]);
        component.on_updating(0.);
        role.on_updating(0.);
        assert!(!role.script_task_active());
        role.on_updating(1.);
        assert_eq!(position().z, 8.75);

        role.play_script_action("attack", -1);
        role.start_script_back_step(75.);
        role.on_updating(20.);
        assert!(!role.script_task_active());
        assert_eq!(position().z, 8.75);
        role.end_script_action();
        role.on_updating(1.);
        assert_eq!(position().z, 8.75);
    }

    #[test]
    fn stopping_a_script_hold_preserves_its_end_action_latch_but_not_its_movement() {
        for replacement in [0, 1, -1] {
            let (controller, mesh) = fixture();
            let role = controller.inner::<RoleController>();
            let component = mesh.inner::<AnimatedMeshComponent>();
            component.set_animation_events(vec![AnimationEvent::new("hold".into(), 0.)]);
            role.play_script_action("attack", -2);
            component.on_updating(0.);
            role.on_updating(0.);
            role.start_script_back_step(75.);
            assert!(role.script_task_active());
            role.stop_script_work();
            assert!(!role.script_task_active());
            role.play_script_action("attack", replacement);
            role.end_script_action();
            assert_eq!(role.script_task_active(), replacement == 0);
            role.on_updating(10.);
            assert_eq!(role.script_task_active(), replacement == 0);
            role.on_updating(0.001);
            assert!(!role.script_task_active());
            assert_eq!(role.entity.transform().borrow().position().z, 0.);
        }
    }

    #[test]
    #[ignore = "requires PAL3_SCRIPT_ROLE_MOVEMENT_WORLD_ORACLE from local original actor updates"]
    fn script_back_step_owner_matches_original_action_and_work_trajectories() {
        let native: serde_json::Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_SCRIPT_ROLE_MOVEMENT_WORLD_ORACLE").unwrap())
                .unwrap(),
        )
        .unwrap();
        for case in native["worlds"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|case| case["yaw"] == 0)
            .chain(native["actions"].as_array().unwrap())
            .chain(
                native["gated"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter(|case| case["accept"] == true),
            )
        {
            let (controller, mesh) = fixture();
            let role = controller.inner::<RoleController>();
            role.entity
                .transform()
                .borrow_mut()
                .look_at(&Vec3::new(0., 0., 1.));
            let action = case["action"].as_i64().unwrap() as i32;
            if action != 0 {
                role.play_script_action("attack", action);
            }
            mesh.inner::<AnimatedMeshComponent>().set_animation_events(
                case["events"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|event| AnimationEvent::new(event[1].as_str().unwrap().into(), 0.))
                    .collect(),
            );
            mesh.inner::<AnimatedMeshComponent>().on_updating(0.);
            role.start_script_back_step(f32::from_bits(case["distance"].as_u64().unwrap() as u32));
            if case["gate"] == 0 {
                role.set_active(false);
            }
            for snapshot in &case["snapshots"].as_array().unwrap()[1..] {
                role.on_updating(f32::from_bits(case["delta"].as_u64().unwrap() as u32));
                let position = role.entity.transform().borrow().position();
                for (value, expected) in [position.x, position.y, position.z]
                    .iter()
                    .zip(snapshot["position"].as_array().unwrap())
                {
                    assert_eq!(value.to_bits() as u64, expected.as_u64().unwrap(), "{case}");
                }
                assert_eq!(
                    role.script_task_active(),
                    snapshot["busy"].as_bool().unwrap(),
                    "{case}"
                );
            }
        }
        for case in native["held_stops"].as_array().unwrap() {
            let (controller, mesh) = fixture();
            let role = controller.inner::<RoleController>();
            let component = mesh.inner::<AnimatedMeshComponent>();
            component.set_animation_events(vec![AnimationEvent::new("hold".into(), 0.)]);
            role.play_script_action("attack", -2);
            component.on_updating(0.);
            role.on_updating(0.);
            role.start_script_back_step(75.);
            let check = |snapshot: &serde_json::Value| {
                assert_eq!(role.script_held.get(), snapshot["held"] == 1, "{case}");
                assert_eq!(
                    role.script_task_active(),
                    snapshot["busy"] == true,
                    "{case}"
                );
                assert_eq!(
                    role.script_movement
                        .borrow()
                        .as_ref()
                        .is_some_and(|work| work.active()),
                    snapshot["work"] == 8,
                    "{case}"
                );
            };
            let mut snapshots = case["snapshots"].as_array().unwrap().iter();
            check(snapshots.next().unwrap());
            for _ in 0..case["stops"].as_u64().unwrap() {
                role.stop_script_work();
                check(snapshots.next().unwrap());
            }
            role.end_script_action();
            check(snapshots.next().unwrap());
            for delta in case["deltas"].as_array().unwrap() {
                role.on_updating(f32::from_bits(delta.as_u64().unwrap() as u32));
                check(snapshots.next().unwrap());
            }
            assert!(snapshots.next().is_none());
        }
    }

    #[test]
    fn script_action_clock_is_world_owned_and_not_driven_by_mesh_completion() {
        let (controller, mesh) = fixture();
        let role = controller.inner::<RoleController>();
        role.play_script_action("attack", 2);
        role.on_updating(1.5);
        assert!(role.script_task_active());
        assert_eq!(role.script_action.borrow().as_ref().unwrap().elapsed, 0.5);
        assert!(mesh.morph_animation_state() == MorphAnimationState::Playing);
        role.play_script_action("attack", 0);
        assert_eq!(role.script_action.borrow().as_ref().unwrap().elapsed, 0.5);
        role.on_updating(0.5);
        assert!(!role.script_task_active());
        assert!(role.state() == RoleState::AnimationFinished);

        role.play_script_action("attack", 3);
        role.on_updating(4.);
        assert!(role.script_task_active());
        role.on_updating(0.);
        assert!(role.script_task_active());
        role.on_updating(0.);
        assert!(!role.script_task_active());
        role.play_script_action("attack", -3);
        role.on_updating(0.5);
        assert!(role.script_task_active());
        role.on_updating(0.5);
        assert!(!role.script_task_active());
    }

    #[test]
    fn script_hold_consumes_one_tag_per_world_tick_and_resumes_until_over_or_timeout() {
        let (controller, mesh) = fixture();
        let role = controller.inner::<RoleController>();
        let component = mesh.inner::<AnimatedMeshComponent>();
        component.set_attachment_sampler(Rc::new(|name, time| {
            (name == "tag").then(|| {
                let mut matrix = Mat44::new_identity();
                matrix[0][3] = time;
                matrix
            })
        }));
        component.set_animation_events(vec![
            AnimationEvent::new("other".into(), 0.1),
            AnimationEvent::new("hold".into(), 0.2),
            AnimationEvent::new("over".into(), 0.9),
        ]);
        role.play_script_action("attack", -2);
        component.on_updating(0.3);
        component.on_updating(0.);
        role.on_updating(0.3);
        assert!(role.script_task_active());
        role.on_updating(0.);
        assert!(!role.script_task_active());
        assert!(role.state() == RoleState::AnimationHolding);
        assert_eq!(role.attachment_transform("tag").unwrap()[0][3], 0.3);
        let playback = role.playback_id();
        role.set_active(false);
        component.on_updating(20.);
        role.set_active(true);
        component.on_updating(20.);
        component.on_updating(0.);
        assert_eq!(role.attachment_transform("tag").unwrap()[0][3], 0.3);
        assert!(component.pop_animation_event().is_none());
        assert!(!role.script_task_active());
        role.set_active(false);
        role.end_script_action();
        component.on_updating(20.);
        role.on_updating(20.);
        assert!(!role.script_task_active());
        assert!(component.pop_animation_event().is_none());
        role.set_active(true);
        assert_eq!(role.playback_id(), playback);
        assert_eq!(role.attachment_transform("tag").unwrap()[0][3], 0.3);
        assert!(role.script_task_active());
        component.on_updating(0.65);
        component.on_updating(0.);
        role.on_updating(0.);
        assert!(!role.script_task_active());

        component.set_animation_events(vec![AnimationEvent::new("hold".into(), 0.2)]);
        role.play_script_action("attack", -2);
        component.on_updating(0.3);
        component.on_updating(0.);
        role.on_updating(0.3);
        assert!(!role.script_task_active());
        role.end_script_action();
        for _ in 0..3 {
            component.on_updating(5.);
        }
        assert!(mesh.morph_animation_state() == MorphAnimationState::Finished);
        role.on_updating(10.);
        assert!(role.script_task_active());
        role.on_updating(0.125);
        assert!(!role.script_task_active());

        component.set_animation_events(vec![
            AnimationEvent::new("hold-other".into(), 0.1),
            AnimationEvent::new("over".into(), 0.9),
        ]);
        role.play_script_action("attack", -2);
        component.on_updating(1.);
        component.on_updating(0.);
        role.on_updating(0.);
        assert!(role.script_task_active());
        role.on_updating(0.);
        assert!(!role.script_task_active());
    }

    #[test]
    fn inactive_script_actions_pause_clock_and_mesh_without_restarting_on_reactivation() {
        let (controller, mesh) = fixture();
        let role = controller.inner::<RoleController>();
        let component = mesh.inner::<AnimatedMeshComponent>();
        component.set_animation_events(vec![AnimationEvent::new("work".into(), 0.)]);
        role.set_active(false);
        role.play_script_action("attack", 2);
        assert!(!role.is_active());
        let playback = role.playback_id();
        component.on_updating(20.);
        role.on_updating(20.);
        assert!(component.pop_animation_event().is_none());
        assert_eq!(role.script_action.borrow().as_ref().unwrap().elapsed, 0.);
        assert!(!role.script_task_active());
        role.set_active(true);
        assert_eq!(role.playback_id(), playback);
        role.on_updating(0.5);
        role.set_active(false);
        role.on_updating(20.);
        role.set_active(true);
        assert_eq!(role.playback_id(), playback);
        role.on_updating(0.5);
        assert!(role.script_task_active());
        role.on_updating(1.);
        assert!(!role.script_task_active());
    }

    #[test]
    fn ending_unheld_script_actions_cancels_and_replacement_clears_event_capture() {
        let (controller, mesh) = fixture();
        let role = controller.inner::<RoleController>();
        let component = mesh.inner::<AnimatedMeshComponent>();
        for count in [-2, -1, 3] {
            role.play_script_action("attack", count);
            role.end_script_action();
            assert!(!role.script_task_active());
            assert!(role.state() == RoleState::Idle);
            component.on_updating(0.6);
            component.on_updating(0.);
            assert!(component.pop_animation_event().is_none());
        }
        role.play_script_action("attack", 2);
        role.play_anim("attack", RoleAnimationRepeatMode::Loop);
        assert!(!role.script_task_active());
        assert!(role.script_action.borrow().is_none());
    }

    #[test]
    fn attachments_follow_the_rendered_pose_through_end_restart_loop_and_hold() {
        let (controller, mesh) = fixture();
        let role = controller.inner::<RoleController>();
        let component = mesh.inner::<AnimatedMeshComponent>();
        component.set_attachment_sampler(Rc::new(|name, time| {
            (name == "tag").then(|| {
                let mut matrix = Mat44::new_identity();
                matrix[0][3] = time;
                matrix
            })
        }));
        assert!(role.try_play_anim("attack", RoleAnimationRepeatMode::Repeat(1)));
        let time = || role.attachment_transform("tag").unwrap()[0][3];
        component.on_updating(0.6);
        assert_eq!(time(), 0.);
        component.on_updating(0.6);
        assert_eq!(time(), 0.6);
        component.on_updating(0.);
        assert!(component.morph_animation_state() == MorphAnimationState::Finished);
        assert_eq!(time(), 1.);
        component.on_updating(0.5);
        assert_eq!(time(), 1.);
        let playback = role.playback_id();
        assert!(role.attachment_transform("absent").is_none());
        assert_eq!(role.playback_id(), playback);
        role.replay_anim();
        assert_eq!(time(), 1.);
        component.on_updating(0.);
        assert_eq!(time(), 0.);
        component.set_loop_playback(true);
        component.on_updating(0.6);
        component.on_updating(0.6);
        component.on_updating(0.);
        assert!((time() - 0.2).abs() < 0.000001);
        component.set_loop_playback(false);
        component.set_hold_enabled(true);
        mesh.play(true);
        for _ in 0..3 {
            component.on_updating(0.3);
        }
        assert!(component.morph_animation_state() == MorphAnimationState::Holding);
        assert_eq!(time(), 0.6);
        component.on_updating(0.9);
        assert_eq!(time(), 0.6);
        component.on_loading();
        assert_eq!(time(), 0.);
        component.on_updating(0.);
        assert_eq!(time(), 0.6);
    }

    #[test]
    #[ignore = "requires original assets via PAL3_ASSET_PATH; no attached weapon rendering"]
    fn shipped_long_kui_tag_queries_follow_cached_clips_without_changing_alpha_or_playback() {
        let assets = Rc::new(AssetManager::new(
            alpha_test_factory(),
            Rc::new(packfs::init_virtual_fs(
                std::env::var("PAL3_ASSET_PATH").unwrap(),
                None,
            )),
        ));
        let entity =
            create_mv3_entity(assets.clone(), "106", "z04", "tag-body".into(), true).unwrap();
        let controller = RoleController::get_role_controller(entity.clone()).unwrap();
        let role = controller.inner::<RoleController>();
        role.set_active(true);
        role.set_auto_play_idle(false);
        entity.load();
        assert!(role.set_model_alpha(Some(0.44)));
        for clip in ["z04", "z03", "z02", "z05", "z18", "z02", "z04"] {
            let file = read_mv3(&mut Cursor::new(
                assets
                    .vfs()
                    .read_to_end(assets.mv3_path("106", clip))
                    .unwrap(),
            ))
            .unwrap();
            let tags = super::super::actor_tags::ActorTags::decode(&file.unknown_data).unwrap();
            assert!(role.try_play_anim(clip, RoleAnimationRepeatMode::Repeat(1)));
            assert_eq!(
                role.attachment_transform("tag_weapon1")
                    .map(|matrix| *matrix.floats()),
                tags.sample("tag_weapon1", 0.)
                    .map(|matrix| *matrix.floats()),
                "{clip} on loading",
            );
            let mesh = role.active_animation();
            let component = mesh.inner::<AnimatedMeshComponent>();
            for time in [0., 0.1] {
                component.on_updating(0.1);
                let playback = role.playback_id();
                let mesh_playback = component.playback_id();
                assert_eq!(
                    role.attachment_transform("tag_weapon1")
                        .map(|matrix| *matrix.floats()),
                    tags.sample("tag_weapon1", time)
                        .map(|matrix| *matrix.floats()),
                    "{clip} at {time}",
                );
                assert_eq!(role.playback_id(), playback);
                assert_eq!(component.playback_id(), mesh_playback);
                assert_eq!(role.model_alpha(), Some(0.44));
            }
        }
        entity.unload();
    }

    #[test]
    fn battle_damage_waits_for_rendered_animation_events_not_the_advanced_clock() {
        let (role, mesh) = fixture();
        let mut animation = ActorAnimation::start(role, "attack").unwrap();
        let component = mesh.inner::<AnimatedMeshComponent>();
        let actor = || {
            let mut actor = PhysicalActor::new(
                20,
                Attributes {
                    hp: 10000,
                    attack: 350,
                    defense: 30,
                    speed: 3,
                    ..Default::default()
                },
                Resources {
                    hp: 10000,
                    qi: 0,
                    mp: 0,
                },
            );
            actor.normal_attack = 924;
            actor
        };
        let mut actors = std::array::from_fn(|_| None);
        actors[0] = Some(actor());
        actors[5] = Some(actor());
        let mut commands = BattleCommands::new(BattleState::new(actors, Opening::PartyReady, 1, 0));
        let id = commands
            .queue_attack_with_markers(0, 5, AttackMarkers::NATIVE)
            .unwrap();
        commands.advance_to(0.).unwrap();
        component.on_updating(0.5);
        assert!(animation.poll().unwrap().events.is_empty());
        assert_eq!(commands.battle().actor(5).unwrap().vitals.current.hp, 10000);
        component.on_updating(0.5);
        for expected in ["work", "work1"] {
            let step = animation.poll().unwrap();
            assert!(!step.finished);
            assert_eq!(step.events.len(), 1);
            let event = &step.events[0];
            assert_eq!(event.name, expected);
            let marker = AttackMarkers::event_id(&event.name).unwrap();
            assert_eq!(commands.hit_frame(id, marker).unwrap().len(), 1);
        }
        assert!(commands.battle().actor(5).unwrap().vitals.current.hp < 10000);
        assert!(animation.poll().unwrap().events.is_empty());
        component.on_updating(0.5);
        assert!(!animation.poll().unwrap().finished);
        component.on_updating(0.5);
        let final_step = animation.poll().unwrap();
        assert!(final_step.finished && final_step.events.is_empty());
        assert!(commands.battle().timeline().meter(0).unwrap().held());
    }

    #[test]
    fn battle_event_overflow_rejects_dispatch_until_playback_restarts() {
        let (role, mesh) = fixture();
        let mut animation = ActorAnimation::start(role.clone(), "attack").unwrap();
        let component = mesh.inner::<AnimatedMeshComponent>();
        component.set_animation_event_capacity(7);
        component.set_animation_events(
            (0..8)
                .map(|_| AnimationEvent::new("work".into(), 0.25))
                .collect(),
        );
        component.on_updating(0.5);
        component.on_updating(0.5);
        assert!(matches!(
            animation.poll(),
            Err(ActorAnimationError::EventQueueOverflow)
        ));
        assert_eq!(component.take_animation_events().len(), 7);
        assert!(matches!(
            animation.poll(),
            Err(ActorAnimationError::EventQueueOverflow)
        ));
        let mut replay = ActorAnimation::start(role, "attack").unwrap();
        assert!(!component.animation_events_overflowed());
        assert!(replay.poll().unwrap().events.is_empty());
    }

    #[test]
    fn replacing_playback_invalidates_queued_events_and_old_binding_cannot_disable_new_one() {
        let (role, mesh) = fixture();
        let mut old = ActorAnimation::start(role.clone(), "attack").unwrap();
        let component = mesh.inner::<AnimatedMeshComponent>();
        component.on_updating(0.5);
        component.on_updating(0.5);
        assert_eq!(old.poll().unwrap().events[0].name, "work");
        let mut current = ActorAnimation::start(role, "attack").unwrap();
        assert!(matches!(old.poll(), Err(ActorAnimationError::Invalidated)));
        drop(old);
        assert!(current.poll().unwrap().events.is_empty());
        component.on_updating(0.5);
        component.on_updating(0.5);
        assert_eq!(current.poll().unwrap().events[0].name, "work");
        assert_eq!(current.poll().unwrap().events[0].name, "work1");
        assert!(current.poll().unwrap().events.is_empty());
    }

    #[test]
    fn battle_animation_delivers_duplicate_markers_before_finished_fallback() {
        let (role, mesh) = fixture();
        let component = mesh.inner::<AnimatedMeshComponent>();
        component.set_animation_events(vec![
            AnimationEvent::new("work".into(), 0.25),
            AnimationEvent::new("work".into(), 0.5),
        ]);
        let mut animation = ActorAnimation::start(role, "attack").unwrap();
        for _ in 0..3 {
            component.on_updating(1.);
        }
        assert!(component.morph_animation_state() == MorphAnimationState::Finished);
        for _ in 0..2 {
            let step = animation.poll().unwrap();
            assert!(!step.finished);
            assert_eq!(step.events.len(), 1);
            assert_eq!(step.events[0].name, "work");
        }
        let step = animation.poll().unwrap();
        assert!(step.finished && step.events.is_empty());
    }

    #[test]
    fn battle_animation_delivered_over_finishes_and_replay_flushes_the_tail() {
        let (role, mesh) = fixture();
        let component = mesh.inner::<AnimatedMeshComponent>();
        component.set_animation_events(vec![
            AnimationEvent::new("over".into(), 0.25),
            AnimationEvent::new("work".into(), 0.25),
            AnimationEvent::new("work".into(), 0.25),
        ]);
        let mut animation = ActorAnimation::start(role.clone(), "attack").unwrap();
        component.on_updating(0.5);
        component.on_updating(0.);
        assert!(component.morph_animation_state() == MorphAnimationState::Playing);
        let step = animation.poll().unwrap();
        assert!(step.finished);
        assert_eq!(step.events.len(), 1);
        assert_eq!(step.events[0].name, "over");
        let mut replay = ActorAnimation::start(role, "attack").unwrap();
        drop(animation);
        assert!(replay.poll().unwrap().events.is_empty());
        component.on_updating(0.5);
        component.on_updating(0.);
        assert_eq!(replay.poll().unwrap().events[0].name, "over");
    }

    #[test]
    #[ignore = "requires original game assets via PAL3_ASSET_PATH"]
    fn shipped_ghost_form_reloads_clips_and_unblocks_the_authored_hold_action() {
        let path = std::env::var("PAL3_ASSET_PATH").expect("PAL3_ASSET_PATH");
        let assets = Rc::new(AssetManager::new(
            Rc::new(super::super::mechanism_tests::UnusedFactory),
            Rc::new(packfs::init_virtual_fs(Path::new(&path), None)),
        ));
        let entity = create_mv3_entity(assets, "105", "c01", "ghost-form".into(), true).unwrap();
        let controller = RoleController::get_role_controller(entity.clone()).unwrap();
        let role = controller.inner::<RoleController>();
        role.set_active(true);
        entity.load();
        role.idle();
        role.set_nav_layer(1);
        role.set_proc_id(1234);
        let old_clip = role.active_anim().clone();
        let old_playback = role.playback_id();
        assert!(!role.prepare_anim("j05"));
        assert!(role.switch_idle_model("106"));
        assert_eq!(role.model_name(), "106");
        assert!(role.is_active());
        assert_eq!(role.state(), RoleState::Idle);
        assert_ne!(role.playback_id(), old_playback);
        assert_ne!(old_clip.ptr_value(), role.active_anim().ptr_value());
        assert_eq!(
            controller.ptr_value(),
            RoleController::get_role_controller(entity.clone())
                .unwrap()
                .ptr_value()
        );
        assert_eq!(role.nav_layer(), 1);
        assert_eq!(role.proc_id(), 1234);
        assert!(role.try_play_anim("j05", RoleAnimationRepeatMode::Hold));
        assert!(!role.switch_idle_model("105"));
        assert_eq!(role.model_name(), "106");
        for _ in 0..1800 {
            entity.update(1. / 60.);
            if role.state() != RoleState::PlayingAnimation {
                break;
            }
        }
        assert!(matches!(
            role.state(),
            RoleState::Idle | RoleState::AnimationFinished | RoleState::AnimationHolding
        ));
        role.idle();
        role.set_auto_play_idle(false);
        role.play_script_action("j05", -2);
        for _ in 0..1800 {
            entity.update(1. / 60.);
            if !role.script_task_active() {
                break;
            }
        }
        assert!(!role.script_task_active());
        role.end_script_action();
        for _ in 0..1800 {
            entity.update(1. / 60.);
            if !role.script_task_active() {
                break;
            }
        }
        assert!(!role.script_task_active());
        role.idle();
        let current_clip = role.active_anim().ptr_value();
        assert!(!role.switch_idle_model("missing-model"));
        assert_eq!(role.model_name(), "106");
        assert_eq!(role.active_anim().ptr_value(), current_clip);
        assert!(role.switch_idle_model("105"));
        assert!(!role.prepare_anim("j05"));
        role.set_active(false);
        assert!(role.switch_idle_model("106"));
        assert!(!role.is_active());
        assert!(entity.get_rendering_component().is_none());
        assert!(role.prepare_anim("j05"));
        entity.unload();
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH and PAL3_MODEL_MESSAGE_QUEUE_ORACLE; CPU models"]
    fn original_constructed_message_queue_matches_loaded_mesh_capture() {
        let native: serde_json::Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_MODEL_MESSAGE_QUEUE_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        let assets = Rc::new(AssetManager::new(
            Rc::new(super::super::mechanism_tests::UnusedFactory),
            Rc::new(packfs::init_virtual_fs(
                std::env::var("PAL3_ASSET_PATH").unwrap(),
                None,
            )),
        ));
        for model in ["101", "102"] {
            let entity =
                create_mv3_entity(assets.clone(), model, "c01", "queued-actor".into(), true)
                    .unwrap();
            let controller = RoleController::get_role_controller(entity.clone()).unwrap();
            controller.inner::<RoleController>().set_active(true);
            controller
                .inner::<RoleController>()
                .set_auto_play_idle(false);
            entity.load();
            for case in native["cases"].as_array().unwrap() {
                let mut animation = ActorAnimation::start_loop(controller.clone(), "z01").unwrap();
                let body = controller.inner::<RoleController>().active_animation();
                let component = body.inner::<AnimatedMeshComponent>();
                let mut pushed = 0;
                let operations = case["operations"].as_array().unwrap();
                component.set_animation_events(
                    operations
                        .iter()
                        .filter(|operation| operation["kind"] == "push")
                        .enumerate()
                        .map(|(index, operation)| {
                            AnimationEvent::new(
                                operation["id"].as_u64().unwrap().to_string(),
                                index as f32 * 0.0001,
                            )
                        })
                        .collect(),
                );
                assert!(!component.animation_events_overflowed());
                let mut observed = vec![];
                for operation in operations {
                    if operation["kind"] == "push" {
                        component.add_morph_last_time(if pushed == 0 { 0.00005 } else { 0.0001 });
                        component.on_updating(0.);
                        pushed += 1;
                    } else {
                        observed.push(
                            component
                                .pop_animation_event()
                                .map(|event| event.name.parse::<u64>().unwrap()),
                        );
                    }
                }
                assert_eq!(
                    serde_json::json!(observed),
                    case["result"],
                    "{model}: {case}"
                );
                let overflowed = pushed > observed.iter().filter(|event| event.is_some()).count();
                assert_eq!(component.animation_events_overflowed(), overflowed);
                if overflowed {
                    assert!(matches!(
                        animation.poll(),
                        Err(ActorAnimationError::EventQueueOverflow)
                    ));
                } else {
                    assert!(animation.poll().unwrap().events.is_empty());
                }
            }
            entity.unload();
        }
    }

    #[test]
    #[ignore = "requires original game assets via PAL3_ASSET_PATH"]
    fn shipped_battle_clips_deliver_authored_markers_through_real_mesh_playback() {
        let path = std::env::var("PAL3_ASSET_PATH").expect("PAL3_ASSET_PATH");
        let assets = Rc::new(AssetManager::new(
            Rc::new(super::super::mechanism_tests::UnusedFactory),
            Rc::new(packfs::init_virtual_fs(Path::new(&path), None)),
        ));
        for (model, clip, idle) in [
            ("101", "z01", "c01"),
            ("102", "z02", "c01"),
            ("B06", "g", "z1"),
            ("B06", "x1", "z1"),
            ("B06", "x2", "z1"),
        ] {
            let file = read_mv3(&mut Cursor::new(
                assets
                    .vfs()
                    .read_to_end(assets.mv3_path(model, clip))
                    .unwrap(),
            ))
            .unwrap();
            let expected: Vec<_> = file
                .action_desc
                .iter()
                .map(|event| {
                    (
                        event.name.as_str().unwrap().to_owned(),
                        event.tick as f32 / MV3_TICKS_PER_SECOND,
                    )
                })
                .collect();
            let entity =
                create_mv3_entity(assets.clone(), model, idle, "battle-actor".into(), true)
                    .unwrap();
            let role = RoleController::get_role_controller(entity.clone()).unwrap();
            role.inner::<RoleController>().set_active(true);
            role.inner::<RoleController>().set_auto_play_idle(false);
            entity.load();
            let mut animation = ActorAnimation::start(role, clip).unwrap();
            let body = RoleController::get_role_controller(entity.clone())
                .unwrap()
                .inner::<RoleController>()
                .active_animation();
            assert_eq!(
                body.inner::<AnimatedMeshComponent>()
                    .morph_animation_length()
                    .unwrap(),
                file.models[0].frames.last().unwrap().timestamp as f32 / 4800.,
                "{model}/{clip}: final key uses native tick units",
            );
            let mut observed = vec![];
            let mut finished = false;
            for _ in 0..2000 {
                entity.update(1. / 60.);
                let step = animation.poll().unwrap();
                observed.extend(
                    step.events
                        .into_iter()
                        .map(|event| (event.name, event.tick)),
                );
                if step.finished {
                    finished = true;
                    break;
                }
            }
            assert!(finished, "{model}/{clip}");
            assert_eq!(observed, expected, "{model}/{clip}");
            assert!(animation.poll().unwrap().events.is_empty());
            if clip.starts_with('z') || clip == "g" {
                assert!(
                    observed
                        .iter()
                        .any(|event| AttackMarkers::event_id(&event.0).is_some()),
                    "{model}/{clip}: {observed:?}"
                );
            }
            entity.unload();
        }
    }
}

fn create_geometry_frames(
    model: &Mv3Model,
    mesh_index: usize,
    material: &MaterialDef,
) -> Vec<Geometry> {
    let mesh = &model.meshes[mesh_index];
    let hash = |index, texcoord_index| index as u32 * model.texcoord_count + texcoord_index as u32;

    // Smooth normals are computed per frame over the ORIGINAL (un-split) MV3
    // vertices using the original triangle connectivity, then shared across the
    // texcoord-split copies below. Computing them after the split would give
    // each UV-seam copy only its own chart's faces, producing faceted, frame-
    // varying seam normals that make the actor's lighting shimmer/"swim" during
    // animation. MV3 winding is consistent (verified), so geometric smooth
    // normals are reliable. (The MV3's own packed `normal_phi`/`normal_theta`
    // are an alternative, but recomputing avoids that encoding entirely.)
    let frame_normals: Vec<Vec<Vec3>> = (0..model.frame_count as usize)
        .map(|k| compute_mv3_frame_normals(&model.frames[k].vertices, mesh))
        .collect();

    let mut indices: Vec<u32> = Vec::<u32>::with_capacity(model.vertex_per_frame as usize);
    let mut vertices = vec![vec![]; model.frame_count as usize];
    let mut normals = vec![vec![]; model.frame_count as usize];
    let mut texcoord = vec![vec![]; model.frame_count as usize];
    let mut index_map = HashMap::new();

    for t in &mesh.triangles {
        for (&i, &j) in t.indices.iter().zip(&t.texcoord_indices) {
            let h = hash(i, j);
            let index = match index_map.get(&h) {
                None => {
                    let index = index_map.len();
                    for k in 0..model.frame_count as usize {
                        let frame = &model.frames[k];
                        vertices[k].push(Vec3::new(
                            frame.vertices[i as usize].x as f32 * 0.01562,
                            frame.vertices[i as usize].y as f32 * 0.01562,
                            frame.vertices[i as usize].z as f32 * 0.01562,
                        ));

                        // Share the original vertex's smooth normal across every
                        // texcoord-split copy so UV seams stay seamless.
                        normals[k].push(frame_normals[k][i as usize]);

                        if (j as u32) < model.texcoord_count {
                            texcoord[k].push(TexCoord::new(
                                model.texcoords[j as usize].u,
                                -model.texcoords[j as usize].v,
                            ));
                        } else {
                            texcoord[k].push(TexCoord::new(0., 0.));
                        }
                    }
                    index_map.insert(h, index as u32);
                    index as u32
                }
                Some(index) => *index,
            };

            indices.push(index);
        }
    }

    let mut geometries = vec![];
    for i in 0..model.frame_count as usize {
        geometries.push(Geometry::new(
            &vertices[i],
            Some(&normals[i]),
            &vec![texcoord[i].clone()],
            indices.clone(),
            material.clone(),
        ))
    }

    geometries
}

/// Compute per-vertex smooth normals for one MV3 mesh of a single frame, indexed
/// by the **original** MV3 vertex index (the entry for vertex `i` corresponds to
/// `frame_vertices[i]`). Positions use the loader's stored convention (the parser
/// already negates x/z), so the resulting normals live in the same space as the
/// geometry the shader transforms. Area-weighted (un-normalized cross product)
/// accumulation, then normalized; degenerate vertices fall back to +Y.
fn compute_mv3_frame_normals(
    frame_vertices: &[fileformats::mv3::Mv3Vertex],
    mesh: &fileformats::mv3::Mv3Mesh,
) -> Vec<Vec3> {
    let pos = |idx: usize| {
        Vec3::new(
            frame_vertices[idx].x as f32,
            frame_vertices[idx].y as f32,
            frame_vertices[idx].z as f32,
        )
    };

    let mut normals = vec![Vec3::new(0.0, 0.0, 0.0); frame_vertices.len()];
    for t in &mesh.triangles {
        let (a, b, c) = (
            t.indices[0] as usize,
            t.indices[1] as usize,
            t.indices[2] as usize,
        );
        let e1 = Vec3::sub(&pos(b), &pos(a));
        let e2 = Vec3::sub(&pos(c), &pos(a));
        let fnormal = Vec3::cross(&e1, &e2);
        for &idx in &[a, b, c] {
            normals[idx] = Vec3::add(&normals[idx], &fnormal);
        }
    }
    for n in &mut normals {
        if Vec3::dot(n, n) > 1e-12 {
            *n = Vec3::normalized(n);
        } else {
            *n = Vec3::new(0.0, 1.0, 0.0);
        }
    }
    normals
}
