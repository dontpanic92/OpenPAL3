use crate::openpal3::asset_manager::AssetManager;
use crate::openpal3::comdef::IRoleController;
use crate::openpal3::presentation::Pal3ActorMaterialDef;
use crosscom::ComRc;
use dashmap::DashMap;
use dashmap::mapref::one::Ref;
use fileformats::mv3::{MV3_TICKS_PER_SECOND, Mv3File, Mv3Model, read_mv3};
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
use radiance::math::{Mat44, Transform, Vec3, aabb_visible, transform_aabb};
use radiance::rendering::{ComponentFactory, MaterialDef};
use radiance::scene::{CoreEntity, Frustum};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::io::BufReader;
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;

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

fn role_texture_path(model: &str, name: &str) -> Option<String> {
    if model.is_empty()
        || name.is_empty()
        || [model, name]
            .iter()
            .any(|part| part.contains(['/', '\\']) || *part == "." || *part == "..")
    {
        return None;
    }
    Some(format!("/basedata/basedata/ROLE/{model}/{name}.tga"))
}

#[derive(Clone, Copy)]
struct ScriptScale {
    from: f32,
    target: f32,
    elapsed: f32,
}

#[derive(Clone, Copy)]
struct HyFlight {
    from: Vec3,
    target: Vec3,
    elapsed: f32,
    duration: f32,
}

#[derive(Clone, Copy)]
struct HyFollow {
    velocity: Vec3,
    action: u8,
}

impl Default for HyFollow {
    fn default() -> Self {
        Self {
            velocity: Vec3::new_zeros(),
            action: 0,
        }
    }
}

impl HyFollow {
    fn advance(&mut self, position: Vec3, target: Vec3, delta: f32) -> Vec3 {
        let delta = if delta < 0.0005 { 0.0005 } else { delta };
        let difference = Vec3::sub(&target, &position);
        let distance = difference.norm();
        if distance < 0.005 {
            return target;
        }
        let desired_speed = (distance / 60. - 0.01).max(0.) * 300.;
        let desired_speed = desired_speed.min(300.);
        let desired = Vec3::scalar_mul(desired_speed / distance, &difference);
        let acceleration = Vec3::scalar_mul(1. / delta, &Vec3::sub(&desired, &self.velocity));
        let acceleration_length = acceleration.norm();
        let acceleration = if acceleration_length > 470. {
            Vec3::scalar_mul(470. / acceleration_length, &acceleration)
        } else {
            acceleration
        };
        self.velocity = Vec3::add(&self.velocity, &Vec3::scalar_mul(delta, &acceleration));
        let proposed = Vec3::add(&position, &Vec3::scalar_mul(delta, &self.velocity));
        if self.velocity.norm2() < 2. {
            return target;
        }
        let projection = Vec3::dot(&Vec3::sub(&proposed, &position), &difference) / distance;
        if projection - distance > -0.1 {
            target
        } else {
            proposed
        }
    }
}

pub fn create_mv3_entity(
    asset_mgr: Rc<AssetManager>,
    role_name: &str,
    idle_anim: &str,
    name: String,
    visible: bool,
) -> Result<ComRc<IEntity>, EntityError> {
    let entity = CoreEntity::create(name, visible);
    let controller = RoleController::new(entity.clone(), asset_mgr.clone(), role_name, idle_anim)?;

    // The originals cache the contact radius at initial role setup, not on clip selection.
    let shadow = asset_mgr.build_role_shadow();
    if let Some(shadow) = &shadow
        && asset_mgr.game().is_pal3_family()
        && let Some((min, max)) = controller.collision_bounds()
    {
        super::shadow::fit_world_role_shadow(shadow, min, max);
    }
    entity.add_component(
        IRoleController::uuid(),
        crosscom::ComRc::from_object(controller),
    );
    if let Some(shadow) = shadow {
        entity.attach(shadow);
    }

    Ok(entity)
}

#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct SavedSceneRole {
    pub presence: u8,
    pub position: [f32; 3],
    pub layer: u8,
    pub yaw: f32,
    pub procedure: i32,
}

pub(super) struct NpcFacingState {
    yaw: f32,
    movement_mode: u32,
    animation: String,
    repeat: RoleAnimationRepeatMode,
    state: RoleState,
    movement: Option<ScriptStraightMotion>,
    reverse: Option<bool>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MonsterAiState {
    Patrol = 0,
    Chase = 1,
    ReturnHome = 2,
    Paused = 3,
}

/// Native `Role::UpdateNormal` (`0x417d60`) 4-state patrol machine (`[esi + 0x4d0]`):
/// Pause 4.0s at start -> walk forward -> pause 4.0s at end -> walk backward -> repeat.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum PatrolPhase {
    PauseAtStart,
    WalkForward,
    PauseAtEnd,
    WalkBackward,
}

#[derive(Debug, Clone, Copy)]
pub struct MonsterAiConfig {
    pub home: [f32; 2],
    pub return_radius: f32,
    pub sight_radius: f32,
    pub walk_speed: f32,
    pub chase_speed: f32,
}

#[derive(Clone, Copy)]
pub(super) struct MonsterRoam {
    pub radius: f32,
    pub force: f32,
    pub bias: Vec3,
    pub velocity: Vec3,
    pub active: bool,
}

pub struct RoleController {
    entity: ComRc<IEntity>,
    model_name: RefCell<String>,
    asset_mgr: Rc<AssetManager>,
    animations: DashMap<String, ComRc<IAnimatedMeshComponent>>,
    active_anim_name: RefCell<String>,
    script_route_min_clearance: u8,
    separation_radius: f32,
    playback_id: Cell<u64>,
    model_alpha: Cell<Option<f32>>,
    model_tint: Cell<Option<[f32; 3]>>,
    script_texture: RefCell<Option<Arc<radiance::rendering::TextureDef>>>,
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
    patrol_route: RefCell<Option<ScriptRoute>>,
    patrol_heading: Cell<Option<(Vec3, f32)>>,
    patrol_phase: Cell<PatrolPhase>,
    patrol_timer: Cell<f32>,
    patrol_speed: RefCell<f32>,
    wander_home: Cell<Option<Vec3>>,
    wander_target: Cell<Option<Vec3>>,
    wander_returning: Cell<bool>,
    wander_wait: Cell<f32>,
    wander_seed: Cell<u32>,
    monster_ai: RefCell<Option<(MonsterAiConfig, MonsterAiState)>>,
    pub(super) monster_roam: Cell<Option<MonsterRoam>>,
    script_action: RefCell<Option<ScriptAction>>,
    // Native role+500 survives RoleStop independently of the current clip.
    script_held: Cell<bool>,
    script_movement: RefCell<Option<ScriptStraightMotion>>,
    // `Some(false)` faces movement; `Some(true)` is native locomotion mode 3.
    script_facing_reversed: Cell<Option<bool>>,
    script_follow_planner: RefCell<Option<Rc<dyn ScriptFollowPlanner>>>,
    script_height_navigation: RefCell<Option<Rc<Nav>>>,
    script_pose: Cell<Option<ScriptMotionPose>>,
    script_kind: Cell<u8>,
    script_walk_speed_override: Cell<u32>,
    script_scale: Cell<f32>,
    script_scale_work: Cell<Option<ScriptScale>>,
    script_scale_applied: Cell<bool>,
    script_scale_basis: Cell<Option<[[f32; 3]; 3]>>,
    script_overlap: Cell<Option<i32>>,
    overlap_attached: Cell<bool>,
    interaction_facing: Cell<i32>,
    interaction_pauses_patrol: Cell<bool>,
    // Native role+4f8 pending deactivation set by SCE 201 (RolePathOut).
    script_pending_removal: Cell<bool>,
    // Native [ecx + 0x4f4] (authored ScnRole::dw58); mode 3 skips non-presence restore.
    native_movement_mode: Cell<u32>,
    // RoleCtrl sets +0x4f0 independently of the authored +0x4f4.
    native_control_mode: Cell<u32>,
    previous_native_control_mode: Cell<u32>,
    hy_work: Cell<bool>,
    hy_flight: Cell<Option<HyFlight>>,
    hy_follow: Cell<Option<HyFollow>>,
    player_slide_direction: Cell<Vec3>,
}

/// Captures an actual role instance, never an authored ID to look up after battle.
pub struct EncounterRoleOwner {
    controller: ComRc<IRoleController>,
}

fn hy_texture(game: crate::GameType) -> &'static str {
    if game == crate::GameType::PAL3A {
        "106"
    } else {
        "109"
    }
}

pub(crate) fn hy_follow_target_role(game: crate::GameType) -> i32 {
    if game == crate::GameType::PAL3A { 3 } else { 1 }
}

pub(crate) fn hy_follow_target(position: Vec3, facing: Vec3, height: f32) -> Vec3 {
    let right = Vec3::cross(&facing, &Vec3::UP);
    let offset = Vec3::add(
        &Vec3::scalar_mul(20., &right),
        &Vec3::scalar_mul(-10., &facing),
    );
    let mut target = Vec3::add(&position, &offset);
    target.y = height + 60.;
    target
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
        let initial_radius = asset_mgr
            .initial_role_bounds(role_name, idle_anim_name)
            .or_else(|| idle_anim.inner::<AnimatedMeshComponent>().model_bounds())
            .map(|(min, max)| {
                let x = f64::from(max.x - min.x);
                let z = f64::from(max.z - min.z);
                x.hypot(z) * f64::from(0.4_f32)
            })
            .filter(|radius| radius.is_finite());
        let script_route_min_clearance = if asset_mgr.game() == crate::GameType::PAL3A
            && matches!(role_name, "101" | "102" | "103" | "104" | "105")
        {
            initial_radius.map_or(2, |radius| ((radius / 12. - 1.) as u8).clamp(2, 6))
        } else {
            2
        };
        let animations = DashMap::new();
        if !idle_anim_name.trim().is_empty() {
            animations.insert(idle_anim_name.to_string(), idle_anim);
        }

        let walking_anim =
            asset_mgr.load_role_anim_first(entity.clone(), role_name, &["c02", "z4", "z3"]);
        let running_anim =
            asset_mgr.load_role_anim_first(entity.clone(), role_name, &["c03", "c02", "z4", "z3"]);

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
            script_route_min_clearance,
            separation_radius: initial_radius.map_or(12., |radius| radius as f32),
            playback_id: Cell::new(0),
            model_alpha: Cell::new(None),
            model_tint: Cell::new(None),
            script_texture: RefCell::new(None),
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
            patrol_route: RefCell::new(None),
            patrol_heading: Cell::new(None),
            patrol_phase: Cell::new(PatrolPhase::PauseAtStart),
            patrol_timer: Cell::new(0.),
            patrol_speed: RefCell::new(0.),
            wander_home: Cell::new(None),
            wander_target: Cell::new(None),
            wander_returning: Cell::new(false),
            wander_wait: Cell::new(0.),
            wander_seed: Cell::new(0x9e37_79b9),
            monster_ai: RefCell::new(None),
            monster_roam: Cell::new(None),
            script_action: RefCell::new(None),
            script_held: Cell::new(false),
            script_movement: RefCell::new(None),
            script_facing_reversed: Cell::new(None),
            script_follow_planner: RefCell::new(None),
            script_height_navigation: RefCell::new(None),
            script_pose: Cell::new(None),
            script_kind: Cell::new(0),
            script_walk_speed_override: Cell::new(0),
            script_scale: Cell::new(1.),
            script_scale_work: Cell::new(None),
            script_scale_applied: Cell::new(false),
            script_scale_basis: Cell::new(None),
            script_overlap: Cell::new(
                (asset_mgr.game().is_pal3_family() && initial_radius.is_some_and(|r| r < 6.))
                    .then_some(1),
            ),
            overlap_attached: Cell::new(true),
            interaction_facing: Cell::new(0),
            interaction_pauses_patrol: Cell::new(false),
            script_pending_removal: Cell::new(false),
            native_movement_mode: Cell::new(0),
            native_control_mode: Cell::new(0),
            previous_native_control_mode: Cell::new(0),
            hy_work: Cell::new(false),
            hy_flight: Cell::new(None),
            hy_follow: Cell::new(None),
            player_slide_direction: Cell::new(Vec3::new_zeros()),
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

    /// Bounds of the active clip for encounter and interaction checks.
    pub fn encounter_radius(&self) -> f32 {
        let Some((min, max)) = self.collision_bounds() else {
            return 12.0;
        };
        let xlen = (max.x - min.x).abs();
        let zlen = (max.z - min.z).abs();
        let radius = xlen.hypot(zlen) * 0.4;
        if radius.is_finite() && radius > 0.0 {
            radius
        } else {
            12.0
        }
    }

    pub fn forward_vector(&self) -> [f32; 3] {
        let transform = self.entity.transform();
        let transform = transform.borrow();
        let matrix = transform.matrix();
        [-matrix[0][2], -matrix[1][2], -matrix[2][2]]
    }

    pub fn animation_bounds(&self, name: &str) -> Option<(Vec3, Vec3)> {
        self.animations
            .get(name)
            .and_then(|animation| animation.inner::<AnimatedMeshComponent>().model_bounds())
    }

    pub fn active_animation(&self) -> ComRc<IAnimatedMeshComponent> {
        self.active_anim().value().clone()
    }

    pub(super) fn publish_overlap_attachment(&self, frustum: &Frustum) {
        if self.is_active() {
            let bounds = self
                .animations
                .get(&*self.active_anim_name.borrow())
                .and_then(|animation| animation.inner::<AnimatedMeshComponent>().model_bounds());
            let attached = bounds.is_none_or(|(min, max)| {
                // Field roles are roots; the render transform cache may still predate the push.
                let transform = self.entity.transform();
                let transform = transform.borrow();
                let (min, max) = transform_aabb(
                    [min.x, min.y, min.z],
                    [max.x, max.y, max.z],
                    transform.matrix(),
                );
                aabb_visible(min, max, frustum)
            });
            self.overlap_attached.set(attached);
        }
    }

    pub(super) fn overlap_attached(&self) -> bool {
        self.overlap_attached.get()
    }

    pub fn active_animation_name(&self) -> String {
        self.active_anim_name.borrow().clone()
    }

    /// Native PAL3/PAL3A role action index for `EncounterContact::player_action` (`0x417420`).
    pub(crate) fn native_action_index(&self) -> i32 {
        match self.active_anim_name.borrow().to_ascii_lowercase().as_str() {
            "c01" => 0,
            "c02" => 1,
            "c03" => 2,
            "c15" => 3,
            "c04" => 4,
            _ => 0,
        }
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

    pub fn model_tint(&self) -> Option<[f32; 3]> {
        self.model_tint.get()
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
        self.replace_weapon_meshes(meshes)
    }

    pub(crate) fn replace_weapon_meshes(&self, meshes: Vec<ComRc<IStaticMeshComponent>>) -> bool {
        for mesh in &meshes {
            if !mesh
                .inner::<StaticMeshComponent>()
                .set_alpha_override(self.model_alpha.get())
                || !mesh
                    .inner::<StaticMeshComponent>()
                    .set_tint_override(self.model_tint.get())
            {
                for previous in &meshes {
                    previous
                        .inner::<StaticMeshComponent>()
                        .set_alpha_override(None);
                    previous
                        .inner::<StaticMeshComponent>()
                        .set_tint_override(None);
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

    /// Shared by cached body clips and bound weapons, never arbitrary children.
    pub fn set_model_tint(&self, tint: Option<[f32; 3]>) -> bool {
        if tint
            .is_some_and(|rgb| !rgb.iter().all(|c| c.is_finite()) || !self.supports_model_alpha())
        {
            return false;
        }
        for animation in self.animations.iter() {
            if !animation
                .inner::<AnimatedMeshComponent>()
                .set_tint_override(tint)
            {
                for previous in self.animations.iter() {
                    previous
                        .inner::<AnimatedMeshComponent>()
                        .set_tint_override(self.model_tint.get());
                }
                return false;
            }
        }
        for mesh in self.weapon_meshes.borrow().iter() {
            if !mesh.inner::<StaticMeshComponent>().set_tint_override(tint) {
                for previous in self.weapon_meshes.borrow().iter() {
                    previous
                        .inner::<StaticMeshComponent>()
                        .set_tint_override(self.model_tint.get());
                }
                for previous in self.animations.iter() {
                    previous
                        .inner::<AnimatedMeshComponent>()
                        .set_tint_override(self.model_tint.get());
                }
                return false;
            }
        }
        self.model_tint.set(tint);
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

    pub(crate) fn set_native_movement_mode(&self, mode: u32) {
        let previous = self.native_movement_mode.replace(mode);
        if previous == 10 && mode != 10 {
            self.entity.set_visible(self.is_active());
        }
    }

    pub(crate) fn set_native_control_mode(&self, mode: u32) {
        self.native_control_mode.set(mode);
    }

    pub(crate) fn hy_follow_enabled(&self) -> bool {
        self.native_movement_mode.get() == 10
    }

    pub(crate) fn apply_hy_mode(&self, mode: i32) {
        match mode {
            0 => {
                self.set_native_presence(0);
                self.set_native_movement_mode(0);
            }
            1 => {
                self.set_native_presence(1);
                self.set_native_movement_mode(10);
                self.set_script_texture(hy_texture(self.asset_mgr.game()));
            }
            2 => {
                self.set_native_presence(1);
                self.set_native_movement_mode(0);
                self.hy_work.set(true);
            }
            _ => {}
        }
    }

    pub(crate) fn start_hy_flight(&self, target: Vec3) {
        let from = self.entity.transform().borrow().position();
        let duration = Vec3::sub(&target, &from).norm() / 144.;
        self.hy_flight.set(Some(HyFlight {
            from,
            target,
            elapsed: 0.,
            duration,
        }));
        self.set_native_movement_mode(11);
        let direction = Vec3::new(target.x - from.x, 0., target.z - from.z);
        if direction.norm2() > 0.000001 {
            self.entity
                .transform()
                .borrow_mut()
                .look_at(&Vec3::add(&from, &direction));
            self.reapply_script_scale();
        }
        self.run();
    }

    pub(crate) fn advance_hy_follow(
        &self,
        target: Vec3,
        facing: Vec3,
        action: RoleState,
        delta: f32,
    ) {
        if self.native_movement_mode.get() != 10 {
            return;
        }
        let mut follow = self.hy_follow.get().unwrap_or_default();
        let action = match action {
            RoleState::Walking => 1,
            RoleState::Running => 2,
            _ => 0,
        };
        if follow.action != action {
            follow.action = action;
            match action {
                1 => self.walk(),
                2 => self.run(),
                _ => self.idle(),
            }
        }
        let position = self.entity.transform().borrow().position();
        let next = follow.advance(position, target, delta);
        let direction = if Vec3::sub(&next, &position).norm2() > 0.000001 {
            Vec3::sub(&next, &position)
        } else {
            follow.velocity = facing;
            facing
        };
        if let Some(mut pose) = self.script_pose.get() {
            pose.logical = next;
            pose.physical.x = next.x;
            pose.physical.z = next.z;
            pose.previous = pose.physical;
            self.set_script_pose(pose);
        } else {
            self.entity.transform().borrow_mut().set_position(&next);
        }
        let direction = Vec3::new(direction.x, 0., direction.z);
        if direction.norm2() > 0.000001 {
            self.entity
                .transform()
                .borrow_mut()
                .look_at(&Vec3::add(&next, &direction));
            self.reapply_script_scale();
        }
        self.hy_follow.set(Some(follow));
    }

    fn advance_hy_flight(&self, delta: f32) {
        let Some(mut flight) = self.hy_flight.get() else {
            return;
        };
        if self.native_movement_mode.get() != 11 {
            self.hy_flight.set(None);
            return;
        }
        flight.elapsed += delta.max(0.);
        let finished = flight.elapsed >= flight.duration;
        let position = if finished {
            flight.target
        } else {
            let t = flight.elapsed / flight.duration;
            let eased = (1. - (f64::from(t) * std::f64::consts::PI).cos()) * 0.5;
            Vec3::lerp(&flight.from, &flight.target, eased as f32)
        };
        if let Some(mut pose) = self.script_pose.get() {
            pose.logical = position;
            pose.physical.x = position.x;
            pose.physical.z = position.z;
            pose.previous = pose.physical;
            self.set_script_pose(pose);
        } else {
            self.entity.transform().borrow_mut().set_position(&position);
        }
        if finished {
            self.set_native_movement_mode(0);
            self.hy_flight.set(None);
            self.idle();
        } else {
            self.hy_flight.set(Some(flight));
        }
    }

    pub(crate) fn restore_hy_work(&self, work: bool) {
        if work {
            self.hy_work.set(true);
        }
    }

    pub(crate) fn native_yaw(&self) -> f32 {
        let transform = self.entity.transform();
        let transform = transform.borrow();
        let matrix = transform.matrix();
        // Native forward is (+sin(yaw), 0, +cos(yaw)); Radiance forward is
        // (-matrix[0][2], 0, -matrix[2][2]), which corresponds to yaw_rad + PI.
        (-matrix[0][2]).atan2(-matrix[2][2]).to_degrees()
    }

    pub(crate) fn set_native_yaw(&self, yaw_deg: f32) {
        self.patrol_heading.set(None);
        let pos = self.entity.transform().borrow().position();
        let mut transform = Transform::new();
        transform
            .set_position(&pos)
            .rotate_axis_angle_local(&Vec3::UP, std::f32::consts::PI + yaw_deg.to_radians());
        // Keep the live transform's version advancing so the render cache sees each move.
        self.entity
            .transform()
            .borrow_mut()
            .set_matrix(*transform.matrix());
        self.reapply_script_scale();
    }

    pub(crate) fn set_script_overlap(&self, value: i32) {
        self.script_overlap.set(Some(value));
    }

    pub(crate) fn set_interaction_facing(&self, value: i32) {
        self.interaction_facing.set(value);
    }

    pub(super) fn uses_npc_interaction(&self) -> bool {
        !matches!(self.script_kind.get(), 1 | 2 | 5)
    }

    pub(super) fn uses_pal3a_companion_interaction(&self) -> bool {
        self.script_kind.get() == 5
    }

    pub(super) fn allows_object_interaction_fallback(&self) -> bool {
        self.native_control_mode.get() == 7
    }

    pub(super) fn is_field_monster(&self) -> bool {
        self.script_kind.get() == 2
    }

    fn allows_interaction_facing(&self) -> bool {
        self.interaction_facing.get() == 0 && self.native_movement_mode.get() != 3
    }

    pub(super) fn suspend_for_npc_interaction(&self, leader: Vec3) -> Option<NpcFacingState> {
        if !self.allows_interaction_facing() {
            return None;
        }
        let saved = NpcFacingState {
            yaw: self.native_yaw(),
            movement_mode: self.native_movement_mode.get(),
            animation: self.active_animation_name(),
            repeat: self.repeat_mode(),
            state: self.state(),
            movement: self.script_movement.take(),
            reverse: self.script_facing_reversed.take(),
        };
        self.interaction_pauses_patrol.set(true);
        self.face_interaction_point(leader);
        self.idle();
        Some(saved)
    }

    pub(super) fn face_npc_interaction(&self, point: Vec3) {
        if self.allows_interaction_facing() {
            self.face_interaction_point(point);
        }
    }

    pub(super) fn face_interaction_point(&self, point: Vec3) {
        let position = self.entity.transform().borrow().position();
        let delta = Vec3::sub(&point, &position);
        if delta.x.hypot(delta.z) > f32::EPSILON {
            self.entity
                .transform()
                .borrow_mut()
                .look_at(&Vec3::new(point.x, position.y, point.z));
            self.reapply_script_scale();
        }
    }

    pub(super) fn finish_npc_facing(&self, saved: NpcFacingState, restore: bool) {
        self.interaction_pauses_patrol.set(false);
        if restore && self.allows_interaction_facing() {
            self.set_native_movement_mode(saved.movement_mode);
            self.set_native_yaw(saved.yaw);
            self.play_anim(&saved.animation, saved.repeat);
            self.state.replace(saved.state);
            if self
                .script_movement
                .borrow()
                .as_ref()
                .is_none_or(|work| !work.active())
            {
                self.script_movement.replace(saved.movement);
                self.script_facing_reversed.set(saved.reverse);
            }
        }
    }

    pub(super) fn interaction_pauses_patrol(&self) -> bool {
        self.interaction_pauses_patrol.get()
    }

    pub(crate) fn script_overlap(&self) -> Option<i32> {
        self.script_overlap.get()
    }

    pub(crate) fn start_script_scale(&self, target: f32) -> bool {
        if !target.is_finite() {
            return false;
        }
        self.script_scale_applied.set(true);
        self.script_scale_work.set(Some(ScriptScale {
            from: self.script_scale.get(),
            target,
            elapsed: 0.,
        }));
        true
    }

    fn advance_script_scale(&self, delta: f32) {
        let Some(mut work) = self.script_scale_work.get() else {
            self.reapply_script_scale();
            return;
        };
        work.elapsed = (work.elapsed + delta.max(0.)).min(2.);
        let t = work.elapsed / 2.;
        let eased = (1. - (f64::from(t) * std::f64::consts::PI).cos()) * 0.5;
        let scale = if t >= 1. {
            work.target
        } else {
            (f64::from(work.from) * (1. - eased) + f64::from(work.target) * eased) as f32
        };
        self.script_scale.set(scale);
        self.reapply_script_scale();
        self.script_scale_work.set((t < 1.).then_some(work));
    }

    pub(crate) fn reapply_script_scale(&self) {
        let scale = self.script_scale.get();
        if !self.script_scale_applied.get() {
            return;
        }
        let transform = self.entity.transform();
        let mut transform = transform.borrow_mut();
        let mut matrix = *transform.matrix();
        let mut basis =
            self.script_scale_basis
                .get()
                .unwrap_or([[1., 0., 0.], [0., 1., 0.], [0., 0., 1.]]);
        for column in 0..3 {
            let length = (matrix[0][column] * matrix[0][column]
                + matrix[1][column] * matrix[1][column]
                + matrix[2][column] * matrix[2][column])
                .sqrt();
            if length > f32::EPSILON && length.is_finite() {
                for row in 0..3 {
                    basis[column][row] = matrix[row][column] / length;
                }
            }
            for row in 0..3 {
                matrix[row][column] = basis[column][row] * scale;
            }
        }
        self.script_scale_basis.set(Some(basis));
        transform.set_matrix(matrix);
    }

    /// Native `0x41bc30`: captures 28-byte current-scene role state.
    /// Presence stores the low byte (raw 256 -> 0). Movement mode 3 captures
    /// logical XYZ; all other modes capture physical XYZ.
    pub(crate) fn capture_native_role_state(&self) -> SavedSceneRole {
        let pos = if self.native_movement_mode.get() == 3 {
            self.script_pose.get().map_or_else(
                || self.entity.transform().borrow().position(),
                |p| p.logical,
            )
        } else {
            self.script_pose.get().map_or_else(
                || self.entity.transform().borrow().position(),
                |p| p.physical,
            )
        };
        SavedSceneRole {
            presence: self.presence.get() as u8,
            position: [pos.x, pos.y, pos.z],
            layer: self.nav_layer() as u8,
            yaw: self.native_yaw(),
            procedure: self.proc_id(),
        }
    }

    /// Native `0x41bca0`: always zero-extends and applies presence; when
    /// destination movement mode is 3, skips layer, position, yaw, and procedure.
    pub(crate) fn restore_native_role_state(&self, saved: &SavedSceneRole) {
        self.set_native_presence(u32::from(saved.presence));
        if self.native_movement_mode.get() == 3 {
            return;
        }
        let layer = usize::from(saved.layer);
        self.set_nav_layer(layer);
        let pos = Vec3::new(saved.position[0], saved.position[1], saved.position[2]);
        if let Some(nav) = self.script_height_navigation.borrow().as_ref() {
            let clamped_layer = layer.min(nav.layer_count().saturating_sub(1));
            let ground_y = nav.role_ground_height(clamped_layer, &Vec3::new(pos.x, 0., pos.z));
            let mut pose = self.script_pose.get().unwrap_or(ScriptMotionPose {
                physical: Vec3::new(pos.x, 0., pos.z),
                ground: Vec3::new(pos.x, ground_y, pos.z),
                logical: Vec3::new(pos.x, ground_y + 1., pos.z),
                previous: Vec3::new(pos.x, 0., pos.z),
            });
            pose.physical.x = pos.x;
            pose.physical.z = pos.z;
            pose.previous = pose.physical;
            pose.ground = Vec3::new(pos.x, ground_y, pos.z);
            pose.logical = Vec3::new(pos.x, ground_y + 1., pos.z);
            self.script_pose.set(Some(pose));
            self.entity
                .transform()
                .borrow_mut()
                .set_position(&pose.logical);
        } else {
            self.entity.transform().borrow_mut().set_position(&pos);
        }
        self.set_native_yaw(saved.yaw);
        self.set_proc_id(saved.procedure);
    }

    pub fn play_anim(&self, anim_name: &str, repeat_mode: RoleAnimationRepeatMode) {
        self.try_play_anim(anim_name, repeat_mode);
    }

    pub(crate) fn script_action_waits(repeat: i32) -> bool {
        ScriptAction::waits(repeat)
    }

    pub(crate) fn script_action_playback(&self) -> Option<u64> {
        self.script_action.borrow().as_ref()?.playback
    }

    pub(crate) fn play_script_action(&self, name: &str, repeat: i32) {
        self.overlap_attached.set(true);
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
        let mut action = ScriptAction::new(repeat, duration);
        action.playback = loaded.then(|| self.playback_id());
        self.script_action.replace(Some(action));
        self.state.replace(RoleState::PlayingAnimation);
    }

    pub(crate) fn script_task_active(&self) -> bool {
        if self.hy_flight.get().is_some() {
            return true;
        }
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
        self.script_facing_reversed.set(None);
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
        if self.script_action.borrow().is_none() {
            if !self.select_script_locomotion(1) {
                self.walk();
            }
            self.active_anim()
                .inner::<AnimatedMeshComponent>()
                .set_playback_reversed(true);
            self.state.replace(RoleState::Walking);
        }
    }

    pub(crate) fn cancel_script_movement(&self) {
        self.script_pending_removal.set(false);
        if let Some(movement) = self.script_movement.borrow_mut().as_mut() {
            movement.stop();
        }
    }

    pub(crate) fn start_team_movement(
        &self,
        target: Vec3,
        remove_on_finish: bool,
    ) -> anyhow::Result<()> {
        let logical = self.entity.transform().borrow().position();
        let position = self.script_pose.get().map_or(logical, |pose| {
            Vec3::new(logical.x, pose.physical.y, logical.z)
        });
        let (speed, force) = self.script_speed_force(1);
        let moving = {
            let mut movement = self.script_movement.borrow_mut();
            let motion = movement.get_or_insert_with(|| {
                ScriptStraightMotion::new(ScriptVelocity {
                    current: Vec3::new_zeros(),
                    desired: Vec3::new_zeros(),
                    acceleration: Vec3::new_zeros(),
                })
            });
            motion.request(position, target, speed, force)?;
            motion.active()
        };
        self.script_pending_removal.set(moving && remove_on_finish);
        if moving {
            self.apply_script_locomotion_mode(1, Some(target));
        } else if remove_on_finish {
            self.set_native_presence(0);
        }
        Ok(())
    }

    /// Installs ordinary work2; path requests and monster replanning are external.
    pub fn start_script_route(&self, route: ScriptRoute, speed: f32, force: f32) {
        self.script_facing_reversed.set(None);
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

    /// Native 412710 speed/force selector for PAL3/PAL3A script movement.
    pub(crate) fn script_speed_force(&self, mode: i32) -> (f32, f32) {
        if mode == 2 {
            return (200., 1200.);
        }
        let speed = match self.script_kind.get() {
            0xff => 100.,
            2 => self
                .monster_ai
                .borrow()
                .as_ref()
                .map_or(80., |(cfg, _)| cfg.walk_speed),
            _ => {
                let override_speed = self.script_walk_speed_override.get();
                if override_speed != 0 {
                    override_speed as f32
                } else {
                    80.
                }
            }
        };
        (speed, 800.)
    }

    fn apply_script_locomotion_mode(&self, mode: i32, face_target: Option<Vec3>) {
        if let Some(target) = face_target {
            let pos = self.entity.transform().borrow().position();
            let look_at = if mode == 3 {
                Vec3::new(2. * pos.x - target.x, pos.y, 2. * pos.z - target.z)
            } else {
                Vec3::new(target.x, pos.y, target.z)
            };
            self.entity.transform().borrow_mut().look_at(&look_at);
            self.reapply_script_scale();
            self.script_facing_reversed.set(Some(mode == 3));
        }
        let target_state = if mode == 2 {
            RoleState::Running
        } else {
            RoleState::Walking
        };
        if !self.select_script_locomotion(mode) {
            if mode == 2 {
                self.run();
            } else {
                self.walk();
            }
        }
        self.state.replace(target_state);
    }

    /// Native SCE 214 (`RoleMoveTo`): straight grid-target request preserving same-cell work.
    pub(crate) fn start_script_grid_move(&self, origin: Vec3, cell: (i32, i32), flag: i32) {
        let mode = match flag {
            1 => 2,
            2 => 3,
            _ => 1,
        };
        let (speed, force) = self.script_speed_force(mode);
        let logical = self.entity.transform().borrow().position();
        let position = self.script_pose.get().map_or(logical, |pose| {
            Vec3::new(logical.x, pose.physical.y, logical.z)
        });
        let target = {
            let mut movement = self.script_movement.borrow_mut();
            let motion = movement.get_or_insert_with(|| {
                ScriptStraightMotion::new(ScriptVelocity {
                    current: Vec3::new_zeros(),
                    desired: Vec3::new_zeros(),
                    acceleration: Vec3::new_zeros(),
                })
            });
            let _ = motion.request_grid(position, origin, cell, speed, force);
            motion.active().then(|| motion.final_target()).flatten()
        };
        if target.is_some() {
            self.apply_script_locomotion_mode(mode, target);
        }
    }

    /// Native SCE 20 (`RolePathTo`) / SCE 201 (`RolePathOut`): route request via live scene nav.
    pub(crate) fn start_script_path_move(
        &self,
        scn: &super::ScnScene,
        cell: (i32, i32),
        flag: i32,
        remove_on_finish: bool,
    ) {
        let mode = if remove_on_finish {
            if flag == 1 { 2 } else { 1 }
        } else {
            match flag {
                1 => 2,
                2 => 3,
                _ => 1,
            }
        };
        self.script_pending_removal.set(remove_on_finish);
        let (speed, force) = self.script_speed_force(mode);
        let position = self.physical_position();
        let layer = self.nav_layer();
        let actor_height = self.script_logical_height().unwrap_or(position.y);
        let route_result = scn.find_script_route(
            layer,
            position,
            cell,
            self.script_route_min_clearance,
            actor_height,
        );
        let face_target = {
            let mut movement = self.script_movement.borrow_mut();
            let motion = movement.get_or_insert_with(|| {
                ScriptStraightMotion::new(ScriptVelocity {
                    current: Vec3::new_zeros(),
                    desired: Vec3::new_zeros(),
                    acceleration: Vec3::new_zeros(),
                })
            });
            match route_result {
                Ok(Some(route)) => {
                    let first_step = route
                        .points()
                        .get(1)
                        .copied()
                        .or_else(|| route.points().last().copied());
                    motion.request_route(route, speed, force);
                    first_step
                }
                Ok(None) => None,
                Err(error) => {
                    log::warn!("Could not find PAL3 scripted route to {cell:?}: {error:#}");
                    None
                }
            }
        };
        if face_target.is_some() {
            self.apply_script_locomotion_mode(mode, face_target);
        } else if remove_on_finish
            && !self
                .script_movement
                .borrow()
                .as_ref()
                .is_some_and(|m| m.active())
        {
            self.script_pending_removal.set(false);
            self.set_active(false);
        }
    }

    pub(crate) fn start_script_clip_route(
        &self,
        scn: &super::ScnScene,
        cell: (i32, i32),
        clip: &str,
    ) {
        if clip.is_empty() {
            return;
        }
        let logical = self.entity.transform().borrow().position();
        let position = self.script_pose.get().map_or(logical, |pose| pose.physical);
        let layer = self.nav_layer();
        if let Some(origin) = scn.nav_origin(layer) {
            let current = (
                ((position.x - origin.x) / 12.) as i32,
                ((position.z - origin.z) / 12.) as i32,
            );
            let target = Vec3::new(
                origin.x + cell.0 as f32 * 12. + 6.,
                0.,
                origin.z + cell.1 as f32 * 12. + 6.,
            );
            if current == cell || Vec3::sub(&target, &position).norm() < 12. {
                return;
            }
        }
        self.script_pending_removal.set(false);
        self.clear_script_action();
        let actor_height = self.script_logical_height().unwrap_or(position.y);
        match scn.find_script_route(
            layer,
            position,
            cell,
            self.script_route_min_clearance,
            actor_height,
        ) {
            Ok(Some(route)) => {
                let (speed, force) = self.script_speed_force(1);
                self.start_script_route(route, speed, force);
                self.script_facing_reversed.set(Some(false));
                self.apply_script_locomotion_mode(1, None);
                if !self.try_play_anim(clip, RoleAnimationRepeatMode::Loop) {
                    log::warn!(
                        "SCE 179: could not play movement clip {clip:?} for {}",
                        self.model_name()
                    );
                }
                self.active_anim()
                    .inner::<AnimatedMeshComponent>()
                    .set_playback_rate(1.);
                self.state.replace(RoleState::Walking);
            }
            result => {
                if let Err(error) = result {
                    log::warn!("SCE 179: could not route to {cell:?}: {error}");
                }
                self.cancel_script_movement();
                self.script_facing_reversed.set(None);
                if !self.select_script_locomotion(0) {
                    self.idle();
                }
                self.state.replace(RoleState::Idle);
            }
        }
    }

    pub(crate) fn fast_forward_script_movement(&self) {
        let (target, direction) = {
            let mut movement = self.script_movement.borrow_mut();
            let Some(motion) = movement.as_mut() else {
                return;
            };
            let target = motion.final_target();
            let direction = motion.final_direction();
            motion.stop();
            (target, direction)
        };
        if let Some(target) = target {
            if self.place_script_position(target).is_none() {
                self.entity.transform().borrow_mut().set_position(&target);
            }
        }
        if let Some(direction) = direction {
            self.face_script_movement(direction);
        }
        self.script_facing_reversed.set(None);
        if self.script_pending_removal.replace(false) {
            self.set_active(false);
        } else if self.script_action.borrow().is_none() {
            if !self.select_script_locomotion(0) {
                self.idle();
            }
            self.state.replace(RoleState::Idle);
        }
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
        self.script_facing_reversed.set(Some(false));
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

    pub(super) fn script_logical_height(&self) -> Option<f32> {
        self.script_pose.get().map(|pose| pose.logical.y)
    }

    pub(in crate::openpal3) fn physical_position(&self) -> Vec3 {
        let mut position = self.entity.transform().borrow().position();
        if let Some(pose) = self.script_pose.get() {
            position.y = pose.physical.y;
        }
        position
    }

    pub(super) fn is_field_party_member(&self) -> bool {
        self.script_kind.get() == 0xff
    }

    pub(super) fn separation_radius(&self) -> f32 {
        // Ordinary actions and scripted visual model swaps leave the native role radius intact.
        self.separation_radius
    }

    pub(super) fn separation_min_clearance(&self) -> u8 {
        self.script_route_min_clearance
    }

    pub(super) fn is_party_separation_eligible(&self) -> bool {
        self.native_control_mode.get() != 4
    }

    pub(crate) fn set_script_height(&self, height: f32) {
        if let Some(mut pose) = self.script_pose.get() {
            pose.physical.y = height;
            pose.previous.y = height;
            pose.logical.y = height;
            self.set_script_pose(pose);
        } else {
            let transform = self.entity.transform();
            let mut transform = transform.borrow_mut();
            let mut position = transform.position();
            position.y = height;
            transform.set_position(&position);
        }
    }

    pub(crate) fn horizontal_facing(&self) -> Vec3 {
        let transform = self.entity.transform();
        let transform = transform.borrow();
        let m = transform.matrix();
        Vec3::normalized(&Vec3::new(-m[0][2], 0., -m[2][2]))
    }

    pub(super) fn player_wall_slide(
        &self,
        position: Vec3,
        target: Vec3,
        walkable: impl FnMut(Vec3) -> bool,
    ) -> Option<Vec3> {
        let mut previous = self.player_slide_direction.get();
        let result = super::script_movement::player_wall_slide(
            position,
            target,
            self.horizontal_facing(),
            &mut previous,
            walkable,
        );
        self.player_slide_direction.set(previous);
        result
    }

    pub fn sync_external_position(&self, position: Vec3) {
        if self.script_pose.get().is_none() {
            return;
        }
        if self.place_script_position(position).is_none() {
            self.sync_carried_position(position);
        }
    }

    pub(super) fn sync_carried_position(&self, position: Vec3) {
        if self.script_pose.get().is_none() {
            return;
        }
        let physical = Vec3::new(position.x, 0., position.z);
        self.set_script_pose(ScriptMotionPose {
            physical,
            ground: position,
            logical: position,
            previous: physical,
        });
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
        self.place_script_position_with_height(target, false)
    }

    pub(in crate::openpal3) fn place_overlap_position(&self, target: Vec3) {
        self.place_script_position_with_height(target, true);
    }

    fn place_script_position_with_height(&self, target: Vec3, use_target_y: bool) -> Option<Vec3> {
        let navigation = self.script_height_navigation.borrow();
        let nav = navigation.as_ref()?;
        let logical = self.entity.transform().borrow().position();
        let mut pose = self.script_pose.get().unwrap_or(ScriptMotionPose {
            physical: Vec3::new(logical.x, 0., logical.z),
            ground: Vec3::new_zeros(),
            logical,
            previous: Vec3::new_zeros(),
        });
        if use_target_y {
            pose.physical.y = target.y;
        }
        pose.place(target, false, |position| {
            nav.role_ground_height(self.nav_layer(), position)
        });
        self.set_script_pose(pose);
        Some(pose.logical)
    }

    pub(crate) fn stop_script_work(&self) {
        self.cancel_script_movement();
        self.script_facing_reversed.set(None);
        if self.native_control_mode.get() == 4 {
            let previous = self.previous_native_control_mode.get();
            self.native_control_mode
                .set(if previous == 4 { 1 } else { previous });
        }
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

    pub(crate) fn select_script_control(&self) {
        self.stop_script_work();
        self.set_native_control_mode(2);
    }

    pub(crate) fn select_script_locomotion(&self, mode: i32) -> bool {
        let model = self.model_name();
        let kind = self.script_kind.get();
        let (preferred, fallback, rate) =
            super::script_movement::locomotion_animation(&model, kind, mode);
        let (backward_preferred, backward_fallback, _) =
            super::script_movement::locomotion_animation(&model, kind, 1);
        let mut names = Vec::with_capacity(4);
        if mode == 3 {
            names.extend(preferred);
            names.push(fallback);
            names.extend(backward_preferred.filter(|name| *name != fallback));
            if backward_fallback != fallback {
                names.push(backward_fallback);
            }
        } else {
            names.extend(preferred);
            names.push(fallback);
        }
        let state = self.state();
        let mut selected = false;
        for name in names {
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
        component.set_playback_reversed(false);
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
            Vec3::new(-matrix[0][2], -matrix[1][2], -matrix[2][2])
        };
        let logical = self.entity.transform().borrow().position();
        let native_pose = self.script_pose.get();
        let mut pose = native_pose.unwrap_or(ScriptMotionPose {
            physical: logical,
            ground: logical,
            logical,
            previous: logical,
        });
        let previous_physical = pose.physical;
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
        let was_active;
        let is_active;
        {
            let mut movement = self.script_movement.borrow_mut();
            let Some(movement) = movement.as_mut() else {
                return;
            };
            was_active = movement.active();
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
            is_active = movement.active();
        }
        if native_pose.is_some() {
            self.set_script_pose(pose);
        } else if candidate.is_some() {
            self.entity
                .transform()
                .borrow_mut()
                .set_position(&pose.logical);
        }
        if is_active {
            self.face_script_movement(Vec3::sub(&pose.physical, &previous_physical));
        }
        if was_active && !is_active {
            self.script_facing_reversed.set(None);
            if self.script_pending_removal.replace(false) {
                self.set_active(false);
            } else if rolled_back {
                self.idle();
            } else if self.script_action.borrow().is_none()
                && matches!(self.state(), RoleState::Running | RoleState::Walking)
            {
                if !self.select_script_locomotion(0) {
                    self.idle();
                }
                self.state.replace(RoleState::Idle);
            }
        } else if rolled_back {
            self.idle();
        }
    }

    fn face_script_movement(&self, movement: Vec3) {
        let Some(reversed) = self.script_facing_reversed.get() else {
            return;
        };
        let horizontal = Vec3::new(movement.x, 0., movement.z);
        if horizontal.norm2() <= 0.000001 {
            return;
        }
        let position = self.entity.transform().borrow().position();
        let facing = if reversed {
            Vec3::scalar_mul(-1., &horizontal)
        } else {
            horizontal
        };
        self.entity
            .transform()
            .borrow_mut()
            .look_at(&Vec3::add(&position, &facing));
        self.reapply_script_scale();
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
        if let Some(texture) = self.script_texture.borrow().as_ref() {
            animation
                .inner::<AnimatedMeshComponent>()
                .set_texture_override(texture.clone());
        }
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
        let component = anim.inner::<AnimatedMeshComponent>();
        if let Some(texture) = self.script_texture.borrow().as_ref() {
            component.set_texture_override(texture.clone());
        }
        if !component.set_alpha_override(self.model_alpha.get())
            || !component.set_tint_override(self.model_tint.get())
        {
            return false;
        }
        component.set_playback_reversed(false);
        if !preserve_script_action {
            self.clear_script_action();
        }
        if self.asset_mgr.game().is_pal3_family() {
            component.set_playback_paused(!self.is_active());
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

    pub(crate) fn set_script_texture(&self, name: &str) -> bool {
        let Some(path) = role_texture_path(&self.model_name(), name) else {
            log::warn!("Invalid PAL3 role texture {name}");
            return false;
        };
        let Ok(file) = self.asset_mgr.vfs().open(&path) else {
            log::warn!("Missing PAL3 role texture {path}");
            return false;
        };
        let material =
            crate::openpal3::presentation::Pal3ActorMaterialDef::create(&path, |_| Some(file));
        let Some(texture) = material.textures().first().cloned() else {
            return false;
        };
        self.script_texture.replace(Some(texture.clone()));
        for animation in self.animations.iter() {
            animation
                .value()
                .inner::<AnimatedMeshComponent>()
                .set_texture_override(texture.clone());
        }
        true
    }

    /// Native PAL3 `0x436b40` -> `0x536d20` -> `0x412710` -> `0x412940` model handoff.
    /// Reloads the actor model archive for `model`, refreshes the current state's clip
    /// (loop mode 2, playback rate 1.0, clearing hold/action completion flags), and
    /// preserves active/inactive visibility and locomotion state.
    pub fn switch_model(&self, model: &str) -> bool {
        let current_state = self.state();
        let (preferred_clip, preferred_state) = match current_state {
            RoleState::Idle => (self.idle_anim_name.clone(), RoleState::Idle),
            RoleState::Walking => (self.walking_anim_name.clone(), RoleState::Walking),
            RoleState::Running => (self.running_anim_name.clone(), RoleState::Running),
            RoleState::PlayingAnimation
            | RoleState::AnimationHolding
            | RoleState::AnimationFinished => (
                self.active_anim_name.borrow().clone(),
                RoleState::PlayingAnimation,
            ),
        };
        let previous = self.entity.get_rendering_component();
        let (loaded_clip, next_state, animation) = if let Some(anim) = self
            .asset_mgr
            .load_role_anim(self.entity.clone(), model, &preferred_clip)
        {
            (preferred_clip, preferred_state, anim)
        } else if preferred_clip != self.idle_anim_name {
            let Some(anim) =
                self.asset_mgr
                    .load_role_anim(self.entity.clone(), model, &self.idle_anim_name)
            else {
                self.entity.set_rendering_component(previous);
                return false;
            };
            (self.idle_anim_name.clone(), RoleState::Idle, anim)
        } else {
            self.entity.set_rendering_component(previous);
            return false;
        };

        if !self.play_anim_mesh_internal(
            loaded_clip.clone(),
            animation.clone(),
            RoleAnimationRepeatMode::Loop,
            false,
        ) {
            self.entity.set_rendering_component(previous);
            return false;
        }
        // Native 0x412940 for '1' models: rate = 1.0 and clear action hold/completion flags.
        animation
            .inner::<AnimatedMeshComponent>()
            .set_playback_rate(1.0);
        self.script_held.set(false);
        self.animations.retain(|name, _| name == &loaded_clip);
        *self.model_name.borrow_mut() = model.to_string();
        self.state.replace(next_state);
        if next_state == RoleState::Idle {
            self.cancel_script_movement();
        }
        if !self.is_active() {
            self.entity.set_rendering_component(None);
        }
        true
    }

    pub fn switch_idle_model(&self, model: &str) -> bool {
        if self.state() != RoleState::Idle {
            return false;
        }
        self.switch_model(model)
    }

    pub fn switch_nav_layer(&self) -> usize {
        *self.nav_layer.borrow_mut() = (self.nav_layer() + 1) % 2;
        self.nav_layer()
    }

    pub fn set_nav_layer(&self, layer: usize) {
        *self.nav_layer.borrow_mut() = layer;
    }

    pub(super) fn set_patrol(&self, path: Vec<Vec3>, speed: f32) -> anyhow::Result<()> {
        anyhow::ensure!(
            speed.is_finite() && speed >= 0.,
            "invalid walk speed {speed}"
        );
        *self.patrol_route.borrow_mut() = Some(ScriptRoute::new_patrol(
            path,
            self.asset_mgr.game() == crate::GameType::PAL3A,
        )?);
        self.patrol_heading.set(None);
        self.patrol_phase.set(PatrolPhase::PauseAtStart);
        self.patrol_timer.set(0.);
        *self.patrol_speed.borrow_mut() = speed;
        Ok(())
    }

    pub fn has_patrol(&self) -> bool {
        self.patrol_route.borrow().is_some()
    }

    #[cfg(test)]
    pub(super) fn patrol_phase(&self) -> PatrolPhase {
        self.patrol_phase.get()
    }

    pub(super) fn step_authored_patrol(&self, delta_sec: f32) -> anyhow::Result<()> {
        let route = self.patrol_route.borrow();
        let Some(route) = route.as_ref() else {
            return Ok(());
        };
        let phase = self.patrol_phase.get();
        if matches!(phase, PatrolPhase::PauseAtStart | PatrolPhase::PauseAtEnd) {
            let elapsed = f64::from(self.patrol_timer.get()) + f64::from(delta_sec);
            self.patrol_timer.set(elapsed as f32);
            if elapsed > 4. {
                self.patrol_phase
                    .set(if phase == PatrolPhase::PauseAtStart {
                        PatrolPhase::WalkForward
                    } else {
                        PatrolPhase::WalkBackward
                    });
                self.walk();
            }
            return Ok(());
        }

        let position = self.physical_position();
        let yaw = self.native_yaw();
        // Rendering stores only yaw. Keep native pitch until another owner turns the role.
        let forward = self
            .patrol_heading
            .get()
            .filter(|&(_, rendered)| rendered == yaw)
            .map_or_else(|| self.horizontal_facing(), |(forward, _)| forward);
        let backward = phase == PatrolPhase::WalkBackward;
        let Some(velocity) =
            route.patrol_velocity(position, forward, self.patrol_speed(), backward)?
        else {
            self.patrol_phase.set(if backward {
                PatrolPhase::PauseAtStart
            } else {
                PatrolPhase::PauseAtEnd
            });
            self.patrol_timer.set(0.);
            self.idle();
            return Ok(());
        };
        let target = super::script_movement::integrate_capped_step(position, velocity, delta_sec);
        if self
            .place_script_position_with_height(target, true)
            .is_none()
        {
            self.entity.transform().borrow_mut().set_position(&target);
        }
        let forward = super::script_route::native_normalized(velocity);
        if forward.x != 0. || forward.z != 0. {
            self.set_native_yaw(forward.x.atan2(forward.z).to_degrees());
        }
        self.patrol_heading.set(Some((forward, self.native_yaw())));
        self.walk();
        Ok(())
    }

    pub fn set_wander(&self, home: Vec3, speed: f32, seed: u32) {
        self.wander_home.set(Some(home));
        self.wander_target.set(None);
        self.wander_returning.set(false);
        self.wander_wait.set(8.0);
        self.wander_seed.set(seed.wrapping_mul(2654435761) | 1);
        *self.patrol_speed.borrow_mut() = speed;
    }

    pub fn has_wander(&self) -> bool {
        self.wander_home.get().is_some()
    }

    pub fn wander_home(&self) -> Option<Vec3> {
        self.wander_home.get()
    }

    pub fn wander_target(&self) -> Option<Vec3> {
        self.wander_target.get()
    }

    pub fn set_wander_target(&self, target: Option<Vec3>) {
        self.wander_target.set(target);
    }

    pub fn wander_returning(&self) -> bool {
        self.wander_returning.get()
    }

    pub fn set_wander_returning(&self, returning: bool) {
        self.wander_returning.set(returning);
    }

    pub fn wander_wait(&self) -> f32 {
        self.wander_wait.get()
    }

    pub fn set_wander_wait(&self, wait: f32) {
        self.wander_wait.set(wait);
    }

    pub fn next_wander_rand(&self) -> f32 {
        let next = self
            .wander_seed
            .get()
            .wrapping_mul(1664525)
            .wrapping_add(1013904223);
        self.wander_seed.set(next);
        (next >> 8) as f32 / ((1u32 << 24) as f32)
    }

    pub fn has_active_script_movement(&self) -> bool {
        self.script_movement
            .borrow()
            .as_ref()
            .is_some_and(ScriptStraightMotion::active)
            || self.script_action.borrow().is_some()
    }

    pub fn patrol_speed(&self) -> f32 {
        *self.patrol_speed.borrow()
    }

    pub fn set_monster_ai(&self, config: MonsterAiConfig) {
        *self.monster_ai.borrow_mut() = Some((config, MonsterAiState::Patrol));
    }

    pub fn monster_ai(&self) -> Option<(MonsterAiConfig, MonsterAiState)> {
        *self.monster_ai.borrow()
    }

    pub fn set_monster_ai_state(&self, state: MonsterAiState) {
        if let Some((_, current)) = &mut *self.monster_ai.borrow_mut() {
            if *current == MonsterAiState::Patrol
                && state != MonsterAiState::Patrol
                && let Some(mut roam) = self.monster_roam.get()
            {
                roam.velocity = Vec3::new_zeros();
                roam.bias = Vec3::new_zeros();
                self.monster_roam.set(Some(roam));
            }
            if *current == MonsterAiState::ReturnHome
                && state == MonsterAiState::Patrol
                && let Some(mut roam) = self.monster_roam.get()
            {
                roam.active = true;
                self.monster_roam.set(Some(roam));
            }
            *current = state;
        }
    }

    pub(super) fn set_monster_roam(&self, radius: f32, force: f32, seed: u32) {
        self.monster_roam
            .set((radius > 0. && force > 0.).then_some(MonsterRoam {
                radius,
                force,
                bias: Vec3::new_zeros(),
                velocity: Vec3::new_zeros(),
                active: true,
            }));
        self.wander_seed.set(seed.wrapping_mul(2654435761) | 1);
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
            self.script_pending_removal.set(false);
            self.script_follow_planner.take();
            self.script_height_navigation.take();
            if let Some(movement) = self.script_movement.borrow_mut().as_mut() {
                movement.release_scene_route();
            }
        }
    }

    fn on_updating(&self, delta_sec: f32) -> crosscom::Void {
        if self.asset_mgr.game().is_pal3_family() {
            self.advance_script_scale(delta_sec);
            self.advance_hy_flight(delta_sec);
        }
        if self.is_active() {
            let native = {
                let mut action = self.script_action.borrow_mut();
                action.as_mut().map(|action| {
                    let previous = action.phase;
                    let anim = self.active_anim();
                    action.advance(delta_sec, || {
                        anim.inner::<AnimatedMeshComponent>().pop_animation_event()
                    });
                    if action.phase == ScriptActionPhase::Continuing
                        && anim.value().morph_animation_state() == MorphAnimationState::Finished
                    {
                        action.phase = ScriptActionPhase::Finished;
                    }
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
            if !matches!(self.native_movement_mode.get(), 10 | 11) {
                self.advance_script_movement(delta_sec);
            }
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
    let path = path.as_ref();
    create_mv3_animation_from_open_file(entity, component_factory, vfs, path, vfs.open(path)?)
}

pub(crate) fn mv3_model_bounds(mv3file: &Mv3File) -> Option<(Vec3, Vec3)> {
    // Both the native light selector and the role bounds use the union of the
    // file's model boxes, independent of the current morph pose or subset.
    mv3file.models.first().map(|first| {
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
        (min, max)
    })
}

pub(crate) fn create_mv3_animation_from_open_file(
    entity: ComRc<IEntity>,
    component_factory: &Rc<dyn ComponentFactory>,
    vfs: &MiniFs,
    path: &Path,
    file: mini_fs::File,
) -> anyhow::Result<ComRc<IAnimatedMeshComponent>> {
    let mv3file = read_mv3(&mut BufReader::new(file))?;
    let mut frames = vec![];
    let bounds = mv3_model_bounds(&mv3file);
    let light_sample = bounds.map(|(min, max)| {
        [
            0.5 * (min.x + max.x),
            0.5 * (min.y + max.y),
            0.5 * (min.z + max.z),
        ]
    });

    for model in &mv3file.models {
        for (mesh_index, mesh) in model.meshes.iter().enumerate() {
            let authored = mv3file.textures.get(mesh.unknown as usize).ok_or_else(|| {
                anyhow::anyhow!(
                    "Invalid MV3 material index {} in {}",
                    mesh.unknown,
                    path.display()
                )
            })?;
            let texture_path = path.with_file_name(authored.names[0].to_string()?);
            let material = Pal3ActorMaterialDef::create(&texture_path.to_string_lossy(), |name| {
                vfs.open(name).ok()
            });
            let (diffuse, ambient, emissive) = authored.lighting_colors();
            let mut params = *material.params();
            params.custom_diffuse = diffuse;
            params.tint[3] = diffuse[3];
            params.ambient = ambient;
            params.emissive = emissive;
            params.light_sample_point = light_sample;
            frames.push(create_geometry_frames(
                model,
                mesh_index,
                &material.with_params(params),
            ));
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
                path.display()
            ),
        }
    }
    if let Some(bounds) = bounds {
        animated_mesh.set_model_bounds(bounds);
    }
    animated_mesh.set_morph_targets(morph_targets, hold_time);
    animated_mesh.set_animation_events(events);
    // gbVisNode's eight-slot ring leaves one slot empty and rejects new overflow.
    animated_mesh.set_animation_event_capacity(7);

    Ok(ComRc::from_object(animated_mesh))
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

#[cfg(test)]
#[path = "role_controller_tests.rs"]
pub(crate) mod actor_animation_tests;
