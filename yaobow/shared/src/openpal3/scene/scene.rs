use super::{
    adventure_jump::{
        JumpFlight, capped_target, landing_fallback, pick_steering_layer, pick_world,
    },
    collision::OrientedBox,
    cvd_entity,
    mechanism::{
        ActionPhase, Activation, ApproachInteraction, ChestPhase, ChestReward, Mechanism,
        SwitchInteraction, SwitchPhase, TransportPhase,
    },
    script_footprint::{ScriptPathBox, script_box_size},
    script_movement::{
        ScriptFollowPath, ScriptFollowPlanner, ScriptMotionMode, ScriptMotionPose, ScriptStraight,
        ScriptStraightMotion, ScriptVelocity, integrate_capped_step,
    },
    script_object_queue::{ScriptObjectEvent, ScriptObjectQueue, ScriptObjectTask},
    script_path::{
        ScriptInitialLayer, ScriptInitialNavigation, ScriptLoadedModel, ScriptMutableNavigation,
        ScriptPathCell, ScriptPathObject, ScriptSavedRecord, script_line_visible,
        script_polygon_contains,
    },
    script_route::ScriptRoute,
};
use crate::openpal3::asset_manager::AssetManager;
use crate::openpal3::comdef::IRoleController;
use crate::openpal3::loaders::nav_loader::{NavFile, NavMapPoint};
use crate::openpal3::loaders::scn_loader::{ScnFile, ScnNode};
use crate::openpal3::scene::{
    EncounterRoleOwner, MonsterAiConfig, MonsterAiState, RoleAnimationRepeatMode, RoleController,
    RoleState,
};
use crate::openpal3::states::persistent_state::PersistentState;
use crate::openpal3::{coin_throw, combat::target_picking::PickRay};
use crosscom::ComRc;
use radiance::comdef::{
    IAnimatedMeshComponent, IComponent, IComponentImpl, IEntity, IEntityExt, IScene, ISceneExt,
    IStaticMeshComponent,
};
use radiance::components::mesh::{AnimatedMeshComponent, MorphAnimationState, StaticMeshComponent};
use radiance::math::Vec3;
use radiance::scene::CoreEntity;
use std::cell::{Cell, OnceCell, RefCell};
use std::collections::{BTreeMap, HashSet};
use std::rc::Rc;
use std::time::{Duration, Instant};

pub struct ScnScene {
    scene: ComRc<IScene>,
    adventure_camera: RefCell<Option<super::adventure_camera::AdventureCamera>>,
    ground_controlled_player: RefCell<Option<ComRc<IEntity>>>,
    asset_mgr: Rc<AssetManager>,
    cpk_name: String,
    scn_name: String,
    scn_file: ScnFile,
    nav: Rc<Nav>,
    nav_triggers: RefCell<Vec<SceNavTrigger>>,
    last_nav_trigger: Cell<Option<usize>>,
    aabb_triggers: RefCell<Vec<SceAabbTrigger>>,
    item_triggers: RefCell<Vec<SceItemTrigger>>,
    ladder_triggers: RefCell<Vec<LadderTrigger>>,
    climb: RefCell<Option<LadderClimb>>,
    jump: RefCell<Option<AdventureJump>>,
    carry: RefCell<Option<CarryPlatform>>,
    underweight_plate: Cell<Option<u16>>,
    pal3a_ground_contact: Cell<Option<u16>>,
    field_barriers: RefCell<BTreeMap<usize, FieldBarrierAction>>,
    mechanisms: RefCell<Vec<Mechanism>>,
    mechanism_procs: RefCell<Vec<u32>>,
    pickup_rewards: RefCell<Vec<(i32, i32)>>,
    chest_rewards: RefCell<Vec<ChestReward>>,
    chest_reactions: RefCell<Vec<ChestReaction>>,
    broken_chest_models: RefCell<HashSet<u16>>,
    mechanism_script_running: Cell<bool>,
    role_overlap_waiting: Cell<bool>,
    mechanism_player: RefCell<Option<(ComRc<IEntity>, usize)>>,
    party_count: Cell<usize>,
    mechanism_notices: RefCell<Vec<String>>,
    mechanism_sounds: RefCell<Vec<String>>,
    ambient_sounds: RefCell<Option<Vec<AmbientSound>>>,
    hazard_bounds: RefCell<BTreeMap<u16, (Vec3, Vec3)>>,
    loading_cursor: Cell<Option<usize>>,
    script_object_models: RefCell<Vec<Option<ScriptLoadedModel>>>,
    script_object_queues: RefCell<Vec<ScriptObjectQueue>>,
    script_object_positions: RefCell<BTreeMap<u16, Vec3>>,
    type37_global_switch: Cell<Option<bool>>,
    script_initial_navigation: OnceCell<Result<ScriptInitialNavigation, String>>,
    script_mutable_navigation: Rc<RefCell<Option<ScriptMutableNavigation>>>,
    source_role_entities: RefCell<Vec<Option<ComRc<IEntity>>>>,
    bee: OnceCell<Option<RefCell<super::bee::BeeGuide>>>,
    mouse: OnceCell<Option<RefCell<super::treasure_mouse::TreasureMouse>>>,
    paper_spirits: RefCell<[Option<PaperSpirit>; 3]>,
    #[cfg(not(vita))]
    emitters: RefCell<super::scene_emitters::SceneEmitters>,
    #[cfg(not(vita))]
    sky_effects: RefCell<super::sky_effect::SceneSkyEffects>,
}

struct PaperSpirit {
    entity: ComRc<IEntity>,
    animation: ComRc<IAnimatedMeshComponent>,
    high: bool,
}

struct AmbientSound {
    slot: usize,
    position: Vec3,
    interval: f32,
    elapsed: f32,
    started_loop: bool,
    source: Box<dyn radiance::audio::AudioMemorySource>,
}

impl AmbientSound {
    const NEAR: f32 = 70.;
    const FAR: f32 = 1500.;

    fn advance(&mut self, delta: f32, listener: Vec3, active: bool) {
        use radiance::audio::AudioSourceState;
        if self.source.state() == AudioSourceState::Playing {
            self.source.update();
            return;
        }
        if !active {
            return;
        }
        let looping = self.interval <= 0.;
        if looping && self.started_loop {
            return;
        }
        if !looping {
            self.elapsed += delta;
            if self.elapsed <= self.interval {
                return;
            }
        }
        let offset = Vec3::sub(&self.position, &listener);
        if Vec3::dot(&offset, &offset) <= Self::FAR * Self::FAR {
            self.source.restart_with_looping(looping);
            if self.source.state() == AudioSourceState::Playing {
                self.started_loop = looping;
                self.elapsed = 0.;
            }
        }
    }
}

impl PaperSpirit {
    fn place(&self, mut position: Vec3, yaw: f32) {
        position.y += if self.high { 6. } else { -6. };
        self.entity
            .transform()
            .borrow_mut()
            .clear_rotation()
            .set_position(&position)
            .rotate_axis_angle_local(&Vec3::UP, std::f32::consts::PI - yaw.to_radians());
        self.animation
            .inner::<AnimatedMeshComponent>()
            .set_playback_paused(false);
    }
}

const PAPER_SPIRIT_MODELS: [&str; 3] = ["110", "108", "109"];

enum PickupWalk {
    Moving,
    Arrived,
    Blocked,
}

enum FieldBarrierAction {
    Approach(ComRc<IEntity>, Vec3),
    Strike(ComRc<IEntity>),
    Breaking,
}

const NPC_INTERACTION_REACH: f32 = 12. * 5.;

pub(crate) enum WorldInteraction {
    Procedure(u32),
    NpcProcedure(u32),
    Npc(ComRc<IEntity>, Option<u32>),
    ConsumedNpc,
    Mechanism,
    CoinThrow(Vec3),
}

pub(crate) enum FieldPointerTarget {
    Ground(Option<Vec3>),
    Jump,
    Npc(WorldInteraction),
    Object(u16),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FieldPointerCursor {
    Arrow,
    Npc,
    Object,
    Jump,
}

pub(crate) struct FieldPointer {
    pub(crate) hover_steering: Option<Vec3>,
    // An NPC without an icon request leaves the current cursor slot unchanged.
    pub(crate) cursor: Option<FieldPointerCursor>,
    pub(crate) target: FieldPointerTarget,
}

pub(crate) struct NpcInteraction {
    pub(crate) leader: ComRc<IEntity>,
    pub(crate) target: ComRc<IEntity>,
    pub(crate) procedure: Option<u32>,
    saved_facing: Option<super::role_controller::NpcFacingState>,
    approach: Vec<Vec3>,
}

pub(crate) enum NpcApproach {
    Moving,
    Ready,
    Blocked,
}

impl NpcInteraction {
    pub(crate) fn finish(mut self, restore: bool) {
        self.release_facing(restore);
    }

    fn release_facing(&mut self, restore: bool) {
        if let Some(saved) = self.saved_facing.take()
            && let Some(owner) = RoleController::get_role_controller(self.target.clone())
        {
            owner
                .inner::<RoleController>()
                .finish_npc_facing(saved, restore);
        }
    }
}

impl Drop for NpcInteraction {
    fn drop(&mut self) {
        self.release_facing(false);
    }
}

enum FloorSwitchEvent {
    Dispatch,
    Release,
}

ComObject_ScnSceneComponent!(super::ScnScene);

impl IComponentImpl for ScnScene {
    fn on_loading(&self) {
        if self.loading_cursor.get().is_none() {
            self.load_objects();
            self.load_roles();
        }
    }

    fn on_unloading(&self) {
        if let Some(sounds) = self.ambient_sounds.take() {
            for mut sound in sounds {
                sound.source.stop();
            }
        }
        #[cfg(not(vita))]
        {
            self.emitters.take();
            self.sky_effects.take();
        }
        self.source_role_entities.borrow_mut().fill(None);
        self.paper_spirits.take();
        self.adventure_camera.borrow_mut().take();
        self.clear_ground_control();
        self.climb.borrow_mut().take();
        self.jump.borrow_mut().take();
        self.carry.borrow_mut().take();
        self.last_nav_trigger.set(None);
        self.underweight_plate.set(None);
        self.pal3a_ground_contact.set(None);
        self.role_overlap_waiting.set(false);
        for queue in self.script_object_queues.borrow_mut().iter_mut() {
            queue.clear();
        }
        *self.script_mutable_navigation.borrow_mut() = None;
    }

    fn on_updating(&self, delta_sec: f32) {
        if let Some(sounds) = self.ambient_sounds.borrow_mut().as_mut() {
            let camera = self.scene.camera();
            let listener = camera
                .audio_listener_position()
                .unwrap_or_else(|| camera.transform().position());
            let navigation = self.script_mutable_navigation.borrow();
            for sound in sounds {
                let active = navigation
                    .as_ref()
                    .and_then(|nav| nav.object(sound.slot))
                    .map_or(self.scn_file.nodes[sound.slot].active != 0, |object| {
                        object.predicate.active
                    });
                sound.advance(delta_sec, listener, active);
            }
        }
        if self.asset_mgr.game().is_pal3_family() {
            self.step_role_overlap();
            if self.adventure_camera.borrow().is_some() {
                self.publish_source_attachments(
                    self.source_role_entities.borrow().iter().flatten().cloned(),
                );
            }
        }
    }
}

struct ChestReaction {
    text: String,
    elapsed: f32,
    hold: f32,
    alpha: f32,
}

impl ChestReaction {
    fn advance(&mut self, dt: f32) -> bool {
        self.elapsed += dt;
        // PAL3A 0x4036ce..0x403719 consumes accumulated age on each tick.
        if self.hold > 0. {
            self.hold = (self.hold - self.elapsed).max(0.);
        } else {
            self.alpha = (self.alpha - 36. * self.elapsed).trunc();
        }
        self.alpha > 0.
    }
}

impl ScnScene {
    pub fn new(
        scene: ComRc<IScene>,
        asset_mgr: &Rc<AssetManager>,
        cpk_name: &str,
        scn_name: &str,
        scn_file: ScnFile,
        nav_file: NavFile,
    ) -> Self {
        // PAL3A 42905a and 42922f reserve this kind-49 cutaway for these blocks.
        let floor_cutaway = asset_mgr.game() == crate::GameType::PAL3A
            && ((cpk_name.eq_ignore_ascii_case("m21") && scn_name == "1")
                || (cpk_name.eq_ignore_ascii_case("m05") && scn_name == "3"));
        let mechanisms = if asset_mgr.game().is_pal3_family() {
            scn_file
                .nodes
                .iter()
                .filter(|node| {
                    !matches!(node.node_type, 0 | 27)
                        || ((node.node_type == 0 || floor_cutaway)
                            && scn_file.nodes.iter().any(|target| {
                                target.index == node.linked_object_id && target.node_type == 49
                            }))
                })
                .filter_map(|node| Mechanism::from_node(node, asset_mgr.game()))
                .collect()
        } else {
            vec![]
        };
        let script_object_models = if asset_mgr.game().is_pal3_family() {
            vec![None; scn_file.nodes.len()]
        } else {
            vec![]
        };
        let source_role_entities = if asset_mgr.game().is_pal3_family() {
            vec![None; scn_file.roles.len()]
        } else {
            vec![]
        };
        let script_mutable_navigation = Rc::new(RefCell::new(None));
        let mut nav = Nav::new(nav_file, asset_mgr.game().is_pal3_family());
        if scn_file.nodes.iter().any(|node| {
            matches!(
                (asset_mgr.game(), node.node_type),
                (crate::GameType::PAL3, ScnNodeTypes::CARRY_PLATFORM)
                    | (crate::GameType::PAL3A, 49)
            )
        }) {
            nav.live_floor_navigation = Some(script_mutable_navigation.clone());
        }
        let scene = Self {
            scene,
            adventure_camera: RefCell::new(None),
            ground_controlled_player: RefCell::new(None),
            asset_mgr: asset_mgr.clone(),
            cpk_name: cpk_name.to_string(),
            scn_name: scn_name.to_string(),
            scn_file,
            nav: Rc::new(nav),
            nav_triggers: RefCell::new(vec![]),
            last_nav_trigger: Cell::new(None),
            aabb_triggers: RefCell::new(vec![]),
            item_triggers: RefCell::new(vec![]),
            ladder_triggers: RefCell::new(vec![]),
            climb: RefCell::new(None),
            jump: RefCell::new(None),
            carry: RefCell::new(None),
            underweight_plate: Cell::new(None),
            pal3a_ground_contact: Cell::new(None),
            mechanisms: RefCell::new(mechanisms),
            mechanism_procs: RefCell::new(vec![]),
            pickup_rewards: RefCell::new(vec![]),
            chest_rewards: RefCell::new(vec![]),
            chest_reactions: RefCell::new(vec![]),
            broken_chest_models: RefCell::new(HashSet::new()),
            mechanism_script_running: Cell::new(false),
            role_overlap_waiting: Cell::new(false),
            mechanism_player: RefCell::new(None),
            party_count: Cell::new(1),
            mechanism_notices: RefCell::new(vec![]),
            mechanism_sounds: RefCell::new(vec![]),
            ambient_sounds: RefCell::new(None),
            hazard_bounds: RefCell::new(BTreeMap::new()),
            loading_cursor: Cell::new(None),
            script_object_positions: RefCell::new(BTreeMap::new()),
            script_object_queues: RefCell::new(
                (0..script_object_models.len())
                    .map(|_| ScriptObjectQueue::default())
                    .collect(),
            ),
            script_object_models: RefCell::new(script_object_models),
            field_barriers: RefCell::default(),
            type37_global_switch: Cell::new(None),
            script_initial_navigation: OnceCell::new(),
            script_mutable_navigation,
            source_role_entities: RefCell::new(source_role_entities),
            bee: OnceCell::new(),
            mouse: OnceCell::new(),
            paper_spirits: RefCell::default(),
            #[cfg(not(vita))]
            emitters: RefCell::default(),
            #[cfg(not(vita))]
            sky_effects: RefCell::default(),
        };
        scene.initialize_script_groups();
        scene
    }

    #[cfg(not(vita))]
    pub(crate) fn queue_round_effect(&self, position: Vec3, effect: i32) {
        self.emitters
            .borrow_mut()
            .register_round_effect(position, effect);
    }

    #[cfg(not(vita))]
    pub(crate) fn queue_scene_effect(&self, position: Vec3, effect: i32) {
        self.emitters.borrow_mut().register_once(position, effect);
    }

    #[cfg(not(vita))]
    pub(crate) fn preload_scene_effect(&self, effect: i32) {
        self.emitters.borrow_mut().preload(effect);
    }

    #[cfg(not(vita))]
    pub(crate) fn clear_round_effects(&self) {
        self.emitters.borrow_mut().clear_round_effects(&self.scene);
    }

    #[cfg(not(vita))]
    pub(crate) fn add_sky_effect(
        &self,
        name: &str,
        spec: super::SkyEffectSpec,
    ) -> anyhow::Result<()> {
        self.sky_effects
            .borrow_mut()
            .add(&self.asset_mgr, &self.scene, name, spec)
    }

    #[cfg(not(vita))]
    pub(crate) fn set_protagonist_smoke(&self, enabled: bool) -> std::io::Result<()> {
        self.emitters
            .borrow_mut()
            .set_protagonist_smoke(&self.asset_mgr, enabled)
    }

    #[cfg(all(test, not(vita)))]
    pub(super) fn advance_scene_emitters_for_test(&self, delta: f32) {
        assert!(
            self.emitters
                .borrow_mut()
                .update(&self.asset_mgr, &self.scene, delta)
                .is_empty()
        );
    }

    #[cfg(not(vita))]
    pub(crate) fn update_scene_emitters(
        &self,
        delta: f32,
        state: &mut crate::openpal3::states::global_state::GlobalState,
    ) {
        self.sky_effects.borrow_mut().update(delta);
        {
            let persistent = state.persistent_state();
            let position = self
                .get_role_entity(persistent.role_controlled())
                .map(|entity| entity.transform().borrow().position());
            let mut emitters = self.emitters.borrow_mut();
            emitters.update_water_magic(
                &self.asset_mgr,
                &self.scene,
                persistent.water_magic(),
                position,
            );
            emitters.advance_protagonist_smoke(delta, persistent.role_controlled());
        }
        let cues = self
            .emitters
            .borrow_mut()
            .update(&self.asset_mgr, &self.scene, delta);
        for cue in cues {
            if let Err(error) = cue.play(state) {
                log::warn!("Cannot play scene effect sound: {error}");
            }
        }
    }

    #[cfg(not(vita))]
    pub(crate) fn submit_scene_emitters(
        &self,
        engine: &mut dyn radiance::rendering::RenderingEngine,
        controlled_role: i32,
    ) {
        let mut emitters = self.emitters.borrow_mut();
        if let Err(error) = emitters.submit(&self.scene, engine) {
            log::debug!("Cannot submit scene effects: {error}");
        }
        if let Err(error) =
            emitters.submit_protagonist_smoke(&self.scene, engine, controlled_role, || {
                self.get_role_entity(0)
            })
        {
            log::debug!("Cannot submit protagonist smoke: {error}");
        }
    }

    fn initialize_script_groups(&self) {
        if self.nav.native
            && self.asset_mgr.game() == crate::GameType::PAL3
            && self.name().eq_ignore_ascii_case("m09")
            && self.scn_file.nodes.iter().any(|node| {
                node.node_type as u8 == 31
                    && node.name != "+3"
                    && (node.nav_layer as u8 as usize) < self.nav.layer_count()
            })
        {
            self.set_script_group_passable(2, false);
        }
    }

    pub(crate) fn defer_loading(&self) {
        self.loading_cursor.set(Some(0));
    }

    pub(crate) fn advance_loading(&self) -> f32 {
        let mut cursor = self
            .loading_cursor
            .get()
            .expect("scene loading not deferred");
        let objects_end = 2 + self.scn_file.nodes.len();
        let total = objects_end + 6 + self.scn_file.roles.len();
        let progress_at = |cursor: usize| {
            if cursor == 0 {
                0.
            } else if cursor == total {
                1.
            } else if cursor < objects_end {
                // The main POL is the native 0..80% phase. Placed objects and
                // trigger setup occupy 80..85%; actors occupy the final 15%.
                0.8 + 0.05 * (cursor - 1) as f32 / (1 + self.scn_file.nodes.len()) as f32
            } else {
                0.85 + 0.15 * (cursor - objects_end) as f32 / (6 + self.scn_file.roles.len()) as f32
            }
        };
        // Every texture/mesh created in this loading slice goes through one
        // batched upload command buffer instead of one `vkQueueSubmit` +
        // `vkQueueWaitIdle` per upload. A scene load uploads hundreds of
        // textures/models back-to-back; without batching that floods the OHOS
        // GPU driver's command/synchronisation resource pool (HM_GPU:
        // "cannot get cq entries" / "Alloc kva semaddr failed"), after which
        // the driver's shader compiler can crash (SIGSEGV in
        // libbishenggpucompiler) on the next pipeline creation.
        let factory = self.asset_mgr.component_factory();
        let batch = match radiance::rendering::UploadBatchGuard::try_new(&factory) {
            Ok(batch) => batch,
            Err(error) => {
                log::warn!("begin PAL3 scene upload: {error}");
                return progress_at(cursor).min(1. - f32::EPSILON);
            }
        };
        let start = Instant::now();
        // Native progress callbacks present at most once per 50ms. Yield at
        // those intervals and at phase boundaries, never to fill an animation.
        let boundary = if cursor == 0 {
            1
        } else if cursor < objects_end {
            objects_end
        } else {
            total
        };
        while cursor < boundary {
            let entity = if cursor == 0 {
                self.load_ground()
            } else if cursor == 1 {
                self.load_background()
            } else if cursor < objects_end {
                self.load_object(cursor - 2, &self.scn_file.nodes[cursor - 2])
            } else if cursor < objects_end + 6 {
                Some(self.load_player((cursor - objects_end) as i32))
            } else {
                self.load_role(cursor - objects_end - 6)
            };
            if let Some(entity) = entity {
                self.scene.add_entity(entity);
            }
            cursor += 1;
            if cursor == objects_end {
                self.finish_script_initial_navigation();
            }
            if start.elapsed() >= Duration::from_millis(50) {
                break;
            }
        }
        self.loading_cursor.set(Some(cursor));
        if let Err(error) = batch.finish() {
            log::warn!("finish PAL3 scene upload: {error}");
            return progress_at(cursor).min(1. - f32::EPSILON);
        }
        progress_at(cursor)
    }

    pub(crate) fn bind_role_presence(&self, state: &mut PersistentState) {
        if self.nav.native {
            let entities = self.source_role_entities.borrow();
            state.bind_scene_role_presence(
                entities
                    .iter()
                    .map(|entity| {
                        let controller = RoleController::get_role_controller(entity.clone()?)?;
                        Some(controller.inner::<RoleController>().presence_handle())
                    })
                    .collect(),
            );
            state.bind_scene_role_states(
                entities
                    .iter()
                    .map(|entity| {
                        let controller = RoleController::get_role_controller(entity.clone()?)?;
                        Some(
                            crate::openpal3::states::persistent_state::SceneRoleStateBinding::Live(
                                controller,
                            ),
                        )
                    })
                    .collect(),
            );
        }
    }

    /// File checkpoints restore current-scene role state before entry scripts,
    /// never on ordinary reentry (`0x41bca0`).
    pub(crate) fn restore_role_presence(&self, state: &PersistentState) -> anyhow::Result<()> {
        let saved_presence = state.scene_role_presence();
        let saved_states = state.scene_role_states();
        if saved_presence.is_none() && saved_states.is_none() {
            return Ok(());
        }
        let entities = self.source_role_entities.borrow();
        if let Some(saved) = saved_presence {
            anyhow::ensure!(
                self.nav.native && saved.len() == entities.len(),
                "Saved role-presence source count does not match the loaded scene"
            );
        }
        if let Some(saved) = saved_states.as_ref() {
            anyhow::ensure!(
                self.nav.native && saved.len() == entities.len(),
                "Saved role-state source count does not match the loaded scene"
            );
        }
        if let Some(saved) = saved_states {
            let nav = self.script_mutable_navigation().ok();
            for (ordinal, (entity, saved_role)) in entities.iter().zip(saved).enumerate() {
                if let (Some(entity), Some(mut saved_role)) = (entity, saved_role)
                    && let Some(controller) = RoleController::get_role_controller(entity.clone())
                {
                    let role = controller.inner::<RoleController>();
                    if saved_role.presence != 0
                        && role.monster_roam.get().is_some()
                        && let Some(nav) = nav.as_deref()
                    {
                        let walkable = |state: &super::SavedSceneRole| {
                            let [x, y, z] = state.position;
                            self.monster_walkable(
                                usize::from(state.layer),
                                &Vec3::new(x, y, z),
                                Some(nav),
                            )
                        };
                        let spawn = role.capture_native_role_state();
                        // Older saves can contain positions the native movement gate rejects.
                        // Restore the authored spawn instead of moving through blocked cells.
                        if !walkable(&saved_role) && walkable(&spawn) {
                            log::warn!(
                                "Restoring blocked roaming monster {ordinal} at its spawn in {}/{}",
                                self.name(),
                                self.sub_name()
                            );
                            saved_role.position = spawn.position;
                            saved_role.layer = spawn.layer;
                        }
                    }
                    role.restore_native_role_state(&saved_role);
                }
            }
        } else if let Some(saved) = saved_presence {
            for (entity, presence) in entities.iter().zip(saved) {
                if let (Some(entity), Some(presence)) = (entity, presence) {
                    if let Some(controller) = RoleController::get_role_controller(entity.clone()) {
                        controller
                            .inner::<RoleController>()
                            .set_native_presence(u32::from(presence.get() as u8));
                    }
                }
            }
        }
        Ok(())
    }

    pub(crate) fn snapshot_monster_presence(&self, state: &mut PersistentState) {
        if !self.asset_mgr.game().is_pal3_family() {
            return;
        }
        let entities = self.source_role_entities.borrow();
        let records = self
            .scn_file
            .roles
            .iter()
            .zip(entities.iter())
            .filter(|(role, _)| role.saves_monster_presence())
            .filter_map(|(role, entity)| {
                let controller = RoleController::get_role_controller(entity.clone()?)?;
                Some((
                    role.index,
                    controller.inner::<RoleController>().presence() as u8,
                ))
            })
            .collect();
        state.set_scene_monster_presence(self.name(), self.sub_name(), records);
    }

    pub(crate) fn restore_monster_presence(&self, state: &PersistentState) {
        if !self.asset_mgr.game().is_pal3_family() {
            return;
        }
        let entities = self.source_role_entities.borrow();
        for &(id, presence) in state.scene_monster_presence(self.name(), self.sub_name()) {
            let Some(slot) = self.scn_file.roles.iter().position(|role| role.index == id) else {
                continue;
            };
            if let Some(controller) = entities
                .get(slot)
                .and_then(|entity| RoleController::get_role_controller(entity.clone()?))
            {
                controller
                    .inner::<RoleController>()
                    .set_native_presence(u32::from(presence));
            }
        }
    }

    pub fn snapshot_mechanisms(&self, state: &mut PersistentState) {
        state.set_mechanism_states(
            self.name(),
            self.sub_name(),
            self.mechanisms
                .borrow()
                .iter()
                .map(|m| {
                    let mut saved = m.saved_state();
                    if self.asset_mgr.game() == crate::GameType::PAL3A {
                        saved.pal3a_saved_object_status = m.saved_pal3a_object_status();
                    }
                    (m.id, saved)
                })
                .collect(),
        );
        state.set_object_visibility(
            self.name(),
            self.sub_name(),
            self.scn_file
                .nodes
                .iter()
                .filter_map(|node| {
                    self.get_root_object(node.index as i32)
                        .map(|entity| (node.index, entity.visible()))
                })
                .collect(),
        );
        if self.asset_mgr.game().is_pal3_family() && self.persists_script_object_moves() {
            state.set_script_object_positions(
                self.name(),
                self.sub_name(),
                self.script_object_positions
                    .borrow()
                    .iter()
                    .map(|(&id, &pos)| (id, pos))
                    .collect(),
            );
        }
        if self.asset_mgr.game() == crate::GameType::PAL3
            && self.nav.live_floor_navigation.is_some()
            && self.carry.borrow().is_none()
            && let Ok(nav) = self.script_mutable_navigation()
        {
            let layers = self
                .scn_file
                .nodes
                .iter()
                .enumerate()
                .filter(|(_, node)| node.node_type == ScnNodeTypes::CARRY_PLATFORM)
                .filter_map(|(slot, node)| {
                    let layer = nav.object(slot)?.layer as u16;
                    (layer != node.nav_layer).then_some((node.index, layer))
                })
                .collect();
            state.set_carry_platform_layers(self.name(), self.sub_name(), layers);
        }
        if let Some(enabled) = self.type37_global_switch.get() {
            state.set_type37_global_switch(Some(enabled));
        }
    }

    pub fn restore_mechanisms(&self, state: &PersistentState) {
        self.restore_mechanisms_excluding(state, &[]);
    }

    pub(crate) fn restore_mechanisms_excluding(&self, state: &PersistentState, excluded: &[i32]) {
        self.carry.take();
        self.field_barriers.borrow_mut().clear();
        self.underweight_plate.set(None);
        self.pal3a_ground_contact.set(None);
        self.mechanism_procs.borrow_mut().clear();
        self.pickup_rewards.borrow_mut().clear();
        self.chest_rewards.borrow_mut().clear();
        self.broken_chest_models.borrow_mut().clear();
        self.mechanism_notices.borrow_mut().clear();
        self.chest_reactions.borrow_mut().clear();
        self.mechanism_sounds.borrow_mut().clear();
        self.nav.enabled_groups.borrow_mut().clear();
        self.nav.reset_script_clearances();
        self.nav.floors.borrow_mut().clear();
        let prev_global_switch = self.type37_global_switch.get();
        if let Some(enabled) = state.type37_global_switch() {
            self.type37_global_switch.set(Some(enabled));
        }
        for queue in self.script_object_queues.borrow_mut().iter_mut() {
            queue.clear();
        }
        for id in self.script_object_positions.take().into_keys() {
            if let Some(node) = self.scn_file.nodes.iter().find(|node| node.index == id)
                && let Some(entity) = self.get_root_object(i32::from(id))
            {
                entity.transform().borrow_mut().set_position(&node.position);
            }
        }
        if let Some(Ok(initial)) = self.script_initial_navigation.get() {
            let mut mutable = self.script_mutable_navigation.borrow_mut();
            if mutable.is_some() {
                *mutable = Some(initial.to_mutable());
            }
        }
        self.initialize_script_groups();
        let saved = state.mechanism_states(self.name(), self.sub_name());
        let mut restored_activity: Vec<(u16, bool)> = Vec::new();
        let mut restored_pass_states: Vec<(u16, bool)> = Vec::new();
        let mut restored_global_switches: Vec<u8> = Vec::new();
        let mut restored_poses: Vec<(u16, Vec3, f32, Vec3, f32)> = Vec::new();
        for mechanism in self.mechanisms.borrow_mut().iter_mut() {
            if excluded.contains(&i32::from(mechanism.id)) {
                self.apply_mechanism_pose(mechanism, mechanism.pose_at_end());
                continue;
            } else if let Some(state) = saved.and_then(|s| s.get(&mechanism.id)) {
                mechanism.restore(state, self.asset_mgr.game());
                restored_activity.push((mechanism.id, mechanism.active));
                if let Some(pass_state) = mechanism.state.switch_pass_state {
                    restored_pass_states.push((mechanism.id, pass_state));
                }
                if mechanism.kind == 22 {
                    restored_pass_states.push((mechanism.id, mechanism.state.raised));
                } else if mechanism.kind == 19 {
                    restored_pass_states.push((mechanism.id, mechanism.pose_at_end()));
                } else if matches!(mechanism.kind, 5 | 7 | 8 | 33 | 34) {
                    if let (Some(node), Some((new_pos, new_yaw))) = (
                        self.scn_file.nodes.iter().find(|n| n.index == mechanism.id),
                        self.mechanism_script_pose(mechanism),
                    ) {
                        if Vec3::sub(&new_pos, &node.position).norm2() > f32::EPSILON
                            || (new_yaw - node.rotation).abs() > f32::EPSILON
                        {
                            restored_poses.push((
                                mechanism.id,
                                node.position,
                                node.rotation,
                                new_pos,
                                new_yaw,
                            ));
                        }
                    }
                } else if mechanism.kind == 23
                    && self
                        .scn_file
                        .nodes
                        .iter()
                        .any(|n| n.index == mechanism.id && n.ladder_nav_coord2.0 == 1)
                {
                    restored_global_switches.push(mechanism.state.switched);
                }
            } else if mechanism.kind == 22 {
                if let Some(node) = self.scn_file.nodes.iter().find(|n| n.index == mechanism.id) {
                    let link = &node.b14a;
                    if link.len() >= 33 && link[0] != 0 && link[32] != 255 {
                        let end = link[..32].iter().position(|b| *b == 0).unwrap_or(32);
                        let sub_scene = String::from_utf8_lossy(&link[..end]);
                        if state
                            .mechanism_states(self.name(), &sub_scene)
                            .and_then(|states| states.get(&(link[32] as u16)))
                            .is_some_and(|s| s.switched != 0)
                        {
                            mechanism.restore_raised();
                            restored_activity.push((mechanism.id, mechanism.active));
                            restored_pass_states.push((mechanism.id, mechanism.state.raised));
                        }
                    }
                }
            }
            if mechanism.kind == 31
                && !mechanism.active
                && self.asset_mgr.game() == crate::GameType::PAL3
                && self.name().eq_ignore_ascii_case("m09")
            {
                self.nav.enabled_groups.borrow_mut().insert(2);
                self.set_script_group_passable(2, true);
            }
            self.apply_mechanism_pose(mechanism, mechanism.pose_at_end());
        }
        for (id, active) in restored_activity {
            self.sync_script_navigation_activity(id, active);
        }
        for (id, pass_state) in restored_pass_states {
            self.sync_script_navigation_pass_state(id, pass_state);
        }
        for (id, old_pos, old_yaw, new_pos, new_yaw) in restored_poses {
            self.sync_script_navigation_pose(id, old_pos, old_yaw, new_pos, new_yaw);
        }
        if restored_global_switches.is_empty() {
            if let Some(enabled) = state.type37_global_switch() {
                if prev_global_switch != Some(enabled) {
                    self.apply_live_type23_global_switch(u8::from(!enabled));
                }
            }
        } else {
            for switched in restored_global_switches {
                self.apply_live_type23_global_switch(switched);
            }
        }
        if let Some(visibility) = state.object_visibility(self.name(), self.sub_name()) {
            for (&id, &visible) in visibility {
                if excluded.contains(&i32::from(id)) {
                    continue;
                }
                self.set_mechanism_active(id, visible);
                if !visible
                    && self.asset_mgr.game() == crate::GameType::PAL3
                    && let Some((slot, _)) =
                        self.scn_file.nodes.iter().enumerate().find(|(_, node)| {
                            node.index == id && node.node_type == ScnNodeTypes::FIELD_BARRIER
                        })
                {
                    self.clear_field_barrier(slot);
                }
                if let Some(entity) = self.get_root_object(id as i32) {
                    entity.set_visible(visible);
                }
            }
        }
        if self.asset_mgr.game() == crate::GameType::PAL3
            && self.name().eq_ignore_ascii_case("q02")
            && self.sub_name().eq_ignore_ascii_case("n05")
            && let Some(slot) = self
                .scn_file
                .nodes
                .iter()
                .position(|node| node.node_type == ScnNodeTypes::COIN_THROW)
            && let Some(active) = if state.coin_throw_total() >= coin_throw::REWARD_TOTAL {
                Some(false)
            } else {
                state
                    .get_global(coin_throw::G_BINHUA)
                    .map(|value| value as u8 != 0)
            }
            && let Err(error) = self.set_script_object_active(slot, active)
        {
            log::warn!("Cannot initialize PAL3 Q02/N05 coin throw: {error:#}");
        }
        if self.asset_mgr.game().is_pal3_family()
            && self.persists_script_object_moves()
            && let Some(positions) = state.script_object_positions(self.name(), self.sub_name())
        {
            // PAL3 42bdf4 / PAL3A 42fada apply the saved position after kind-specific restoration.
            for node in &self.scn_file.nodes {
                if !excluded.contains(&i32::from(node.index))
                    && let Some(&position) = positions.get(&node.index)
                {
                    self.publish_script_object_position(node.index, position);
                }
            }
        }
        if self.asset_mgr.game() == crate::GameType::PAL3
            && self.nav.live_floor_navigation.is_some()
            && let Some(layers) = state.carry_platform_layers(self.name(), self.sub_name())
        {
            for (slot, node) in self.scn_file.nodes.iter().enumerate() {
                if node.node_type == ScnNodeTypes::CARRY_PLATFORM
                    && !excluded.contains(&i32::from(node.index))
                    && let Some(&layer) = layers.get(&node.index)
                    && let Err(error) = self.restore_carry_platform_layer(slot, node, layer)
                {
                    log::warn!("PAL3 carry platform {} restore: {error:#}", node.index);
                }
            }
        }
        self.sync_platform_objects();
    }

    fn restore_carry_platform_layer(
        &self,
        slot: usize,
        node: &ScnNode,
        layer: u16,
    ) -> anyhow::Result<()> {
        let (model_height, predicate) = {
            let nav = self.script_mutable_navigation()?;
            let object = nav
                .object(slot)
                .ok_or_else(|| anyhow::anyhow!("Missing live carry platform"))?;
            let model = object
                .model_box
                .as_ref()
                .ok_or_else(|| anyhow::anyhow!("Missing carry platform model box"))?;
            (model.size.y, object.predicate)
        };
        let mut restored = node.clone();
        restored.nav_layer = layer;
        let mut plan = super::ScriptPathLayerRestoration::new(
            node,
            &restored,
            super::ScriptPathRestorePose {
                position: node.position,
                yaw: node.rotation,
            },
            model_height,
            |layer, cell| {
                let landing = self
                    .nav
                    .role_grid_position(layer, cell)
                    .ok_or_else(|| anyhow::anyhow!("Missing carry platform landing layer"))?;
                Ok(self.nav.role_ground_height(layer, &landing))
            },
        )?;
        plan.object = predicate;
        self.script_mutable_navigation_mut()?
            .apply_layer_restoration(slot, node, &plan)?;
        self.publish_script_object_position(node.index, plan.final_position);
        Ok(())
    }

    fn apply_mechanism_pose(&self, mechanism: &Mechanism, end: bool) {
        if mechanism
            .state
            .chest
            .as_ref()
            .is_some_and(|c| c.attempts >= 3)
            && self.broken_chest_models.borrow_mut().insert(mechanism.id)
        {
            self.replace_broken_chest(mechanism);
        }
        if mechanism.kind == 31
            && self.asset_mgr.game() == crate::GameType::PAL3
            && self.name().eq_ignore_ascii_case("m09")
            && mechanism.state.native.as_ref().is_some_and(|s| s.completed)
        {
            self.nav.enabled_groups.borrow_mut().insert(2);
        }
        if let Some(entity) = self.get_root_object(mechanism.id as i32) {
            if matches!(mechanism.kind, 24 | 41) {
                entity.set_visible(mechanism.active && !mechanism.pickup_claimed());
                if mechanism.kind == 41 {
                    cvd_entity::set_animation_time(
                        &entity,
                        mechanism.state.animation_time.unwrap_or(0.),
                    );
                }
            } else if let Some(chest) = &mechanism.state.chest {
                let time = match chest.phase {
                    ChestPhase::Opening { elapsed, .. } => elapsed,
                    ChestPhase::Opened => cvd_entity::animation_duration(&entity),
                    _ => 0.,
                };
                cvd_entity::set_animation_time(&entity, time);
            } else if mechanism.kind == 17 {
                let time = mechanism.animation_time().unwrap_or_else(|| {
                    if mechanism.state.switched != 0 {
                        cvd_entity::animation_duration(&entity)
                    } else {
                        0.
                    }
                });
                cvd_entity::set_animation_time(&entity, time);
            } else if mechanism.kind == 5 {
                if let (Some(path), Some(state)) = (mechanism.path(), mechanism.transport()) {
                    let position = if mechanism.mode() == 1 {
                        state.position
                    } else {
                        path.point(state.distance).0
                    };
                    entity.transform().borrow_mut().set_position(&position);
                    let rotation = self
                        .scn_file
                        .nodes
                        .iter()
                        .find(|n| n.index == mechanism.id)
                        .map(|n| n.rotation)
                        .unwrap_or(0.);
                    self.update_mechanism_floor(mechanism, &entity, rotation);
                }
            } else if let Some(action) = &mechanism.state.action {
                entity
                    .transform()
                    .borrow_mut()
                    .set_position(&action.position);
                let time = mechanism.animation_time().unwrap_or_else(|| {
                    if action.animation_complete {
                        cvd_entity::animation_duration(&entity)
                    } else {
                        0.
                    }
                });
                cvd_entity::set_animation_time(&entity, time);
                if matches!(mechanism.kind, 29 | 33 | 34)
                    || (mechanism.kind == 19 && action.animation_complete)
                {
                    let rotation = self
                        .scn_file
                        .nodes
                        .iter()
                        .find(|n| n.index == mechanism.id)
                        .map(|n| n.rotation)
                        .unwrap_or(0.);
                    self.update_mechanism_floor(mechanism, &entity, rotation);
                    if matches!(mechanism.kind, 29 | 33)
                        && matches!(action.phase, ActionPhase::Moving | ActionPhase::Complete)
                    {
                        if let Some((player, layer)) = self.mechanism_player.borrow().as_ref() {
                            let mut position = player.transform().borrow().position();
                            if self.nav.floor_at(*layer, &position) == Some(mechanism.id) {
                                position.y = mechanism.state.height + 24.;
                                player.transform().borrow_mut().set_position(&position);
                                if let Some(controller) =
                                    RoleController::get_role_controller(player.clone())
                                {
                                    controller
                                        .inner::<RoleController>()
                                        .sync_carried_position(position);
                                }
                            }
                        }
                    }
                }
            } else if let Some(floor) = &mechanism.state.moving_floor {
                let mut position = mechanism.position;
                position.y = mechanism.state.height;
                entity.transform().borrow_mut().set_position(&position);
                if let Some((slot, node)) = self
                    .scn_file
                    .nodes
                    .iter()
                    .enumerate()
                    .find(|(_, node)| node.index == mechanism.id)
                {
                    let mut navigation = self.script_mutable_navigation.borrow_mut();
                    if let Some(nav) = navigation.as_mut() {
                        let republish = nav
                            .object(slot)
                            .is_some_and(|object| object.predicate.pass_state != floor.passable);
                        if republish {
                            let _ = nav.apply_object_event_at_pose(
                                slot,
                                node,
                                position,
                                node.rotation,
                                0.,
                                ScriptObjectEvent::Footprint(1),
                            );
                        }
                        nav.update_moving_floor(slot, floor.phase, position.y, floor.passable);
                        if republish {
                            let _ = nav.apply_object_event_at_pose(
                                slot,
                                node,
                                position,
                                node.rotation,
                                0.,
                                ScriptObjectEvent::Footprint(0),
                            );
                        }
                    }
                }
            } else if let Some(hazard) = &mechanism.state.hazard {
                let rotation = self
                    .scn_file
                    .nodes
                    .iter()
                    .find(|n| n.index == mechanism.id)
                    .map(|n| n.rotation)
                    .unwrap_or(0.);
                let mut position = mechanism.position;
                position.y = mechanism.state.height;
                entity
                    .transform()
                    .borrow_mut()
                    .set_position(&position)
                    .clear_rotation()
                    .rotate_axis_angle_local(&Vec3::UP, rotation.to_radians())
                    .rotate_axis_angle_local(&Vec3::new(0., 0., 1.), hazard.swing.to_radians());
            } else if let Some(native) = &mechanism.state.native {
                let transform = entity.transform();
                let mut transform = transform.borrow_mut();
                let mut position = mechanism.position;
                position.y = mechanism.state.height;
                transform
                    .set_position(&position)
                    .clear_rotation()
                    .rotate_axis_angle_local(&Vec3::UP, native.rotation.to_radians());
                entity.set_visible(native.active);
                drop(transform);
                if mechanism.kind == 7 {
                    self.update_mechanism_floor(mechanism, &entity, native.rotation);
                }
            } else if mechanism.kind == 22 {
                let transform = entity.transform();
                let mut transform = transform.borrow_mut();
                let mut position = transform.position();
                position.y = mechanism.state.height;
                if let Some(script_position) = self
                    .script_object_positions
                    .borrow_mut()
                    .get_mut(&mechanism.id)
                {
                    script_position.y = position.y;
                    position = *script_position;
                }
                transform.set_position(&position);
                drop(transform);
                let rotation = self
                    .scn_file
                    .nodes
                    .iter()
                    .find(|n| n.index == mechanism.id)
                    .map(|n| n.rotation)
                    .unwrap_or(0.);
                self.update_mechanism_floor(mechanism, &entity, rotation);
            } else if mechanism
                .state
                .interaction
                .as_ref()
                .is_none_or(|i| matches!(i.phase, SwitchPhase::Animating))
            {
                let time = mechanism.animation_time().unwrap_or_else(|| {
                    if end {
                        cvd_entity::animation_duration(&entity)
                    } else {
                        0.
                    }
                });
                cvd_entity::set_animation_time(&entity, time);
            }
            if mechanism.kind != 22
                && let Some(position) = self.script_object_positions.borrow().get(&mechanism.id)
            {
                entity.transform().borrow_mut().set_position(position);
            }
        }
    }

    fn update_mechanism_floor(
        &self,
        mechanism: &Mechanism,
        entity: &ComRc<IEntity>,
        rotation: f32,
    ) {
        let mut floors = self.nav.floors.borrow_mut();
        let position = entity.transform().borrow().position();
        if let Some(floor) = floors.get_mut(&mechanism.id) {
            floor.position = position;
            floor.layer = mechanism.layer as usize;
            floor.rotation = rotation.to_radians();
            floor.enabled = mechanism.provides_floor();
        } else if let Some((min, max)) =
            Self::mechanism_bounds(entity).or_else(|| cvd_entity::model_bounds(entity))
        {
            if let Some(block) = self.nav.block_sizes.get(mechanism.layer as usize) {
                let center = Vec3::scalar_mul(0.5, &Vec3::add(&min, &max));
                let size = script_box_size(mechanism.kind as u8, 0, Vec3::sub(&max, &min), *block);
                let half = Vec3::scalar_mul(0.5, &size);
                floors.insert(
                    mechanism.id,
                    MechanismFloor {
                        kind: mechanism.kind,
                        layer: mechanism.layer as usize,
                        position,
                        rotation: rotation.to_radians(),
                        min: Vec3::sub(&center, &half),
                        max: Vec3::add(&center, &half),
                        enabled: mechanism.provides_floor(),
                    },
                );
            }
        }
    }

    fn sync_platform_objects(&self) {
        let mut mechanisms = self.mechanisms.borrow_mut();
        let carried: Vec<_> = mechanisms
            .iter()
            .filter(|m| m.kind == 22)
            .filter_map(|m| {
                let node = self.scn_file.nodes.iter().find(|n| n.index == m.id)?;
                let id = node.ladder_nav_coord2.0 as u16;
                (id != m.id).then_some((id, m.state.height, m.layer))
            })
            .collect();
        for (id, height, layer) in carried {
            if let Some(entity) = self.get_root_object(id as i32) {
                let mut position = entity.transform().borrow().position();
                position.y = height;
                entity.transform().borrow_mut().set_position(&position);
                if let Some(mechanism) = mechanisms.iter_mut().find(|m| m.id == id) {
                    mechanism.layer = layer;
                    mechanism.state.layer = Some(layer);
                }
            }
        }
    }

    fn mechanism_bounds(entity: &ComRc<IEntity>) -> Option<(Vec3, Vec3)> {
        let component = entity.get_component(IStaticMeshComponent::uuid())?;
        let mesh = component.query_interface::<IStaticMeshComponent>()?;
        if let Some(bounds) = mesh.inner::<StaticMeshComponent>().model_bounds() {
            return Some(bounds);
        }
        let mut min = Vec3::new(f32::INFINITY, f32::INFINITY, f32::INFINITY);
        let mut max = Vec3::new(f32::NEG_INFINITY, f32::NEG_INFINITY, f32::NEG_INFINITY);
        let mut found = false;
        for geometry in mesh.inner::<StaticMeshComponent>().get_geometries().iter() {
            if let Some((a, b)) = geometry.vertices.aabb_min_max() {
                min = Vec3::new(min.x.min(a[0]), min.y.min(a[1]), min.z.min(a[2]));
                max = Vec3::new(max.x.max(b[0]), max.y.max(b[1]), max.z.max(b[2]));
                found = true;
            }
        }
        found.then_some((min, max))
    }

    fn sync_script_navigation_activity(&self, id: u16, active: bool) {
        if let Some(nav) = self.script_mutable_navigation.borrow_mut().as_mut() {
            for (slot, node) in self.scn_file.nodes.iter().enumerate() {
                if node.index == id {
                    let _ =
                        nav.apply_object_event(slot, ScriptObjectEvent::Activity(u8::from(active)));
                }
            }
        }
    }

    fn sync_script_navigation_pass_state(&self, id: u16, pass_state: bool) {
        if let Some(nav) = self.script_mutable_navigation.borrow_mut().as_mut() {
            for (slot, node) in self.scn_file.nodes.iter().enumerate() {
                if node.index == id {
                    let _ = nav.apply_object_event(
                        slot,
                        ScriptObjectEvent::PassState(u8::from(pass_state)),
                    );
                }
            }
        }
    }

    fn mechanism_script_pose(&self, mechanism: &Mechanism) -> Option<(Vec3, f32)> {
        let node = self
            .scn_file
            .nodes
            .iter()
            .find(|n| n.index == mechanism.id)?;
        match mechanism.kind {
            5 => {
                let (path, state) = (mechanism.path()?, mechanism.transport()?);
                let position = if mechanism.mode() == 1 {
                    state.position
                } else {
                    path.point(state.distance).0
                };
                Some((position, node.rotation))
            }
            7 => Some((
                mechanism.position,
                mechanism.state.native.as_ref()?.rotation,
            )),
            8 | 33 | 34 => Some((mechanism.state.action.as_ref()?.position, node.rotation)),
            _ => None,
        }
    }

    fn sync_script_navigation_pose(
        &self,
        id: u16,
        old_pos: Vec3,
        old_yaw: f32,
        new_pos: Vec3,
        new_yaw: f32,
    ) {
        self.set_script_navigation_footprint(id, old_pos, old_yaw, false);
        self.set_script_navigation_footprint(id, new_pos, new_yaw, true);
    }

    fn set_script_navigation_footprint(&self, id: u16, pos: Vec3, yaw: f32, present: bool) {
        if let Some(nav) = self.script_mutable_navigation.borrow_mut().as_mut() {
            for (slot, node) in self.scn_file.nodes.iter().enumerate() {
                if node.index == id {
                    let _ = nav.apply_object_event_at_pose(
                        slot,
                        node,
                        pos,
                        yaw,
                        0.,
                        ScriptObjectEvent::Footprint(u32::from(!present)),
                    );
                }
            }
        }
    }

    fn apply_live_type23_global_switch(&self, switched: u8) {
        self.type37_global_switch.set(Some(switched == 0));
        if self.script_mutable_navigation.borrow().is_none() {
            return;
        }
        let mut replacements: Vec<(usize, Option<ComRc<IEntity>>, ScriptLoadedModel)> = Vec::new();
        let result = self.apply_type23_global_switch(switched, |slot, node, enabled| {
            let visible = self
                .get_root_object(node.index as i32)
                .map(|e| e.visible())
                .unwrap_or(node.active != 0);
            if !node.name.is_empty() {
                let variant = ScriptMutableNavigation::type37_variant_name(&node.name, enabled);
                let (entity, model_kind) = self.load_object_model(node, &variant, visible);
                let entity = entity.ok_or_else(|| {
                    anyhow::anyhow!(
                        "Cannot load PAL3 type37 replacement model {variant} at slot {slot}"
                    )
                })?;
                let bounds = match model_kind {
                    2 => crate::openpal3::loaders::pol::script_model_box(&entity),
                    3 => cvd_entity::script_model_box(&entity),
                    _ => None,
                }
                .ok_or_else(|| {
                    anyhow::anyhow!(
                        "Missing PAL3 type37 replacement bounds for {variant} at slot {slot}"
                    )
                })?;
                replacements.push((
                    slot,
                    Some(entity),
                    ScriptLoadedModel {
                        kind: model_kind,
                        bounds: Some(bounds.clone()),
                    },
                ));
                return Ok((bounds, model_kind));
            }
            #[cfg(test)]
            if let Some(cached) = self
                .script_object_models
                .borrow()
                .get(slot)
                .and_then(|m| m.as_ref())
            {
                if matches!(cached.kind, 2 | 3) {
                    if let Some(bounds) = cached.bounds.clone() {
                        return Ok((bounds, cached.kind));
                    }
                }
            }
            anyhow::bail!("Missing PAL3 type37 replacement model at slot {slot}")
        });
        match result {
            Ok(_) => {
                for (slot, entity, loaded) in replacements {
                    if self.nav.native {
                        self.script_object_models.borrow_mut()[slot] = Some(loaded);
                    }
                    if let Some(entity) = entity {
                        let node = &self.scn_file.nodes[slot];
                        Self::apply_position_rotation(
                            entity.clone(),
                            &node.position,
                            node.rotation.to_radians(),
                            node.rendered_pitch().to_radians(),
                        );
                        cvd_entity::configure_scene_playback(
                            &entity,
                            node.node_type,
                            node.ladder_nav_coord1.1,
                        );
                        cvd_entity::configure_scene_materials(
                            &entity,
                            &self.scene.lighting(),
                            &self.cpk_name,
                            self.scn_file.is_night,
                        );
                        self.scene.remove_entities_by_name(&entity.name());
                        self.scene.add_entity(entity);
                    }
                }
            }
            Err(error) => {
                log::warn!("Live PAL3 type23 global switch fanout skipped: {error:#}");
            }
        }
    }

    fn set_script_group_passable(&self, group: i32, enabled: bool) {
        self.nav.set_script_group_passable(group, enabled);
        if let Some(nav) = self.script_mutable_navigation.borrow_mut().as_mut()
            && let Some(clearances) = self.nav.script_clearances.borrow().first()
        {
            nav.sync_layer_clearances(0, clearances);
        }
    }

    pub fn set_mechanism_active(&self, id: u16, active: bool) {
        if let Some(mechanism) = self.mechanisms.borrow_mut().iter_mut().find(|m| m.id == id) {
            mechanism.set_active(active);
            self.apply_mechanism_pose(mechanism, mechanism.pose_at_end());
            if mechanism.kind == 31
                && self.asset_mgr.game() == crate::GameType::PAL3
                && self.name().eq_ignore_ascii_case("m09")
            {
                self.set_script_group_passable(2, !active);
            }
        }
        self.sync_script_navigation_activity(id, active);
    }

    pub fn trigger_mechanism(&self, id: u16) {
        let mut global_switch = None;
        {
            let mut mechanisms = self.mechanisms.borrow_mut();
            if let Some(mechanism) = mechanisms.iter_mut().find(|m| m.id == id) {
                let was_switched = mechanism.state.switched;
                let was_pass_state = mechanism.state.switch_pass_state;
                if mechanism.activate(true) == Activation::Started {
                    if mechanism.kind == 8
                        && let Some((pos, yaw)) = self.mechanism_script_pose(mechanism)
                    {
                        self.set_script_navigation_footprint(id, pos, yaw, false);
                    }
                    if let Some(pass_state) = mechanism.state.switch_pass_state
                        && Some(pass_state) != was_pass_state
                    {
                        self.sync_script_navigation_pass_state(id, pass_state);
                    }
                    if matches!(mechanism.kind, 19 | 34) {
                        self.mechanism_sounds
                            .borrow_mut()
                            .push(mechanism.action_sound(false).into());
                    }
                    if mechanism.kind == 19 {
                        if let Some((player, _)) = self.mechanism_player.borrow().as_ref() {
                            let position = player.transform().borrow().position();
                            let target =
                                Vec3::new(mechanism.position.x, position.y, mechanism.position.z);
                            if Vec3::sub(&target, &position).norm2() > 0.000025 {
                                player.transform().borrow_mut().look_at(&target);
                            }
                        }
                    }
                    if let Some(proc_id) = mechanism.activation_proc() {
                        self.mechanism_procs.borrow_mut().push(proc_id);
                    }
                    self.apply_mechanism_pose(mechanism, false);
                    if mechanism.kind == 23
                        && mechanism.state.switched != was_switched
                        && self
                            .scn_file
                            .nodes
                            .iter()
                            .any(|n| n.index == mechanism.id && n.ladder_nav_coord2.0 == 1)
                    {
                        global_switch = Some(mechanism.state.switched);
                    }
                }
            } else {
                log::warn!(
                    "Unsupported PAL3 native Trigger({}) in {}/{}",
                    id,
                    self.name(),
                    self.sub_name()
                );
            }
        }
        if let Some(switched) = global_switch {
            self.apply_live_type23_global_switch(switched);
        }
    }

    pub fn set_mechanism_player(&self, player: Option<(ComRc<IEntity>, usize)>) {
        *self.mechanism_player.borrow_mut() = player;
    }

    pub fn set_mechanism_party_count(&self, count: usize) {
        self.party_count.set(count);
    }

    pub fn take_mechanism_notices(&self) -> Vec<String> {
        std::mem::take(&mut *self.mechanism_notices.borrow_mut())
    }

    pub fn take_mechanism_sounds(&self) -> Vec<String> {
        std::mem::take(&mut *self.mechanism_sounds.borrow_mut())
    }

    pub fn mechanism_input_locked(&self) -> bool {
        self.traversal_in_progress()
            || self
                .field_barriers
                .borrow()
                .values()
                .any(|action| !matches!(action, FieldBarrierAction::Breaking))
            || self.mechanisms.borrow().iter().any(|m| {
                m.action_locked()
                    || m.state.interaction.is_some()
                    || m.pickup()
                        .is_some_and(|p| p.interaction.is_some() || p.waiting_for_script)
                    || m.state.chest.as_ref().is_some_and(|c| {
                        !matches!(c.phase, ChestPhase::Closed | ChestPhase::Opened)
                    })
                    || m.transport().is_some_and(|p| {
                        !matches!(p.phase, TransportPhase::Start | TransportPhase::End)
                            && p.rider.is_some()
                            || p.approach.is_some()
                    })
            })
    }

    pub(crate) fn climb_in_progress(&self) -> bool {
        self.climb.borrow().is_some()
    }

    pub(crate) fn traversal_in_progress(&self) -> bool {
        self.climb_in_progress() || self.jump.borrow().is_some() || self.carry.borrow().is_some()
    }

    fn capture_platform_rider(&self, mechanism: &mut Mechanism) {
        let Some(platform) = &mut mechanism.state.platform else {
            return;
        };
        if !platform.boarding_pending {
            return;
        }
        platform.boarding_pending = false;
        let player = self.mechanism_player.borrow();
        let Some((player, layer)) = player.as_ref() else {
            return;
        };
        if self
            .nav
            .floor_at(*layer, &player.transform().borrow().position())
            == Some(mechanism.id)
        {
            platform.rider = Some(player.name());
        }
    }

    fn mechanism_role(&self, name: &str) -> Option<ComRc<IEntity>> {
        self.scene.entities().into_iter().find(|e| e.name() == name)
    }

    pub fn take_mechanism_procs(&self) -> Vec<u32> {
        std::mem::take(&mut *self.mechanism_procs.borrow_mut())
    }

    pub fn take_pickup_rewards(&self) -> Vec<(i32, i32)> {
        std::mem::take(&mut *self.pickup_rewards.borrow_mut())
    }

    pub fn take_chest_rewards(&self) -> Vec<ChestReward> {
        std::mem::take(&mut *self.chest_rewards.borrow_mut())
    }

    pub fn set_mechanism_script_running(&self, running: bool) {
        self.mechanism_script_running.set(running);
    }

    pub fn switch_state(&self, id: u16) -> u8 {
        self.mechanisms
            .borrow()
            .iter()
            .find(|m| m.id == id)
            .map(|m| m.state.switched)
            .or_else(|| {
                self.scn_file
                    .nodes
                    .iter()
                    .find(|n| n.index == id)
                    .map(|n| n.switch_state)
            })
            .unwrap_or(0)
    }

    pub(crate) fn toggle_flower_switch(&self, id: u16) -> Option<u8> {
        let mut mechanisms = self.mechanisms.borrow_mut();
        let mechanism = mechanisms.iter_mut().find(|mechanism| mechanism.id == id)?;
        mechanism.state.switched = u8::from(mechanism.state.switched == 0);
        Some(mechanism.state.switched)
    }

    /// Outer Option marks a consumed interaction, even when no script is called.
    pub fn interact_mechanism(&self, layer: usize, position: &Vec3) -> Option<Option<u32>> {
        self.interact_field_object(layer, position, None)
            .map(|action| match action {
                WorldInteraction::Procedure(proc) => Some(proc),
                _ => None,
            })
    }

    fn field_mechanism_available(
        &self,
        mechanism: &Mechanism,
        layer: usize,
        plate_uses_contact: bool,
    ) -> bool {
        let pal3_family = self.asset_mgr.game().is_pal3_family();
        Self::is_field_mechanism_kind(mechanism.kind)
            && mechanism.layer as usize == layer
            && !(mechanism.kind == 29 && plate_uses_contact)
            && (!pal3_family
                || (mechanism.state.remaining != 0
                    && !mechanism.pickup_claimed()
                    && (mechanism.kind != 26
                        || matches!(
                            mechanism.state.chest.as_ref().map(|chest| &chest.phase),
                            Some(ChestPhase::Closed)
                        ))))
    }

    fn is_field_mechanism_kind(kind: u16) -> bool {
        matches!(kind, 5 | 23 | 24 | 26 | 27 | 29 | 41)
    }

    pub(crate) fn interact_field_object(
        &self,
        layer: usize,
        position: &Vec3,
        pointer_id: Option<u16>,
    ) -> Option<WorldInteraction> {
        if self.mechanism_input_locked() {
            return Some(WorldInteraction::Mechanism);
        }
        if let Some(id) = pointer_id
            && self.asset_mgr.game() == crate::GameType::PAL3
            && let Some((slot, node)) =
                self.scn_file.nodes.iter().enumerate().find(|(_, node)| {
                    node.index == id && node.node_type == ScnNodeTypes::COIN_THROW
                })
        {
            return self
                .coin_throw_available(slot, node)
                .then(|| Self::coin_throw_activation(node, *position));
        }
        let plate_uses_contact = self.asset_mgr.game() == crate::GameType::PAL3
            && self.script_mutable_navigation().is_ok();
        let pal3_family = self.asset_mgr.game().is_pal3_family();
        let player_controller = self
            .mechanism_player
            .borrow()
            .as_ref()
            .and_then(|(player, _)| RoleController::get_role_controller(player.clone()));
        let player_controller = player_controller
            .as_ref()
            .map(|owner| owner.inner::<RoleController>());
        let frame = player_controller.map_or(*position, RoleController::physical_position);
        let facing = if pointer_id.is_none() {
            player_controller
        } else {
            None
        };
        let mut mechanisms = self.mechanisms.borrow_mut();
        let mut candidates = Vec::new();
        for (index, mechanism) in mechanisms.iter().enumerate() {
            if pointer_id.is_some_and(|id| id != mechanism.id)
                || !self.field_mechanism_available(mechanism, layer, plate_uses_contact)
            {
                continue;
            }
            let entity = self.get_root_object(mechanism.id as i32);
            if entity.as_ref().map_or(mechanism.active, |e| e.visible()) {
                let center = entity
                    .as_ref()
                    .map_or(mechanism.position, |e| e.transform().borrow().position());
                let direction = Vec3::sub(&center, position);
                let distance = direction.x.hypot(direction.z);
                let radius = entity
                    .as_ref()
                    .and_then(Self::mechanism_interaction_radius)
                    .unwrap_or(0.);
                if pal3_family && mechanism.kind != 29 {
                    let Some(distance) = Self::field_object_distance(frame, center, facing) else {
                        continue;
                    };
                    candidates.push((index, distance, radius));
                } else if (pal3_family && distance * distance < 10000. + radius * radius)
                    || (!pal3_family && direction.norm2() < 200. * 200.)
                {
                    candidates.push((index, distance * distance, radius));
                }
            }
        }
        // Native 420cd0 selects the nearest eligible object, retaining source order on ties.
        candidates.sort_by(|a, b| a.1.total_cmp(&b.1));
        if let Some((node, distance, radius, ordinal)) = self
            .field_node_candidates(layer, frame, facing)
            .filter(|(node, ..)| pointer_id.is_none_or(|id| id == node.index))
            .min_by(|a, b| a.1.total_cmp(&b.1))
        {
            let wins = candidates.first().is_none_or(|&(index, nearest, _)| {
                distance < nearest
                    || (distance == nearest
                        && self.scn_file.nodes[..ordinal]
                            .iter()
                            .all(|source| source.index != mechanisms[index].id))
            });
            if wins {
                return (distance - radius * radius < 10000.).then(|| {
                    if node.node_type == ScnNodeTypes::COIN_THROW {
                        return Self::coin_throw_activation(node, *position);
                    }
                    let proc = if node.node_type == ScnNodeTypes::AABB_TRIGGER {
                        (node.sce_proc_id != 0).then_some(node.sce_proc_id)
                    } else if node.node_type == ScnNodeTypes::FIELD_BARRIER {
                        self.begin_field_barrier(ordinal, layer, radius);
                        None
                    } else {
                        self.begin_climb(node, layer, *position)
                    };
                    proc.map_or(WorldInteraction::Mechanism, WorldInteraction::Procedure)
                });
            }
        }
        let consumes_press = candidates
            .first()
            .is_some_and(|&(index, _, _)| mechanisms[index].kind != 29);
        let candidate_count = if pal3_family { 1 } else { candidates.len() };
        for (index, distance, radius) in candidates.into_iter().take(candidate_count) {
            if pal3_family && mechanisms[index].kind != 29 && distance - radius * radius >= 10000. {
                return None;
            }
            let mechanism = &mut mechanisms[index];
            let target = self.mechanism_approach_target(mechanism, position);
            // PAL3's pickup task walks directly and retires on a blocked step
            // (42ee39/42f5b5), then continues the object's action queue.
            let route = if self.asset_mgr.game() == crate::GameType::PAL3
                && matches!(mechanism.kind, 24 | 41)
            {
                Some(Vec::new())
            } else {
                self.mechanism_route(layer, position, &target, mechanism.id)
            };
            if route.is_none() {
                continue;
            }
            let route = route.unwrap();
            mechanism.active = true;
            if mechanism.kind == 27 {
                if mechanism.state.remaining == 0 {
                    continue;
                }
                let Some((player, _)) = self.mechanism_player.borrow().as_ref().cloned() else {
                    continue;
                };
                let center = Vec3::new(mechanism.position.x, position.y, mechanism.position.z);
                let target = if Vec3::sub(&center, position).norm2() < 24. * 24. {
                    *position
                } else {
                    target
                };
                mechanism.state.interaction = Some(SwitchInteraction {
                    player: player.name(),
                    target,
                    phase: SwitchPhase::Approach,
                    route,
                });
                return Some(WorldInteraction::Mechanism);
            }
            if mechanism.kind == 29 {
                if mechanism.activate(false) != Activation::Interact {
                    continue;
                }
                if self.party_count.get() < mechanism.plate_requirement() {
                    self.mechanism_notices.borrow_mut().push("重量不够".into());
                    return Some(WorldInteraction::Mechanism);
                }
                let target = mechanism.state.action.as_ref().unwrap().position;
                if (position.x - target.x).hypot(position.z - target.z) > 36. {
                    continue;
                }
                let Some((player, _)) = self.mechanism_player.borrow().as_ref().cloned() else {
                    continue;
                };
                mechanism.begin_plate(player.name());
                return Some(
                    mechanism
                        .activation_proc()
                        .map_or(WorldInteraction::Mechanism, WorldInteraction::Procedure),
                );
            }
            if matches!(mechanism.kind, 24 | 41) {
                if mechanism.pickup_claimed() || mechanism.state.remaining == 0 {
                    continue;
                }
                let Some((player, _)) = self.mechanism_player.borrow().as_ref().cloned() else {
                    continue;
                };
                if let Some(proc_id) = mechanism.activation_proc().filter(|_| mechanism.kind == 24)
                {
                    mechanism.pickup_mut().unwrap().waiting_for_script = true;
                    return Some(WorldInteraction::Procedure(proc_id));
                }
                let target = self.mechanism_approach_target(mechanism, position);
                mechanism.pickup_mut().unwrap().interaction = Some(ApproachInteraction {
                    player: player.name(),
                    target,
                    route,
                });
                return Some(
                    mechanism
                        .activation_proc()
                        .map_or(WorldInteraction::Mechanism, WorldInteraction::Procedure),
                );
            }
            if mechanism.kind == 26 {
                if mechanism.state.remaining == 0
                    || !matches!(
                        mechanism.state.chest.as_ref().unwrap().phase,
                        ChestPhase::Closed
                    )
                {
                    continue;
                }
                let Some((player, _)) = self.mechanism_player.borrow().as_ref().cloned() else {
                    continue;
                };
                if Self::chest_role(&player.name()).is_none() {
                    continue;
                }
                let mut target = target;
                let mut route = route;
                if self.asset_mgr.game() == crate::GameType::PAL3
                    && let Ok(nav) = self.script_mutable_navigation()
                    && let Some(slot) = self
                        .scn_file
                        .nodes
                        .iter()
                        .position(|node| node.index == mechanism.id)
                    && let Some(bounds) = nav
                        .object(slot)
                        .and_then(|object| object.model_box.as_ref())
                    && let Some(entity) = self.get_root_object(mechanism.id as i32)
                {
                    let center = entity.transform().borrow().position();
                    target = mechanism.chest_approach_target(center, bounds.size.x);
                    let Some(chest_route) =
                        self.mechanism_route(layer, position, &target, mechanism.id)
                    else {
                        continue;
                    };
                    route = chest_route;
                    if !self
                        .nav
                        .role_cell(layer, position)
                        .zip(self.nav.role_cell(layer, &target))
                        .is_some_and(|(start, end)| {
                            nav.interaction_line_visible(layer, start, end, slot)
                        })
                    {
                        continue;
                    }
                    let distance = (center.x - position.x).hypot(center.z - position.z);
                    if distance < bounds.size.x * 0.5 + 24. {
                        Self::face_chest(&player, center);
                        if let Some(controller) =
                            RoleController::get_role_controller(player.clone())
                        {
                            controller
                                .inner::<RoleController>()
                                .try_play_anim("c10", RoleAnimationRepeatMode::Repeat(1));
                        }
                        mechanism.state.chest.as_mut().unwrap().phase = ChestPhase::Action {
                            player: player.name(),
                            started: false,
                        };
                        return Some(WorldInteraction::Mechanism);
                    }
                }
                mechanism.state.chest.as_mut().unwrap().phase =
                    ChestPhase::Approach(ApproachInteraction {
                        player: player.name(),
                        target: Vec3::new(target.x, position.y, target.z),
                        route,
                    });
                return Some(WorldInteraction::Mechanism);
            }
            if mechanism.kind == 5 {
                let Some(state) = mechanism.transport() else {
                    continue;
                };
                if mechanism.state.remaining == 0
                    || mechanism.state.switched == 0
                    || !matches!(state.phase, TransportPhase::Start | TransportPhase::End)
                {
                    continue;
                }
                let Some((player, _)) = self.mechanism_player.borrow().as_ref().cloned() else {
                    continue;
                };
                let target = self
                    .get_root_object(mechanism.id as i32)
                    .map(|e| e.transform().borrow().position())
                    .unwrap_or(mechanism.position);
                let Some(route) = self.mechanism_route(layer, position, &target, mechanism.id)
                else {
                    continue;
                };
                if target.y - position.y > 40. {
                    continue;
                }
                let mut incoming = Vec3::sub(position, &target);
                incoming.y = 0.;
                let length = incoming.norm();
                if length > 0. {
                    incoming = Vec3::scalar_mul(1. / length, &incoming);
                }
                let state = mechanism
                    .state
                    .platform
                    .as_mut()
                    .unwrap()
                    .transport
                    .as_mut()
                    .unwrap();
                state.incoming = incoming;
                state.approach = Some(ApproachInteraction {
                    player: player.name(),
                    target,
                    route,
                });
                state.phase = TransportPhase::Boarding;
                if mechanism.state.remaining != u8::MAX {
                    mechanism.state.remaining -= 1;
                }
                return Some(WorldInteraction::Mechanism);
            }
            let was_switched = mechanism.state.switched;
            match mechanism.activate(false) {
                Activation::Ignored => continue,
                Activation::Script(proc_id) => return Some(WorldInteraction::Procedure(proc_id)),
                Activation::Started => {
                    self.apply_mechanism_pose(mechanism, false);
                    let switched = (mechanism.kind == 23
                        && mechanism.state.switched != was_switched
                        && self
                            .scn_file
                            .nodes
                            .iter()
                            .any(|n| n.index == mechanism.id && n.ladder_nav_coord2.0 == 1))
                    .then_some(mechanism.state.switched);
                    if let Some(switched) = switched {
                        self.apply_live_type23_global_switch(switched);
                    }
                    return Some(WorldInteraction::Mechanism);
                }
                Activation::Interact => {
                    let player = self.mechanism_player.borrow();
                    let Some((player, _)) = player.as_ref() else {
                        continue;
                    };
                    let entity = self.get_root_object(mechanism.id as i32)?;
                    let to = entity.transform().borrow().position();
                    let radius = cvd_entity::model_bounds(&entity)
                        .or_else(|| Self::mechanism_bounds(&entity))
                        .map(|(min, max)| {
                            let (min, max) = radiance::math::transform_aabb(
                                [min.x, min.y, min.z],
                                [max.x, max.y, max.z],
                                entity.transform().borrow().matrix(),
                            );
                            (max[0] - min[0]).max(max[2] - min[2]) * 0.5
                        })
                        .unwrap_or(0.);
                    let direction = Vec3::sub(&to, position);
                    let distance = direction.norm();
                    let target = if distance > 0. {
                        Vec3::add(
                            position,
                            &Vec3::scalar_mul((distance - radius) / distance, &direction),
                        )
                    } else {
                        *position
                    };
                    // The native walk-to is horizontal; Y comes from navigation.
                    mechanism.state.interaction = Some(SwitchInteraction {
                        player: player.name(),
                        target: Vec3::new(target.x, position.y, target.z),
                        phase: SwitchPhase::Approach,
                        route,
                    });
                    let remaining = Vec3::sub(&target, position);
                    if remaining.x.hypot(remaining.z) < 24. {
                        mechanism.begin_switch_action();
                    }
                    return Some(WorldInteraction::Mechanism);
                }
            }
        }
        // A selected object owns the press even if its action cannot start.
        (pal3_family && consumes_press).then_some(WorldInteraction::Mechanism)
    }

    fn field_object_distance(
        frame: Vec3,
        center: Vec3,
        player: Option<&RoleController>,
    ) -> Option<f32> {
        // Retail gates and ranks the node's XZ origin at Y=0 against the role frame.
        let offset = Vec3::new(center.x - frame.x, -frame.y, center.z - frame.z);
        let squared = offset.norm2();
        if !(squared <= (0.87_f32 * 500.).powi(2)) {
            return None;
        }
        if squared >= 96_f32.powi(2)
            && let Some(player) = player
        {
            let [x, y, z] = player.forward_vector();
            let forward = Vec3::normalized(&Vec3::new(x, y, z));
            if !(Vec3::dot(&forward, &offset) / squared.sqrt() > 0.87) {
                return None;
            }
        }
        Some(squared)
    }

    fn mechanism_approach_target(&self, mechanism: &Mechanism, position: &Vec3) -> Vec3 {
        let Some(entity) = self.get_root_object(mechanism.id as i32) else {
            return mechanism.position;
        };
        let to = entity.transform().borrow().position();
        if self.asset_mgr.game() == crate::GameType::PAL3 && matches!(mechanism.kind, 24 | 41) {
            return Vec3::new(to.x, position.y, to.z);
        }
        let radius = cvd_entity::model_bounds(&entity)
            .or_else(|| Self::mechanism_bounds(&entity))
            .map(|(min, max)| {
                let (min, max) = radiance::math::transform_aabb(
                    [min.x, min.y, min.z],
                    [max.x, max.y, max.z],
                    entity.transform().borrow().matrix(),
                );
                (max[0] - min[0]).max(max[2] - min[2]) * 0.5
            })
            .unwrap_or(0.);
        let direction = Vec3::sub(&to, position);
        let distance = direction.norm();
        if distance > 0. {
            let target = Vec3::add(
                position,
                &Vec3::scalar_mul(
                    (distance
                        - radius
                        - match mechanism.kind {
                            26 => 6.,
                            27 => 24.,
                            _ => 0.,
                        })
                    .max(0.)
                        / distance,
                    &direction,
                ),
            );
            Vec3::new(target.x, position.y, target.z)
        } else {
            *position
        }
    }

    fn mechanism_interaction_radius(entity: &ComRc<IEntity>) -> Option<f32> {
        let (min, max) =
            cvd_entity::model_bounds(entity).or_else(|| Self::mechanism_bounds(entity))?;
        Some((max.x - min.x).hypot(max.z - min.z) * 0.5)
    }

    fn mechanism_route(
        &self,
        layer: usize,
        position: &Vec3,
        target: &Vec3,
        mechanism_id: u16,
    ) -> Option<Vec<Vec3>> {
        if !self.asset_mgr.game().is_pal3_family() || !self.nav.native {
            return Some(Vec::new());
        }
        if (target.x - position.x).hypot(target.z - position.z) < 0.001 {
            return Some(Vec::new());
        }
        if self.nav.nav_file.maps.get(layer).is_none() {
            return Some(Vec::new());
        }
        let (start, end) = self
            .nav
            .role_cell(layer, position)
            .zip(self.nav.role_cell(layer, target))?;
        let slot = self
            .scn_file
            .nodes
            .iter()
            .position(|node| node.index == mechanism_id)?;
        let Ok(nav) = self.script_mutable_navigation() else {
            return Some(Vec::new());
        };
        if !nav.interaction_line_visible(layer, start, end, slot) {
            let path = nav.interaction_path(layer, start, end, slot).ok()??;
            if path.last().copied() != Some(end) {
                return None;
            }
            let mut route = Vec::new();
            for cell in path.into_iter().skip(1) {
                if let Some(point) = self.nav.role_grid_position(layer, cell) {
                    route.push(point);
                }
            }
            route.pop();
            route.push(*target);
            return Some(route);
        }
        Some(Vec::new())
    }

    pub fn update_mechanisms(&self, delta_sec: f32) -> Vec<u32> {
        self.update_mechanisms_with_rng(delta_sec, &mut || rand::random::<u16>() & 0x7fff)
    }

    pub(crate) fn update_mechanisms_with_rng(
        &self,
        delta_sec: f32,
        rng: &mut dyn FnMut() -> u16,
    ) -> Vec<u32> {
        if delta_sec > 0. {
            self.chest_reactions
                .borrow_mut()
                .retain_mut(|reaction| reaction.advance(delta_sec));
        }
        // A traversal that retires this frame must not immediately trigger boarding.
        let was_traversing = self.traversal_in_progress();
        self.update_climb(delta_sec);
        self.update_jump(delta_sec);
        if delta_sec > 0. {
            self.update_field_barriers(delta_sec);
        }
        if was_traversing {
            self.update_carry_platform(delta_sec);
        } else if delta_sec > 0. {
            self.try_activate_ground_contact();
        }
        if let Some(Some(bee)) = self.bee.get() {
            bee.borrow_mut().update(delta_sec);
        }
        let mut procs = self.take_mechanism_procs();
        let mut links = vec![];
        let mut activity_changes: Vec<(u16, bool)> = vec![];
        let mut pass_state_changes: Vec<(u16, bool)> = vec![];
        let mut global_switch_changes: Vec<u8> = vec![];
        let mut pose_changes: Vec<(u16, Vec3, f32, Vec3, f32)> = vec![];
        for mechanism in self.mechanisms.borrow_mut().iter_mut() {
            let was_active = mechanism.active;
            let was_raised = mechanism.state.raised;
            let was_switched = mechanism.state.switched;
            let was_pass_state = mechanism.state.switch_pass_state;
            let was_pose = self.mechanism_script_pose(mechanism);
            if let Some((rotation, _)) = mechanism.step_switch_camera(delta_sec) {
                let position = self.mechanism_player.borrow().as_ref().map_or_else(
                    || self.scene.camera().transform().position(),
                    |(player, _)| player.transform().borrow().position(),
                );
                self.set_world_rotation(position, rotation);
                self.step_camera_tween(delta_sec.max(0.));
            }
            if mechanism.kind == 28 {
                let ground = self
                    .nav
                    .point_at(mechanism.layer as usize, &mechanism.position)
                    .map(|p| p.height);
                mechanism.update_hazard(delta_sec, ground);
                self.apply_mechanism_pose(mechanism, false);
                continue;
            }
            if matches!(mechanism.kind, 29 | 33)
                && mechanism
                    .state
                    .action
                    .as_ref()
                    .is_some_and(|a| a.phase == ActionPhase::Approach)
            {
                if !mechanism.active {
                    continue;
                }
                let action = mechanism.state.action.as_ref().unwrap();
                let player = action.player.as_ref().and_then(|name| {
                    self.mechanism_player
                        .borrow()
                        .as_ref()
                        .filter(|(player, _)| player.name() == *name)
                        .map(|(player, _)| player.clone())
                });
                if let Some(player) = player {
                    match self.walk_pickup_to(
                        &player,
                        mechanism.layer as usize,
                        &action.position,
                        delta_sec.max(0.),
                    ) {
                        PickupWalk::Moving => continue,
                        PickupWalk::Blocked => {
                            if let Some(controller) = RoleController::get_role_controller(player) {
                                controller.inner::<RoleController>().idle();
                            }
                            let action = mechanism.state.action.as_mut().unwrap();
                            action.phase = ActionPhase::Idle;
                            action.player = None;
                        }
                        PickupWalk::Arrived => {
                            if let Some(controller) = RoleController::get_role_controller(player) {
                                controller.inner::<RoleController>().idle();
                            }
                            mechanism.finish_plate_approach();
                            if mechanism.kind == 29 {
                                self.mechanism_sounds
                                    .borrow_mut()
                                    .push(mechanism.action_sound(true).into());
                            }
                        }
                    }
                } else {
                    let action = mechanism.state.action.as_mut().unwrap();
                    action.phase = ActionPhase::Idle;
                    action.player = None;
                }
                self.apply_mechanism_pose(mechanism, false);
                continue;
            }
            if matches!(mechanism.kind, 24 | 41) {
                self.update_pickup(mechanism, delta_sec.max(0.));
                self.apply_mechanism_pose(mechanism, false);
                if mechanism.active != was_active {
                    activity_changes.push((mechanism.id, mechanism.active));
                }
                continue;
            }
            if mechanism.kind == 26 {
                self.update_chest(mechanism, delta_sec.max(0.), rng);
                self.apply_mechanism_pose(mechanism, false);
                continue;
            }
            if mechanism.kind == 5 {
                self.update_transport(mechanism, delta_sec.max(0.));
                self.apply_mechanism_pose(mechanism, false);
                if let (Some((old_pos, old_yaw)), Some((new_pos, new_yaw))) =
                    (was_pose, self.mechanism_script_pose(mechanism))
                {
                    if Vec3::sub(&new_pos, &old_pos).norm2() > f32::EPSILON
                        || (new_yaw - old_yaw).abs() > f32::EPSILON
                    {
                        pose_changes.push((mechanism.id, old_pos, old_yaw, new_pos, new_yaw));
                    }
                }
                continue;
            }
            if mechanism.kind == 22 || mechanism.state.native.is_some() {
                self.apply_mechanism_pose(mechanism, mechanism.pose_at_end());
            }
            self.capture_platform_rider(mechanism);
            match self.update_switch_interaction(mechanism, delta_sec.max(0.)) {
                Some(FloorSwitchEvent::Dispatch) => {
                    links.push((mechanism.target, mechanism.kind, mechanism.state.switched));
                }
                Some(FloorSwitchEvent::Release) => {
                    if let Some(proc_id) = mechanism.completion_proc() {
                        procs.push(proc_id);
                    }
                }
                None => {}
            }
            let duration = self
                .get_root_object(mechanism.id as i32)
                .map(|e| cvd_entity::animation_duration(&e))
                .unwrap_or(0.);
            let animating = mechanism.animation_time().is_some();
            let mut completed = mechanism.update(delta_sec, duration);
            if let Some(settled) = mechanism.poll_moving_floor_link(delta_sec) {
                links.push((mechanism.target, mechanism.kind, mechanism.state.switched));
                completed |= settled;
            }
            if mechanism.active != was_active {
                activity_changes.push((mechanism.id, mechanism.active));
            }
            if completed
                && mechanism.kind == 31
                && self.asset_mgr.game() == crate::GameType::PAL3
                && self.name().eq_ignore_ascii_case("m09")
            {
                self.set_script_group_passable(2, true);
            }
            if mechanism.kind == 29 && animating && mechanism.state.animation_time.is_none() {
                self.mechanism_sounds
                    .borrow_mut()
                    .push(mechanism.action_sound(false).into());
            }
            if mechanism.kind == 22
                || mechanism.state.native.is_some()
                || mechanism.state.action.is_some()
                || mechanism.state.moving_floor.is_some()
                || animating
            {
                self.apply_mechanism_pose(mechanism, completed);
            }
            if completed {
                if let Some(platform) = &mut mechanism.state.platform {
                    if let Some(name) = platform.rider.take() {
                        if let Some(player) = self.mechanism_role(&name) {
                            Self::carry_role(&player, mechanism.state.height, mechanism.layer);
                        }
                    }
                    platform.boarding_pending = false;
                }
                if let Some(interaction) = mechanism.state.interaction.take() {
                    if let Some(player) = self.mechanism_role(&interaction.player) {
                        if let Some(controller) = RoleController::get_role_controller(player) {
                            controller.inner::<RoleController>().idle();
                        }
                    }
                }
                if let Some(proc_id) = mechanism.completion_proc() {
                    procs.push(proc_id);
                }
                if mechanism.has_switch_camera() {
                    let position = self.mechanism_player.borrow().as_ref().map_or_else(
                        || self.scene.camera().transform().position(),
                        |(player, _)| player.transform().borrow().position(),
                    );
                    self.initialize_player_camera(position);
                    let rotation = self
                        .adventure_camera
                        .borrow()
                        .as_ref()
                        .unwrap()
                        .world_rotation();
                    if mechanism.start_switch_camera(rotation) {
                        self.start_camera_tween(
                            position,
                            super::CameraTweenTarget::Quake(12.),
                            8.,
                            0,
                        );
                    }
                }
                if mechanism.target != u16::MAX && mechanism.state.moving_floor.is_none() {
                    links.push((mechanism.target, mechanism.kind, mechanism.state.switched));
                }
            }
            if mechanism.kind == 22 && mechanism.state.raised != was_raised {
                pass_state_changes.push((mechanism.id, mechanism.state.raised));
            }
            if let Some(pass_state) = mechanism.state.switch_pass_state
                && Some(pass_state) != was_pass_state
            {
                pass_state_changes.push((mechanism.id, pass_state));
            }
            // Both originals queue pass-state 1 after the bridge's deployment animation.
            if mechanism.kind == 19 && animating && mechanism.pose_at_end() {
                pass_state_changes.push((mechanism.id, true));
            }
            if let (Some((old_pos, old_yaw)), Some((new_pos, new_yaw))) =
                (was_pose, self.mechanism_script_pose(mechanism))
            {
                if mechanism.kind == 8 {
                    if completed {
                        self.set_script_navigation_footprint(mechanism.id, new_pos, new_yaw, true);
                    }
                } else if Vec3::sub(&new_pos, &old_pos).norm2() > f32::EPSILON
                    || (new_yaw - old_yaw).abs() > f32::EPSILON
                {
                    pose_changes.push((mechanism.id, old_pos, old_yaw, new_pos, new_yaw));
                }
            }
            if mechanism.kind == 23
                && mechanism.state.switched != was_switched
                && self
                    .scn_file
                    .nodes
                    .iter()
                    .any(|n| n.index == mechanism.id && n.ladder_nav_coord2.0 == 1)
            {
                global_switch_changes.push(mechanism.state.switched);
            }
            if let Some(name) = mechanism
                .state
                .platform
                .as_ref()
                .and_then(|p| p.rider.as_ref())
            {
                if let Some(player) = self.mechanism_role(name) {
                    Self::carry_role(&player, mechanism.state.height, mechanism.layer);
                }
            }
        }
        for (id, active) in activity_changes {
            self.sync_script_navigation_activity(id, active);
        }
        for (id, pass_state) in pass_state_changes {
            self.sync_script_navigation_pass_state(id, pass_state);
        }
        for (id, old_pos, old_yaw, new_pos, new_yaw) in pose_changes {
            self.sync_script_navigation_pose(id, old_pos, old_yaw, new_pos, new_yaw);
        }
        for switched in global_switch_changes {
            self.apply_live_type23_global_switch(switched);
        }
        self.sync_platform_objects();
        // Start links after releasing the state borrow; cycles advance at most once per tick.
        for (target, source_kind, switched) in links {
            if source_kind == 23 {
                let mut mechanisms = self.mechanisms.borrow_mut();
                if let Some(target) = mechanisms
                    .iter_mut()
                    .find(|m| m.id == target && m.kind == 5)
                {
                    target.set_transport_switch(switched);
                    self.apply_mechanism_pose(target, false);
                    continue;
                }
            }
            self.trigger_mechanism(target);
        }
        if delta_sec.is_finite() {
            let _ = self.step_script_object_queues(delta_sec.max(0.));
        }
        procs.extend(self.take_mechanism_procs());
        procs
    }

    pub fn update_hazard_damage(&self, delta_sec: f32, cooldown: &mut f32) -> Option<f32> {
        *cooldown += delta_sec.max(0.);
        if *cooldown <= 1.2 {
            return None;
        }
        let player = self.mechanism_player.borrow();
        let (player, _) = player.as_ref()?;
        let bounds = RoleController::get_role_controller(player.clone())
            .and_then(|c| c.inner::<RoleController>().collision_bounds())
            .or_else(|| Self::mechanism_bounds(player))?;
        let actor = OrientedBox::from_bounds(
            bounds.0,
            bounds.1,
            player.transform().borrow().matrix(),
            0.6,
        );
        for mechanism in self.mechanisms.borrow().iter() {
            let Some(fraction) = mechanism.hazard_damage() else {
                continue;
            };
            let Some(entity) = self.get_root_object(mechanism.id as i32) else {
                continue;
            };
            let bounds = {
                let mut cache = self.hazard_bounds.borrow_mut();
                if let Some(&bounds) = cache.get(&mechanism.id) {
                    Some(bounds)
                } else {
                    let bounds = Self::mechanism_bounds(&entity);
                    if let Some(bounds) = bounds {
                        cache.insert(mechanism.id, bounds);
                    }
                    bounds
                }
            };
            let Some((min, max)) = bounds else { continue };
            let mut transform = entity.transform().borrow().clone();
            if let Some(node) = self.scn_file.nodes.iter().find(|n| n.index == mechanism.id) {
                if node.pitch() != 0. {
                    // Native 0x429ee0: collision uses pitch even when drawing omits it.
                    transform
                        .clear_rotation()
                        .rotate_axis_angle_local(&Vec3::UP, node.rotation.to_radians())
                        .rotate_axis_angle_local(&Vec3::new(1., 0., 0.), node.pitch().to_radians())
                        .rotate_axis_angle_local(
                            &Vec3::new(0., 0., 1.),
                            mechanism
                                .state
                                .hazard
                                .as_ref()
                                .map(|h| h.swing)
                                .unwrap_or(0.)
                                .to_radians(),
                        );
                }
            }
            let hazard = OrientedBox::from_bounds(min, max, transform.matrix(), 1.);
            if actor.intersects(&hazard) {
                *cooldown = 0.;
                return Some(fraction);
            }
        }
        None
    }

    fn update_pickup(&self, mechanism: &mut Mechanism, delta_sec: f32) {
        if mechanism.pickup_claimed() {
            return;
        }
        let duration = if mechanism.kind == 41 {
            self.get_root_object(mechanism.id as i32)
                .map(|entity| cvd_entity::animation_duration(&entity))
                .unwrap_or(0.)
        } else {
            0.
        };
        if mechanism.kind == 41
            && let Some(time) = mechanism.state.animation_time
        {
            let time = (time + delta_sec.max(0.) * 2.).min(duration);
            mechanism.state.animation_time = Some(time);
            if time >= duration {
                self.claim_pickup(mechanism);
            }
            return;
        }
        if mechanism.pickup().is_some_and(|p| p.waiting_for_script) {
            if !self.mechanism_script_running.get() {
                self.claim_pickup(mechanism);
            }
            return;
        }
        let interaction = mechanism.pickup().and_then(|p| p.interaction.clone());
        let Some(interaction) = interaction else {
            return;
        };
        if self
            .mechanism_player
            .borrow()
            .as_ref()
            .is_none_or(|(player, _)| player.name() != interaction.player)
        {
            mechanism.pickup_mut().unwrap().interaction = None;
            return;
        }
        let Some(player) = self.mechanism_role(&interaction.player) else {
            mechanism.pickup_mut().unwrap().interaction = None;
            return;
        };
        let mut route = interaction.route.clone();
        let layer = mechanism.layer as usize;
        let walk = if self.asset_mgr.game() == crate::GameType::PAL3
            && let Ok(nav) = self.script_mutable_navigation()
        {
            // 0x42f6de checks the live NAV cell before committing a direct loot step.
            self.walk_interaction_to(&player, layer, &interaction.target, delta_sec, Some(&nav))
        } else {
            self.walk_mechanism_route(&player, layer, &interaction.target, &mut route, delta_sec)
        };
        match walk {
            PickupWalk::Moving => {
                mechanism
                    .pickup_mut()
                    .unwrap()
                    .interaction
                    .as_mut()
                    .unwrap()
                    .route = route;
            }
            PickupWalk::Blocked if self.asset_mgr.game() != crate::GameType::PAL3 => {
                mechanism.pickup_mut().unwrap().interaction = None;
                if let Some(controller) = RoleController::get_role_controller(player) {
                    controller.inner::<RoleController>().idle();
                }
            }
            PickupWalk::Arrived | PickupWalk::Blocked => {
                if mechanism.kind == 41 {
                    mechanism.state.animation_time = Some(0.);
                    self.mechanism_sounds
                        .borrow_mut()
                        .push(mechanism.action_sound(false).into());
                }
                if duration == 0. {
                    self.claim_pickup(mechanism);
                }
                if let Some(controller) = RoleController::get_role_controller(player) {
                    controller.inner::<RoleController>().idle();
                }
            }
        }
    }

    fn claim_pickup(&self, mechanism: &mut Mechanism) {
        if mechanism.claim_pickup() {
            if let Some(node) = self.scn_file.nodes.iter().find(|n| n.index == mechanism.id) {
                self.pickup_rewards
                    .borrow_mut()
                    .push(node.pickup_reward(self.asset_mgr.game()));
            }
        }
    }

    fn chest_role(name: &str) -> Option<usize> {
        name.strip_prefix("ROLE_")?
            .parse()
            .ok()
            .filter(|&id| id < 5)
    }

    fn show_chest_reaction(&self, role: usize, reaction: &str, variant: u16) {
        let speaker = ["NGH", "WH", "WPX", "XX", "LYG"][role];
        let key = format!("{speaker}_{reaction}{variant}");
        if let Some(text) = self.asset_mgr.pal3a_chest_dialogue(&key) {
            self.chest_reactions.borrow_mut().push(ChestReaction {
                text,
                elapsed: 0.,
                hold: 8.6,
                alpha: 255.,
            });
        }
    }

    pub(crate) fn draw_chest_reactions(&self, mut draw: impl FnMut(&str, f32)) {
        for reaction in self.chest_reactions.borrow().iter() {
            draw(&reaction.text, reaction.alpha / 255.);
        }
    }

    fn face_chest(player: &ComRc<IEntity>, center: Vec3) {
        let position = player.transform().borrow().position();
        if position.x != center.x || position.z != center.z {
            player
                .transform()
                .borrow_mut()
                .look_at(&Vec3::new(center.x, position.y, center.z));
        }
    }

    fn update_chest(
        &self,
        mechanism: &mut Mechanism,
        delta_sec: f32,
        rng: &mut dyn FnMut() -> u16,
    ) {
        let mut chest = mechanism.state.chest.take().unwrap();
        let phase = std::mem::replace(&mut chest.phase, ChestPhase::Closed);
        chest.phase = match phase {
            ChestPhase::Approach(mut interaction) => {
                if let Some(player) = self.controlled_mechanism_role(&interaction.player) {
                    match self.walk_mechanism_route(
                        &player,
                        mechanism.layer as usize,
                        &interaction.target,
                        &mut interaction.route,
                        delta_sec,
                    ) {
                        PickupWalk::Moving => ChestPhase::Approach(interaction),
                        PickupWalk::Blocked => {
                            Self::idle_mechanism_role(player);
                            ChestPhase::Closed
                        }
                        PickupWalk::Arrived => {
                            Self::idle_mechanism_role(player.clone());
                            let to = self
                                .get_root_object(mechanism.id as i32)
                                .map(|e| e.transform().borrow().position())
                                .unwrap_or(mechanism.position);
                            Self::face_chest(&player, to);
                            ChestPhase::Action {
                                player: interaction.player,
                                started: false,
                            }
                        }
                    }
                } else {
                    ChestPhase::Closed
                }
            }
            ChestPhase::Action {
                player: name,
                started,
            } => {
                if let Some(player) = self.controlled_mechanism_role(&name) {
                    let playing = RoleController::get_role_controller(player.clone()).is_some_and(
                        |controller| {
                            let controller = controller.inner::<RoleController>();
                            if !controller.is_active() {
                                false
                            } else if !started {
                                controller.try_play_anim("c07", RoleAnimationRepeatMode::Repeat(1))
                            } else {
                                matches!(
                                    controller.state(),
                                    RoleState::PlayingAnimation | RoleState::AnimationHolding
                                )
                            }
                        },
                    );
                    if playing {
                        ChestPhase::Action {
                            player: name,
                            started: true,
                        }
                    } else {
                        Self::idle_mechanism_role(player);
                        let role = Self::chest_role(&name).unwrap();
                        let node = self
                            .scn_file
                            .nodes
                            .iter()
                            .find(|n| n.index == mechanism.id)
                            .unwrap();
                        let color = (node.nav_layer >> 8) as usize;
                        let opened = if self.asset_mgr.game() == crate::GameType::PAL3A {
                            let (opened, variant) = chest.try_open_pal3a(color, role, rng);
                            let reaction = if opened {
                                "OPEN_TBOX"
                            } else if chest.attempts >= 3 {
                                "DEST_TBOX"
                            } else {
                                "FAIL_TBOX"
                            };
                            self.show_chest_reaction(role, reaction, variant);
                            opened
                        } else {
                            chest.try_open(color, role, rng())
                        };
                        self.mechanism_sounds
                            .borrow_mut()
                            .push(mechanism.action_sound(opened).into());
                        if opened || chest.attempts >= 3 {
                            if !opened {
                                self.mechanism_notices
                                    .borrow_mut()
                                    .push("连续三次没有打开,宝箱被破坏了...".into());
                                self.mechanism_sounds
                                    .borrow_mut()
                                    .push(mechanism.action_sound(false).into());
                            }
                            ChestPhase::Opening {
                                role: role as i32,
                                elapsed: 0.,
                            }
                        } else {
                            self.mechanism_notices
                                .borrow_mut()
                                .push("没能打开宝箱".into());
                            ChestPhase::Closed
                        }
                    }
                } else {
                    if let Some(player) = self.mechanism_role(&name) {
                        Self::idle_mechanism_role(player);
                    }
                    ChestPhase::Closed
                }
            }
            ChestPhase::Opening { role, elapsed } => {
                let duration = self
                    .get_root_object(mechanism.id as i32)
                    .map(|e| cvd_entity::animation_duration(&e))
                    .unwrap_or(0.);
                let elapsed = elapsed + delta_sec;
                if elapsed >= duration {
                    if chest.attempts < 3 {
                        if let Some(node) =
                            self.scn_file.nodes.iter().find(|n| n.index == mechanism.id)
                        {
                            self.pickup_rewards.borrow_mut().extend(
                                node.chest_items(self.asset_mgr.game())
                                    .into_iter()
                                    .filter(|&id| id != 0)
                                    .map(|id| (id, 0)),
                            );
                        }
                    } else if role != 0 {
                        self.mechanism_sounds.borrow_mut().push("wa048".into());
                    }
                    let mut reward = chest.reward(role);
                    if self.asset_mgr.game() == crate::GameType::PAL3A {
                        reward.experience = 0;
                        if chest.attempts < 3
                            && let Some(node) =
                                self.scn_file.nodes.iter().find(|n| n.index == mechanism.id)
                        {
                            let (percent, variant) = chest.pal3a_exp_percent(
                                (node.nav_layer >> 8) as usize,
                                role as usize,
                                rng,
                            );
                            reward.pal3a_exp_percent = Some(percent);
                            if let Some(variant) = variant {
                                self.show_chest_reaction(role as usize, "OPEN_OBJ", variant);
                            }
                        }
                    }
                    self.chest_rewards.borrow_mut().push(reward);
                    ChestPhase::Opened
                } else {
                    ChestPhase::Opening { role, elapsed }
                }
            }
            phase => phase,
        };
        mechanism.state.chest = Some(chest);
    }

    fn controlled_mechanism_role(&self, name: &str) -> Option<ComRc<IEntity>> {
        self.mechanism_player
            .borrow()
            .as_ref()
            .filter(|(player, _)| player.name() == name)
            .and_then(|_| self.mechanism_role(name))
    }

    fn idle_mechanism_role(player: ComRc<IEntity>) {
        if let Some(controller) = RoleController::get_role_controller(player) {
            controller.inner::<RoleController>().idle();
        }
    }

    fn replace_broken_chest(&self, mechanism: &Mechanism) {
        let Some((ordinal, node)) = self
            .scn_file
            .nodes
            .iter()
            .enumerate()
            .find(|(_, n)| n.index == mechanism.id)
        else {
            return;
        };
        let Some(digit) = node
            .name
            .len()
            .checked_sub(5)
            .and_then(|i| node.name.as_bytes().get(i))
            .filter(|b| b.is_ascii_digit())
        else {
            return;
        };
        let Some(entity) = self.asset_mgr.load_object_item_cvd(
            &format!("wz20_{}.cvd", char::from(*digit)),
            mechanism.id,
            mechanism.active,
        ) else {
            return;
        };
        if self.nav.native {
            let bounds = cvd_entity::script_model_box(&entity);
            self.script_object_models.borrow_mut()[ordinal] =
                Some(ScriptLoadedModel { kind: 3, bounds });
        }
        Self::apply_position_rotation(
            entity.clone(),
            &node.position,
            node.rotation.to_radians(),
            node.rendered_pitch().to_radians(),
        );
        cvd_entity::configure_scene_materials(
            &entity,
            &self.scene.lighting(),
            &self.cpk_name,
            self.scn_file.is_night,
        );
        self.scene.remove_entities_by_name(&entity.name());
        self.scene.add_entity(entity);
    }

    fn update_transport(&self, mechanism: &mut Mechanism, delta_sec: f32) {
        let Some(path) = mechanism.path().cloned() else {
            return;
        };
        let Some(mut state) = mechanism.take_transport() else {
            return;
        };
        if let Some(name) = state.rider.as_ref() {
            let controlled = self
                .mechanism_player
                .borrow()
                .as_ref()
                .is_some_and(|(player, _)| player.name() == *name);
            if !controlled || self.mechanism_role(name).is_none() {
                state.rider = None;
                if state.phase == TransportPhase::Disembarking {
                    state.exit = None;
                    state.phase = if state.distance >= path.total() {
                        TransportPhase::End
                    } else {
                        TransportPhase::Start
                    };
                }
            }
        }
        match state.phase {
            TransportPhase::Start | TransportPhase::End => {}
            TransportPhase::Boarding => {
                let Some(mut approach) = state.approach.clone() else {
                    state.phase = TransportPhase::Start;
                    mechanism.put_transport(state);
                    return;
                };
                if self
                    .mechanism_player
                    .borrow()
                    .as_ref()
                    .is_none_or(|(player, _)| player.name() != approach.player)
                {
                    state.approach = None;
                    state.rider = None;
                    state.phase = if state.distance >= path.total() {
                        TransportPhase::End
                    } else {
                        TransportPhase::Start
                    };
                    mechanism.put_transport(state);
                    return;
                }
                let Some(player) = self.mechanism_role(&approach.player) else {
                    state.approach = None;
                    state.rider = None;
                    state.phase = if state.distance >= path.total() {
                        TransportPhase::End
                    } else {
                        TransportPhase::Start
                    };
                    mechanism.put_transport(state);
                    return;
                };
                match self.walk_mechanism_route(
                    &player,
                    mechanism.layer as usize,
                    &approach.target,
                    &mut approach.route,
                    delta_sec,
                ) {
                    PickupWalk::Arrived => {
                        state.rider = Some(approach.player);
                        state.approach = None;
                        if mechanism.mode() == 1 {
                            state.phase = TransportPhase::Select;
                        } else if state.distance >= path.total() {
                            state.phase = TransportPhase::Return;
                        } else {
                            state.phase = TransportPhase::Outbound;
                        }
                    }
                    PickupWalk::Moving => state.approach = Some(approach),
                    PickupWalk::Blocked => {
                        Self::idle_mechanism_role(player);
                        state.approach = None;
                        state.phase = if state.distance >= path.total() {
                            TransportPhase::End
                        } else {
                            TransportPhase::Start
                        };
                    }
                }
            }
            TransportPhase::Outbound | TransportPhase::Return => {
                let outbound = state.phase == TransportPhase::Outbound;
                let step = 100. * delta_sec;
                state.distance += if outbound { step } else { -step };
                let arrived = if outbound {
                    state.distance > path.total()
                } else {
                    state.distance < 0.
                };
                state.distance = state.distance.clamp(0., path.total());
                let (position, tangent) = path.point(state.distance);
                state.position = position;
                self.carry_transport_rider(&state, mechanism.layer, &position, &tangent, outbound);
                if arrived {
                    let travel = if outbound {
                        tangent
                    } else {
                        Vec3::scalar_mul(-1., &tangent)
                    };
                    let exit = Vec3::add(&position, &Vec3::scalar_mul(96., &travel));
                    if self.valid_transport_exit(mechanism.layer as usize, &exit) {
                        state.exit = Some(exit);
                        state.phase = TransportPhase::Disembarking;
                    } else if outbound {
                        state.phase = TransportPhase::Return;
                        state.distance = path.total();
                    } else {
                        state.phase = TransportPhase::Outbound;
                        state.distance = 0.;
                    }
                }
            }
            TransportPhase::Disembarking => {
                let Some(name) = state.rider.clone() else {
                    state.phase = if state.distance >= path.total() {
                        TransportPhase::End
                    } else {
                        TransportPhase::Start
                    };
                    mechanism.put_transport(state);
                    return;
                };
                let Some(player) = self.mechanism_role(&name) else {
                    state.rider = None;
                    state.exit = None;
                    state.phase = if state.distance >= path.total() {
                        TransportPhase::End
                    } else {
                        TransportPhase::Start
                    };
                    mechanism.put_transport(state);
                    return;
                };
                if self.walk_role_to(
                    &player,
                    mechanism.layer as usize,
                    &state.exit.unwrap(),
                    delta_sec,
                ) {
                    state.rider = None;
                    state.exit = None;
                    state.phase = if state.distance >= path.total() {
                        TransportPhase::End
                    } else {
                        TransportPhase::Start
                    };
                    if let Some(controller) = RoleController::get_role_controller(player) {
                        controller.inner::<RoleController>().idle();
                    }
                }
            }
            TransportPhase::Select => {
                let points = path.points();
                let index = state.waypoint.min(points.len() - 1);
                let direction = if index == 0 {
                    1
                } else if index + 1 == points.len() {
                    -1
                } else {
                    let toward = |next: usize| {
                        let mut value = Vec3::sub(&points[next], &points[index]);
                        value.y = 0.;
                        let length = value.norm();
                        if length > 0. {
                            Vec3::scalar_mul(1. / length, &value)
                        } else {
                            value
                        }
                    };
                    let previous = toward(index - 1);
                    let next = toward(index + 1);
                    let previous_dot =
                        previous.x * state.incoming.x + previous.z * state.incoming.z;
                    let next_dot = next.x * state.incoming.x + next.z * state.incoming.z;
                    if previous_dot > next_dot { -1 } else { 1 }
                };
                let next = (index as isize + direction as isize) as usize;
                let length = Vec3::sub(&points[next], &points[index]).norm();
                if length == 0. {
                    state.waypoint = next;
                } else {
                    state.direction = direction;
                    state.elapsed = 0.;
                    state.duration = length / 90.;
                    state.phase = TransportPhase::Segment;
                }
            }
            TransportPhase::Segment => {
                let points = path.points();
                let from = state.waypoint;
                let to = (from as isize + state.direction as isize) as usize;
                state.elapsed = (state.elapsed + delta_sec).min(state.duration);
                let fraction = if state.duration > 0. {
                    state.elapsed / state.duration
                } else {
                    1.
                };
                let position = Vec3::add(
                    &points[from],
                    &Vec3::scalar_mul(fraction, &Vec3::sub(&points[to], &points[from])),
                );
                state.position = position;
                let tangent = Vec3::sub(&points[to], &points[from]);
                self.carry_transport_rider(&state, mechanism.layer, &position, &tangent, true);
                if state.elapsed >= state.duration {
                    state.waypoint = to;
                    let length = tangent.norm();
                    let direction = if length > 0. {
                        Vec3::scalar_mul(1. / length, &tangent)
                    } else {
                        Vec3::new(0., 0., 1.)
                    };
                    let exit = Vec3::add(&position, &Vec3::scalar_mul(12., &direction));
                    if self.valid_transport_exit(mechanism.layer as usize, &exit) {
                        state.exit = Some(exit);
                        state.phase = TransportPhase::Disembarking;
                    } else {
                        state.phase = TransportPhase::Select;
                    }
                }
            }
        }
        mechanism.put_transport(state);
    }

    fn carry_transport_rider(
        &self,
        state: &super::mechanism::TransportState,
        layer: u16,
        position: &Vec3,
        tangent: &Vec3,
        forward: bool,
    ) {
        let Some(name) = &state.rider else {
            return;
        };
        let Some(player) = self.mechanism_role(name) else {
            return;
        };
        Self::carry_role(&player, position.y, layer);
        player.transform().borrow_mut().set_position(position);
        let facing = if forward {
            *tangent
        } else {
            Vec3::scalar_mul(-1., tangent)
        };
        if facing.x != 0. || facing.z != 0. {
            player
                .transform()
                .borrow_mut()
                .look_at(&Vec3::add(position, &facing));
        }
    }

    fn valid_transport_exit(&self, layer: usize, position: &Vec3) -> bool {
        self.nav
            .point_at(layer, position)
            .is_some_and(|point| point.distance_to_border != 0)
    }

    fn walk_role_to(
        &self,
        player: &ComRc<IEntity>,
        layer: usize,
        target: &Vec3,
        delta_sec: f32,
    ) -> bool {
        let mut position = player.transform().borrow().position();
        let remain = Vec3::sub(target, &position);
        let distance = remain.x.hypot(remain.z);
        let step = 100. * delta_sec;
        if distance > 0. {
            let amount = step.min(distance);
            position.x += remain.x * amount / distance;
            position.z += remain.z * amount / distance;
            if let Some(point) = self.nav.point_at(layer, &position) {
                position.y = point.height;
            }
            let transform = player.transform();
            transform
                .borrow_mut()
                .look_at(target)
                .set_position(&position);
            if let Some(controller) = RoleController::get_role_controller(player.clone()) {
                controller.inner::<RoleController>().walk();
            }
        }
        distance <= step
    }

    fn walk_pickup_to(
        &self,
        player: &ComRc<IEntity>,
        layer: usize,
        target: &Vec3,
        delta_sec: f32,
    ) -> PickupWalk {
        self.walk_interaction_to(player, layer, target, delta_sec, None)
    }

    fn walk_interaction_to(
        &self,
        player: &ComRc<IEntity>,
        layer: usize,
        target: &Vec3,
        delta_sec: f32,
        live_navigation: Option<&ScriptMutableNavigation>,
    ) -> PickupWalk {
        if self.nav.nav_file.maps.get(layer).is_none() {
            return if self.walk_role_to(player, layer, target, delta_sec) {
                PickupWalk::Arrived
            } else {
                PickupWalk::Moving
            };
        }
        let mut position = player.transform().borrow().position();
        let remain = Vec3::sub(target, &position);
        let distance = remain.x.hypot(remain.z);
        if distance == 0. {
            return PickupWalk::Arrived;
        }
        let amount = (100. * delta_sec).min(distance);
        let sample_step = self
            .nav
            .block_sizes
            .get(layer)
            .map(|block| block.0.min(block.1).abs() * 0.5)
            .unwrap_or(1.)
            .max(1.);
        let samples = (amount / sample_step).ceil().max(1.) as usize;
        let mut next = position;
        for sample in 1..=samples {
            let fraction = sample as f32 / samples as f32;
            next.x = position.x + remain.x * amount * fraction / distance;
            next.z = position.z + remain.z * amount * fraction / distance;
            let point = if self.nav.native {
                self.nav
                    .role_cell(layer, &next)
                    .filter(|&(x, z)| {
                        live_navigation.is_none_or(|nav| {
                            nav.cell(layer, x, z).is_some_and(|cell| cell.walkable)
                        })
                    })
                    .and_then(|(x, z)| self.nav.get_with_floor_block(layer, x, z, (12., 12.)))
            } else {
                self.nav.point_at(layer, &next)
            };
            let Some(point) = point else {
                return PickupWalk::Blocked;
            };
            if point.distance_to_border == 0 {
                return PickupWalk::Blocked;
            }
            next.y = point.height + if self.nav.native { 1. } else { 0. };
        }
        position = next;
        let transform = player.transform();
        transform
            .borrow_mut()
            .look_at(target)
            .set_position(&position);
        if let Some(controller) = RoleController::get_role_controller(player.clone()) {
            controller.inner::<RoleController>().walk();
        }
        if distance <= amount {
            PickupWalk::Arrived
        } else {
            PickupWalk::Moving
        }
    }

    fn walk_mechanism_route(
        &self,
        player: &ComRc<IEntity>,
        layer: usize,
        target: &Vec3,
        route: &mut Vec<Vec3>,
        delta_sec: f32,
    ) -> PickupWalk {
        while let Some(next) = route.first() {
            match self.walk_pickup_to(player, layer, next, delta_sec) {
                PickupWalk::Arrived => {
                    route.remove(0);
                }
                result => return result,
            }
        }
        self.walk_pickup_to(player, layer, target, delta_sec)
    }

    fn carry_role(player: &ComRc<IEntity>, height: f32, layer: u16) {
        let transform = player.transform();
        let mut position = {
            let transform = transform.borrow();
            transform.position()
        };
        position.y = height;
        transform.borrow_mut().set_position(&position);
        if let Some(controller) = RoleController::get_role_controller(player.clone()) {
            let rc = controller.inner::<RoleController>();
            rc.set_nav_layer(layer as usize);
            rc.sync_carried_position(position);
        }
    }

    fn update_switch_interaction(
        &self,
        mechanism: &mut Mechanism,
        delta_sec: f32,
    ) -> Option<FloorSwitchEvent> {
        let interaction = mechanism.state.interaction.as_ref()?;
        let Some(player) = self.mechanism_role(&interaction.player) else {
            // Scene changes/removal must not leave the interaction lock latched.
            mechanism.state.interaction = None;
            return None;
        };
        let controller = RoleController::get_role_controller(player.clone());
        match interaction.phase {
            SwitchPhase::Approach => {
                let mut route = interaction.route.clone();
                match self.walk_mechanism_route(
                    &player,
                    usize::from(mechanism.layer),
                    &interaction.target,
                    &mut route,
                    delta_sec,
                ) {
                    PickupWalk::Moving => {
                        mechanism.state.interaction.as_mut().unwrap().route = route;
                    }
                    PickupWalk::Arrived => {
                        if mechanism.kind == 27 {
                            mechanism.state.interaction.as_mut().unwrap().phase =
                                SwitchPhase::Action { started: false };
                        } else {
                            mechanism.begin_switch_action();
                        }
                    }
                    PickupWalk::Blocked => {
                        if let Some(controller) = &controller {
                            controller.inner::<RoleController>().idle();
                        }
                        mechanism.state.interaction = None;
                    }
                }
            }
            SwitchPhase::Action { started } => {
                let position = player.transform().borrow().position();
                let to = self
                    .get_root_object(mechanism.id as i32)
                    .map(|e| e.transform().borrow().position())
                    .unwrap_or(mechanism.position);
                if to.x != position.x || to.z != position.z {
                    player
                        .transform()
                        .borrow_mut()
                        .look_at(&Vec3::new(to.x, position.y, to.z));
                }
                let playing = if let Some(controller) = &controller {
                    let controller = controller.inner::<RoleController>();
                    if !controller.is_active() {
                        false
                    } else if !started {
                        // Native action 11 (0x414e30) resolves to c10.
                        controller.try_play_anim("c10", RoleAnimationRepeatMode::Repeat(1))
                    } else {
                        matches!(
                            controller.state(),
                            RoleState::PlayingAnimation | RoleState::AnimationHolding
                        )
                    }
                } else {
                    false
                };
                if playing {
                    if let Some(interaction) = &mut mechanism.state.interaction {
                        interaction.phase = SwitchPhase::Action { started: true };
                    }
                } else if mechanism.kind == 27 {
                    let Some(floor) = self.get_root_object(i32::from(mechanism.target)) else {
                        mechanism.state.interaction = None;
                        return None;
                    };
                    mechanism.flip_manual_switch();
                    let cutaway = mechanism.state.interaction.as_mut().unwrap();
                    cutaway.target = floor.transform().borrow().position();
                    cutaway.phase = SwitchPhase::FloorCutaway {
                        remaining: 1.5,
                        dispatched: false,
                    };
                    self.focus_camera_point(position, cutaway.target);
                } else {
                    mechanism.start_switch_animation();
                }
            }
            SwitchPhase::Animating => {}
            SwitchPhase::FloorCutaway {
                remaining,
                dispatched,
            } => {
                let position = player.transform().borrow().position();
                let remaining = remaining - delta_sec;
                if remaining > 0. {
                    self.focus_camera_point(position, interaction.target);
                    mechanism.state.interaction.as_mut().unwrap().phase =
                        SwitchPhase::FloorCutaway {
                            remaining,
                            dispatched,
                        };
                } else if dispatched {
                    self.focus_camera_role(position, Some(player));
                    mechanism.state.interaction = None;
                    return Some(FloorSwitchEvent::Release);
                } else {
                    mechanism.state.interaction.as_mut().unwrap().phase =
                        SwitchPhase::FloorCutaway {
                            remaining: 1.5,
                            dispatched: true,
                        };
                    return Some(FloorSwitchEvent::Dispatch);
                }
            }
        }
        None
    }

    pub fn name(&self) -> &str {
        &self.cpk_name
    }

    pub fn sub_name(&self) -> &str {
        &self.scn_name
    }

    pub(crate) fn scn_roles(&self) -> &[crate::openpal3::loaders::scn_loader::ScnRole] {
        &self.scn_file.roles
    }

    pub(crate) fn prepare_bee(&self) -> bool {
        self.bee
            .get_or_init(|| {
                let bee = super::bee::BeeGuide::load(&self.asset_mgr)?;
                self.scene.add_entity(bee.entity.clone());
                Some(RefCell::new(bee))
            })
            .is_some()
    }

    pub(crate) fn launch_bee(&self, origin: Vec3, layer: i32, x: i32, z: i32) -> bool {
        let layer = (layer & 1) as usize;
        if layer >= self.nav.nav_file.maps.len() || !self.prepare_bee() {
            return false;
        }
        let min = self.nav_min_coord(layer);
        // Native 0x434b60 initializes opcode 154's grid unit independently of map extents.
        const GRID_UNIT: f32 = 12.;
        let target = Vec3::new(
            min.x + (x as f32 + 0.5) * GRID_UNIT,
            self.nav.get(layer, x, z).map_or(0., |point| point.height),
            min.z + (z as f32 + 0.5) * GRID_UNIT,
        );
        let Some(Some(bee)) = self.bee.get() else {
            return false;
        };
        bee.borrow_mut().launch(origin, target);
        true
    }

    pub(crate) fn scene_type(&self) -> u32 {
        self.scn_file.scene_type
    }

    pub(crate) fn initialize_player_camera(&self, position: Vec3) {
        self.initialize_scene_camera(position, true, None);
    }

    pub(crate) fn initialize_scene_camera(
        &self,
        position: Vec3,
        following: bool,
        previous_direction: Option<(f32, f32)>,
    ) {
        let mut follow = self.adventure_camera.borrow_mut();
        if follow.is_none() {
            let scene_type = self.scene_type();
            let mut camera =
                super::adventure_camera::AdventureCamera::new(position, scene_type == 1);
            let pal3a = self.asset_mgr.game() == crate::GameType::PAL3A;
            // PAL3A 528c4f publishes the orbit target; PAL3 53e4ab uses the eye.
            camera.set_listener_at_target(pal3a);
            // PAL3A's 24-entry table at 0x581074 is only used for type-2 scenes.
            let mirrored = pal3a
                && scene_type == 2
                && self.name().eq_ignore_ascii_case("m19")
                && matches!(
                    self.sub_name().to_ascii_lowercase().as_bytes(),
                    [b'5', b'a'..=b'h'] | [b'6', b'a'..=b'n'] | b"7" | b"8"
                );
            camera.set_following(following);
            camera.apply_scene_entry(&mut self.scene.camera_mut(), mirrored, previous_direction);
            *follow = Some(camera);
        }
    }

    pub(crate) fn camera_horizontal_direction(&self) -> Option<(f32, f32)> {
        self.adventure_camera
            .borrow()
            .as_ref()
            .and_then(super::adventure_camera::AdventureCamera::horizontal_direction)
    }

    pub(crate) fn bind_ambient_sounds(
        &self,
        state: &crate::openpal3::states::global_state::GlobalState,
    ) {
        let mut sounds = self.ambient_sounds.borrow_mut();
        if sounds.is_some() {
            return;
        }
        let game = self.asset_mgr.game();
        *sounds = Some(
            self.scn_file
                .nodes
                .iter()
                .enumerate()
                .filter_map(|(slot, node)| {
                    let interval = node.ambient_sound_interval(game)?;
                    let data = match self.asset_mgr.load_snd_data(&node.name) {
                        Ok(data) => data,
                        Err(error) => {
                            log::warn!("Cannot load field ambience {}: {error}", node.name);
                            return None;
                        }
                    };
                    let mut source = state.create_sound_source();
                    source.set_data(data, radiance::audio::Codec::Wav);
                    source.set_relative(false);
                    source.set_position([node.position.x, node.position.y, node.position.z]);
                    source.set_reference_distance(AmbientSound::NEAR);
                    source.set_max_distance(AmbientSound::FAR);
                    Some(AmbientSound {
                        slot,
                        position: node.position,
                        interval,
                        elapsed: 0.,
                        started_loop: false,
                        source,
                    })
                })
                .collect(),
        );
    }

    pub(crate) fn update_locked_camera(&self, position: Vec3, delta_sec: f32) {
        if !self.treasure_mouse_active() {
            self.update_player_camera(position, delta_sec, 0.);
        }
    }

    pub(crate) fn start_camera_tween(
        &self,
        player: Vec3,
        target: super::CameraTweenTarget,
        duration: f32,
        easing: i32,
    ) {
        self.initialize_player_camera(player);
        if let Some(camera) = self.adventure_camera.borrow_mut().as_mut() {
            camera.start_tween(target, duration, easing);
        }
    }

    pub(crate) fn step_camera_tween(&self, delta: f32) -> bool {
        if let Some(camera) = self.adventure_camera.borrow_mut().as_mut()
            && camera.step_tween(delta, || u32::from(rand::random::<u16>() & 0x7fff))
        {
            camera.apply(&mut self.scene.camera_mut());
            return true;
        }
        false
    }

    pub(crate) fn turn_player_camera_with_wheel(&self, position: Vec3, notches: f32) {
        if notches != 0. {
            self.initialize_player_camera(position);
            if let Some(camera) = self.adventure_camera.borrow_mut().as_mut() {
                camera.set_wheel_turn(notches);
            }
        }
    }

    /// Right-button drag camera rotation (dx in screen pixels).
    #[cfg(ohos)]
    pub(crate) fn turn_player_camera_drag(&self, position: Vec3, dx: f32) {
        if dx != 0. {
            self.initialize_player_camera(position);
            if let Some(camera) = self.adventure_camera.borrow_mut().as_mut() {
                camera.drag_turn(dx);
                camera.apply(&mut self.scene.camera_mut());
            }
        }
    }

    pub(crate) fn update_player_camera(&self, position: Vec3, delta_sec: f32, yaw_input: f32) {
        self.initialize_player_camera(position);
        let bounds = self
            .nav
            .nav_file
            .maps
            .first()
            .map(|map| (map.min_coord, map.max_coord));
        if let Some(follow) = self.adventure_camera.borrow_mut().as_mut()
            && follow.advance(position, bounds, delta_sec, yaw_input, |id| {
                if let Some(entity) = self.get_root_object(i32::from(id)) {
                    return Some(entity.transform().borrow().position());
                }
                let slot = self
                    .scn_file
                    .nodes
                    .iter()
                    .position(|node| node.index == id)?;
                self.script_object_pose(slot).map(|pose| pose.0)
            })
        {
            follow.apply(&mut self.scene.camera_mut());
        }
    }

    pub(crate) fn set_camera_following(&self, player: Vec3, following: bool) {
        self.initialize_player_camera(player);
        if let Some(camera) = self.adventure_camera.borrow_mut().as_mut() {
            camera.set_following(following);
        }
    }

    pub(crate) fn camera_following(&self) -> bool {
        self.adventure_camera
            .borrow()
            .as_ref()
            .is_none_or(super::adventure_camera::AdventureCamera::is_following)
    }

    pub(crate) fn camera_distance(&self, player: Vec3) -> f32 {
        self.initialize_player_camera(player);
        self.adventure_camera.borrow().as_ref().unwrap().distance()
    }

    pub(crate) fn set_camera_distance(&self, player: Vec3, distance: f32) {
        self.initialize_player_camera(player);
        if let Some(camera) = self.adventure_camera.borrow_mut().as_mut() {
            camera.set_distance(distance);
            camera.apply(&mut self.scene.camera_mut());
        }
    }

    pub(crate) fn set_camera_yaw(&self, player: Vec3, yaw: f32) {
        self.initialize_player_camera(player);
        if let Some(camera) = self.adventure_camera.borrow_mut().as_mut() {
            camera.set_yaw(yaw);
            camera.apply(&mut self.scene.camera_mut());
        }
    }

    pub(crate) fn set_camera_horizontal_direction(&self, player: Vec3, x: f32, z: f32) {
        self.initialize_player_camera(player);
        if let Some(camera) = self.adventure_camera.borrow_mut().as_mut() {
            camera.set_horizontal_direction(x, z);
        }
    }

    pub(crate) fn clear_camera_horizontal_direction(&self) {
        if let Some(camera) = self.adventure_camera.borrow_mut().as_mut() {
            camera.clear_horizontal_direction();
        }
    }

    pub(crate) fn set_world_rotation(&self, player: Vec3, rotation: Vec3) {
        self.initialize_player_camera(player);
        if let Some(camera) = self.adventure_camera.borrow_mut().as_mut() {
            camera.set_world_rotation(rotation);
            camera.apply(&mut self.scene.camera_mut());
        }
    }

    #[cfg(test)]
    pub(crate) fn world_rotation(&self) -> Option<Vec3> {
        self.adventure_camera
            .borrow()
            .as_ref()
            .map(super::adventure_camera::AdventureCamera::world_rotation)
    }

    pub(crate) fn camera_movement_basis(&self) -> Option<radiance::math::Mat44> {
        self.adventure_camera
            .borrow()
            .as_ref()
            .map(super::adventure_camera::AdventureCamera::movement_basis)
    }

    pub(crate) fn team_ground_height(&self, layer: usize, position: Vec3) -> f32 {
        self.nav.role_ground_height(layer, &position)
    }

    pub(crate) fn set_camera_preset(&self, player: Vec3, preset: i32) {
        self.initialize_player_camera(player);
        if let Some(camera) = self.adventure_camera.borrow_mut().as_mut() {
            camera.set_preset(player, preset);
            camera.apply(&mut self.scene.camera_mut());
        }
    }

    pub(crate) fn set_script_camera_eye(
        &self,
        player: Vec3,
        eye: Vec3,
        yaw: f32,
        pitch: f32,
        distance: f32,
    ) {
        self.initialize_player_camera(player);
        if let Some(camera) = self.adventure_camera.borrow_mut().as_mut() {
            camera.set_eye(eye, yaw, pitch, distance);
            camera.apply(&mut self.scene.camera_mut());
        }
    }

    pub(crate) fn camera_pose(&self, player: Vec3) -> super::AdventureCameraPose {
        self.initialize_player_camera(player);
        self.adventure_camera.borrow().as_ref().unwrap().pose()
    }

    pub(crate) fn restore_camera_pose(&self, player: Vec3, pose: super::AdventureCameraPose) {
        self.initialize_player_camera(player);
        if let Some(camera) = self.adventure_camera.borrow_mut().as_mut() {
            camera.restore_pose(pose);
            camera.apply(&mut self.scene.camera_mut());
        }
    }

    /// Snapshot the live field camera for persistence. `None` before the
    /// adventure camera has been initialized for the current scene.
    pub(crate) fn camera_snapshot(
        &self,
    ) -> Option<super::adventure_camera::AdventureCameraSnapshot> {
        self.adventure_camera
            .borrow()
            .as_ref()
            .map(super::adventure_camera::AdventureCamera::snapshot)
    }

    /// Apply a persisted field-camera view after the scene camera was
    /// initialized for a load.
    pub(crate) fn restore_camera_snapshot(
        &self,
        player: Vec3,
        snapshot: super::adventure_camera::AdventureCameraSnapshot,
    ) {
        self.initialize_player_camera(player);
        if let Some(camera) = self.adventure_camera.borrow_mut().as_mut() {
            camera.restore_snapshot(snapshot);
            camera.apply(&mut self.scene.camera_mut());
        }
    }

    pub(crate) fn focus_camera_point(&self, player: Vec3, point: Vec3) {
        self.initialize_player_camera(player);
        if let Some(camera) = self.adventure_camera.borrow_mut().as_mut() {
            camera.focus_point(point);
        }
    }

    pub(crate) fn focus_camera_role(&self, player: Vec3, role: Option<ComRc<IEntity>>) {
        self.initialize_player_camera(player);
        if let Some(camera) = self.adventure_camera.borrow_mut().as_mut()
            && camera.focus_role(role)
        {
            camera.apply(&mut self.scene.camera_mut());
        }
    }

    pub(crate) fn focus_camera_object(&self, player: Vec3, id: u16) {
        self.initialize_player_camera(player);
        if let Some(camera) = self.adventure_camera.borrow_mut().as_mut() {
            camera.focus_object(id);
        }
    }

    fn treasure_mouse_target(&self) -> Option<(Vec3, usize)> {
        // Native 0x421ea0 chooses the first active type24 with parameter1 == 1.
        self.mechanisms
            .borrow()
            .iter()
            .find(|m| m.mouse_searchable())
            .map(|m| (m.position, m.layer as usize))
    }

    pub(crate) fn prepare_treasure_mouse(&self) -> bool {
        if self.asset_mgr.game() != crate::GameType::PAL3 {
            return false;
        }
        let Some((_, layer)) = self.treasure_mouse_target() else {
            return true;
        };
        if layer >= self.nav.nav_file.maps.len() {
            return false;
        }
        self.mouse
            .get_or_init(|| {
                let mouse = super::treasure_mouse::TreasureMouse::load(&self.asset_mgr)?;
                self.scene.add_entity(mouse.entity.clone());
                Some(RefCell::new(mouse))
            })
            .is_some()
    }

    pub(crate) fn launch_treasure_mouse(&self, leader: Vec3) {
        let Some((target, layer)) = self.treasure_mouse_target() else {
            self.mechanism_notices
                .borrow_mut()
                .push("没有找到宝物".into());
            return;
        };
        if !self.prepare_treasure_mouse() {
            return;
        }
        if let Some(Some(mouse)) = self.mouse.get() {
            let eye = self.scene.camera().transform().position();
            // Native 0x416490 -> 0x412230 snaps the rat to its navigation layer + 1.
            // The camera still targets the treasure's authored position.
            let draw_position = Vec3::new(
                target.x,
                self.get_height(layer, self.scene_coord_to_nav_coord(layer, &target)) + 1.,
                target.z,
            );
            mouse
                .borrow_mut()
                .launch(eye, leader, target, draw_position);
        }
    }

    pub(crate) fn treasure_mouse_active(&self) -> bool {
        self.mouse
            .get()
            .and_then(Option::as_ref)
            .is_some_and(|mouse| mouse.borrow().active())
    }

    pub(crate) fn update_treasure_mouse(&self, delta_sec: f32) {
        if let Some(Some(mouse)) = self.mouse.get() {
            if let Some(eye) = mouse.borrow_mut().update(delta_sec) {
                self.scene.camera_mut().transform_mut().set_position(&eye);
            }
        }
    }

    pub fn nav(&self) -> &Nav {
        &self.nav
    }

    pub(crate) fn minimap_layers(&self) -> &[crate::openpal3::loaders::nav_loader::NavMap] {
        &self.nav.nav_file.maps
    }

    pub(crate) fn minimap_first_role_position(&self) -> Option<Vec3> {
        let roles = self.source_role_entities.borrow();
        let role = roles.first()?.as_ref()?;
        Some(role.transform().borrow().position())
    }

    pub(crate) fn player_movement_target(
        &self,
        layer: usize,
        position: Vec3,
        direction: Vec3,
        delta_sec: f32,
        keyboard_speed: Option<f32>,
        pass_through_wall: bool,
        controller: Option<&RoleController>,
    ) -> Option<Vec3> {
        if !delta_sec.is_finite() || delta_sec < 0. {
            return None;
        }
        let Ok(nav) = self.script_mutable_navigation() else {
            // Maps without a verified live object grid retain their previous collision checks.
            let speed = keyboard_speed.unwrap_or(175.);
            let mut target = Vec3::add(&position, &Vec3::scalar_mul(speed * delta_sec, &direction));
            if !pass_through_wall
                && self.get_distance_to_border_by_scene_coord(layer, &target) <= f32::EPSILON
            {
                return None;
            }
            target.y = self.get_height(layer, self.scene_coord_to_nav_coord(layer, &target));
            return Some(target);
        };
        let velocity = super::ScriptVelocity {
            current: Vec3::scalar_mul(
                keyboard_speed.unwrap_or(200.),
                &Vec3::new(direction.x, 0., direction.z),
            ),
            desired: Vec3::new_zeros(),
            acceleration: Vec3::new_zeros(),
        };
        let mut target = velocity.candidate(position, delta_sec)?;
        if self.asset_mgr.game() == crate::GameType::PAL3A && !pass_through_wall {
            let (x, z) = self.nav.role_cell(layer, &target)?;
            let cell = nav.cell(layer, x, z)?;
            let raw_height = self.nav.nav_file.maps[layer].map[z as usize][x as usize].height;
            if let Some(floor) = nav.moving_floor_height(layer, (x, z), raw_height) {
                // PAL3A 412623 checks raw uphill terrain before the live floor.
                let height = if raw_height > position.y {
                    raw_height
                } else {
                    floor
                };
                if (f64::from(height) - f64::from(position.y)).abs() > 25. {
                    if let Some(controller) = controller {
                        controller.place_script_position(position);
                    }
                    return None;
                }
                if cell.clearance < 2 {
                    return None;
                }
            } else if cell.clearance >= 2 && nav.grid(layer)?.object_at((x, z)).is_none() {
                if (f64::from(raw_height) - f64::from(position.y)).abs() > 28. {
                    return None;
                }
            }
        }
        let walkable = |candidate| {
            let Some((x, z)) = self.nav.role_cell(layer, &candidate) else {
                return false;
            };
            if self.asset_mgr.game() == crate::GameType::PAL3A
                && nav
                    .grid(layer)
                    .and_then(|grid| grid.object_at((x, z)))
                    .and_then(|slot| nav.object(usize::from(slot)))
                    .is_some_and(|object| object.predicate.active && object.predicate.kind == 51)
            {
                // PAL3A 0x4121b3 checks the same actor-height predicate as separation.
                let min_clearance = controller.map_or(2, RoleController::separation_min_clearance);
                return nav
                    .actor_path_cell(layer, (x, z), min_clearance, position.y)
                    .is_some_and(|cell| cell.walkable);
            }
            nav.cell(layer, x, z).is_some_and(|cell| cell.walkable)
        };
        if !pass_through_wall && !walkable(target) {
            target = controller
                .filter(|_| self.asset_mgr.game().is_pal3_family())?
                .player_wall_slide(position, target, walkable)?;
        }
        self.nav.role_cell(layer, &target)?;
        target.y = self.nav.role_ground_height(layer, &target) + 1.;
        if (f64::from(target.y) - f64::from(position.y)).abs() > 45. {
            return None;
        }
        Some(target)
    }

    pub(crate) fn clear_ground_control(&self) {
        self.ground_controlled_player.borrow_mut().take();
    }

    pub(crate) fn update_player_layer(
        &self,
        player: &ComRc<IEntity>,
        controller: &RoleController,
        has_movement_input: bool,
    ) -> Option<(usize, Vec3)> {
        {
            let mut active = self.ground_controlled_player.borrow_mut();
            if !active
                .as_ref()
                .is_some_and(|role| std::ptr::eq(&**role, &**player))
            {
                // Both originals keep ground control (mode 3) after clearing velocity on release.
                *active = has_movement_input.then(|| player.clone());
            }
            active.as_ref()?;
        }

        let position = player.transform().borrow().position();
        let (next_layer, mut target) = self.nav.player_layer_transition(
            controller.nav_layer(),
            position,
            controller.horizontal_facing(),
        )?;
        target.y = self.nav.role_ground_height(next_layer, &target) + 1.;
        controller.set_nav_layer(next_layer);
        player.transform().borrow_mut().set_position(&target);
        controller.sync_external_position(target);
        Some((next_layer, target))
    }

    #[cfg(test)]
    pub(super) fn nav_rc(&self) -> Rc<Nav> {
        self.nav.clone()
    }

    #[cfg(test)]
    pub(super) fn register_source_role_for_test(&self, ordinal: usize, entity: ComRc<IEntity>) {
        self.source_role_entities.borrow_mut()[ordinal] = Some(entity);
    }

    pub fn nav_min_coord(&self, layer: usize) -> Vec3 {
        self.nav.nav_file.maps[layer].min_coord
    }

    pub fn nav_block_size(&self, layer: usize) -> (f32, f32) {
        self.nav.block_sizes[layer]
    }

    pub fn get_distance_to_border_by_scene_coord(&self, layer: usize, coord: &Vec3) -> f32 {
        let nav_coord = self.scene_coord_to_nav_coord(layer, coord);
        if nav_coord.0.floor() as u32 >= self.nav.nav_file.maps[layer].width
            || nav_coord.1.floor() as u32 >= self.nav.nav_file.maps[layer].height
        {
            return 0.;
        }

        let nav_coord_floor = (
            (nav_coord.0.floor() as usize)
                .clamp(0, self.nav.nav_file.maps[layer].width as usize - 1),
            (nav_coord.1.floor() as usize)
                .clamp(0, self.nav.nav_file.maps[layer].height as usize - 1),
        );

        let nav_coord_ceil = (
            (nav_coord.0.ceil() as usize)
                .clamp(0, self.nav.nav_file.maps[layer].width as usize - 1),
            (nav_coord.1.ceil() as usize)
                .clamp(0, self.nav.nav_file.maps[layer].height as usize - 1),
        );
        let distance_floor = self
            .nav
            .get(layer, nav_coord_floor.0 as i32, nav_coord_floor.1 as i32)
            .unwrap();
        let _distance_ceil = &self.nav.nav_file.maps[layer].map[nav_coord_ceil.1][nav_coord_ceil.0];
        /*std::cmp::min(
            distance_floor.distance_to_border,
            distance_ceil.distance_to_border,
        ) as f32*/
        distance_floor.distance_to_border as f32
    }

    pub(crate) fn poll_nav_trigger(&self, layer: usize, coord: &Vec3) -> Option<u32> {
        let nav_coord = self.scene_coord_to_nav_coord(layer, coord);
        let nav_coord = (nav_coord.0 as i32, nav_coord.1 as i32);
        let triggers = self.nav_triggers.borrow();
        let current = triggers.iter().position(|trigger| {
            (trigger.node_type == 14 || (trigger.node_type == 0 && trigger.layer as usize == layer))
                && Self::test_coord_in_bound(
                    nav_coord,
                    (trigger.nav_coord_min, trigger.nav_coord_max),
                )
        });
        if self.asset_mgr.game().is_pal3_family()
            && self.last_nav_trigger.replace(current) == current
        {
            return None;
        }
        current.map(|index| triggers[index].sce_proc_id)
    }

    fn test_coord_in_bound(coord: (i32, i32), boundary: ((i32, i32), (i32, i32))) -> bool {
        coord.0 >= boundary.0.0
            && coord.1 >= boundary.0.1
            && coord.0 <= boundary.1.0
            && coord.1 <= boundary.1.1
    }

    pub fn test_nav_layer_trigger(&self, layer: usize, coord: &Vec3) -> bool {
        if let Some(layer_triggers) = &self.nav.nav_file.maps[layer].layer_triggers {
            let nav_coord = self
                .nav
                .round_nav_coord(layer, self.scene_coord_to_nav_coord(layer, coord));
            for trigger in layer_triggers {
                if Self::test_coord_in_bound(
                    nav_coord,
                    (trigger.nav_coord_min, trigger.nav_coord_max),
                )
                /*|| Self::test_coord_in_bound(
                    nav_coord.1,
                    (trigger.nav_coord_min, trigger.nav_coord_max),
                ) */
                {
                    return true;
                }
            }
        }

        false
    }

    pub fn test_aabb_trigger(&self, coord: &Vec3) -> Option<u32> {
        const R: f32 = 50.;
        for trigger in &*self.aabb_triggers.borrow() {
            log::debug!(
                "Testing Aabb {:?} {:?} {:?}",
                &trigger.aabb_coord2,
                &trigger.aabb_coord1,
                &coord
            );
            if Self::test_sphere_aabb(coord, R, &trigger.aabb_coord1, &trigger.aabb_coord2) {
                return Some(trigger.sce_proc_id);
            }
        }

        None
    }

    pub fn test_item_trigger(&self, coord: &Vec3) -> Option<u32> {
        const D: f32 = 100.;
        let player_layer = self
            .mechanism_player
            .borrow()
            .as_ref()
            .map(|(_, layer)| *layer);
        for trigger in &*self.item_triggers.borrow() {
            if trigger.sce_proc_id == 0 || player_layer.is_some_and(|layer| layer != trigger.layer)
            {
                continue;
            }
            let Some(entity) = self.get_root_object(trigger.id as i32) else {
                continue;
            };
            if !entity.visible() {
                continue;
            }
            let position = entity.transform().borrow().position();
            log::debug!(
                "Testing item trigger {:?} {:?} {}",
                &position,
                &coord,
                Vec3::sub(coord, &position).norm2(),
            );
            if Vec3::sub(coord, &position).norm2() < D * D {
                return Some(trigger.sce_proc_id);
            }
        }

        None
    }

    pub fn test_role_trigger(&self, coord: &Vec3, exclude_role: i32) -> Option<u32> {
        const D: f32 = 100.;
        let excluded = format!("ROLE_{exclude_role}");
        for role in self.scene.entities() {
            if role.name() == excluded || !role.visible() {
                continue;
            }

            let role_position = role.transform().borrow().position();
            if Vec3::sub(coord, &role_position).norm2() < D * D {
                let Some(role_model) = RoleController::get_role_controller(role.clone()) else {
                    continue;
                };

                let proc_id = role_model.inner::<RoleController>().proc_id();
                if proc_id > 0 {
                    return Some(proc_id as u32);
                }
            }
        }

        None
    }

    fn select_field_npc(
        &self,
        layer: usize,
        position: &Vec3,
        controlled_role: i32,
    ) -> Option<(ComRc<IEntity>, u32)> {
        let player = self.get_role_entity(controlled_role)?;
        let player_ctrl = RoleController::get_role_controller(player.clone())?;
        let player_ctrl = player_ctrl.inner::<RoleController>();
        let frame_position = player_ctrl.physical_position();
        let [fx, fy, fz] = player_ctrl.forward_vector();
        let forward = Vec3::normalized(&Vec3::new(fx, fy, fz));
        let close = if self.asset_mgr.game() == crate::GameType::PAL3A {
            72.
        } else {
            24.
        };
        let entities = self.scene.entities();
        let mut nearest = None;
        let mut nearest_distance = f32::MAX;

        // Both retail selectors scan authored roles before the five party slots.
        for party in [false, true] {
            for entity in &entities {
                if entity.ptr_value() == player.ptr_value() || !entity.visible() {
                    continue;
                }
                let Some(owner) = RoleController::get_role_controller(entity.clone()) else {
                    continue;
                };
                let role = owner.inner::<RoleController>();
                if !role.is_active()
                    || role.is_field_party_member() != party
                    || (party && entity.name() == "ROLE_5")
                    || (!party && role.nav_layer() != layer)
                {
                    continue;
                }

                let target = role.physical_position();
                let offset = Vec3::sub(&target, &frame_position);
                let distance = offset.norm();
                if !distance.is_finite() || distance > 435. {
                    continue;
                }
                let close = if party { 96. } else { close };
                if distance >= close {
                    let facing = Vec3::dot(&forward, &offset) / distance;
                    if !facing.is_finite() || facing <= 0.87 {
                        continue;
                    }
                    if !party && !self.npc_line_visible(layer, &frame_position, &target) {
                        continue;
                    }
                }

                let center = entity.transform().borrow().position();
                let distance = Vec3::sub(position, &center).norm();
                if distance < nearest_distance {
                    nearest_distance = distance;
                    nearest = Some((
                        entity.clone(),
                        role.proc_id().max(0) as u32,
                        role.separation_radius(),
                    ));
                }
            }
        }

        let (entity, proc, radius) = nearest?;
        (nearest_distance - radius <= 54.).then_some((entity, proc))
    }

    fn npc_line_visible(&self, layer: usize, from: &Vec3, to: &Vec3) -> bool {
        let Some((from, to)) = self
            .nav
            .role_cell(layer, from)
            .zip(self.nav.role_cell(layer, to))
        else {
            return false;
        };
        match self.script_live_line_visible(layer, from, to) {
            Ok(visible) => visible,
            Err(error) => {
                log::warn!("Cannot check PAL3 field NPC visibility: {error:#}");
                false
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn field_pointer(
        &self,
        player: &RoleController,
        pointer: ([f32; 2], [f32; 2]),
    ) -> Option<FieldPointer> {
        self.field_pointer_with_steering(player, pointer, false)
    }

    pub(crate) fn field_pointer_with_steering(
        &self,
        player: &RoleController,
        pointer: ([f32; 2], [f32; 2]),
        held_drag: bool,
    ) -> Option<FieldPointer> {
        if !player.is_active() || self.treasure_mouse_active() || self.mechanism_input_locked() {
            return None;
        }
        let (size, mouse) = pointer;
        let camera = self.scene.camera();
        let ray = PickRay::from_screen(&camera, size, mouse)?;
        let far = camera.far_clip();
        let position = player.physical_position();
        let layer = player.nav_layer();
        let steering = || {
            let point =
                pick_steering_layer(&ray, self.nav.nav_file.unknown2.get(layer), far, position.y)?;
            let Ok(nav) = self.script_mutable_navigation() else {
                return Some(point);
            };
            let walkable = |cell| {
                nav.actor_path_cell(layer, cell, player.separation_min_clearance(), position.y)
                    .is_some_and(|cell| cell.walkable)
            };
            if self.nav.role_cell(layer, &point).is_some_and(walkable)
                && point.y >= self.nav.role_ground_height(layer, &point) - 45.
            {
                return Some(point);
            }
            let height = player.script_logical_height().unwrap_or(position.y);
            self.nav
                .pick_walkable_floor(layer, &ray, height, point, walkable)
                .or(Some(point))
        };
        let held_steering = || held_drag.then(steering).flatten();
        let depth = |entity: &ComRc<IEntity>, min: Vec3, max: Vec3| {
            let (min, max) = radiance::math::transform_aabb(
                [min.x, min.y, min.z],
                [max.x, max.y, max.z],
                entity.transform().borrow().matrix(),
            );
            ray.bounds_depth(min, max, far)
        };
        let object_depth = |entity: &ComRc<IEntity>| {
            if !entity.visible() {
                return None;
            }
            if let Some((min, max)) =
                cvd_entity::model_bounds(entity).or_else(|| Self::mechanism_bounds(entity))
            {
                depth(entity, min, max)
            } else {
                let center = entity.transform().borrow().position();
                ray.bounds_depth(
                    [center.x - 12., center.y, center.z - 12.],
                    [center.x + 12., center.y + 24., center.z + 12.],
                    far,
                )
            }
        };
        let mut npc_hit: Option<(f32, ComRc<IEntity>, ComRc<IRoleController>)> = None;
        for entity in self.scene.entities() {
            let Some(owner) = RoleController::get_role_controller(entity.clone()) else {
                continue;
            };
            let npc = owner.inner::<RoleController>();
            if std::ptr::eq(npc, player)
                || !entity.visible()
                || !npc.is_active()
                || npc.nav_layer() != layer
                || npc.allows_object_interaction_fallback()
                || (npc.is_field_party_member() && entity.name() == "ROLE_5")
                || Vec3::sub(&npc.physical_position(), &position).norm2() > 435_f32.powi(2)
            {
                continue;
            }
            if let Some(depth) = npc
                .collision_bounds()
                .and_then(|(min, max)| depth(&entity, min, max))
                && npc_hit
                    .as_ref()
                    .is_none_or(|(nearest, ..)| depth < *nearest)
            {
                npc_hit = Some((depth, entity, owner));
            }
        }
        let game = self.asset_mgr.game();
        let mut object_hit: Option<((f32, u8), u16, Vec3)> = None;
        for node in &self.scn_file.nodes {
            let mechanism = Self::is_field_mechanism_kind(node.node_type);
            let coin_throw =
                game == crate::GameType::PAL3 && node.node_type == ScnNodeTypes::COIN_THROW;
            let (hit, center) = if coin_throw {
                (
                    coin_throw::ray_depth(
                        ray.point_at(0.),
                        ray.direction(),
                        node.aabb_trigger_coord1,
                        node.aabb_trigger_coord2,
                    ),
                    node.position,
                )
            } else if (mechanism || self.is_field_interaction_node(node))
                && let Some(entity) = self.get_root_object(i32::from(node.index))
            {
                (
                    object_depth(&entity),
                    entity.transform().borrow().position(),
                )
            } else {
                continue;
            };
            // Keep mechanism, special-node, then coin-throw order at equal ray depth.
            let order = if mechanism {
                0
            } else if coin_throw {
                2
            } else {
                1
            };
            if let Some(depth) = hit
                && object_hit
                    .as_ref()
                    .is_none_or(|(nearest, ..)| (depth, order) < *nearest)
            {
                object_hit = Some(((depth, order), node.index, center));
            }
        }
        // Bounds still choose a hit within each picker. Retail compares those
        // two hits by actor-relative 3D distance, then checks interaction state.
        if let Some((_, entity, owner)) = npc_hit {
            let npc = owner.inner::<RoleController>();
            if object_hit.is_none_or(|(_, _, center)| {
                Vec3::sub(&npc.physical_position(), &position).norm2()
                    < Vec3::sub(&center, &position).norm2()
            }) {
                let proc = npc.proc_id().max(0) as u32;
                let show_cursor = !npc.is_field_monster()
                    && (proc != 0
                        || (game == crate::GameType::PAL3A
                            && npc.uses_pal3a_companion_interaction()));
                return Some(FieldPointer {
                    hover_steering: held_steering(),
                    cursor: show_cursor.then_some(FieldPointerCursor::Npc),
                    target: FieldPointerTarget::Npc(
                        self.field_npc_action(entity, npc, proc)
                            .unwrap_or(WorldInteraction::ConsumedNpc),
                    ),
                });
            }
        }
        if let Some((_, id, center)) = object_hit
            && self.field_pointer_object_available(id, layer, position, center)
        {
            return Some(FieldPointer {
                hover_steering: held_steering(),
                cursor: Some(FieldPointerCursor::Object),
                target: FieldPointerTarget::Object(id),
            });
        }
        let steering = steering();
        let ground = pick_world(&ray, &self.nav.nav_file.unknown2, far, position.y);
        if self.jump_target(player, position, ground, None).is_some() {
            return Some(FieldPointer {
                hover_steering: steering,
                cursor: Some(FieldPointerCursor::Jump),
                target: FieldPointerTarget::Jump,
            });
        }
        Some(FieldPointer {
            hover_steering: None,
            cursor: Some(FieldPointerCursor::Arrow),
            target: FieldPointerTarget::Ground(steering),
        })
    }

    pub(crate) fn field_mouse_route(
        &self,
        player: &RoleController,
        goal: Vec3,
    ) -> Option<Vec<Vec3>> {
        let start = player.physical_position();
        let layer = player.nav_layer();
        let goal_cell = self.nav.role_cell(layer, &goal)?;
        let start_cell = self.nav.role_cell(layer, &start)?;
        let nav = match self.script_mutable_navigation() {
            Ok(nav) => nav,
            Err(error) => {
                log::debug!("PAL3 field mouse navigation unavailable: {error:#}");
                return None;
            }
        };
        let clearance = player.separation_min_clearance();
        if script_line_visible(start_cell, goal_cell, |cell| {
            nav.actor_path_cell(layer, cell, clearance, start.y)
        }) {
            return Some(vec![goal]);
        }
        let path = match nav.find_role_path(layer, start_cell, goal_cell, clearance, start.y) {
            Ok(path) => path?,
            Err(error) => {
                log::warn!("Cannot plan PAL3 field mouse route: {error:#}");
                return None;
            }
        };
        let reached_requested_cell = path.last() == Some(&goal_cell);
        let mut waypoints = path
            .into_iter()
            .rev()
            .map(|cell| self.nav.role_grid_position(layer, cell))
            .collect::<Option<Vec<_>>>()?;
        waypoints.pop(); // The first cell is the actor's current cell.
        if reached_requested_cell {
            *waypoints.first_mut()? = goal;
        }
        (!waypoints.is_empty()).then_some(waypoints)
    }

    fn field_pointer_object_available(
        &self,
        id: u16,
        layer: usize,
        position: Vec3,
        center: Vec3,
    ) -> bool {
        let pal3 = self.asset_mgr.game() == crate::GameType::PAL3;
        if pal3
            && let Some((slot, node)) =
                self.scn_file.nodes.iter().enumerate().find(|(_, node)| {
                    node.index == id && node.node_type == ScnNodeTypes::COIN_THROW
                })
        {
            return self.coin_throw_available(slot, node);
        }
        if let Some(mechanism) = self
            .mechanisms
            .borrow()
            .iter()
            .find(|mechanism| mechanism.id == id)
        {
            let plate_uses_contact = pal3 && self.script_mutable_navigation().is_ok();
            if !mechanism.active
                || !self.field_mechanism_available(mechanism, layer, plate_uses_contact)
            {
                return false;
            }
            let radius = self
                .get_root_object(i32::from(id))
                .as_ref()
                .and_then(Self::mechanism_interaction_radius)
                .unwrap_or(0.);
            if mechanism.kind == 29 {
                return (center.x - position.x).powi(2) + (center.z - position.z).powi(2)
                    < 10000. + radius * radius;
            }
            return Self::field_object_distance(position, center, None)
                .is_some_and(|distance| distance - radius * radius < 10000.);
        }
        self.field_node_candidates(layer, position, None)
            .any(|(node, distance, radius, _)| {
                node.index == id && distance - radius * radius < 10000.
            })
    }

    fn field_npc_action(
        &self,
        entity: ComRc<IEntity>,
        controller: &RoleController,
        proc: u32,
    ) -> Option<WorldInteraction> {
        if controller.allows_object_interaction_fallback() {
            None
        } else if self.asset_mgr.game() == crate::GameType::PAL3A
            && controller.uses_pal3a_companion_interaction()
        {
            Some(WorldInteraction::Npc(entity, None))
        } else if proc == 0 || controller.is_field_monster() {
            Some(WorldInteraction::ConsumedNpc)
        } else if controller.uses_npc_interaction() {
            Some(WorldInteraction::Npc(entity, Some(proc)))
        } else if self.asset_mgr.game() == crate::GameType::PAL3A {
            Some(WorldInteraction::NpcProcedure(proc))
        } else {
            Some(WorldInteraction::Procedure(proc))
        }
    }

    /// Resolve an authored field interaction, preserving role/item triggers ahead of
    /// physical mechanisms that can consume input while walking into position.
    pub fn interact_world(
        &self,
        layer: usize,
        position: &Vec3,
        controlled_role: i32,
    ) -> Option<Option<u32>> {
        self.select_world_interaction(layer, position, controlled_role)
            .map(|trigger| match trigger {
                WorldInteraction::Procedure(proc) | WorldInteraction::NpcProcedure(proc) => {
                    Some(proc)
                }
                WorldInteraction::Npc(_, proc) => proc,
                WorldInteraction::Mechanism
                | WorldInteraction::ConsumedNpc
                | WorldInteraction::CoinThrow(_) => None,
            })
    }

    pub(crate) fn select_world_interaction(
        &self,
        layer: usize,
        position: &Vec3,
        controlled_role: i32,
    ) -> Option<WorldInteraction> {
        let game = self.asset_mgr.game();
        let authored_object = || {
            (game != crate::GameType::PAL3A)
                .then(|| self.test_aabb_trigger(position))
                .flatten()
                .or_else(|| self.test_item_trigger(position))
        };
        let pal3_family = game.is_pal3_family();
        if !pal3_family {
            if let Some(proc) =
                authored_object().or_else(|| self.test_role_trigger(position, controlled_role))
            {
                return Some(WorldInteraction::Procedure(proc));
            }
        } else if let Some((entity, proc)) = self.select_field_npc(layer, position, controlled_role)
        {
            let controller = RoleController::get_role_controller(entity.clone())?;
            if let Some(action) =
                self.field_npc_action(entity, controller.inner::<RoleController>(), proc)
            {
                return Some(action);
            }
        }
        if pal3_family && let Some(proc) = authored_object() {
            return Some(WorldInteraction::Procedure(proc));
        }
        self.interact_field_object(layer, position, None)
    }

    pub(crate) fn begin_npc_interaction(
        &self,
        leader: ComRc<IEntity>,
        target: ComRc<IEntity>,
        procedure: Option<u32>,
    ) -> Option<NpcInteraction> {
        let owner = RoleController::get_role_controller(target.clone())?;
        let npc = owner.inner::<RoleController>();
        let start = leader.transform().borrow().position();
        let end = target.transform().borrow().position();
        let delta = Vec3::sub(&start, &end);
        let radius = npc.encounter_radius();
        let contact_distance = (delta.norm() - radius).max(0.);
        let approach = if contact_distance >= NPC_INTERACTION_REACH {
            let horizontal_distance = delta.x.hypot(delta.z);
            if horizontal_distance <= f32::EPSILON {
                return None;
            }
            let scale = if self.asset_mgr.game() == crate::GameType::PAL3 {
                // PAL3 416b19 divides the offset by the radius-adjusted distance.
                (NPC_INTERACTION_REACH - 10.) / contact_distance
            } else {
                // PAL3A 414445 subtracts the target radius from the stand-off instead.
                (NPC_INTERACTION_REACH - radius).max(0.) / horizontal_distance
            };
            let goal = Vec3::new(end.x + delta.x * scale, start.y, end.z + delta.z * scale);
            let layer = npc.nav_layer();
            let (from, to) = self
                .nav
                .role_cell(layer, &start)
                .zip(self.nav.role_cell(layer, &goal))?;
            let nav = self.script_mutable_navigation().ok()?;
            if nav.line_visible(layer, from, to) {
                vec![goal]
            } else {
                let path = nav.find_path(layer, from, to).ok()??;
                let mut route = path
                    .into_iter()
                    .skip(1)
                    .map(|cell| self.nav.role_grid_position(layer, cell))
                    .collect::<Option<Vec<_>>>()?;
                *route.last_mut()? = goal;
                route
            }
        } else {
            Vec::new()
        };
        let saved_facing = npc.suspend_for_npc_interaction(start);
        Some(NpcInteraction {
            leader,
            target,
            procedure,
            saved_facing,
            approach,
        })
    }

    pub(crate) fn step_npc_approach(
        &self,
        interaction: &mut NpcInteraction,
        delta_sec: f32,
    ) -> NpcApproach {
        let Some(leader) = RoleController::get_role_controller(interaction.leader.clone()) else {
            return NpcApproach::Blocked;
        };
        let Some(target) = RoleController::get_role_controller(interaction.target.clone()) else {
            return NpcApproach::Blocked;
        };
        let leader = leader.inner::<RoleController>();
        let target = target.inner::<RoleController>();
        let layer = leader.nav_layer();
        if !interaction.target.visible() || !target.is_active() || target.nav_layer() != layer {
            return NpcApproach::Blocked;
        }
        let start = interaction.leader.transform().borrow().position();
        let end = interaction.target.transform().borrow().position();
        let in_reach = |position| {
            Vec3::sub(&position, &end).norm() - target.encounter_radius() < NPC_INTERACTION_REACH
        };
        let finish_approach = |position| {
            leader.face_interaction_point(end);
            leader.idle();
            if interaction.saved_facing.is_some() {
                target.face_npc_interaction(position);
            }
            NpcApproach::Ready
        };
        if in_reach(start) {
            return finish_approach(start);
        }
        let Some(goal) = interaction.approach.first().copied() else {
            return NpcApproach::Blocked;
        };
        let Ok(nav) = self.script_mutable_navigation() else {
            return NpcApproach::Blocked;
        };
        let result = self.walk_interaction_to(
            &interaction.leader,
            layer,
            &goal,
            delta_sec.max(0.),
            Some(&nav),
        );
        let position = interaction.leader.transform().borrow().position();
        leader.sync_external_position(position);
        match result {
            PickupWalk::Arrived if in_reach(position) => finish_approach(position),
            PickupWalk::Arrived => {
                interaction.approach.remove(0);
                if interaction.approach.is_empty() {
                    NpcApproach::Blocked
                } else {
                    NpcApproach::Moving
                }
            }
            PickupWalk::Blocked => NpcApproach::Blocked,
            PickupWalk::Moving => NpcApproach::Moving,
        }
    }

    fn is_field_interaction_node(&self, node: &ScnNode) -> bool {
        let game = self.asset_mgr.game();
        match node.node_type {
            ScnNodeTypes::LADDER => game.is_pal3_family(),
            ScnNodeTypes::AABB_TRIGGER => game == crate::GameType::PAL3A,
            ScnNodeTypes::FIELD_BARRIER => game == crate::GameType::PAL3,
            _ => false,
        }
    }

    fn field_node_candidates(
        &self,
        layer: usize,
        frame: Vec3,
        player: Option<&RoleController>,
    ) -> impl Iterator<Item = (&ScnNode, f32, f32, usize)> {
        let game = self.asset_mgr.game();
        let has_player = self.mechanism_player.borrow().is_some();
        let live = self.script_mutable_navigation().ok();
        let models = self.script_object_models.borrow();
        self.scn_file
            .nodes
            .iter()
            .enumerate()
            .filter_map(move |(slot, node)| {
                let ladder = node.node_type == ScnNodeTypes::LADDER;
                let barrier = node.node_type == ScnNodeTypes::FIELD_BARRIER;
                let object = live.as_ref().and_then(|nav| nav.object(slot));
                let node_layer = node.nav_layer as u8 as usize;
                if game == crate::GameType::PAL3 && node.node_type == ScnNodeTypes::COIN_THROW {
                    let (center, layer_for_node) =
                        object.map_or((node.position, node_layer), |o| (o.position, o.layer));
                    return (layer_for_node == layer && self.coin_throw_available(slot, node))
                        .then(|| Self::field_object_distance(frame, center, player))
                        .flatten()
                        // The nameless node retains the default radius; its AABB is separate.
                        .map(|distance| (node, distance, 1., slot));
                }
                let candidate_layer = if barrier {
                    object.map_or(node_layer, |object| object.layer)
                } else {
                    node_layer
                };
                if !self.is_field_interaction_node(node)
                    || ((ladder || barrier) && !has_player)
                    || candidate_layer != layer
                    || node.remaining_triggers == 0
                    || (barrier
                        && node.remaining_triggers == 1
                        && self.field_barriers.borrow().contains_key(&slot))
                    || !object.map_or_else(
                        || {
                            self.get_root_object(node.index as i32)
                                .map_or(node.active != 0, |entity| entity.visible())
                        },
                        |object| object.predicate.active,
                    )
                {
                    return None;
                }

                let center = if barrier {
                    object.map_or(node.position, |object| object.position)
                } else {
                    node.position
                };
                let distance = Self::field_object_distance(frame, center, player)?;
                let radius = models[slot]
                    .as_ref()
                    .filter(|model| !barrier || model.kind != 4)
                    .and_then(|model| model.bounds.as_ref())
                    .map_or(if ladder { 1. } else { 0. }, |bounds| {
                        0.5 * bounds.size.x.hypot(bounds.size.z)
                    });
                Some((node, distance, radius, slot))
            })
    }

    fn coin_throw_available(&self, slot: usize, node: &ScnNode) -> bool {
        node.remaining_triggers != 0
            && self
                .script_mutable_navigation()
                .ok()
                .and_then(|nav| nav.object(slot).map(|object| object.predicate.active))
                .unwrap_or(node.active != 0)
    }

    fn coin_throw_activation(node: &ScnNode, position: Vec3) -> WorldInteraction {
        let midpoint = Vec3::scalar_mul(
            0.5,
            &Vec3::add(&node.aabb_trigger_coord1, &node.aabb_trigger_coord2),
        );
        if Vec3::sub(&midpoint, &position).norm2() < 10000. {
            WorldInteraction::CoinThrow(midpoint)
        } else {
            WorldInteraction::Mechanism
        }
    }

    fn begin_field_barrier(&self, slot: usize, layer: usize, radius: f32) {
        let node = &self.scn_file.nodes[slot];
        let Some((player, _)) = self.mechanism_player.borrow().as_ref().cloned() else {
            return;
        };
        let role = player
            .name()
            .strip_prefix("ROLE_")
            .and_then(|id| id.parse::<i32>().ok());
        let required = node.ladder_nav_coord1.0;
        if role != Some(required) {
            self.field_barrier_notice("cantopen");
            return;
        }
        if self.field_barriers.borrow().contains_key(&slot) {
            return;
        }
        let Some(owner) = RoleController::get_role_controller(player.clone()) else {
            log::warn!("PAL3 field barrier {} has no controlled role", node.index);
            return;
        };
        let controller = owner.inner::<RoleController>();
        let Ok(nav) = self.script_mutable_navigation() else {
            log::warn!("PAL3 field barrier {} has no live navigation", node.index);
            return;
        };
        let Some(object) = nav.object(slot) else {
            log::warn!("PAL3 field barrier {} is not registered", node.index);
            return;
        };
        let center = object.position;
        let physical = controller.physical_position();
        let frame = player.transform().borrow().position();
        let visible = self
            .nav
            .role_cell(layer, &frame)
            .zip(self.nav.role_cell(layer, &center))
            .is_some_and(|(from, to)| nav.interaction_line_visible(layer, from, to, slot));
        if Vec3::sub(&physical, &center).norm() >= 600. || !visible {
            self.field_barrier_notice("outdist");
            return;
        }
        let dx = frame.x - center.x;
        let dz = frame.z - center.z;
        let distance = dx.hypot(dz);
        let action = if distance < 37. {
            if !self.start_field_barrier_strike(node, controller) {
                return;
            }
            FieldBarrierAction::Strike(player)
        } else {
            // The native approach uses one grid unit, except for Long Kui's larger props.
            let offset = if required == 2 { radius } else { 12. } / distance;
            let target = Vec3::new(center.x + dx * offset, frame.y, center.z + dz * offset);
            FieldBarrierAction::Approach(player, target)
        };
        self.field_barriers.borrow_mut().insert(slot, action);
    }

    fn field_barrier_notice(&self, key: &str) {
        if let Some(text) = self.asset_mgr.field_notice(key) {
            self.mechanism_notices.borrow_mut().push(text);
        } else {
            log::warn!("Missing PAL3 field barrier notice {key}");
        }
    }

    fn start_field_barrier_strike(&self, node: &ScnNode, controller: &RoleController) -> bool {
        if controller.try_play_anim("c07", RoleAnimationRepeatMode::Repeat(1)) {
            true
        } else {
            log::warn!(
                "Cannot play PAL3 field barrier {} role action c07",
                node.index
            );
            false
        }
    }

    fn update_field_barriers(&self, delta: f32) {
        self.field_barriers.borrow_mut().retain(|&slot, action| {
            let node = &self.scn_file.nodes[slot];
            match action {
                FieldBarrierAction::Approach(player, target) => {
                    let Ok(nav) = self.script_mutable_navigation() else {
                        log::warn!("Lost PAL3 field barrier {} navigation", node.index);
                        return false;
                    };
                    let Some(object) = nav.object(slot) else {
                        return false;
                    };
                    if matches!(
                        self.walk_interaction_to(player, object.layer, target, delta, Some(&nav)),
                        PickupWalk::Moving
                    ) {
                        return true;
                    }
                    let Some(owner) = RoleController::get_role_controller(player.clone()) else {
                        return false;
                    };
                    let controller = owner.inner::<RoleController>();
                    controller.face_interaction_point(object.position);
                    if !self.start_field_barrier_strike(node, controller) {
                        controller.idle();
                        return false;
                    }
                    *action = FieldBarrierAction::Strike(player.clone());
                }
                FieldBarrierAction::Strike(player) => {
                    let Some(owner) = RoleController::get_role_controller(player.clone()) else {
                        return false;
                    };
                    if owner.inner::<RoleController>().state() == RoleState::PlayingAnimation {
                        return true;
                    }
                    if let Some(entity) = self.get_root_object(i32::from(node.index)) {
                        if node.name == "+0" {
                            #[cfg(not(vita))]
                            self.emitters.borrow_mut().break_barrier_fog(&entity);
                        } else {
                            cvd_entity::restart_once(&entity);
                        }
                    }
                    if let Some(sound) = node.open_door_sound(self.asset_mgr.game()) {
                        self.mechanism_sounds.borrow_mut().push(sound);
                    }
                    *action = FieldBarrierAction::Breaking;
                }
                FieldBarrierAction::Breaking => {
                    if self
                        .get_root_object(i32::from(node.index))
                        .is_some_and(|entity| {
                            #[cfg(not(vita))]
                            if node.name == "+0" {
                                return self.emitters.borrow().barrier_fog_has_particles(&entity);
                            }
                            !cvd_entity::animation_finished(&entity)
                        })
                    {
                        return true;
                    }
                    self.clear_field_barrier(slot);
                    return false;
                }
            }
            true
        });
    }

    fn clear_field_barrier(&self, slot: usize) {
        let node = &self.scn_file.nodes[slot];
        let result = (|| -> anyhow::Result<()> {
            let mut nav = self.script_mutable_navigation_mut()?;
            let object = nav
                .object(slot)
                .ok_or_else(|| anyhow::anyhow!("Unregistered PAL3 field barrier"))?;
            let (position, yaw) = (object.position, object.yaw);
            nav.apply_object_event_at_pose(
                slot,
                node,
                position,
                yaw,
                0.,
                ScriptObjectEvent::Footprint(1),
            )?;
            nav.apply_object_event(slot, ScriptObjectEvent::Activity(0))
        })();
        if let Err(error) = result {
            log::warn!("Cannot clear PAL3 field barrier {}: {error:#}", node.index);
            return;
        }
        if let Some(entity) = self.get_root_object(i32::from(node.index)) {
            entity.set_visible(false);
        }
    }

    fn begin_climb(&self, node: &ScnNode, layer: usize, position: Vec3) -> Option<u32> {
        if node.sce_proc_id != 0 {
            return Some(node.sce_proc_id);
        }
        if self.try_begin_climb(node, layer, position).is_none() {
            self.mechanism_notices.borrow_mut().push("距离太远".into());
        }
        None
    }

    fn try_begin_climb(&self, node: &ScnNode, layer: usize, position: Vec3) -> Option<()> {
        let player = self.mechanism_player.borrow();
        let (player, _) = player.as_ref()?;
        let controller = RoleController::get_role_controller(player.clone())?;
        let controller = controller.inner::<RoleController>();
        let switch_layer = node.ladder_switch_layer != 0;
        let a = self
            .nav
            .role_grid_position(if switch_layer { 0 } else { layer }, node.ladder_nav_coord1)?;
        let b = self
            .nav
            .role_grid_position(if switch_layer { 1 } else { layer }, node.ladder_nav_coord2)?;
        let (source, target) = if (a.y - position.y).abs() < (b.y - position.y).abs() {
            (node.ladder_nav_coord1, b)
        } else {
            (node.ladder_nav_coord2, a)
        };
        if !self.climb_line_visible(layer, position, source) {
            return None;
        }
        let ascending = target.y > position.y;
        self.start_climb(
            player.clone(),
            controller,
            node,
            ascending,
            ClimbGoal::Exit {
                target,
                layer: if switch_layer {
                    usize::from(ascending)
                } else {
                    layer
                },
            },
        )
    }

    fn climb_line_visible(&self, layer: usize, position: Vec3, source: (i32, i32)) -> bool {
        let Some(start) = self.nav.role_cell(layer, &position) else {
            return false;
        };
        self.script_live_line_visible(layer, start, source)
            .unwrap_or_else(|_| {
                script_line_visible(start, source, |(x, z)| {
                    let point = self.nav.get(layer, x, z)?;
                    Some(ScriptPathCell::from_object(
                        point.distance_to_border as u8,
                        None,
                    ))
                })
            })
    }

    fn climb_facing(node: &ScnNode) -> Vec3 {
        let yaw = (node.rotation + 180.).to_radians();
        let (sin, cos) = yaw.sin_cos();
        Vec3::new(sin, 0., cos)
    }

    fn climb_anchor(node: &ScnNode, facing: Vec3) -> Vec3 {
        Vec3::new(
            node.position.x - 24. * facing.x,
            0.,
            node.position.z - 24. * facing.z,
        )
    }

    fn script_straight_can_snap(&self, layer: usize, target: Vec3) -> bool {
        let Some((x, z)) = self.nav.role_cell(layer, &target) else {
            return false;
        };
        match self.script_live_cell(layer, x, z) {
            Ok(cell) => cell.is_some_and(|cell| cell.walkable),
            Err(_) => self
                .nav
                .get(layer, x, z)
                .is_some_and(|point| point.distance_to_border > 1),
        }
    }

    pub(crate) fn begin_mouse_jump(
        &self,
        player: ComRc<IEntity>,
        size: [f32; 2],
        mouse: [f32; 2],
    ) -> bool {
        self.begin_jump(player, Some((size, mouse)), None)
    }

    pub(crate) fn begin_keyboard_jump(&self, player: ComRc<IEntity>) -> bool {
        let facing = RoleController::get_role_controller(player.clone())
            .map(|controller| controller.inner::<RoleController>().horizontal_facing());
        let Some(facing) = facing.filter(|facing| facing.x.hypot(facing.z) > 0.01) else {
            return false;
        };
        let start = player.transform().borrow().position();
        self.begin_jump(
            player,
            None,
            Some(Vec3::add(&start, &Vec3::scalar_mul(168., &facing))),
        )
    }

    fn begin_jump(
        &self,
        player: ComRc<IEntity>,
        mouse: Option<([f32; 2], [f32; 2])>,
        keyboard_target: Option<Vec3>,
    ) -> bool {
        let Some(owner) = RoleController::get_role_controller(player.clone()) else {
            return false;
        };
        let controller = owner.inner::<RoleController>();
        let start = player.transform().borrow().position();
        let picked = mouse.and_then(|(size, mouse)| {
            let camera = self.scene.camera();
            let ray = PickRay::from_screen(&camera, size, mouse)?;
            pick_world(
                &ray,
                &self.nav.nav_file.unknown2,
                camera.far_clip(),
                start.y,
            )
        });
        let Some(target) = self.jump_target(controller, start, picked, keyboard_target) else {
            return false;
        };
        let layer = controller.nav_layer();
        let clip = if self.asset_mgr.game() == crate::GameType::PAL3A {
            "c05"
        } else {
            "c04"
        };
        if !controller.try_play_anim(clip, RoleAnimationRepeatMode::Repeat(1)) {
            return false;
        }
        let auto_idle = controller.auto_play_idle();
        controller.set_auto_play_idle(false);
        let anim = controller.active_animation();
        let anim = anim.inner::<AnimatedMeshComponent>();
        anim.set_capture_animation_events(true);
        anim.set_playback_rate(4.);
        let aim = Vec3::new(target.x, start.y, target.z);
        if aim.x != start.x || aim.z != start.z {
            player.transform().borrow_mut().look_at(&aim);
        }
        *self.jump.borrow_mut() = Some(AdventureJump {
            player,
            clip,
            layer,
            flight: JumpFlight::new(start, target),
            phase: JumpPhase::Takeoff(0.),
            auto_idle,
            hold_seen: false,
        });
        true
    }

    fn jump_target(
        &self,
        controller: &RoleController,
        start: Vec3,
        picked: Option<(usize, Vec3)>,
        keyboard_target: Option<Vec3>,
    ) -> Option<Vec3> {
        if self.mechanism_input_locked()
            || self.treasure_mouse_active()
            || self.scene_type() != 2
            || !controller.is_active()
        {
            return None;
        }
        let layer = controller.nav_layer();
        let (source, navigation) = self
            .nav
            .role_cell(layer, &start)
            .zip(self.script_mutable_navigation().ok())?;
        let kind_at = |cell| {
            let slot = navigation.grid(layer)?.object_at(cell)?;
            Some(navigation.object(usize::from(slot))?.predicate.kind)
        };
        if !matches!(kind_at(source), Some(44))
            && !(kind_at(source) == Some(38) && self.asset_mgr.game() == crate::GameType::PAL3)
        {
            return None;
        }
        let picked = keyboard_target.or_else(|| {
            picked
                .filter(|(picked_layer, _)| *picked_layer == layer)
                .map(|(_, pos)| pos)
        })?;
        let mut target = capped_target(start, picked);
        let target_cell = self.nav.role_cell(layer, &target)?;
        let map = &self.nav.nav_file.maps[layer];
        let fence = |cell: (i32, i32)| {
            let (x, z) = cell;
            map.map
                .get(z as usize)
                .and_then(|row| row.get(x as usize))
                .is_some_and(|point| {
                    let raw = point.distance_to_border;
                    raw as u8 > 1 || (raw >> 8) as u8 == 1 || kind_at(cell) == Some(44)
                })
        };
        let walkable = |(x, z)| {
            navigation
                .cell(layer, x, z)
                .is_some_and(|cell| cell.walkable)
        };
        if let Some(last) = landing_fallback(source, target_cell, fence, walkable) {
            target = self.nav.role_grid_position(layer, last)?;
        }
        target.y = self.nav.role_ground_height(layer, &target);
        Some(target)
    }

    fn update_jump(&self, dt: f32) {
        if dt <= 0. {
            return;
        }
        let mut work = self.jump.borrow_mut();
        let Some(jump) = work.as_mut() else { return };
        let Some(owner) = RoleController::get_role_controller(jump.player.clone()) else {
            *work = None;
            return;
        };
        let controller = owner.inner::<RoleController>();
        let anim = controller.active_animation();
        let anim = anim.inner::<AnimatedMeshComponent>();
        if !controller.is_active() || controller.active_animation_name() != jump.clip {
            if controller.active_animation_name() == jump.clip {
                anim.set_capture_animation_events(false);
                anim.set_playback_rate(1.);
            }
            controller.set_auto_play_idle(jump.auto_idle);
            *work = None;
            return;
        }
        let mut takeoff_seen = false;
        while let Some(event) = anim.pop_animation_event() {
            takeoff_seen |= event.name == "holds";
            jump.hold_seen |= event.name == "hold";
        }
        let transform = jump.player.transform();
        let mut position = transform.borrow().position();
        match jump.phase {
            JumpPhase::Takeoff(elapsed) => {
                if takeoff_seen || elapsed > 0.5 {
                    anim.set_playback_rate(1.);
                    jump.phase = JumpPhase::Airborne;
                } else {
                    jump.phase = JumpPhase::Takeoff(elapsed + dt);
                }
            }
            JumpPhase::Airborne => {
                if jump.hold_seen {
                    anim.set_playback_paused(true);
                }
                if jump.flight.advance(&mut position, dt) {
                    anim.set_playback_paused(false);
                    anim.set_playback_rate(2.);
                    jump.phase = JumpPhase::Recovery;
                }
                transform.borrow_mut().set_position(&position);
                controller.sync_carried_position(position);
            }
            JumpPhase::Recovery => {
                if anim.morph_animation_state() == MorphAnimationState::Finished {
                    anim.set_capture_animation_events(false);
                    anim.set_playback_rate(1.);
                    position.y = self.nav.role_ground_height(jump.layer, &position) + 1.;
                    transform.borrow_mut().set_position(&position);
                    controller.sync_carried_position(position);
                    controller.set_auto_play_idle(jump.auto_idle);
                    controller.stop_script_work();
                    *work = None;
                }
            }
        }
    }

    pub(crate) fn begin_script_climb(
        &self,
        player: ComRc<IEntity>,
        id: u16,
        direction: i32,
    ) -> bool {
        let Some((slot, node)) = self
            .scn_file
            .nodes
            .iter()
            .enumerate()
            .find(|(_, node)| node.index == id)
        else {
            return false;
        };
        let Some(owner) = RoleController::get_role_controller(player.clone()) else {
            return false;
        };
        let controller = owner.inner::<RoleController>();
        let position = player.transform().borrow().position();
        let layer = controller.nav_layer();
        let facing = Self::climb_facing(node);
        let anchor = Self::climb_anchor(node, facing);
        let distance = (position.x - anchor.x).hypot(position.z - anchor.z);
        if distance > 60.
            && !self
                .nav
                .role_cell(layer, &anchor)
                .is_some_and(|cell| self.climb_line_visible(layer, position, cell))
        {
            self.mechanism_notices.borrow_mut().push("距离太远".into());
            return false;
        }
        let height = self.script_object_models.borrow()[slot]
            .as_ref()
            .and_then(|model| model.bounds.as_ref())
            .map_or(0., |bounds| bounds.size.y);
        // State 8 finishes on strict displacement from ground, without an exit route.
        self.start_climb(
            player,
            controller,
            node,
            direction == 1,
            ClimbGoal::Displacement {
                limit: (height * 0.6).min(100.),
                ground: self.nav.role_ground_height(layer, &position),
            },
        )
        .is_some()
    }

    fn start_climb(
        &self,
        player: ComRc<IEntity>,
        controller: &RoleController,
        node: &ScnNode,
        ascending: bool,
        goal: ClimbGoal,
    ) -> Option<()> {
        if self.traversal_in_progress() || !controller.is_active() {
            return None;
        }
        let facing = Self::climb_facing(node);
        let anchor = Self::climb_anchor(node, facing);
        let position = player.transform().borrow().position();
        let physical = Vec3::new(position.x, 0., position.z);
        let approach = ScriptStraight::request(physical, anchor).ok()?;
        controller.stop_script_work();
        let speed = controller.script_speed_force(1).0;
        if approach.is_some() {
            controller.walk();
        }
        *self.climb.borrow_mut() = Some(LadderClimb {
            player,
            layer: controller.nav_layer(),
            goal,
            facing,
            ascending,
            speed,
            phase: ClimbPhase::Approach(approach),
        });
        Some(())
    }

    fn update_climb(&self, delta_sec: f32) {
        let mut work = self.climb.borrow_mut();
        let Some(climb) = work.as_mut() else { return };
        let Some(controller) = RoleController::get_role_controller(climb.player.clone()) else {
            *work = None;
            return;
        };
        let controller = controller.inner::<RoleController>();
        if !controller.is_active() {
            *work = None;
            return;
        }
        let transform = climb.player.transform();
        let mut transform = transform.borrow_mut();
        let mut position = transform.position();
        match &climb.phase {
            ClimbPhase::Approach(approach) => {
                let physical = Vec3::new(position.x, 0., position.z);
                let walking = approach.as_ref().filter(|walk| !walk.reached(physical));
                if let Some(walk) = walking {
                    let velocity = walk.desired_velocity(physical, climb.speed);
                    position = Vec3::add(&position, &Vec3::scalar_mul(delta_sec, &velocity));
                    if matches!(climb.goal, ClimbGoal::Exit { .. }) {
                        let height = self.nav.role_ground_height(climb.layer, &position) + 1.;
                        if (position.y - height).abs() <= 20. {
                            position.y = height;
                        }
                    }
                    let facing = Vec3::add(&position, &velocity);
                    transform.set_position(&position).look_at(&facing);
                } else {
                    let scripted = matches!(climb.goal, ClimbGoal::Displacement { .. });
                    let mut ground = match climb.goal {
                        ClimbGoal::Displacement { ground, .. } => ground,
                        ClimbGoal::Exit { .. } => 0.,
                    };
                    if let Some(walk) = approach {
                        let target = walk.target();
                        // Scripted straight work can retire without installing a blocked endpoint.
                        if !scripted || self.script_straight_can_snap(climb.layer, target) {
                            ground = self.nav.role_ground_height(climb.layer, &target);
                            position = Vec3::new(target.x, ground + 1., target.z);
                        }
                    }
                    let facing = Vec3::add(&position, &climb.facing);
                    transform.set_position(&position).look_at(&facing);
                    climb.phase = ClimbPhase::Vertical { ground };
                    drop(transform);
                    controller.sync_carried_position(position);
                    controller.try_play_anim(
                        if climb.ascending { "c05" } else { "c052" },
                        RoleAnimationRepeatMode::Loop,
                    );
                    return;
                }
            }
            ClimbPhase::Vertical { ground } => {
                position.y += if climb.ascending { 40. } else { -40. } * delta_sec;
                transform.set_position(&position);
                match climb.goal {
                    ClimbGoal::Displacement { limit, .. }
                        if (position.y - ground).abs() > limit =>
                    {
                        drop(transform);
                        controller.sync_carried_position(position);
                        *work = None;
                        return;
                    }
                    ClimbGoal::Exit { target, layer }
                        if (climb.ascending && position.y > target.y)
                            || (!climb.ascending && position.y < target.y) =>
                    {
                        position.y = target.y;
                        let physical = Vec3::new(position.x, 0., position.z);
                        let walk = ScriptStraight::request(physical, target).ok().flatten();
                        if walk.is_some() {
                            controller.walk();
                        }
                        transform.set_position(&position);
                        climb.phase = ClimbPhase::Exit {
                            walk,
                            target,
                            layer,
                        };
                    }
                    _ => {}
                }
            }
            ClimbPhase::Exit {
                walk,
                target,
                layer,
            } => {
                let physical = Vec3::new(position.x, 0., position.z);
                if let Some(walk) = walk.as_ref().filter(|walk| !walk.reached(physical)) {
                    let velocity = walk.desired_velocity(physical, climb.speed);
                    position = Vec3::add(&position, &Vec3::scalar_mul(delta_sec, &velocity));
                    let facing = Vec3::add(&position, &velocity);
                    transform.set_position(&position).look_at(&facing);
                } else {
                    position = *target;
                    position.y = self.nav.role_ground_height(*layer, &position) + 1.;
                    transform.set_position(&position);
                    drop(transform);
                    controller.set_nav_layer(*layer);
                    controller.sync_carried_position(position);
                    controller.stop_script_work();
                    *work = None;
                    return;
                }
            }
        }
        drop(transform);
        controller.sync_carried_position(position);
    }

    fn try_activate_ground_contact(&self) -> Option<()> {
        let game = self.asset_mgr.game();
        if !game.is_pal3_family()
            || self.mechanism_script_running.get()
            || self.mechanism_input_locked()
            || self.treasure_mouse_active()
        {
            return None;
        }
        let (player, layer) = self.mechanism_player.borrow().clone()?;
        let owner = RoleController::get_role_controller(player.clone())?;
        let controller = owner.inner::<RoleController>();
        if !controller.is_active() {
            return None;
        }
        let position = player.transform().borrow().position();
        let nav = self.script_mutable_navigation().ok()?;
        let cell = self.nav.role_cell(layer, &position)?;
        let contact = nav.grid(layer)?.object_at(cell).and_then(|slot| {
            let slot = usize::from(slot);
            let object = nav.object(slot)?;
            (object.predicate.active && object.layer == layer).then_some((slot, object))
        });
        if !contact.is_some_and(|(slot, _)| self.scn_file.nodes[slot].node_type == 29) {
            self.underweight_plate.set(None);
        }
        if game == crate::GameType::PAL3A {
            let node = contact
                .map(|(slot, _)| &self.scn_file.nodes[slot])
                .filter(|node| matches!(node.node_type, 0 | 33));
            let id = node.map(|node| node.index);
            let previous = self.pal3a_ground_contact.replace(id);
            let node = node.filter(|_| id != previous)?;
            drop(nav);
            match node.node_type {
                33 if node.linked_object_id != u16::MAX => {
                    self.try_activate_contact_plate(node.index, &player, position);
                }
                0 => {
                    let (target, procedure) = {
                        let mut mechanisms = self.mechanisms.borrow_mut();
                        let trigger = mechanisms.iter_mut().find(|m| m.id == node.index)?;
                        if trigger.activate(false) != Activation::Started {
                            return None;
                        }
                        (trigger.target, trigger.activation_proc())
                    };
                    controller.stop_script_work();
                    if let Some(procedure) = procedure {
                        self.mechanism_procs.borrow_mut().push(procedure);
                    }
                    self.trigger_mechanism(target);
                }
                _ => return None,
            }
            return Some(());
        }
        let (slot, object) = contact?;
        let node = &self.scn_file.nodes[slot];
        if !self.script_object_queues.borrow()[slot].is_empty() {
            return None;
        }
        if node.node_type == 29 {
            drop(nav);
            self.try_activate_contact_plate(node.index, &player, position);
            return Some(());
        }
        if node.node_type != ScnNodeTypes::CARRY_PLATFORM
            || self.nav.layer_count() != 2
            || node.remaining_triggers == 0
        {
            return None;
        }
        let destination = 1 - layer;
        let landing_cell = if destination == 0 {
            node.ladder_nav_coord1
        } else {
            node.ladder_nav_coord2
        };
        nav.cell(destination, landing_cell.0, landing_cell.1)?;
        let landing = self.nav.role_grid_position(destination, landing_cell)?;
        let (start, yaw, _) = self.script_object_pose(slot)?;
        let model_height = object.model_box.as_ref()?.size.y;
        drop(nav);
        let top = self.nav.role_ground_height(destination, &landing) + model_height;
        let end = Vec3::new(start.x, top, start.z);
        let transfer = super::ScriptPathLayerTransfer {
            source_layer: layer,
            destination_layer: destination,
            erase: super::ScriptPathRestorePose {
                position: start,
                yaw,
            },
            publish: super::ScriptPathRestorePose { position: end, yaw },
        };
        let mut motion = ScriptObjectQueue::default();
        motion
            .push(ScriptObjectTask::Move {
                start: [start.x, start.y, start.z],
                end: [end.x, end.y, end.z],
                duration: 8.,
                elapsed: 0.,
            })
            .ok()?;

        let walk = Self::carry_walk(controller, position, start)?;
        controller.stop_script_work();
        if walk.active() {
            controller.walk();
        }
        *self.carry.borrow_mut() = Some(CarryPlatform {
            player,
            slot,
            landing,
            transfer,
            motion,
            phase: CarryPhase::Board(walk),
        });
        Some(())
    }

    fn try_activate_contact_plate(&self, id: u16, player: &ComRc<IEntity>, position: Vec3) {
        let mut mechanisms = self.mechanisms.borrow_mut();
        let Some(plate) = mechanisms.iter_mut().find(|m| m.id == id) else {
            return;
        };
        if plate.activate(false) != Activation::Interact {
            return;
        }
        if plate.kind == 33 {
            plate.begin_plate(player.name());
            return;
        }
        if self.party_count.get() < plate.plate_requirement() {
            if self.underweight_plate.replace(Some(id)) != Some(id) {
                self.mechanism_notices.borrow_mut().push("重量不够".into());
            }
            return;
        }
        let center = plate.state.action.as_ref().unwrap().position;
        if (position.x - center.x).hypot(position.z - center.z) > 36. {
            return;
        }
        self.underweight_plate.set(None);
        plate.begin_plate(player.name());
        if let Some(proc_id) = plate.activation_proc() {
            self.mechanism_procs.borrow_mut().push(proc_id);
        }
    }

    fn carry_walk(
        controller: &RoleController,
        from: Vec3,
        target: Vec3,
    ) -> Option<ScriptStraightMotion> {
        let (speed, force) = controller.script_speed_force(1);
        let mut walk = ScriptStraightMotion::new(ScriptVelocity {
            current: Vec3::new_zeros(),
            desired: Vec3::new_zeros(),
            acceleration: Vec3::new_zeros(),
        });
        walk.request(Vec3::new(from.x, 0., from.z), target, speed, force)
            .ok()?;
        Some(walk)
    }

    fn update_carry_platform(&self, dt: f32) {
        if !dt.is_finite() || dt <= 0. {
            return;
        }
        let mut work = self.carry.borrow_mut();
        let Some(carry) = work.as_mut() else {
            return;
        };
        if let Some((player, _)) = self.mechanism_player.borrow().as_ref()
            && player.ptr_value() != carry.player.ptr_value()
        {
            carry.player = player.clone();
            // A type-2 walk belongs to the actor that started it. The native
            // callback polls the current leader and retires if it has no work4.
            match carry.phase {
                CarryPhase::Board(_) => {
                    carry.phase = CarryPhase::Ride;
                    return;
                }
                CarryPhase::Exit(_) => {
                    *work = None;
                    return;
                }
                CarryPhase::Ride => {}
            }
        }
        let node = &self.scn_file.nodes[carry.slot];
        let Some(owner) = RoleController::get_role_controller(carry.player.clone()) else {
            *work = None;
            return;
        };
        let controller = owner.inner::<RoleController>();
        let transform = carry.player.transform();
        let mut position = transform.borrow().position();
        let transfer = &carry.transfer;
        let mut done = false;
        let boarding = matches!(carry.phase, CarryPhase::Board(_));
        match &mut carry.phase {
            CarryPhase::Board(walk) | CarryPhase::Exit(walk) => {
                let physical = Vec3::new(position.x, 0., position.z);
                let layer = controller.nav_layer();
                let mut pose = ScriptMotionPose {
                    physical,
                    ground: position,
                    logical: position,
                    previous: physical,
                };
                if walk.active() {
                    // Kind 40 queues work4 with both collision and height flags clear.
                    // M15/A starts its upper dismount outside the destination grid.
                    walk.advance_with_height_guard(
                        &mut pose,
                        ScriptMotionMode::Party,
                        dt,
                        true,
                        false,
                        |_| true,
                        |_| unreachable!(),
                    );
                    let snapped =
                        !walk.active() && self.script_straight_can_snap(layer, pose.physical);
                    if walk.active() || snapped {
                        position.x = pose.physical.x;
                        position.z = pose.physical.z;
                    }
                    if snapped {
                        position.y = self.nav.role_ground_height(layer, &position) + 1.;
                    }
                    let direction = Vec3::new(position.x - physical.x, 0., position.z - physical.z);
                    if direction.norm2() > 0. {
                        transform
                            .borrow_mut()
                            .set_position(&position)
                            .look_at(&Vec3::add(&position, &direction));
                    }
                }
                if !walk.active() {
                    controller.stop_script_work();
                    if boarding {
                        carry.phase = CarryPhase::Ride;
                    } else {
                        done = true;
                    }
                }
            }
            CarryPhase::Ride => {
                let (platform, complete) = carry.motion.advance_move(dt).unwrap();
                let mut platform = platform;
                if complete {
                    let transfer_result =
                        self.script_mutable_navigation_mut().and_then(|mut nav| {
                            let object = nav.object(carry.slot).ok_or_else(|| {
                                anyhow::anyhow!(
                                    "Missing PAL3 carry platform at slot {}",
                                    carry.slot
                                )
                            })?;
                            let plan = super::ScriptPathLayerRestoration {
                                transfer: Some(*transfer),
                                object: object.predicate,
                                final_position: platform,
                            };
                            nav.apply_layer_restoration(carry.slot, node, &plan)
                        });
                    if let Err(error) = transfer_result {
                        log::warn!("PAL3 carry platform {}: {error:#}", node.index);
                        platform = transfer.erase.position;
                        done = true;
                    } else {
                        controller.set_nav_layer(transfer.destination_layer);
                        if let Some(walk) = Self::carry_walk(controller, platform, carry.landing) {
                            if walk.active() {
                                controller.walk();
                            }
                            carry.phase = CarryPhase::Exit(walk);
                        } else {
                            done = true;
                        }
                    }
                }
                if let Ok(mut nav) = self.script_mutable_navigation_mut() {
                    nav.set_object_position(carry.slot, platform);
                }
                self.publish_script_object_position(node.index, platform);
                position = platform;
            }
        }
        transform.borrow_mut().set_position(&position);
        controller.sync_carried_position(position);
        if done {
            *work = None;
        }
    }

    pub fn test_ladder(&self, layer: usize, coord: &Vec3) -> Option<LadderTestResult> {
        const D: f32 = 100.;
        let nav_coord = self
            .nav
            .round_nav_coord(layer, self.scene_coord_to_nav_coord(layer, coord));
        for ladder in &*self.ladder_triggers.borrow() {
            let new_layer = if ladder.switch_layer {
                (layer + 1) % 2
            } else {
                layer
            };

            let mut ladder_position = ladder.position;
            ladder_position.y = coord.y;
            if ladder.sce_proc_id != 0 {
                if Vec3::sub(coord, &ladder_position).norm2() < D * D {
                    return Some(LadderTestResult::SceProc(ladder.sce_proc_id as u32));
                }
            }

            if self
                .nav
                .check_connectivity(layer, nav_coord, ladder.nav_coord1)
            {
                return Some(LadderTestResult::NewPosition((
                    ladder.switch_layer,
                    self.nav_coord_to_scene_coord(
                        new_layer,
                        ladder.nav_coord2.0 as f32,
                        ladder.nav_coord2.1 as f32,
                    ),
                )));
            } else if self
                .nav
                .check_connectivity(layer, nav_coord, ladder.nav_coord2)
            {
                return Some(LadderTestResult::NewPosition((
                    ladder.switch_layer,
                    self.nav_coord_to_scene_coord(
                        new_layer,
                        ladder.nav_coord1.0 as f32,
                        ladder.nav_coord1.1 as f32,
                    ),
                )));
            }
        }

        None
    }

    pub fn get_height(&self, layer: usize, nav_coord: (f32, f32)) -> f32 {
        if self.nav.native {
            if !nav_coord.0.is_finite() || !nav_coord.1.is_finite() {
                return 0.;
            }
            return self
                .nav
                .get(layer, nav_coord.0 as i32, nav_coord.1 as i32)
                .map_or(0., |point| point.height);
        }
        let x = (nav_coord.0.floor() as usize)
            .clamp(0, self.nav.nav_file.maps[layer].width as usize - 1);
        let y = (nav_coord.1.floor() as usize)
            .clamp(0, self.nav.nav_file.maps[layer].height as usize - 1);
        self.nav.get(layer, x as i32, y as i32).unwrap().height
    }

    pub fn scene_coord_to_nav_coord(&self, layer: usize, coord: &Vec3) -> (f32, f32) {
        let min_coord = self.nav_min_coord(layer);
        let block_size = self.nav_block_size(layer);
        (
            (coord.x - min_coord.x) / block_size.0,
            (coord.z - min_coord.z) / block_size.1,
        )
    }

    pub fn nav_coord_to_scene_coord(&self, layer: usize, nav_x: f32, nav_z: f32) -> Vec3 {
        let min_coord = self.nav_min_coord(layer);
        let block_size = self.nav_block_size(layer);
        Vec3::new(
            nav_x * block_size.0 + min_coord.x,
            self.get_height(layer, (nav_x, nav_z)),
            nav_z * block_size.1 + min_coord.z,
        )
    }

    pub fn get_object(&self, id: i32) -> Option<ComRc<IEntity>> {
        self.scene
            .entities()
            .iter()
            .find(|e| e.name() == format!("OBJECT_{}", id))
            .map(|e| e.clone())
    }

    pub fn get_root_object(&self, id: i32) -> Option<ComRc<IEntity>> {
        self.scene
            .root_entities()
            .iter()
            .find(|e| e.name() == format!("OBJECT_{}", id))
            .cloned()
    }

    pub(crate) fn open_door(&self, id: i32) -> Option<(ComRc<IEntity>, bool, Option<String>)> {
        let entity = self.get_root_object(id)?;
        let animated = cvd_entity::restart_once(&entity)?;
        let sound = self
            .scn_file
            .nodes
            .iter()
            .find(|node| i32::from(node.index) == id)
            .and_then(|node| node.open_door_sound(self.asset_mgr.game()));
        Some((entity, animated, sound))
    }

    pub(crate) fn door_animation_finished(entity: &ComRc<IEntity>) -> bool {
        cvd_entity::animation_finished(entity)
    }

    pub(crate) fn reset_animated_door(&self, id: u16) -> bool {
        let Some((ordinal, node)) = self
            .scn_file
            .nodes
            .iter()
            .enumerate()
            .find(|(_, node)| node.index == id)
        else {
            return false;
        };
        if node.node_type as u8 != 14
            || !self
                .script_object_models
                .borrow()
                .get(ordinal)
                .and_then(Option::as_ref)
                .is_some_and(|model| model.kind == 3)
        {
            return false;
        }
        let Some(entity) = self.get_root_object(i32::from(id)) else {
            return false;
        };
        cvd_entity::set_animation_time(&entity, 0.);
        true
    }

    pub(crate) fn finish_door_animation(entity: &ComRc<IEntity>) {
        cvd_entity::set_animation_time(entity, cvd_entity::animation_duration(entity));
    }

    pub fn get_role_entity(&self, id: i32) -> Option<ComRc<IEntity>> {
        let pos = self
            .scene
            .entities()
            .iter()
            .position(|e| e.name() == format!("ROLE_{}", id));

        if let Some(pos) = pos {
            self.scene.entities().get(pos).cloned()
        } else {
            None
        }
    }

    pub(crate) fn get_scene_npc(&self, id: u8) -> Option<ComRc<IEntity>> {
        let ordinal = self
            .scn_file
            .roles
            .iter()
            .position(|role| role.index == id)?;
        self.source_role_entities.borrow().get(ordinal)?.clone()
    }

    pub(crate) fn set_paper_spirit(&self, mode: i32, slot: i32) {
        let high = match mode {
            0 => false,
            1 => true,
            _ => return,
        };
        let slot = (0..3).contains(&slot).then_some(slot as usize);
        let anchor = slot.and_then(|_| self.paper_spirit_anchor());
        if slot.is_some() && anchor.is_none() {
            return;
        }

        let mut spirits = self.paper_spirits.borrow_mut();
        for spirit in spirits.iter().flatten() {
            spirit.entity.set_visible(false);
            spirit
                .animation
                .inner::<AnimatedMeshComponent>()
                .set_playback_paused(true);
        }
        let (Some(slot), Some((position, yaw))) = (slot, anchor) else {
            return;
        };
        let spirit = &mut spirits[slot];
        if spirit.as_ref().is_none_or(|spirit| spirit.high != high) {
            let model = PAPER_SPIRIT_MODELS[slot];
            let clip = if high { "C02" } else { "C01" };
            let entity = spirit
                .as_ref()
                .map(|spirit| spirit.entity.clone())
                .unwrap_or_else(|| CoreEntity::create(format!("PAL3A_PAPER_SPIRIT_{slot}"), false));
            let Some(animation) = self.asset_mgr.load_role_anim(entity.clone(), model, clip) else {
                log::warn!("SCE 164: could not load paper-spirit model {model}, clip {clip}");
                return;
            };
            let mesh = animation.inner::<AnimatedMeshComponent>();
            mesh.set_loop_playback(true);
            mesh.set_hold_enabled(false);
            animation.play(true);
            entity.add_component(
                IAnimatedMeshComponent::uuid(),
                animation.query_interface::<IComponent>().unwrap(),
            );
            if spirit.is_none() {
                self.scene.add_entity(entity.clone());
            }
            *spirit = Some(PaperSpirit {
                entity,
                animation,
                high,
            });
        }
        if let Some(spirit) = spirit {
            spirit.place(position, yaw);
            spirit.entity.set_visible(true);
        }
    }

    pub(crate) fn update_paper_spirit(&self) {
        let spirits = self.paper_spirits.borrow();
        let Some(spirit) = spirits
            .iter()
            .flatten()
            .find(|spirit| spirit.entity.visible())
        else {
            return;
        };
        if let Some((position, yaw)) = self.paper_spirit_anchor() {
            spirit.place(position, yaw);
        } else {
            spirit
                .animation
                .inner::<AnimatedMeshComponent>()
                .set_playback_paused(true);
        }
    }

    fn paper_spirit_anchor(&self) -> Option<(Vec3, f32)> {
        let actor = self.get_role_entity(4)?;
        let controller = RoleController::get_role_controller(actor.clone())?;
        let controller = controller.inner::<RoleController>();
        if controller.presence() == 0 {
            return None;
        }
        let mut position = actor.transform().borrow().position();
        position.y += controller.collision_bounds()?.1.y;
        Some((position, controller.native_yaw()))
    }

    pub(crate) fn apply_hy_mode(&self, mode: i32, work: bool) {
        if let Some(entity) = self.get_role_entity(5)
            && let Some(controller) = RoleController::get_role_controller(entity.clone())
        {
            let controller = controller.inner::<RoleController>();
            controller.restore_hy_work(work);
            controller.apply_hy_mode(mode);
            if controller.hy_follow_enabled() {
                entity.set_visible(
                    controller.is_active() && self.active_hy_follow_target().is_some(),
                );
            }
        }
    }

    fn active_hy_follow_target(&self) -> Option<(ComRc<IEntity>, ComRc<IRoleController>)> {
        let target_id = super::role_controller::hy_follow_target_role(self.asset_mgr.game());
        let target = self.get_role_entity(target_id)?;
        let controller = RoleController::get_role_controller(target.clone())?;
        controller
            .inner::<RoleController>()
            .is_active()
            .then_some((target, controller))
    }

    pub(crate) fn update_hy_follow(&self, delta: f32) {
        let Some(entity) = self.get_role_entity(5) else {
            return;
        };
        let Some(controller) = RoleController::get_role_controller(entity.clone()) else {
            return;
        };
        let role = controller.inner::<RoleController>();
        if !role.hy_follow_enabled() {
            return;
        }
        let target = self.active_hy_follow_target().filter(|_| role.is_active());
        entity.set_visible(target.is_some());
        let Some((target, target_controller)) = target else {
            return;
        };
        let target_controller = target_controller.inner::<RoleController>();
        let position = target.transform().borrow().position();
        let forward = target_controller.horizontal_facing();
        let height = target_controller
            .script_logical_height()
            .unwrap_or(position.y);
        let target = super::role_controller::hy_follow_target(position, forward, height);
        role.advance_hy_follow(target, forward, target_controller.state(), delta);
    }

    /// PAL3 0x407350 / PAL3A 0x408a94 sample byte 5 of the raw NAV tile on
    /// the role's current layer, using a fixed 12-unit stride and fallback 2.
    pub fn combat_terrain_at_role(&self, role_id: i32) -> u8 {
        let Some(entity) = self.get_role_entity(role_id) else {
            return 2;
        };
        let layer = RoleController::get_role_controller(entity.clone()).map_or(0, |controller| {
            controller.inner::<RoleController>().nav_layer()
        });
        let pos = entity.transform().borrow().position();
        self.nav
            .role_cell(layer, &pos)
            .and_then(|(x, z)| self.terrain_at_cell(layer, x, z))
            .unwrap_or(2)
    }

    pub(crate) fn field_terrain_at_position(&self, layer: usize, pos: &Vec3) -> Option<u8> {
        let min = self.nav.nav_file.maps.get(layer)?.min_coord;
        // The native field sampler divides by 12, independent of NAV extents.
        let x = (pos.x - min.x) / 12.;
        let z = (pos.z - min.z) / 12.;
        if !x.is_finite() || !z.is_finite() {
            return None;
        }
        self.terrain_at_cell(layer, x as i32, z as i32)
    }

    fn terrain_at_cell(&self, layer: usize, x: i32, z: i32) -> Option<u8> {
        let map = self.nav.nav_file.maps.get(layer)?;
        if x < 0 || z < 0 || x as u32 >= map.width || z as u32 >= map.height {
            return None;
        }
        Some((map.map[z as usize][x as usize].distance_to_border >> 8) as u8)
    }

    /// Resolve a loaded PAL3 encounter source slot now, not a role ID on return.
    /// This does not admit encounters or establish their wait/AI prerequisites.
    pub fn capture_encounter_owner(&self, source_ordinal: usize) -> Option<EncounterRoleOwner> {
        if !self.nav.native || self.scn_file.roles.get(source_ordinal)?.b1 != 2 {
            return None;
        }
        let entity = self
            .source_role_entities
            .borrow()
            .get(source_ordinal)?
            .clone()?;
        Some(EncounterRoleOwner::new(
            RoleController::get_role_controller(entity)?,
        ))
    }

    /// Native `0x42c1c0` `NodeWaitState` for a scene node, combining owned
    /// mechanism state (`+50`) with the scene-owned script object queue length (`+368`).
    pub fn node_wait_state(
        &self,
        node_id: u16,
    ) -> Option<crate::openpal3::combat::encounters::NodeWaitState> {
        let queue_pending = self
            .scn_file
            .nodes
            .iter()
            .position(|n| n.index == node_id)
            .and_then(|slot| self.script_object_queue_len(slot))
            .unwrap_or(0) as i32;
        if let Some(m) = self.mechanisms.borrow().iter().find(|m| m.id == node_id) {
            let mut state = m.node_wait_state();
            state.pending = state.pending.saturating_add(queue_pending);
            return Some(state);
        }
        let node = self.scn_file.nodes.iter().find(|n| n.index == node_id)?;
        Some(crate::openpal3::combat::encounters::NodeWaitState {
            active: true,
            kind: node.node_type,
            state: 0,
            pending: queue_pending,
        })
    }

    /// Node IDs currently incomplete under native `0x42c1c0` `NodeWaitState`.
    pub fn blocking_node_ids(&self) -> Vec<u16> {
        let mut ids = Vec::new();
        for m in self.mechanisms.borrow().iter() {
            if self
                .node_wait_state(m.id)
                .is_some_and(|state| !state.complete())
            {
                ids.push(m.id);
            }
        }
        let queues = self.script_object_queues.borrow();
        for (slot, queue) in queues.iter().enumerate() {
            if queue.is_empty() {
                continue;
            }
            if let Some(node) = self.scn_file.nodes.get(slot) {
                if !ids.contains(&node.index)
                    && self
                        .node_wait_state(node.index)
                        .is_some_and(|state| !state.complete())
                {
                    ids.push(node.index);
                }
            }
        }
        ids
    }

    /// Number of active scene nodes currently blocking world-encounter
    /// contact via native `0x42c1c0` `NodeWaitState`.
    pub fn encounter_blocking_node_count(&self) -> i32 {
        self.blocking_node_ids().len() as i32
    }

    /// Evaluate all loaded world-monster roles (`b1 == 2`) against the
    /// controlled player using native `0x417420` `EncounterContact` and
    /// `0x411f60` `EncounterOwnerState`.
    pub fn poll_world_encounter(
        &self,
        player: &ComRc<IEntity>,
        role_input_counter: i32,
        script_blocking_count: i32,
    ) -> Option<WorldEncounterTrigger> {
        let node_blocking = self.encounter_blocking_node_count();
        self.poll_world_encounter_with_blockers(
            player,
            role_input_counter,
            [node_blocking, script_blocking_count],
        )
    }

    /// Same as `poll_world_encounter`, taking explicit native `53d2d0`
    /// `[node_waits, script_waits]` blocker counts from `EncounterWaitRegistry`.
    pub fn poll_world_encounter_with_blockers(
        &self,
        player: &ComRc<IEntity>,
        role_input_counter: i32,
        blocking_counts: [i32; 2],
    ) -> Option<WorldEncounterTrigger> {
        use crate::openpal3::combat::encounters::{
            ContactActor, EncounterContact, EncounterOwnerState,
        };
        if !self.nav.native {
            return None;
        }
        let player_rc = RoleController::get_role_controller(player.clone())?;
        let player_ctrl = player_rc.inner::<RoleController>();
        let player_layer = player_ctrl.nav_layer();
        let check_clearance = self.asset_mgr.game() == crate::GameType::PAL3A;
        let player_pos = player.transform().borrow().position();
        let player_logical_height = player_ctrl
            .script_logical_height()
            .unwrap_or_else(|| self.nav.role_ground_height(player_layer, &player_pos) + 1.0);
        let player_actor = ContactActor {
            position: [player_pos.x, player_pos.y, player_pos.z],
            forward: player_ctrl.forward_vector(),
            radius: player_ctrl.encounter_radius(),
            logical_height: if player_logical_height.is_finite() {
                player_logical_height
            } else {
                player_pos.y
            },
        };
        let sources = self.source_role_entities.borrow();
        for (source_ordinal, role) in self.scn_file.roles.iter().enumerate() {
            if role.b1 != 2 {
                continue;
            }
            let count = (role.path_mode & 0xff) as u8;
            let palette = [role.dw74, role.dw78, role.dw7c];
            if count == 0 || palette == [0; 3] {
                continue;
            }
            let Some(Some(enemy_entity)) = sources.get(source_ordinal) else {
                continue;
            };
            if std::ptr::eq(&**enemy_entity, &**player) {
                continue;
            }
            let Some(enemy_rc) = RoleController::get_role_controller(enemy_entity.clone()) else {
                continue;
            };
            let enemy_ctrl = enemy_rc.inner::<RoleController>();
            let enemy_pos = enemy_entity.transform().borrow().position();
            let enemy_logical_height = enemy_ctrl.script_logical_height().unwrap_or_else(|| {
                self.nav
                    .role_ground_height(enemy_ctrl.nav_layer(), &enemy_pos)
                    + 1.0
            });
            let enemy_actor = ContactActor {
                position: [enemy_pos.x, enemy_pos.y, enemy_pos.z],
                forward: enemy_ctrl.forward_vector(),
                radius: enemy_ctrl.encounter_radius(),
                logical_height: if enemy_logical_height.is_finite() {
                    enemy_logical_height
                } else {
                    enemy_pos.y
                },
            };
            let owner_state = EncounterOwnerState {
                presence: enemy_ctrl.presence(),
            };
            let contact = EncounterContact {
                enemy: enemy_actor,
                player: Some(player_actor),
                enemy_enabled: enemy_ctrl.is_active(),
                role_input_counter,
                player_action: player_ctrl.native_action_index(),
                game_mode: 2,
                blocking_counts,
            };
            if let Some(approach) = owner_state.approach(contact) {
                // PAL3A 0x415169 tests the monster's X/Z in the leader's layer.
                // Use live byte-4 clearance alone, not occupancy or floor overrides.
                if check_clearance
                    && !self
                        .nav
                        .role_cell(player_layer, &enemy_pos)
                        .and_then(|(x, z)| self.nav.script_path_cell(player_layer, x, z, None))
                        .is_some_and(|cell| cell.walkable)
                {
                    continue;
                }
                let owner = EncounterRoleOwner::new(enemy_rc);
                return Some(WorldEncounterTrigger {
                    source_ordinal,
                    count,
                    palette,
                    approach,
                    owner,
                    player: player_rc,
                });
            }
        }
        None
    }

    /// Native PAL3 `0x40c80d..0x40c946` (item `6403` Sight / 窥敌水):
    /// returns `(world_head_anchor, group_count)` for each active visible `b1 == 2` monster.
    pub fn active_monster_sight_markers(&self) -> Vec<([f32; 3], u8)> {
        let sources = self.source_role_entities.borrow();
        let mut markers = Vec::new();
        for (source_ordinal, role) in self.scn_file.roles.iter().enumerate() {
            if role.b1 != 2 {
                continue;
            }
            let count = (role.path_mode & 0xff) as u8;
            let Some(Some(enemy_entity)) = sources.get(source_ordinal) else {
                continue;
            };
            if !enemy_entity.visible() {
                continue;
            }
            let Some(enemy_rc) = RoleController::get_role_controller(enemy_entity.clone()) else {
                continue;
            };
            let enemy_ctrl = enemy_rc.inner::<RoleController>();
            if !enemy_ctrl.is_active() {
                continue;
            }
            let pos = enemy_entity.transform().borrow().position();
            markers.push(([pos.x, pos.y + 80.0, pos.z], count));
        }
        markers
    }

    /// All role entities currently in the scene (named `ROLE_<n>`).
    pub fn role_entities(&self) -> Vec<ComRc<IEntity>> {
        self.scene
            .entities()
            .iter()
            .filter(|e| e.name().starts_with("ROLE_"))
            .cloned()
            .collect()
    }

    #[cfg(test)]
    pub(crate) fn set_role_overlap_waiting(&self, waiting: bool) {
        self.role_overlap_waiting.set(waiting);
    }

    pub(crate) fn update_role_overlap_admission(&self, role_input_counter: i32, has_waits: bool) {
        // PAL3 422ef2 / PAL3A 422e39 check field input before the wait registry.
        self.role_overlap_waiting
            .set(role_input_counter <= 0 || has_waits);
    }

    fn step_role_overlap(&self) {
        if !self.nav.native || self.role_overlap_waiting.get() {
            return;
        }
        let nav = self.script_mutable_navigation().ok();
        let sources: Vec<_> = self
            .source_role_entities
            .borrow()
            .iter()
            .flatten()
            .cloned()
            .filter_map(Self::overlap_role)
            .filter(|owner| {
                let role = owner.inner::<RoleController>();
                !role.is_field_party_member() && role.overlap_attached()
            })
            .collect();
        self.separate_source_pairs(&sources, nav.as_deref());
        let maze = self.scene_type() == 2;
        // PAL3 0x422f94 skips party pairs but still runs the source scan above.
        if maze && self.asset_mgr.game() == crate::GameType::PAL3 {
            return;
        }
        let party: Vec<_> = (0..5)
            .filter_map(|id| self.get_role_entity(id))
            .filter_map(Self::overlap_role)
            .filter(|owner| {
                let role = owner.inner::<RoleController>();
                role.is_field_party_member() && role.is_party_separation_eligible()
            })
            .collect();
        // PAL3A 0x4230d9 ignores kind 2 only for party-vs-source pairs in type 2.
        let party_sources = sources
            .iter()
            .filter(|owner| !maze || !owner.inner::<RoleController>().is_field_monster());
        for (index, owner) in party.iter().enumerate() {
            let role = owner.inner::<RoleController>();
            for other in party[index + 1..].iter().rev().chain(party_sources.clone()) {
                self.separate_role_pair(role, other.inner::<RoleController>(), nav.as_deref());
            }
        }
    }

    pub(crate) fn initialize_ghost_overlap_pose(&self, role: &RoleController, position: Vec3) {
        role.set_script_height_navigation(self.nav.clone());
        role.place_overlap_position(position);
    }

    pub(crate) fn step_ghost_hunt_overlap(&self, ghosts: impl Iterator<Item = ComRc<IEntity>>) {
        let ghosts: Vec<_> = ghosts.collect();
        if self.nav.native && !self.role_overlap_waiting.get() {
            let sources: Vec<_> = ghosts
                .iter()
                .cloned()
                .filter_map(Self::overlap_role)
                .filter(|owner| owner.inner::<RoleController>().overlap_attached())
                .collect();
            let nav = self.script_mutable_navigation().ok();
            self.separate_source_pairs(&sources, nav.as_deref());
        }
        self.publish_source_attachments(ghosts.into_iter());
    }

    fn publish_source_attachments(&self, sources: impl Iterator<Item = ComRc<IEntity>>) {
        // The pair scan reads the result already published by the preceding draw phase.
        let frustum = self.scene.camera().frustum();
        for owner in sources.filter_map(RoleController::get_role_controller) {
            owner
                .inner::<RoleController>()
                .publish_overlap_attachment(&frustum);
        }
    }

    fn overlap_role(entity: ComRc<IEntity>) -> Option<ComRc<IRoleController>> {
        RoleController::get_role_controller(entity).filter(|owner| {
            let role = owner.inner::<RoleController>();
            role.is_active() && role.script_overlap().is_none_or(|value| value == 0)
        })
    }

    fn separate_source_pairs(
        &self,
        sources: &[ComRc<IRoleController>],
        nav: Option<&ScriptMutableNavigation>,
    ) {
        for (index, owner) in sources.iter().enumerate() {
            let role = owner.inner::<RoleController>();
            for other in sources[index + 1..].iter().rev() {
                self.separate_role_pair(role, other.inner::<RoleController>(), nav);
            }
        }
    }

    fn separate_role_pair(
        &self,
        role: &RoleController,
        other: &RoleController,
        nav: Option<&ScriptMutableNavigation>,
    ) {
        let layer = role.nav_layer();
        if layer != other.nav_layer() {
            return;
        }
        let position = role.physical_position();
        let Some(target) = role_overlap_target(
            position,
            other.physical_position(),
            role.separation_radius(),
            other.separation_radius(),
        ) else {
            return;
        };
        if self.nav.role_cell(layer, &target).is_some_and(|coord| {
            if let Some(nav) = nav {
                let height = role.script_logical_height().unwrap_or(position.y);
                nav.actor_path_cell(layer, coord, role.separation_min_clearance(), height)
                    .is_some_and(|point| point.walkable)
            } else {
                self.nav
                    .get(layer, coord.0, coord.1)
                    .is_some_and(|point| point.distance_to_border >= 2)
            }
        }) {
            role.place_overlap_position(target);
        }
    }

    pub(crate) fn step_ambient_patrols(&self, delta_sec: f32) {
        self.step_patrols(delta_sec, false);
    }

    pub(crate) fn step_monster_patrols(&self, delta_sec: f32) {
        self.step_patrols(delta_sec, true);
    }

    fn monster_walkable(
        &self,
        layer: usize,
        target: &Vec3,
        nav: Option<&ScriptMutableNavigation>,
    ) -> bool {
        self.nav.role_cell(layer, target).is_some_and(|(x, z)| {
            if let Some(nav) = nav {
                nav.cell(layer, x, z).is_some_and(|cell| cell.walkable)
            } else {
                self.nav
                    .get(layer, x, z)
                    .is_some_and(|cell| cell.distance_to_border >= 2)
            }
        })
    }

    fn step_monster_roam(
        &self,
        entity: &ComRc<IEntity>,
        controller: &RoleController,
        config: MonsterAiConfig,
        delta_sec: f32,
    ) {
        let Some(mut roam) = controller.monster_roam.get() else {
            return;
        };
        let speed = config.walk_speed * 0.5;
        if !roam.active || delta_sec <= 0. || speed <= 0. {
            return;
        }
        let position = entity.transform().borrow().position();
        let [fx, _, fz] = controller.forward_vector();
        let forward = Vec3::normalized(&Vec3::new(fx, 0., fz));

        // Work 1 perturbs a retained heading, then adds a forward bias.
        let random = || controller.next_wander_rand() * 2. - 1.;
        let jitter = Vec3::normalized(&Vec3::new(random(), random(), random()));
        roam.bias = Vec3::normalized(&Vec3::new(
            roam.bias.x + jitter.x * 0.2,
            0.,
            roam.bias.z + jitter.z * 0.2,
        ));
        let force = roam.force * 0.5;
        let mut acceleration = Vec3::scalar_mul(
            force * 0.2,
            &Vec3::add(&roam.bias, &Vec3::scalar_mul(1.414, &forward)),
        );
        let projected = Vec3::add(&position, &Vec3::scalar_mul(1.4, &roam.velocity));
        let radial = Vec3::new(
            projected.x - config.home[0],
            0.,
            projected.z - config.home[1],
        );
        let excess = radial.norm() - roam.radius;
        if excess > 0. {
            let homeward = Vec3::normalized(&Vec3::new(
                config.home[0] - position.x,
                0.,
                config.home[1] - position.z,
            ));
            acceleration = Vec3::add(&acceleration, &Vec3::scalar_mul(1.4 * excess, &homeward));
        }
        if acceleration.norm() > force {
            acceleration = Vec3::scalar_mul(force, &Vec3::normalized(&acceleration));
        }
        roam.velocity = Vec3::add(&roam.velocity, &Vec3::scalar_mul(delta_sec, &acceleration));
        if roam.velocity.norm() > speed {
            roam.velocity = Vec3::scalar_mul(speed, &Vec3::normalized(&roam.velocity));
        }

        let layer = controller.nav_layer();
        let target = integrate_capped_step(position, roam.velocity, delta_sec);
        let nav = self.script_mutable_navigation().ok();
        if !self.monster_walkable(layer, &target, nav.as_deref()) {
            // Retail clears movement work without leaving the AI's acquisition state.
            roam.active = false;
            roam.velocity = Vec3::new_zeros();
            roam.bias = Vec3::new_zeros();
            controller.idle();
        } else if roam.velocity.norm() > f32::EPSILON {
            let target = controller.place_script_position(target).unwrap_or_else(|| {
                Vec3::new(
                    target.x,
                    self.nav.role_ground_height(layer, &target) + 1.,
                    target.z,
                )
            });
            entity.transform().borrow_mut().set_position(&target);
            controller.set_native_yaw(roam.velocity.x.atan2(roam.velocity.z).to_degrees());
            controller.walk();
        }
        controller.monster_roam.set(Some(roam));
    }

    /// Advance ambient patrols (`dw58 == 2`) and random wanders (`dw58 == 1`)
    /// by `delta_sec`, matching native `Role::UpdateNormal` (`0x417c50`):
    /// - `dw58 == 2` (patrol, `0x417d60`): 4-state ping-pong with 4.0s idle pauses at both ends
    ///   (`PauseAtStart` -> `WalkForward` -> `PauseAtEnd` -> `WalkBackward`).
    /// - `dw58 == 1` (wander, `0x417ef7`): 8.0s timer; when standing, 50% chance to wander
    ///   within 100 units of spawn at `0.5 * WalkSpeed` (or return to spawn at `1.0 * WalkSpeed`
    ///   if >= 100 units away); when walking, stops to stand (`idle()`).
    fn step_patrols(&self, delta_sec: f32, monsters: bool) {
        const DEFAULT_PATROL_SPEED: f32 = 60.;
        const WANDER_DECISION_SECS: f32 = 8.0;
        const WANDER_RADIUS: f32 = 100.0;

        if !delta_sec.is_finite() || delta_sec < 0. {
            return;
        }
        for entity in self.role_entities() {
            let rc = match RoleController::get_role_controller(entity.clone()) {
                Some(rc) => rc,
                None => continue,
            };
            let controller = rc.inner::<RoleController>();
            let has_patrol = controller.has_patrol();
            let has_wander = controller.has_wander();
            let monster = controller.monster_ai();
            if monster.is_some() != monsters
                || controller.interaction_pauses_patrol()
                || controller.has_active_script_movement()
                || (self.nav.native && !controller.is_active())
                || monster.is_some_and(|(_, state)| state != MonsterAiState::Patrol)
            {
                continue;
            }
            if let Some((config, _)) = monster
                && self.asset_mgr.game().is_pal3_family()
            {
                self.step_monster_roam(&entity, controller, config, delta_sec);
                continue;
            }
            if !has_patrol && !has_wander {
                continue;
            }
            if has_patrol {
                if let Err(error) = controller.step_authored_patrol(delta_sec) {
                    log::warn!("Failed to advance PAL3 patrol: {error:#}");
                }
                continue;
            }
            let layer = controller.nav_layer();
            let position = entity.transform().borrow().position();
            let base_speed = {
                let s = controller.patrol_speed();
                if s > f32::EPSILON {
                    s
                } else {
                    DEFAULT_PATROL_SPEED
                }
            };

            let (target, speed) = {
                let t = controller.wander_wait() + delta_sec;
                if t > WANDER_DECISION_SECS {
                    controller.set_wander_wait(0.);
                    if controller.wander_target().is_some() {
                        // Retail 0x417fcc: timer fired while walking -> stop and stand.
                        controller.set_wander_target(None);
                        controller.set_wander_returning(false);
                        controller.idle();
                        continue;
                    } else if controller.next_wander_rand() < 0.5
                        && let Some(home) = controller.wander_home()
                    {
                        let dx = position.x - home.x;
                        let dz = position.z - home.z;
                        let dist_home = (dx * dx + dz * dz).sqrt();
                        if dist_home >= WANDER_RADIUS {
                            // Retail 0x417fa0: >= 100 units from spawn -> walk back to spawn.
                            controller.set_wander_target(Some(home));
                            controller.set_wander_returning(true);
                        } else {
                            // Retail 0x417f97 -> 0x412a50: wander within 100 units at 0.5 * speed.
                            let mut chosen = None;
                            for _ in 0..8 {
                                let angle = controller.next_wander_rand() * std::f32::consts::TAU;
                                let radius = 30. + controller.next_wander_rand() * 70.;
                                let cand = Vec3::new(
                                    home.x + angle.cos() * radius,
                                    home.y,
                                    home.z + angle.sin() * radius,
                                );
                                let walkable = if self.nav.native {
                                    self.nav
                                        .role_cell(layer, &cand)
                                        .and_then(|(x, z)| self.nav.get(layer, x, z))
                                        .is_some_and(|p| p.distance_to_border >= 2)
                                } else {
                                    true
                                };
                                if walkable {
                                    chosen = Some(cand);
                                    break;
                                }
                            }
                            if let Some(cand) = chosen {
                                controller.set_wander_target(Some(cand));
                                controller.set_wander_returning(false);
                            }
                        }
                    }
                } else {
                    controller.set_wander_wait(t);
                }

                match controller.wander_target() {
                    Some(target) => {
                        let s = if controller.wander_returning() {
                            base_speed
                        } else {
                            base_speed * 0.5
                        };
                        (target, s)
                    }
                    None => {
                        controller.idle();
                        continue;
                    }
                }
            };

            let to = Vec3::new(target.x - position.x, 0., target.z - position.z);
            let dist = (to.x * to.x + to.z * to.z).sqrt();
            let step = speed * delta_sec;
            if dist <= step.max(1.) {
                controller.set_wander_target(None);
                controller.set_wander_returning(false);
                controller.idle();
                continue;
            }

            let mut new_position = Vec3::add(&position, &Vec3::scalar_mul(step / dist, &to));
            if self.nav.native {
                if !self
                    .nav
                    .role_cell(layer, &new_position)
                    .and_then(|(x, z)| self.nav.get(layer, x, z))
                    .is_some_and(|p| p.distance_to_border >= 2)
                {
                    controller.set_wander_target(None);
                    controller.set_wander_returning(false);
                    controller.idle();
                    continue;
                }
                if let Some(position) = controller.place_script_position(new_position) {
                    new_position = position;
                } else {
                    new_position.y = self.nav.role_ground_height(layer, &new_position) + 1.;
                }
            } else {
                let nav_coord = self.scene_coord_to_nav_coord(layer, &new_position);
                new_position.y = self.get_height(layer, nav_coord);
            }

            entity.transform().borrow_mut().set_position(&new_position);
            if dist > 0. {
                controller.set_native_yaw(to.x.atan2(to.z).to_degrees());
            }
            controller.walk();
        }
    }

    /// Advance world-monster AI (`b1 == 2`) by `delta_sec` following native
    /// `0x417420..0x41764e` (Patrol -> Chase via `MonsterAcquisition` ->
    /// ReturnHome past `return_radius` -> Patrol; Paused when
    /// `role_input_counter <= 0`).
    pub fn step_monsters(&self, delta_sec: f32, player: &ComRc<IEntity>, role_input_counter: i32) {
        self.step_monsters_with_helpers(
            delta_sec,
            player,
            role_input_counter,
            crate::openpal3::states::persistent_state::EncounterHelpers::default(),
        );
    }

    pub fn step_monsters_with_helpers(
        &self,
        delta_sec: f32,
        player: &ComRc<IEntity>,
        role_input_counter: i32,
        helpers: crate::openpal3::states::persistent_state::EncounterHelpers,
    ) {
        use crate::openpal3::combat::encounters::MonsterAcquisition;

        let player_pos = player.transform().borrow().position();
        let player_layer = RoleController::get_role_controller(player.clone())
            .map(|rc| rc.inner::<RoleController>().nav_layer())
            .unwrap_or(0);
        let dt = delta_sec.max(0.);

        for (source_ordinal, source) in self.scn_file.roles.iter().enumerate() {
            if source.b1 != 2 {
                continue;
            }
            let Some(entity) = self
                .source_role_entities
                .borrow()
                .get(source_ordinal)
                .and_then(|slot| slot.as_ref())
                .cloned()
            else {
                continue;
            };
            if std::ptr::eq(&*entity, &**player) {
                continue;
            }
            let Some(rc) = RoleController::get_role_controller(entity.clone()) else {
                continue;
            };
            let controller = rc.inner::<RoleController>();
            if !controller.is_active() {
                continue;
            }
            let Some((config, ai_state)) = controller.monster_ai() else {
                continue;
            };
            let layer = controller.nav_layer();
            let pos = entity.transform().borrow().position();
            let acquisition = MonsterAcquisition {
                position: [pos.x, pos.y, pos.z],
                forward: controller.forward_vector(),
                target: Some([player_pos.x, player_pos.y, player_pos.z]),
                same_layer: layer == player_layer,
                disabled: helpers.stealth,
                home: config.home,
                return_radius: config.return_radius,
                sight_radius: config.sight_radius,
            };
            let visible = || {
                if let Ok(nav) = self.script_mutable_navigation()
                    && let Some(origin) = nav.origin(layer)
                {
                    return nav.line_visible(
                        layer,
                        SceneScriptFollowPlanner::world_to_tile(origin, pos),
                        SceneScriptFollowPlanner::world_to_tile(origin, player_pos),
                    );
                }
                if layer >= self.nav.nav_file.maps.len() {
                    return false;
                }
                let start = self.scene_coord_to_nav_coord(layer, &pos);
                let end = self.scene_coord_to_nav_coord(layer, &player_pos);
                super::script_path::script_line_visible(
                    (start.0 as i32, start.1 as i32),
                    (end.0 as i32, end.1 as i32),
                    |(x, z)| {
                        if x < 0 || z < 0 {
                            return None;
                        }
                        self.nav.get(layer, x, z).map(|cell| {
                            ScriptPathCell::from_object(
                                cell.distance_to_border.min(u32::from(u8::MAX)) as u8,
                                None,
                            )
                        })
                    },
                )
            };

            let move_toward = |target: Vec3, speed: f32, run: bool| -> bool {
                let dx = target.x - pos.x;
                let dz = target.z - pos.z;
                let dist = (dx * dx + dz * dz).sqrt();
                let step = speed * dt;
                if dist <= step.max(1.0) {
                    return true;
                }
                let dir = Vec3::new(dx / dist, 0., dz / dist);
                let mut next = Vec3::add(&pos, &Vec3::scalar_mul(step, &dir));
                if self.nav.native {
                    if let Ok(nav) = self.script_mutable_navigation()
                        && !self.monster_walkable(layer, &next, Some(&nav))
                    {
                        controller.idle();
                        return false;
                    }
                    if let Some(placed) = controller.place_script_position(next) {
                        next = placed;
                    } else {
                        next.y = self.nav.role_ground_height(layer, &next) + 1.;
                    }
                } else {
                    let nav_coord = self.scene_coord_to_nav_coord(layer, &next);
                    next.y = self.get_height(layer, nav_coord);
                }
                let look_at = Vec3::new(target.x, next.y, target.z);
                entity
                    .transform()
                    .borrow_mut()
                    .look_at(&look_at)
                    .set_position(&next);
                if run {
                    controller.run();
                } else {
                    controller.walk();
                }
                false
            };

            match ai_state {
                MonsterAiState::Patrol => {
                    if role_input_counter <= 0 {
                        controller.idle();
                        controller.set_monster_ai_state(MonsterAiState::Paused);
                    } else if acquisition.acquired(visible) {
                        controller.set_monster_ai_state(MonsterAiState::Chase);
                    }
                }
                MonsterAiState::Chase => {
                    if role_input_counter <= 0 {
                        controller.cancel_script_movement();
                        controller.idle();
                        controller.set_monster_ai_state(MonsterAiState::Paused);
                        continue;
                    }
                    if helpers.repel {
                        controller.cancel_script_movement();
                        let dx = pos.x - player_pos.x;
                        let dy = pos.y - player_pos.y;
                        let dz = pos.z - player_pos.z;
                        let dist = (dx * dx + dy * dy + dz * dz).sqrt();
                        if dist > config.sight_radius * 1.4 {
                            controller.set_monster_ai_state(MonsterAiState::ReturnHome);
                        } else {
                            // Native PAL3 `0x41785c` + `0x413de3` (move mode 6, `-1.0f`):
                            // Repel (`6404`) makes monsters run away from the player until
                            // `dist > sight_radius * 1.4`.
                            let speed = if config.chase_speed > f32::EPSILON {
                                config.chase_speed
                            } else {
                                120.
                            };
                            let horiz = dx.hypot(dz);
                            if horiz > f32::EPSILON {
                                let step = speed * dt;
                                let flee_target = Vec3::new(
                                    pos.x + (dx / horiz) * (step + 10.0),
                                    pos.y,
                                    pos.z + (dz / horiz) * (step + 10.0),
                                );
                                move_toward(flee_target, speed, true);
                            } else {
                                controller.idle();
                            }
                        }
                        continue;
                    }
                    let speed = if config.chase_speed > f32::EPSILON {
                        config.chase_speed
                    } else {
                        120.
                    };
                    let mut planned = false;
                    if let Ok(planner) = self.script_follow_planner() {
                        if layer != player_layer {
                            controller.cancel_script_movement();
                            controller.set_monster_ai_state(MonsterAiState::ReturnHome);
                            continue;
                        }
                        if controller
                            .start_script_follow(
                                player_pos,
                                player_layer as u32,
                                false,
                                [speed, speed * 10.0],
                                planner,
                            )
                            .is_ok()
                        {
                            planned = true;
                        }
                    }
                    if !planned {
                        move_toward(player_pos, speed, true);
                    }
                    let after = entity.transform().borrow().position();
                    let home_dx = after.x - config.home[0];
                    let home_dz = after.z - config.home[1];
                    let home_dist = (home_dx * home_dx + home_dz * home_dz).sqrt();
                    if config.return_radius > 0. && home_dist > config.return_radius {
                        controller.cancel_script_movement();
                        controller.set_monster_ai_state(MonsterAiState::ReturnHome);
                    }
                }
                MonsterAiState::ReturnHome => {
                    if role_input_counter <= 0 {
                        controller.cancel_script_movement();
                        controller.idle();
                        controller.set_monster_ai_state(MonsterAiState::Paused);
                        continue;
                    }
                    if acquisition.acquired(visible) {
                        controller.set_monster_ai_state(MonsterAiState::Chase);
                        continue;
                    }
                    let home_target = Vec3::new(config.home[0], pos.y, config.home[1]);
                    let speed = if config.walk_speed > f32::EPSILON {
                        config.walk_speed
                    } else {
                        80.
                    };
                    if (home_target.x - pos.x).hypot(home_target.z - pos.z) <= (speed * dt).max(1.0)
                    {
                        controller.cancel_script_movement();
                        controller.set_monster_ai_state(MonsterAiState::Patrol);
                        continue;
                    }
                    let mut planned = false;
                    if let Ok(planner) = self.script_follow_planner()
                        && controller
                            .start_script_follow(
                                home_target,
                                layer as u32,
                                false,
                                [speed, speed * 10.0],
                                planner,
                            )
                            .is_ok()
                    {
                        planned = true;
                    }
                    if !planned && move_toward(home_target, speed, false) {
                        controller.set_monster_ai_state(MonsterAiState::Patrol);
                    }
                }
                MonsterAiState::Paused => {
                    if role_input_counter > 0 {
                        controller.set_monster_ai_state(MonsterAiState::ReturnHome);
                    }
                }
            }
        }
    }

    fn test_sphere_aabb(s: &Vec3, r: f32, aabb1: &Vec3, aabb2: &Vec3) -> bool {
        macro_rules! dist_sqr {
            ($s: expr_2021, $min: expr_2021, $max: expr_2021) => {
                if $s < $min {
                    ($min - $s) * ($min - $s)
                } else if $s > $max {
                    ($s - $max) * ($s - $max)
                } else {
                    0.
                }
            };
        }

        let x = vec![aabb1.x.min(aabb2.x), aabb1.x.max(aabb2.x)];
        let y = vec![aabb1.y.min(aabb2.y), aabb1.y.max(aabb2.y)];
        let z = vec![aabb1.z.min(aabb2.z), aabb1.z.max(aabb2.z)];

        let dist =
            dist_sqr!(s.x, x[0], x[1]) + dist_sqr!(s.y, y[0], y[1]) + dist_sqr!(s.z, z[0], z[1]);

        dist < r * r
    }

    #[cfg(test)]
    pub(crate) fn load_objects_for_test(&self) {
        self.load_objects();
    }

    #[cfg(test)]
    pub(super) fn set_script_object_model_for_test(
        &self,
        ordinal: usize,
        model: ScriptLoadedModel,
    ) {
        self.script_object_models.borrow_mut()[ordinal] = Some(model);
    }

    #[cfg(test)]
    pub(crate) fn finish_script_initial_navigation_for_test(&self) {
        self.finish_script_initial_navigation();
    }

    fn load_objects(&self) {
        let mut entities: Vec<_> = self.load_ground().into_iter().collect();
        entities.extend(self.load_background());
        entities.extend(
            self.scn_file
                .nodes
                .iter()
                .enumerate()
                .filter_map(|(ordinal, obj)| self.load_object(ordinal, obj)),
        );
        for entity in entities {
            self.scene.add_entity(entity);
        }
        self.finish_script_initial_navigation();
    }

    fn script_navigation_scene_key(&self) -> (&str, &str) {
        (self.name(), self.sub_name())
    }

    fn finish_script_initial_navigation(&self) {
        if self.nav.native {
            let result = self.script_initial_navigation.get_or_init(|| {
                let clearances = self.nav.script_clearances.borrow();
                let nodes: Vec<_> = self
                    .scn_file
                    .nodes
                    .iter()
                    .map(|node| {
                        let mut runtime = node.clone();
                        runtime.nav_layer = node.script_nav_layer(self.nav.nav_file.maps.len());
                        runtime
                    })
                    .collect();
                let layers = self
                    .nav
                    .nav_file
                    .maps
                    .iter()
                    .zip(clearances.iter())
                    .map(|(map, costs)| ScriptInitialLayer {
                        width: map.width as usize,
                        height: map.height as usize,
                        origin: (map.min_coord.x, map.min_coord.z),
                        clearances: costs.clone(),
                    })
                    .collect();
                ScriptInitialNavigation::new_with_global_switch(
                    &nodes,
                    &self.script_object_models.borrow(),
                    layers,
                    self.script_navigation_scene_key(),
                    self.asset_mgr.game(),
                    self.type37_global_switch.get(),
                )
                .map_err(|error| format!("{error:#}"))
            });
            if let Ok(initial) = result {
                let mut mutable = self.script_mutable_navigation.borrow_mut();
                if mutable.is_none() {
                    *mutable = Some(initial.to_mutable());
                }
            }
        }
    }

    /// Historical initial registration only, never live actor navigation.
    pub fn script_initial_navigation(&self) -> anyhow::Result<&ScriptInitialNavigation> {
        anyhow::ensure!(
            self.nav.native,
            "Initial navigation snapshots require a PAL3-family scene"
        );
        self.script_initial_navigation
            .get()
            .ok_or_else(|| anyhow::anyhow!("PAL3 objects have not finished loading"))?
            .as_ref()
            .map_err(|error| anyhow::anyhow!("{error}"))
    }

    pub fn script_mutable_navigation(
        &self,
    ) -> anyhow::Result<std::cell::Ref<'_, ScriptMutableNavigation>> {
        let _ = self.script_initial_navigation()?;
        let guard = self.script_mutable_navigation.borrow();
        if guard.is_none() {
            anyhow::bail!("PAL3 live mutable navigation has been unloaded");
        }
        Ok(std::cell::Ref::map(guard, |opt| opt.as_ref().unwrap()))
    }

    pub fn script_mutable_navigation_mut(
        &self,
    ) -> anyhow::Result<std::cell::RefMut<'_, ScriptMutableNavigation>> {
        let _ = self.script_initial_navigation()?;
        let guard = self.script_mutable_navigation.borrow_mut();
        if guard.is_none() {
            anyhow::bail!("PAL3 live mutable navigation has been unloaded");
        }
        Ok(std::cell::RefMut::map(guard, |opt| opt.as_mut().unwrap()))
    }

    pub fn script_live_cell(
        &self,
        layer: usize,
        x: i32,
        z: i32,
    ) -> anyhow::Result<Option<ScriptPathCell>> {
        Ok(self.script_mutable_navigation()?.cell(layer, x, z))
    }

    pub fn script_live_line_visible(
        &self,
        layer: usize,
        start: (i32, i32),
        end: (i32, i32),
    ) -> anyhow::Result<bool> {
        Ok(self
            .script_mutable_navigation()?
            .line_visible(layer, start, end))
    }

    pub fn script_live_find_path(
        &self,
        layer: usize,
        start: (i32, i32),
        end: (i32, i32),
    ) -> anyhow::Result<Option<Vec<(i32, i32)>>> {
        self.script_mutable_navigation()?
            .find_path(layer, start, end)
    }

    pub fn restore_script_navigation_records(
        &self,
        record_scene: (&str, &str),
        records: &[ScriptSavedRecord<'_>],
        exclusions: &mut Vec<u32>,
    ) -> anyhow::Result<Vec<usize>> {
        if !self.cpk_name.eq_ignore_ascii_case(record_scene.0)
            || !self.scn_name.eq_ignore_ascii_case(record_scene.1)
        {
            return Ok(Vec::new());
        }
        self.script_mutable_navigation_mut()?.restore_saved_records(
            self.script_navigation_scene_key(),
            &self.scn_file.nodes,
            records,
            exclusions,
        )
    }

    pub fn set_script_object_active(&self, slot: usize, active: bool) -> anyhow::Result<()> {
        self.script_mutable_navigation_mut()?
            .apply_object_event(slot, ScriptObjectEvent::Activity(u8::from(active)))
    }

    pub fn enqueue_script_object_task(
        &self,
        slot: usize,
        task: ScriptObjectTask,
    ) -> anyhow::Result<()> {
        let mut queues = self.script_object_queues.borrow_mut();
        let queue = queues
            .get_mut(slot)
            .ok_or_else(|| anyhow::anyhow!("Missing PAL3 script object queue at slot {slot}"))?;
        queue.push(task)
    }

    pub fn script_object_queue_len(&self, slot: usize) -> Option<usize> {
        self.script_object_queues
            .borrow()
            .get(slot)
            .map(ScriptObjectQueue::len)
    }

    fn persists_script_object_moves(&self) -> bool {
        if self.asset_mgr.game() == crate::GameType::PAL3A {
            return true;
        }
        !(self.name().eq_ignore_ascii_case("m08") && self.sub_name() == "3"
            || self.name().eq_ignore_ascii_case("m15")
                && ["A", "B", "C", "D", "A1", "B1", "C1", "D1"]
                    .iter()
                    .any(|block| self.sub_name().eq_ignore_ascii_case(block)))
    }

    pub(crate) fn move_script_object(
        &self,
        id: u16,
        offset: Vec3,
        duration: f32,
    ) -> anyhow::Result<()> {
        let Some(slot) = self.scn_file.nodes.iter().position(|node| node.index == id) else {
            return Ok(());
        };
        let (position, yaw, roll) = self.script_object_pose(slot).unwrap();
        let mut queues = self.script_object_queues.borrow_mut();
        let queue = &mut queues[slot];
        queue.push_move(position, Vec3::add(&position, &offset), duration)?;
        let mut nav = self.script_mutable_navigation_mut();
        queue.drain(|event| {
            Self::apply_script_queue_event(
                &mut nav,
                slot,
                &self.scn_file.nodes[slot],
                (position, yaw, roll),
                event,
            )
        })?;
        // PAL3A 43fc86 toggles an idle platform's work phase and sets its live pass byte.
        if self.asset_mgr.game() == crate::GameType::PAL3A
            && self.scn_file.nodes[slot].node_type == 22
            && let Some(platform) = self.mechanisms.borrow_mut().iter_mut().find(|m| m.id == id)
            && platform.state.motion.is_none()
        {
            platform.state.raised = !platform.state.raised;
            if let Ok(nav) = &mut nav {
                nav.apply_object_event(slot, ScriptObjectEvent::PassState(1))?;
            }
        }
        Ok(())
    }

    fn apply_script_queue_event(
        nav: &mut anyhow::Result<std::cell::RefMut<'_, ScriptMutableNavigation>>,
        slot: usize,
        node: &ScnNode,
        (position, yaw, roll): (Vec3, f32, f32),
        event: ScriptObjectEvent,
    ) -> anyhow::Result<()> {
        let result = match nav {
            Ok(nav) => nav.apply_object_event_at_pose(slot, node, position, yaw, roll, event),
            Err(error) => Err(anyhow::anyhow!("{error:#}")),
        };
        // An unsupported footprint must not stall a scripted visual move.
        if let (ScriptObjectEvent::MoveFootprint(_), Err(error)) = (event, &result) {
            log::debug!(
                "PAL3 ObjectMove {} footprint skipped: {error:#}",
                node.index
            );
            return Ok(());
        }
        result
    }

    fn publish_script_object_position(&self, id: u16, position: Vec3) {
        self.script_object_positions
            .borrow_mut()
            .insert(id, position);
        let entity = self.get_root_object(i32::from(id));
        if let Some(entity) = &entity {
            entity.transform().borrow_mut().set_position(&position);
        }
        if let Some(node) = self
            .scn_file
            .nodes
            .iter()
            .find(|n| n.index == id && n.node_type == 22)
            && let Some(platform) = self.mechanisms.borrow_mut().iter_mut().find(|m| m.id == id)
        {
            platform.state.height = position.y;
            if let Some(entity) = &entity {
                self.update_mechanism_floor(platform, entity, node.rotation);
            }
        }
    }

    fn script_object_pose(&self, slot: usize) -> Option<(Vec3, f32, f32)> {
        let node = self.scn_file.nodes.get(slot)?;
        let (position, yaw) = self
            .mechanisms
            .borrow()
            .iter()
            .find(|m| m.id == node.index)
            .and_then(|m| {
                if m.kind == 22 {
                    Some((
                        Vec3::new(node.position.x, m.state.height, node.position.z),
                        node.rotation,
                    ))
                } else {
                    self.mechanism_script_pose(m)
                }
            })
            .unwrap_or((node.position, node.rotation));
        let position = self
            .script_object_positions
            .borrow()
            .get(&node.index)
            .copied()
            .unwrap_or(position);
        Some((position, yaw, 0.))
    }

    pub fn step_script_object_queues(&self, delta_sec: f32) -> anyhow::Result<()> {
        anyhow::ensure!(
            delta_sec.is_finite() && delta_sec >= 0.,
            "Unverified PAL3 object queue delta"
        );
        let mut queues = self.script_object_queues.borrow_mut();
        if queues.iter().all(ScriptObjectQueue::is_empty) {
            return Ok(());
        }
        let mut nav = self.script_mutable_navigation_mut();
        let mut result = Ok(());
        for (slot, queue) in queues.iter_mut().enumerate() {
            if queue.is_empty() {
                continue;
            }
            let node = &self.scn_file.nodes[slot];
            let (mut position, yaw, roll) =
                self.script_object_pose(slot)
                    .unwrap_or((node.position, node.rotation, 0.));
            let mut apply = |position, event| {
                Self::apply_script_queue_event(&mut nav, slot, node, (position, yaw, roll), event)
            };
            if let Err(error) = queue.drain(|event| apply(position, event)) {
                result = Err(error);
                continue;
            }
            if let Some((new_position, complete)) = queue.advance_move(delta_sec) {
                position = new_position;
                self.publish_script_object_position(node.index, position);
                if complete {
                    log::debug!("PAL3 ObjectMove {} settled at {:?}", node.index, position);
                    if let Err(error) = queue.drain(|event| apply(position, event)) {
                        result = Err(error);
                    }
                }
            } else if !queue.is_empty()
                && let Err(error) = queue.advance_wait(delta_sec, |event| apply(position, event))
            {
                result = Err(error);
            }
        }
        result
    }

    pub fn destroy_script_object(
        &self,
        slot: usize,
        queue: Option<&mut ScriptObjectQueue>,
    ) -> anyhow::Result<()> {
        let mut queues = self.script_object_queues.borrow_mut();
        let owned = queues.get_mut(slot);
        let mut nav = self.script_mutable_navigation_mut()?;
        nav.destroy_object(slot, owned)?;
        if let Some(external) = queue {
            external.clear();
        }
        Ok(())
    }

    pub fn set_type37_global_switch(&self, enabled: Option<bool>) {
        self.type37_global_switch.set(enabled);
    }

    pub fn type37_global_switch(&self) -> Option<bool> {
        self.type37_global_switch.get()
    }

    pub fn apply_type37_model_switch(
        &self,
        slot: usize,
        enabled: u8,
        new_box: ScriptPathBox,
        new_model_kind: u32,
    ) -> anyhow::Result<()> {
        let node = self
            .scn_file
            .nodes
            .get(slot)
            .ok_or_else(|| anyhow::anyhow!("Missing PAL3 SCN source node at slot {slot}"))?;
        self.script_mutable_navigation_mut()?
            .apply_type37_model_switch(slot, node, enabled, new_box, new_model_kind)
    }

    pub fn apply_type23_global_switch(
        &self,
        switched: u8,
        resolve_model: impl FnMut(usize, &ScnNode, u8) -> anyhow::Result<(ScriptPathBox, u32)>,
    ) -> anyhow::Result<Vec<usize>> {
        self.script_mutable_navigation_mut()?
            .apply_type23_global_switch(&self.scn_file.nodes, switched, resolve_model)
    }

    pub fn apply_type37_direct_restoration(
        &self,
        slot: usize,
        restored: &ScnNode,
    ) -> anyhow::Result<()> {
        self.script_mutable_navigation_mut()?
            .apply_type37_direct_restoration(slot, restored)
    }

    pub fn script_follow_planner(&self) -> anyhow::Result<Rc<dyn ScriptFollowPlanner>> {
        let _ = self.script_mutable_navigation()?;
        Ok(Rc::new(SceneScriptFollowPlanner {
            navigation: self.script_mutable_navigation.clone(),
            nav: self.nav.clone(),
        }))
    }

    pub(crate) fn nav_origin(&self, layer: usize) -> Option<Vec3> {
        self.nav.nav_file.maps.get(layer).map(|map| map.min_coord)
    }

    pub(crate) fn find_script_route(
        &self,
        layer: usize,
        start: Vec3,
        goal_cell: (i32, i32),
        min_clearance: u8,
        actor_height: f32,
    ) -> anyhow::Result<Option<super::script_route::ScriptRoute>> {
        let guard = self.script_mutable_navigation()?;
        let origin = guard
            .origin(layer)
            .ok_or_else(|| anyhow::anyhow!("Unverified PAL3 navigation layer {layer}"))?;
        let start_cell = self
            .nav
            .role_cell(layer, &start)
            .ok_or_else(|| anyhow::anyhow!("Invalid PAL3 route start coordinates"))?;
        if start_cell == goal_cell {
            return Ok(None);
        }
        let Some(path) =
            guard.find_role_path(layer, start_cell, goal_cell, min_clearance, actor_height)?
        else {
            return Ok(None);
        };
        let waypoints: Vec<Vec3> = path
            .into_iter()
            .map(|(tx, tz)| {
                // Native routes are flat; the role samples ground height as it moves.
                Vec3::new(
                    (f64::from(origin.0) + (f64::from(tx) + 0.5) * 12.) as f32,
                    0.,
                    (f64::from(origin.1) + (f64::from(tz) + 0.5) * 12.) as f32,
                )
            })
            .collect();
        Ok(Some(super::script_route::ScriptRoute::new(&waypoints)?))
    }

    fn load_background(&self) -> Option<ComRc<IEntity>> {
        // Native 0x41ffa3 loads <base>/<base>.cvd in addition to the POL,
        // always from the base folder (even when the POL has a night variant).
        let background = self.asset_mgr.load_scn_cvd(
            &self.cpk_name,
            &self.scn_file.scn_base_name,
            &(self.scn_file.scn_base_name.clone() + ".cvd"),
            false,
            u16::MAX,
        )?;
        background.set_name("BACKGROUND_CVD".into());
        cvd_entity::configure_background_playback(&background);
        cvd_entity::configure_scene_materials(
            &background,
            &self.scene.lighting(),
            &self.cpk_name,
            self.scn_file.is_night,
        );
        Some(background)
    }

    fn load_ground(&self) -> Option<ComRc<IEntity>> {
        let ground_pol_name = self.scn_file.scn_base_name.clone() + ".pol";

        let scn_object = self.asset_mgr.load_scn_pol(
            &self.cpk_name,
            &self.scn_file.scn_base_name,
            &ground_pol_name,
            self.scn_file.is_night,
            std::u16::MAX,
        );

        if let Some(scn_object) = &scn_object {
            Self::apply_position_rotation(scn_object.clone(), &Vec3::new(0., 0., 0.), 0., 0.);
        }
        scn_object
    }

    fn load_object(&self, ordinal: usize, obj: &ScnNode) -> Option<ComRc<IEntity>> {
        let mut entity: Option<ComRc<IEntity>> = None;
        let mut model_kind = 0;
        let floor_contact =
            obj.node_type == 0 && self.mechanisms.borrow().iter().any(|m| m.id == obj.index);
        if !floor_contact
            && (obj.nav_trigger_coord_min != (0, 0) || obj.nav_trigger_coord_max != (0, 0))
        {
            self.nav_triggers.borrow_mut().push(SceNavTrigger {
                nav_coord_max: obj.nav_trigger_coord_max,
                nav_coord_min: obj.nav_trigger_coord_min,
                node_type: obj.node_type,
                layer: obj.nav_layer,
                sce_proc_id: obj.sce_proc_id,
            });
        }

        let visible = obj.node_type != 17 && obj.node_type != 25;
        let load_name = if obj.node_type == 37 {
            self.type37_global_switch
                .get()
                .filter(|_| !obj.name.is_empty())
                .map(|enabled| {
                    ScriptMutableNavigation::type37_variant_name(&obj.name, u8::from(enabled))
                })
        } else if obj.node_type != 43 && !obj.name.is_empty() {
            Some(obj.name.clone())
        } else {
            None
        };
        if let Some(name) = load_name.as_deref() {
            let (loaded, kind) = self.load_object_model(obj, name, visible);
            entity = loaded;
            model_kind = kind;
        }

        if entity.is_none() && matches!(model_kind, 2 | 3) {
            model_kind = 0;
            log::error!("Cannot load object: {}", obj.name);
        }

        if self.nav.native {
            let bounds = entity.as_ref().and_then(|entity| match model_kind {
                2 => crate::openpal3::loaders::pol::script_model_box(entity),
                3 => cvd_entity::script_model_box(entity),
                _ => None,
            });
            let bounds = if model_kind == 4 {
                ScriptPathBox::for_scene_effect(obj, self.asset_mgr.game())
            } else {
                bounds
            };
            self.script_object_models.borrow_mut()[ordinal] = Some(ScriptLoadedModel {
                kind: model_kind,
                bounds,
            });
        }

        match obj.node_type {
            ScnNodeTypes::LADDER if !self.asset_mgr.game().is_pal3_family() => {
                self.ladder_triggers.borrow_mut().push(LadderTrigger {
                    position: obj.position,
                    nav_coord1: obj.ladder_nav_coord1,
                    nav_coord2: obj.ladder_nav_coord2,
                    switch_layer: obj.ladder_switch_layer != obj.nav_layer as i32,
                    sce_proc_id: obj.sce_proc_id,
                })
            }
            ScnNodeTypes::ITEM_TRIGGER
            | ScnNodeTypes::ITEM_TRIGGER2
            | ScnNodeTypes::ITEM_TRIGGER3 => {
                self.item_triggers.borrow_mut().push(SceItemTrigger {
                    id: obj.index,
                    layer: obj.nav_layer as usize,
                    sce_proc_id: obj.sce_proc_id,
                });
            }
            ScnNodeTypes::TRIGGER_SOURCE if !self.asset_mgr.game().is_pal3_family() => {
                self.item_triggers.borrow_mut().push(SceItemTrigger {
                    id: obj.index,
                    layer: obj.nav_layer as usize,
                    sce_proc_id: obj.sce_proc_id,
                });
            }
            ScnNodeTypes::TRIGGER_TARGET => {}
            ScnNodeTypes::AABB_TRIGGER => {
                self.aabb_triggers.borrow_mut().push(SceAabbTrigger {
                    aabb_coord2: obj.aabb_trigger_coord2,
                    aabb_coord1: obj.aabb_trigger_coord1,
                    sce_proc_id: obj.sce_proc_id,
                });
            }
            _ => {}
        }

        if let Some(p) = &entity {
            Self::apply_position_rotation(
                p.clone(),
                &obj.position,
                obj.rotation.to_radians(),
                obj.rendered_pitch().to_radians(),
            );
            cvd_entity::configure_scene_playback(p, obj.node_type, obj.ladder_nav_coord1.1);
            cvd_entity::configure_scene_materials(
                p,
                &self.scene.lighting(),
                &self.cpk_name,
                self.scn_file.is_night,
            );
            // Both native draw dispatchers test the active byte before branching on type.
            if self.asset_mgr.game().is_pal3_family() {
                p.set_visible(obj.active != 0);
            }
        }
        entity
    }

    fn load_object_model(
        &self,
        obj: &crate::openpal3::loaders::scn_loader::ScnNode,
        name: &str,
        visible: bool,
    ) -> (Option<ComRc<IEntity>>, u32) {
        #[cfg(not(vita))]
        if name.starts_with('$') && self.asset_mgr.game() == crate::GameType::PAL3A {
            let anchor = radiance::scene::CoreEntity::create(
                format!("OBJECT_{}", obj.index),
                obj.active != 0,
            );
            if obj.active != 0
                && let Some(effect) = obj.direct_scene_effect(self.asset_mgr.game())
            {
                self.emitters
                    .borrow_mut()
                    .register_once(obj.position, effect);
            }
            return (Some(anchor), 4);
        }
        if name.as_bytes()[0] as char == '_' {
            match self.asset_mgr.load_scn_pol(
                &self.cpk_name,
                &self.scn_file.scn_base_name,
                name,
                self.scn_file.is_night,
                obj.index,
            ) {
                Some(p) => (Some(p), 2),
                None => match self.asset_mgr.load_scn_cvd(
                    &self.cpk_name,
                    &self.scn_file.scn_base_name,
                    name,
                    self.scn_file.is_night,
                    obj.index,
                ) {
                    Some(c) => (Some(c), 3),
                    None => {
                        log::error!("Cannot load object: {}", name);
                        (None, 0)
                    }
                },
            }
        } else if name.starts_with('+') {
            if self.asset_mgr.game() == crate::GameType::PAL3
                && obj.node_type == ScnNodeTypes::FIELD_BARRIER
                && name == "+0"
            {
                let anchor = radiance::scene::CoreEntity::create(
                    format!("OBJECT_{}", obj.index),
                    obj.active != 0,
                );
                #[cfg(not(vita))]
                self.emitters
                    .borrow_mut()
                    .register_barrier_fog(anchor.clone());
                return (Some(anchor), 4);
            }
            #[cfg(not(vita))]
            if let Some(effect) = obj.scene_emitter_effect(self.asset_mgr.game()) {
                let anchor = radiance::scene::CoreEntity::create(
                    format!("OBJECT_{}", obj.index),
                    obj.active != 0,
                );
                self.emitters.borrow_mut().register(anchor.clone(), effect);
                return (Some(anchor), 4);
            }
            let entity = obj
                .scene_fire_variant(self.asset_mgr.game())
                .and_then(|id| self.asset_mgr.load_scene_effect(id, obj.index));
            (entity, 4)
        } else if name.to_lowercase().ends_with(".pol") {
            let entity = self
                .asset_mgr
                .load_object_item_pol(name, obj.index, visible);
            (entity, 2)
        } else if name.to_lowercase().ends_with(".cvd") {
            let entity = self
                .asset_mgr
                .load_object_item_cvd(name, obj.index, visible);
            (entity, 3)
        } else {
            let entity = self
                .asset_mgr
                .load_object_item_pol(name, obj.index, visible);
            (entity, 2)
        }
    }

    fn apply_position_rotation(entity: ComRc<IEntity>, position: &Vec3, rotation: f32, pitch: f32) {
        entity
            .transform()
            .borrow_mut()
            .set_position(position)
            .rotate_axis_angle_local(&Vec3::UP, rotation)
            .rotate_axis_angle_local(&Vec3::new(1., 0., 0.), pitch);
    }

    fn map_role_id(&self, role_id: i32) -> i32 {
        if self.asset_mgr.game() == crate::GameType::PAL3A && (0..=5).contains(&role_id) {
            return 101 + role_id;
        }
        match role_id {
            0 => 101,
            1 => 104,
            2 => 105,
            3 => 107,
            4 => 102,
            5 => 109,
            // 11 => 110,
            x => x,
        }
    }

    fn load_roles(&self) {
        for i in &[0, 1, 2, 3, 4, 5] {
            self.scene.add_entity(self.load_player(*i));
        }
        let entities: Vec<_> = (0..self.scn_file.roles.len())
            .filter_map(|ordinal| self.load_role(ordinal))
            .collect();
        for entity in entities {
            self.scene.add_entity(entity);
        }
    }

    fn load_player(&self, i: i32) -> ComRc<IEntity> {
        let entity_name = format!("ROLE_{}", i);
        let model_name = self.map_role_id(i).to_string();
        let entity = self
            .asset_mgr
            .load_role(&model_name, "C01", entity_name, false)
            .unwrap();
        if i == 5 && self.asset_mgr.game() == crate::GameType::PAL3 {
            // PAL3's field shadow pass visits party slots 0–4, not Hua Ying.
            for child in entity.children() {
                if child.name() == super::ROLE_SHADOW_ENTITY_NAME {
                    child.set_visible(false);
                }
            }
        }
        if self.nav.native {
            let controller = RoleController::get_role_controller(entity.clone()).unwrap();
            let role = controller.inner::<RoleController>();
            role.set_script_height_navigation(self.nav.clone());
            role.set_script_movement_source(0xff, 0);
            let logical = entity.transform().borrow().position();
            let physical = Vec3::new(logical.x, 0., logical.z);
            role.set_script_pose(ScriptMotionPose {
                physical,
                ground: physical,
                logical,
                previous: physical,
            });
        }
        entity
    }

    fn load_role(&self, source_ordinal: usize) -> Option<ComRc<IEntity>> {
        let role = &self.scn_file.roles[source_ordinal];
        if self.nav.native {
            self.source_role_entities.borrow_mut()[source_ordinal] = None;
        }
        if let Some(entity) = self.asset_mgr.load_role(
            &role.name,
            &role.action_name,
            format!("ROLE_{}", role.index),
            false,
        ) {
            // PAL3's field shadow pass (0x41828c) skips authored work mode 3.
            if self.asset_mgr.game() == crate::GameType::PAL3 && role.dw58 == 3 {
                entity
                    .inner::<CoreEntity>()
                    .detach_first(super::ROLE_SHADOW_ENTITY_NAME);
            }
            let layer = (role.nav_layer as usize).min(self.nav.layer_count().saturating_sub(1));
            let fixed_height = self.nav.native && role.b1 != 2 && role.dw58 == 3;
            let ground_height = if fixed_height {
                f32::from_bits(role.dw60)
            } else if self.nav.native {
                self.nav
                    .role_ground_height(layer, &Vec3::new(role.position_x, 0., role.position_z))
            } else {
                let nav_coord = self.scene_coord_to_nav_coord(
                    layer,
                    &Vec3::new(role.position_x, 0., role.position_z),
                );
                self.get_height(layer, nav_coord)
            };
            let height = ground_height
                + if self.nav.native && !fixed_height {
                    1.
                } else {
                    0.
                };
            // Role model's authored forward is +Z (SOUTH). Native Role::SetYaw
            // computes forward = (+sin(yaw), 0, +cos(yaw)); Radiance forward is
            // (-sin(theta), 0, -cos(theta)), so theta = PI + yaw_rad.
            const ROLE_FACING_BASE: f32 = std::f32::consts::PI;
            let facing = ROLE_FACING_BASE + role.facing.to_radians();
            entity
                .transform()
                .borrow_mut()
                .set_position(&Vec3::new(role.position_x, height, role.position_z))
                .rotate_axis_angle_local(&Vec3::UP, facing);

            let role_controller = entity.get_component(IRoleController::uuid()).unwrap();
            let role_controller = role_controller
                .query_interface::<IRoleController>()
                .unwrap();
            {
                let rc = role_controller.inner::<RoleController>();
                rc.set_nav_layer(layer);
                // Native Role::Init (0x4171f0) dispatches on ScnRole::dw58:
                // 0 = stand, 1 = random wander, 2 = patrol path (even when
                // sce_proc_id != 0), 3 = fixed height idle.
                let scene_cfg = load_monster_scene_config(&self.asset_mgr);
                let npc_speed = if role.move_speed != 0 {
                    role.move_speed as f32
                } else {
                    scene_cfg.npc_walk_speed
                };
                let native_monster = role.b1 == 2 && self.asset_mgr.game().is_pal3_family();
                if role.dw58 == 1 && !native_monster {
                    rc.set_wander(
                        Vec3::new(role.position_x, height, role.position_z),
                        npc_speed,
                        u32::from(role.index) ^ (role.position_x.to_bits()),
                    );
                }
                let patrol_speed = if role.b1 == 2 {
                    let stats = self.asset_mgr.stats_data();
                    let role_def = stats.combat_role(role.dw74);
                    let range_class = role_def.map(|d| d.walk_range_class).unwrap_or(1);
                    let walk_class = role_def.map(|d| d.free_speed_class).unwrap_or(1);
                    let chase_class = role_def.map(|d| d.chase_speed_class).unwrap_or(1);
                    let walk_range = scene_cfg.walk_range(range_class);
                    rc.set_monster_ai(MonsterAiConfig {
                        home: [role.position_x, role.position_z],
                        return_radius: scene_cfg.chase_return_radius(range_class),
                        sight_radius: scene_cfg.find_radius_l,
                        walk_speed: scene_cfg.walk_speed(walk_class),
                        chase_speed: scene_cfg.attack_speed(chase_class),
                    });
                    if native_monster && role_def.is_some() {
                        rc.set_monster_roam(
                            walk_range,
                            scene_cfg.walk_force,
                            u32::from(role.index) ^ role.position_x.to_bits(),
                        );
                    }
                    match walk_class {
                        0 => 0.,
                        class => scene_cfg.walk_speed(class.min(3)),
                    }
                } else {
                    npc_speed
                };
                if !native_monster
                    && role.dw58 == 2
                    && role.patrol_path.len() >= 2
                    && let Err(error) = rc.set_patrol(role.patrol_path.clone(), patrol_speed)
                {
                    log::warn!(
                        "Invalid PAL3 patrol for scene role {}: {error:#}",
                        role.index
                    );
                }
                if role.sce_proc_id != 0 {
                    rc.set_proc_id(role.sce_proc_id as i32);
                }
                if self.nav.native {
                    rc.set_native_movement_mode(role.dw58);
                    rc.set_script_height_navigation(self.nav.clone());
                    rc.set_script_movement_source(role.b1, role.move_speed);
                    let physical = Vec3::new(role.position_x, 0., role.position_z);
                    rc.set_script_pose(super::script_movement::ScriptMotionPose {
                        physical,
                        ground: if fixed_height {
                            Vec3::new_zeros()
                        } else {
                            Vec3::new(role.position_x, ground_height, role.position_z)
                        },
                        logical: Vec3::new(role.position_x, height, role.position_z),
                        previous: physical,
                    });
                    rc.set_native_presence(u32::from(role.flag_0x54 as u8));
                } else if rc.has_patrol() || rc.has_wander() || role.sce_proc_id != 0 {
                    rc.set_active(true);
                }
            }

            if self.nav.native {
                self.source_role_entities.borrow_mut()[source_ordinal] = Some(entity.clone());
            }
            Some(entity)
        } else {
            None
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct MonsterSceneConfig {
    npc_walk_speed: f32,
    walk_force: f32,
    player_walk_speed: f32,
    walk_range: [f32; 3],
    walk_speed: [f32; 3],
    find_radius_l: f32,
    attack_speed: [f32; 3],
    attack_range: f32,
}

impl Default for MonsterSceneConfig {
    fn default() -> Self {
        Self {
            npc_walk_speed: 60.,
            walk_force: 800.,
            player_walk_speed: 100.,
            walk_range: [40., 60., 100.],
            walk_speed: [30., 50., 100.],
            find_radius_l: 240.,
            attack_speed: [90., 120., 150.],
            attack_range: 1.5,
        }
    }
}

impl MonsterSceneConfig {
    fn chase_return_radius(&self, class: u8) -> f32 {
        // Class zero skips free-roam work but shares the small chase range with class one.
        self.attack_range * self.walk_range(class.max(1))
    }

    fn walk_range(&self, class: u8) -> f32 {
        match class {
            1 => self.walk_range[0],
            2 => self.walk_range[1],
            3 => self.walk_range[2],
            _ => 0.,
        }
    }

    fn walk_speed(&self, class: u8) -> f32 {
        match class {
            0 => self.player_walk_speed,
            1 => self.walk_speed[0],
            2 => self.walk_speed[1],
            3 => self.walk_speed[2],
            _ => self.walk_speed[2],
        }
    }

    fn attack_speed(&self, class: u8) -> f32 {
        match class {
            1 => self.attack_speed[0],
            2 => self.attack_speed[1],
            3 => self.attack_speed[2],
            _ => self.attack_speed[0],
        }
    }
}

fn parse_monster_scene_config(text: &str) -> MonsterSceneConfig {
    let mut cfg = MonsterSceneConfig::default();
    let mut in_role = false;
    let mut in_monster = false;
    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with(';') || line.starts_with("//") {
            continue;
        }
        let upper = line.to_ascii_uppercase();
        if upper.starts_with("BEGIN") && upper.contains("ROLE") {
            in_role = true;
            continue;
        }
        if upper.starts_with("BEGIN") && upper.contains("MONSTER") {
            in_role = false;
            in_monster = true;
            continue;
        }
        if upper.starts_with("END") {
            if in_monster {
                break;
            }
            in_role = false;
            continue;
        }
        if !in_role && !in_monster {
            continue;
        }
        let mut parts = line.split_whitespace();
        let Some(key) = parts.next() else {
            continue;
        };
        let Some(val_str) = parts.next() else {
            continue;
        };
        let Ok(val) = val_str.trim_matches(&['$', '&'][..]).parse::<f32>() else {
            continue;
        };
        if in_role {
            match key {
                "WalkSpeed" => cfg.npc_walk_speed = val,
                "WalkForce" => cfg.walk_force = val,
                "PWalkSpeed" => cfg.player_walk_speed = val,
                _ => {}
            }
            continue;
        }
        match key {
            "FreeRangeS" => cfg.walk_range[0] = val,
            "FreeRangeM" => cfg.walk_range[1] = val,
            "FreeRangeL" => cfg.walk_range[2] = val,
            "FreeSpeedS" => cfg.walk_speed[0] = val,
            "FreeSpeedM" => cfg.walk_speed[1] = val,
            "FreeSpeedL" => cfg.walk_speed[2] = val,
            "FindRadiusL" => cfg.find_radius_l = val,
            "AttackSpeedS" => cfg.attack_speed[0] = val,
            "AttackSpeedM" => cfg.attack_speed[1] = val,
            "AttackSpeedL" => cfg.attack_speed[2] = val,
            "AttackRange" => cfg.attack_range = val,
            _ => {}
        }
    }
    cfg
}

fn load_monster_scene_config(asset_mgr: &AssetManager) -> MonsterSceneConfig {
    use common::store_ext::StoreExt2;

    asset_mgr
        .vfs()
        .read_to_end_from_gbk("/basedata/basedata/datascript/scene.txt")
        .map(|text| parse_monster_scene_config(&text))
        .unwrap_or_default()
}

struct ScnNodeTypes;
impl ScnNodeTypes {
    const FIELD_BARRIER: u16 = 12;
    pub const LADDER: u16 = 15;
    pub const ITEM_TRIGGER2: u16 = 11;
    pub const ITEM_TRIGGER: u16 = 16;
    pub const AABB_TRIGGER: u16 = 20;
    pub const TRIGGER_TARGET: u16 = 22;
    pub const TRIGGER_SOURCE: u16 = 23;
    const COIN_THROW: u16 = 27;
    pub const ITEM_TRIGGER3: u16 = 33;

    // Elevators
    pub const CARRY_PLATFORM: u16 = 40;
}

pub struct Nav {
    live_floor_navigation: Option<Rc<RefCell<Option<ScriptMutableNavigation>>>>,
    nav_file: NavFile,
    block_sizes: Vec<(f32, f32)>,
    native: bool,
    script_clearances: RefCell<Vec<Vec<u8>>>,
    enabled_groups: RefCell<HashSet<u8>>,
    floors: RefCell<BTreeMap<u16, MechanismFloor>>,
}

struct MechanismFloor {
    kind: u16,
    layer: usize,
    position: Vec3,
    rotation: f32,
    min: Vec3,
    max: Vec3,
    enabled: bool,
}

impl MechanismFloor {
    fn contains_cell(&self, x: i32, z: i32, origin: &Vec3, block: (f32, f32)) -> bool {
        let (sin, cos) = self.rotation.sin_cos();
        let corners = [
            (self.min.x, self.min.z),
            (self.max.x, self.min.z),
            (self.max.x, self.max.z),
            (self.min.x, self.max.z),
        ]
        .map(|(local_x, local_z)| {
            (
                ((self.position.x + cos * local_x + sin * local_z - origin.x) / block.0) as i32,
                ((self.position.z - sin * local_x + cos * local_z - origin.z) / block.1) as i32,
            )
        });
        script_polygon_contains(corners, (x, z)).unwrap_or(false)
    }
}

impl Nav {
    fn pick_walkable_floor(
        &self,
        layer: usize,
        ray: &PickRay,
        actor_height: f32,
        terrain_hit: Vec3,
        walkable: impl Fn((i32, i32)) -> bool,
    ) -> Option<Vec3> {
        let map = self.nav_file.maps.get(layer)?;
        let origin = ray.point_at(0.);
        let direction = ray.direction();
        if direction.y >= -f32::EPSILON {
            return None;
        }
        let depth_at = |height| (height - origin.y) / direction.y;
        // Only recover foreground ground near the actor's height. Keep the
        // original hit for cliffs and for ordinary blocked-goal routing.
        let min_y = actor_height - 45.;
        let max_y = actor_height + 45.;
        let end = depth_at(min_y).min(depth_at(terrain_hit.y));
        let grid_min = [map.min_coord.x, map.min_coord.z];
        let size = [map.width as i32, map.height as i32];
        if size.into_iter().any(|dimension| dimension <= 0) {
            return None;
        }
        let grid_max =
            std::array::from_fn::<_, 2, _>(|axis| grid_min[axis] + size[axis] as f32 * 12.);
        let mut entry = ray.bounds_depth(
            [grid_min[0], min_y, grid_min[1]],
            [grid_max[0], max_y, grid_max[1]],
            end,
        )?;
        let start = ray.point_at(entry);
        let mut cell = std::array::from_fn::<_, 2, _>(|axis| {
            let coordinate = [start.x, start.z][axis];
            (((coordinate - grid_min[axis]) / 12.).floor() as i32).clamp(0, size[axis] - 1)
        });
        let delta = [direction.x, direction.z];
        let step = delta.map(|value| if value < 0. { -1 } else { 1 });
        let ray_origin = [origin.x, origin.z];
        while entry < end && (0..2).all(|axis| (0..size[axis]).contains(&cell[axis])) {
            let boundary = std::array::from_fn::<_, 2, _>(|axis| {
                if delta[axis].abs() <= f32::EPSILON {
                    return f32::INFINITY;
                }
                let edge = cell[axis] + i32::from(step[axis] > 0);
                (grid_min[axis] + edge as f32 * 12. - ray_origin[axis]) / delta[axis]
            });
            let next = boundary[0].min(boundary[1]);
            let coord = (cell[0], cell[1]);
            if entry < next && walkable(coord) {
                let center = self.role_grid_position(layer, coord)?;
                let depth = depth_at(self.role_ground_height(layer, &center));
                if depth >= entry && depth < next.min(end) {
                    let point = ray.point_at(depth);
                    if self.role_cell(layer, &point) == Some(coord) {
                        return Some(point);
                    }
                }
            }
            for axis in 0..2 {
                if boundary[axis] == next {
                    cell[axis] += step[axis];
                }
            }
            entry = entry.max(next);
        }
        None
    }

    fn role_cell(&self, layer: usize, position: &Vec3) -> Option<(i32, i32)> {
        let map = self.nav_file.maps.get(layer)?;
        let x = (f64::from(position.x) - f64::from(map.min_coord.x)) / 12.;
        let z = (f64::from(position.z) - f64::from(map.min_coord.z)) / 12.;
        (x.is_finite() && z.is_finite()).then_some((x as i32, z as i32))
    }

    /// PAL3 41b6c0 / PAL3A 41892e pair rectangles by ordinal and test actor facing.
    pub fn player_layer_transition(
        &self,
        layer: usize,
        position: Vec3,
        facing: Vec3,
    ) -> Option<(usize, Vec3)> {
        if !self.native || self.layer_count() != 2 {
            return None;
        }
        let map = self.nav_file.maps.get(layer)?;
        let cell = self.role_cell(layer, &position)?;
        let ordinal = map.layer_triggers.as_ref()?.iter().position(|trigger| {
            !(trigger.nav_coord_min.0 == 0 && trigger.nav_coord_max.0 == 0)
                && ScnScene::test_coord_in_bound(
                    cell,
                    (trigger.nav_coord_min, trigger.nav_coord_max),
                )
        })?;
        let next_layer = 1 - layer;
        let next_map = &self.nav_file.maps[next_layer];
        let trigger = next_map.layer_triggers.as_ref()?.get(ordinal)?;
        let (min, max) = (trigger.nav_coord_min, trigger.nav_coord_max);
        if min.0 > max.0 || min.1 > max.1 {
            return None;
        }
        let cell = self.role_cell(next_layer, &position)?;
        let next_cell = (cell.0.clamp(min.0, max.0), cell.1.clamp(min.1, max.1));
        let dx = i64::from(cell.0) - i64::from(next_cell.0);
        let dz = i64::from(cell.1) - i64::from(next_cell.1);
        if (dx as f64).powi(2) + (dz as f64).powi(2) >= f64::from(0x7ffff) {
            return None;
        }
        let raw_height = usize::try_from(next_cell.1)
            .ok()
            .and_then(|z| next_map.map.get(z))
            .and_then(|row| usize::try_from(next_cell.0).ok().and_then(|x| row.get(x)))
            .map_or(0., |point| point.height);
        let target = Vec3::new(
            ((f64::from(next_cell.0) + 0.5) * 12. + f64::from(next_map.min_coord.x)) as f32,
            raw_height,
            ((f64::from(next_cell.1) + 0.5) * 12. + f64::from(next_map.min_coord.z)) as f32,
        );
        if Vec3::sub(&target, &position).norm() >= 72. {
            return None;
        }
        let direction =
            Vec3::normalized(&Vec3::new(target.x - position.x, 0., target.z - position.z));
        if Vec3::dot(&direction, &facing) <= 0.3 {
            return None;
        }
        Some((next_layer, target))
    }

    fn floor_at(&self, layer: usize, position: &Vec3) -> Option<u16> {
        let map = self.nav_file.maps.get(layer)?;
        let block = *self.block_sizes.get(layer)?;
        let x = ((position.x - map.min_coord.x) / block.0) as i32;
        let z = ((position.z - map.min_coord.z) / block.1) as i32;
        if x < 0 || z < 0 || x >= map.width as i32 || z >= map.height as i32 {
            return None;
        }
        self.floors.borrow().iter().rev().find_map(|(id, floor)| {
            (floor.enabled
                && floor.layer == layer
                && floor.contains_cell(x, z, &map.min_coord, block))
            .then_some(*id)
        })
    }

    fn point_at(&self, layer: usize, position: &Vec3) -> Option<NavMapPoint> {
        let map = self.nav_file.maps.get(layer)?;
        let block = *self.block_sizes.get(layer)?;
        self.get(
            layer,
            ((position.x - map.min_coord.x) / block.0) as i32,
            ((position.z - map.min_coord.z) / block.1) as i32,
        )
    }

    pub(super) fn role_ground_height(&self, layer: usize, position: &Vec3) -> f32 {
        let Some(map) = self.nav_file.maps.get(layer) else {
            return 0.;
        };
        // Native 41f6c0 fixes the sampler's cell size; map extents are not grid boundaries.
        let block = 12.;
        let x = (f64::from(position.x) - f64::from(map.min_coord.x)) / f64::from(block);
        let z = (f64::from(position.z) - f64::from(map.min_coord.z)) / f64::from(block);
        if !x.is_finite() || !z.is_finite() {
            return 0.;
        }
        if let Some(nav) = &self.live_floor_navigation
            && let Ok(nav) = nav.try_borrow()
            && let Some(nav) = nav.as_ref()
            && let Some(slot) = nav
                .grid(layer)
                .and_then(|grid| grid.object_at((x as i32, z as i32)))
            && let Some(object) = nav.object(usize::from(slot))
            && object.predicate.active
        {
            if u16::from(object.predicate.kind) == ScnNodeTypes::CARRY_PLATFORM {
                return object.position.y;
            }
            let raw_height = map
                .map
                .get(z as usize)
                .and_then(|row| row.get(x as usize))
                .map_or(0., |point| point.height);
            if let Some(height) = nav.moving_floor_height(layer, (x as i32, z as i32), raw_height) {
                return height;
            }
        }
        self.get_with_floor_block(layer, x as i32, z as i32, (block, block))
            .map_or(0., |point| point.height)
    }

    pub(in crate::openpal3) fn role_grid_position(
        &self,
        layer: usize,
        cell: (i32, i32),
    ) -> Option<Vec3> {
        let map = self.nav_file.maps.get(layer)?;
        let height = if cell.0 >= 0 && cell.1 >= 0 {
            map.map
                .get(cell.1 as usize)
                .and_then(|row| row.get(cell.0 as usize))
                .map_or(0., |point| point.height)
        } else {
            0.
        };
        Some(Vec3::new(
            ((f64::from(cell.0) + 0.5) * 12. + f64::from(map.min_coord.x)) as f32,
            height,
            ((f64::from(cell.1) + 0.5) * 12. + f64::from(map.min_coord.z)) as f32,
        ))
    }

    pub fn new(nav_file: NavFile, native: bool) -> Self {
        let mut block_sizes = vec![];
        for i in 0..nav_file.maps.len() {
            let area = Vec3::sub(&nav_file.maps[i].max_coord, &nav_file.maps[i].min_coord);
            let width = nav_file.maps[i].width + 1;
            let height = nav_file.maps[i].height + 1;
            block_sizes.push((area.x / width as f32, area.z / height as f32))
        }
        let script_clearances = if native {
            Self::initial_script_clearances(&nav_file)
        } else {
            vec![]
        };
        Self {
            live_floor_navigation: None,
            nav_file,
            block_sizes,
            native,
            script_clearances: RefCell::new(script_clearances),
            enabled_groups: RefCell::new(HashSet::new()),
            floors: RefCell::new(BTreeMap::new()),
        }
    }

    fn initial_script_clearances(nav_file: &NavFile) -> Vec<Vec<u8>> {
        nav_file
            .maps
            .iter()
            .map(|map| {
                map.map
                    .iter()
                    .flatten()
                    .map(|point| point.distance_to_border as u8)
                    .collect()
            })
            .collect()
    }

    fn reset_script_clearances(&self) {
        if self.native {
            self.script_clearances
                .replace(Self::initial_script_clearances(&self.nav_file));
        }
    }

    /// Native 42c0c0 rewrites layer zero; disabling discards clearances >= 2.
    pub(crate) fn set_script_group_passable(&self, group: i32, enabled: bool) {
        let Some(map) = self.nav_file.maps.first() else {
            return;
        };
        let mut layers = self.script_clearances.borrow_mut();
        let Some(clearances) = layers.first_mut() else {
            return;
        };
        for (point, clearance) in map.map.iter().flatten().zip(clearances) {
            if i32::from((point.distance_to_border >> 8) as u8) == group {
                if enabled {
                    *clearance = (*clearance).max(2);
                } else if *clearance >= 2 {
                    *clearance = 0;
                }
            }
        }
    }

    /// Raw path cost and object passability, deliberately bypassing legacy floor/group overrides.
    /// The caller must supply the live occupancy slot's metadata, not infer it from visibility.
    pub fn script_path_cell(
        &self,
        layer: usize,
        x: i32,
        z: i32,
        object: Option<ScriptPathObject>,
    ) -> Option<ScriptPathCell> {
        let map = self.nav_file.maps.get(layer)?;
        if x < 0 || z < 0 || x as u32 >= map.width || z as u32 >= map.height {
            return None;
        }
        let index = (z as usize)
            .checked_mul(map.width as usize)?
            .checked_add(x as usize)?;
        let layers = self.script_clearances.borrow();
        let clearance = *layers.get(layer)?.get(index)?;
        Some(ScriptPathCell::from_object(clearance, object))
    }

    pub fn round_nav_coord(&self, layer: usize, nav_coord: (f32, f32)) -> (i32, i32) {
        let nav_coord_floor = (
            (nav_coord.0.floor() as i32).clamp(0, self.nav_file.maps[layer].width as i32 - 1),
            (nav_coord.1.floor() as i32).clamp(0, self.nav_file.maps[layer].height as i32 - 1),
        );

        nav_coord_floor
    }

    pub fn layer_count(&self) -> usize {
        self.nav_file.maps.len()
    }

    pub fn get_map_size(&self, layer: usize) -> (usize, usize) {
        (
            self.nav_file.maps[layer].width as usize,
            self.nav_file.maps[layer].height as usize,
        )
    }

    pub fn get(&self, layer: usize, nav_coord_x: i32, nav_coord_z: i32) -> Option<NavMapPoint> {
        self.get_with_floor_block(
            layer,
            nav_coord_x,
            nav_coord_z,
            *self.block_sizes.get(layer)?,
        )
    }

    fn get_with_floor_block(
        &self,
        layer: usize,
        nav_coord_x: i32,
        nav_coord_z: i32,
        block: (f32, f32),
    ) -> Option<NavMapPoint> {
        let map = self.nav_file.maps.get(layer)?;
        if nav_coord_x < 0
            || nav_coord_z < 0
            || nav_coord_x as u32 >= map.width
            || nav_coord_z as u32 >= map.height
        {
            None
        } else {
            let mut point = map.map[nav_coord_z as usize][nav_coord_x as usize];
            if self.native {
                let ground = point.height;
                let raw_clearance = self.script_clearances.borrow()[layer]
                    [nav_coord_z as usize * map.width as usize + nav_coord_x as usize];
                // Native NAV cells contain separate clearance/group bytes (0x4214eb).
                let clearance = point.distance_to_border as u8;
                let group = (point.distance_to_border >> 8) as u8;
                point.distance_to_border =
                    if group == 1 || self.enabled_groups.borrow().contains(&group) {
                        clearance.max(2) as u32
                    } else if clearance < 2 {
                        0
                    } else {
                        clearance as u32
                    };
                for floor in self.floors.borrow().values() {
                    if floor.enabled
                        && floor.layer == layer
                        && floor.contains_cell(nav_coord_x, nav_coord_z, &map.min_coord, block)
                    {
                        point.height = match floor.kind {
                            22 | 34 | 37 if raw_clearance >= 2 => ground.max(floor.position.y),
                            29 | 33 => floor.position.y + 24.,
                            _ => floor.position.y,
                        };
                        point.distance_to_border = point.distance_to_border.max(2);
                    }
                }
            }
            Some(point)
        }
    }

    pub fn check_connectivity(
        &self,
        layer: usize,
        nav_coord_src: (i32, i32),
        nav_coord_dest: (i32, i32),
    ) -> bool {
        let mut visited = HashSet::new();
        self.check_connectivity_internal(layer, nav_coord_src, nav_coord_dest, &mut visited, 6)
    }

    pub fn print_map(&self) {
        for layer in 0..self.nav_file.maps.len() {
            for j in 0..self.nav_file.maps[layer].height {
                for i in 0..self.nav_file.maps[layer].width {
                    print!(
                        "{} ",
                        self.nav_file.maps[layer].map[j as usize][i as usize].distance_to_border
                    );
                }

                println!();
            }
            println!("==========");
        }
    }

    fn check_connectivity_internal(
        &self,
        layer: usize,
        nav_coord_src: (i32, i32),
        nav_coord_dest: (i32, i32),
        visited: &mut HashSet<(i32, i32)>,
        remaining_steps: i32,
    ) -> bool {
        if nav_coord_src == nav_coord_dest {
            return true;
        }

        if remaining_steps < 0 {
            return false;
        }

        visited.insert(nav_coord_src);

        // Obviously we can optimize this
        let directions = [(1, 0), (-1, 0), (0, 1), (0, -1)];
        for d in &directions {
            let target_coord = (nav_coord_src.0 + d.0, nav_coord_src.1 + d.1);
            if visited.contains(&target_coord) {
                continue;
            }

            if let Some(point) = self.get(layer, target_coord.0, target_coord.1) {
                if point.distance_to_border != 0
                    && self.check_connectivity_internal(
                        layer,
                        target_coord,
                        nav_coord_dest,
                        visited,
                        remaining_steps - 1,
                    )
                {
                    return true;
                }
            }
        }

        visited.remove(&nav_coord_src);
        false
    }
}

pub struct SceNavTrigger {
    nav_coord_min: (i32, i32),
    nav_coord_max: (i32, i32),
    node_type: u16,
    layer: u16,
    sce_proc_id: u32,
}

pub struct SceAabbTrigger {
    aabb_coord1: Vec3,
    aabb_coord2: Vec3,
    sce_proc_id: u32,
}

pub struct SceItemTrigger {
    id: u16,
    layer: usize,
    sce_proc_id: u32,
}

pub struct LadderTrigger {
    position: Vec3,
    nav_coord1: (i32, i32),
    nav_coord2: (i32, i32),
    switch_layer: bool,
    sce_proc_id: u32,
}

struct LadderClimb {
    player: ComRc<IEntity>,
    layer: usize,
    goal: ClimbGoal,
    facing: Vec3,
    ascending: bool,
    speed: f32,
    phase: ClimbPhase,
}

struct AdventureJump {
    player: ComRc<IEntity>,
    clip: &'static str,
    layer: usize,
    flight: JumpFlight,
    phase: JumpPhase,
    auto_idle: bool,
    hold_seen: bool,
}

struct CarryPlatform {
    player: ComRc<IEntity>,
    slot: usize,
    landing: Vec3,
    transfer: super::ScriptPathLayerTransfer,
    motion: ScriptObjectQueue,
    phase: CarryPhase,
}

enum CarryPhase {
    Board(ScriptStraightMotion),
    Ride,
    Exit(ScriptStraightMotion),
}

enum JumpPhase {
    Takeoff(f32),
    Airborne,
    Recovery,
}

enum ClimbPhase {
    Approach(Option<ScriptStraight>),
    Vertical {
        ground: f32,
    },
    Exit {
        walk: Option<ScriptStraight>,
        target: Vec3,
        layer: usize,
    },
}

enum ClimbGoal {
    Exit { target: Vec3, layer: usize },
    Displacement { limit: f32, ground: f32 },
}

#[allow(dead_code)]
pub struct TriggerTarget {}

pub struct WorldEncounterTrigger {
    pub source_ordinal: usize,
    pub count: u8,
    pub palette: [u32; 3],
    pub approach: crate::openpal3::combat::encounters::EncounterApproach,
    pub owner: EncounterRoleOwner,
    pub(crate) player: ComRc<IRoleController>,
}

pub enum LadderTestResult {
    SceProc(u32),
    NewPosition((bool, Vec3)),
}

struct SceneScriptFollowPlanner {
    navigation: Rc<RefCell<Option<ScriptMutableNavigation>>>,
    nav: Rc<Nav>,
}

impl SceneScriptFollowPlanner {
    fn world_to_tile(origin: (f32, f32), pos: Vec3) -> (i32, i32) {
        (
            ((pos.x - origin.0) / 12.).trunc() as i32,
            ((pos.z - origin.1) / 12.).trunc() as i32,
        )
    }
}

impl ScriptFollowPlanner for SceneScriptFollowPlanner {
    fn visible(&self, position: Vec3, target: Vec3, layer: u32) -> bool {
        let guard = self.navigation.borrow();
        let Some(nav) = guard.as_ref() else {
            return false;
        };
        let layer = layer as usize;
        let Some(origin) = nav.origin(layer) else {
            return false;
        };
        if !position.x.is_finite()
            || !position.z.is_finite()
            || !target.x.is_finite()
            || !target.z.is_finite()
        {
            return false;
        }
        nav.line_visible(
            layer,
            Self::world_to_tile(origin, position),
            Self::world_to_tile(origin, target),
        )
    }

    fn rebuild(
        &self,
        position: Vec3,
        target: Vec3,
        layer: u32,
    ) -> anyhow::Result<ScriptFollowPath> {
        let guard = self.navigation.borrow();
        let nav = guard
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("PAL3 live mutable navigation is unavailable"))?;
        let layer = layer as usize;
        let origin = nav
            .origin(layer)
            .ok_or_else(|| anyhow::anyhow!("Unverified PAL3 navigation layer {layer}"))?;
        anyhow::ensure!(
            position.x.is_finite()
                && position.y.is_finite()
                && position.z.is_finite()
                && target.x.is_finite()
                && target.y.is_finite()
                && target.z.is_finite(),
            "Non-finite PAL3 follow coordinates"
        );
        let x = f64::from(target.x) - f64::from(position.x);
        let z = f64::from(target.z) - f64::from(position.z);
        if x * x + z * z + f64::from(position.y).powi(2) < 144. {
            return Ok(ScriptFollowPath::Near);
        }
        let start = Self::world_to_tile(origin, position);
        let end = Self::world_to_tile(origin, target);
        let Some(path) = nav.find_path(layer, start, end)? else {
            return Ok(ScriptFollowPath::Failed);
        };
        let map = self
            .nav
            .nav_file
            .maps
            .get(layer)
            .ok_or_else(|| anyhow::anyhow!("Missing PAL3 NAV map for layer {layer}"))?;
        let waypoints: Vec<Vec3> = path
            .into_iter()
            .map(|(tx, tz)| {
                let height = map
                    .map
                    .get(tz as usize)
                    .and_then(|row| row.get(tx as usize))
                    .map_or(0., |point| point.height);
                Vec3::new(
                    origin.0 + tx as f32 * 12. + 6.,
                    height,
                    origin.1 + tz as f32 * 12. + 6.,
                )
            })
            .collect();
        Ok(ScriptFollowPath::Route(ScriptRoute::new(&waypoints)?))
    }
}

fn role_overlap_target(a: Vec3, b: Vec3, radius_a: f32, radius_b: f32) -> Option<Vec3> {
    let delta = Vec3::sub(&a, &b);
    let distance = delta.norm();
    let radius = radius_a + radius_b;
    if !distance.is_finite() || distance <= f32::EPSILON || !radius.is_finite() || distance > radius
    {
        return None;
    }
    let factor = (radius * 1.1 - distance) / distance;
    Some(Vec3::add(&a, &Vec3::scalar_mul(factor, &delta)))
}

#[cfg(test)]
#[path = "scene_tests.rs"]
pub(crate) mod encounter_owner_tests;
