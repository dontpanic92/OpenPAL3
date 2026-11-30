use crate::openpal3::asset_manager::AssetManager;
use crate::openpal3::comdef::IRoleController;
use common::store_ext::StoreExt2;
use crosscom::ComRc;
use dashmap::DashMap;
use dashmap::mapref::one::Ref;
use fileformats::mv3::{Mv3Model, read_mv3};
use mini_fs::{MiniFs, StoreExt};
use radiance::comdef::{
    IAnimatedMeshComponent, IAnimatedMeshComponentExt, IComponent, IComponentImpl, IEntity,
    IEntityExt,
};
use radiance::components::mesh::event::AnimationEvent;
use radiance::components::mesh::{
    AnimatedMeshComponent, Geometry, MorphAnimationState, MorphTarget, TexCoord,
};
use radiance::math::Vec3;
use radiance::rendering::{ComponentFactory, MaterialDef, Pal3ActorMaterialDef};
use radiance::scene::CoreEntity;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::io::Cursor;
use std::path::Path;
use std::rc::Rc;

use super::error::EntityError;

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
    model_name: String,
    asset_mgr: Rc<AssetManager>,
    animations: DashMap<String, ComRc<IAnimatedMeshComponent>>,
    active_anim_name: RefCell<String>,
    playback_id: Cell<u64>,
    idle_anim_name: String,
    walking_anim_name: String,
    running_anim_name: String,
    anim_repeat_mode: RefCell<RoleAnimationRepeatMode>,
    is_active: RefCell<bool>,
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

        Self {
            entity,
            model_name: role_name.to_string(),
            asset_mgr: asset_mgr.clone(),
            animations,
            active_anim_name: RefCell::new(idle_anim_name.to_string()),
            playback_id: Cell::new(0),
            idle_anim_name: idle_anim_name.to_string(),
            walking_anim_name,
            running_anim_name,
            anim_repeat_mode: RefCell::new(RoleAnimationRepeatMode::Repeat(1)),
            is_active: RefCell::new(false),
            state: RefCell::new(RoleState::Idle),
            auto_play_idle: RefCell::new(true),
            nav_layer: RefCell::new(0),
            proc_id: RefCell::new(0),
            patrol_path: RefCell::new(vec![]),
            patrol_index: RefCell::new(0),
            patrol_forward: RefCell::new(true),
            patrol_mode: RefCell::new(0),
            patrol_speed: RefCell::new(0.),
        }
    }

    pub fn get_role_controller(entity: ComRc<IEntity>) -> Option<ComRc<IRoleController>> {
        entity
            .get_component(IRoleController::uuid())?
            .query_interface::<IRoleController>()
    }

    pub fn is_active(&self) -> bool {
        *self.is_active.borrow()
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

    pub fn playback_id(&self) -> u64 {
        self.playback_id.get()
    }

    pub fn set_active(&self, active: bool) {
        *self.is_active.borrow_mut() = active;
        if active {
            let anim_name = { self.active_anim_name.borrow().clone() };
            let mode = *self.anim_repeat_mode.borrow();
            self.play_anim(&anim_name, mode);
        } else {
            self.entity.set_rendering_component(None);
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

    pub fn prepare_anim(&self, anim_name: &str) -> bool {
        let name = anim_name.to_lowercase();
        if name.is_empty() {
            return false;
        }
        if self.animations.contains_key(&name) {
            return true;
        }
        let rendering = self.entity.get_rendering_component();
        let animation = self
            .asset_mgr
            .load_role_anim(self.entity.clone(), &self.model_name, &name);
        self.entity.set_rendering_component(rendering);
        let Some(animation) = animation else {
            return false;
        };
        self.animations.insert(name, animation);
        true
    }

    pub fn try_play_anim(&self, anim_name: &str, repeat_mode: RoleAnimationRepeatMode) -> bool {
        let anim_name = anim_name.to_lowercase();
        if !anim_name.is_empty() {
            match self.animations.get(&anim_name) {
                Some(anim) => {
                    self.play_anim_mesh_internal(
                        anim.key().to_string(),
                        anim.value().clone(),
                        repeat_mode,
                    );
                    return true;
                }
                _ => {
                    let anim = self.asset_mgr.load_role_anim(
                        self.entity.clone(),
                        &self.model_name,
                        &anim_name,
                    );

                    if let Some(anim) = anim {
                        self.animations.insert(anim_name.to_string(), anim.clone());
                        self.play_anim_mesh_internal(anim_name, anim.clone(), repeat_mode);
                        return true;
                    }
                }
            }
        }
        false
    }

    pub fn play_anim_mesh(
        &self,
        anim_name: String,
        anim: ComRc<IAnimatedMeshComponent>,
        repeat_mode: RoleAnimationRepeatMode,
    ) {
        self.animations.insert(anim_name.clone(), anim.clone());
        self.play_anim_mesh_internal(anim_name, anim, repeat_mode);
    }

    fn play_anim_mesh_internal(
        &self,
        anim_name: String,
        anim: ComRc<IAnimatedMeshComponent>,
        repeat_mode: RoleAnimationRepeatMode,
    ) {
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
    }

    pub fn continue_anim(&self) {
        self.active_anim().value().play(false);
        *self.state.borrow_mut() = RoleState::PlayingAnimation;
    }

    pub fn replay_anim(&self) {
        self.playback_id.set(self.playback_id.get().wrapping_add(1));
        self.active_anim().value().play(true);
    }

    pub fn run(&self) {
        if *self.state.borrow() != RoleState::Running {
            let name = self.running_anim_name.clone();
            self.play_anim(&name, RoleAnimationRepeatMode::Loop);
            *self.state.borrow_mut() = RoleState::Running;
        }
    }

    pub fn idle(&self) {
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
        (*self.model_name).to_string()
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

    fn on_unloading(&self) {}

    fn on_updating(&self, _delta_sec: f32) -> crosscom::Void {
        if self.is_active() {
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
            anim_timestamps[frame_index] as f32 / 4580.,
            component_factory.clone(),
        ));
    }

    let mut hold_time = 0.;
    let mut events = Vec::with_capacity(mv3file.action_desc.len());
    for anim in mv3file.action_desc {
        let name = anim.name.as_str()?;
        if name.starts_with("hold") {
            hold_time = anim.tick as f32 / 4580.;
        }
        events.push(AnimationEvent::new(
            name.to_owned(),
            anim.tick as f32 / 4580.,
        ));
    }

    let animated_mesh = AnimatedMeshComponent::new(entity, component_factory.clone());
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

    Ok(ComRc::from_object(animated_mesh))
}

#[cfg(test)]
mod actor_animation_tests {
    use super::*;
    use crate::openpal3::combat::{
        actor_animation::{ActorAnimation, ActorAnimationError},
        battle::{BattleState, PhysicalActor},
        commands::{AttackMarkers, BattleCommands},
        timeline::Opening,
    };
    use crate::openpal3::states::stats::{Attributes, Resources};

    fn fixture() -> (ComRc<IRoleController>, ComRc<IAnimatedMeshComponent>) {
        let factory: Rc<dyn ComponentFactory> =
            Rc::new(super::super::mechanism_tests::UnusedFactory);
        let assets = Rc::new(AssetManager::new(
            factory.clone(),
            Rc::new(MiniFs::new(true)),
        ));
        let entity = CoreEntity::create("battle-test".into(), true);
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
        let step = animation.poll().unwrap();
        assert!(!step.finished);
        assert_eq!(step.events.len(), 2);
        for event in step.events {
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
    fn replacing_playback_invalidates_queued_events_and_old_binding_cannot_disable_new_one() {
        let (role, mesh) = fixture();
        let mut old = ActorAnimation::start(role.clone(), "attack").unwrap();
        let component = mesh.inner::<AnimatedMeshComponent>();
        component.on_updating(0.5);
        component.on_updating(0.5);
        let mut current = ActorAnimation::start(role, "attack").unwrap();
        assert!(matches!(old.poll(), Err(ActorAnimationError::Invalidated)));
        drop(old);
        assert!(current.poll().unwrap().events.is_empty());
        component.on_updating(0.5);
        component.on_updating(0.5);
        assert_eq!(current.poll().unwrap().events.len(), 2);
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
                        event.tick as f32 / 4580.,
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
