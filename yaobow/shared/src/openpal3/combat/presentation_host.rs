use crate::{
    GameType,
    openpal3::{
        completion::{
            AttackTitleEvent, HEMOSTATIC_HERB_ID, NormalAttackTitleSource,
            SPIRIT_RESTORING_PILL_ID, StealOutcome, WheelTitleEvent,
        },
        scene::{RoleAnimationRepeatMode, RoleController},
    },
};
use anyhow::{Context, Result, bail};
use fileformats::pal3::gdb::ItemDefinition;
use radiance::{
    comdef::{IEntityExt, ISceneExt},
    components::mesh::AnimatedMeshComponent,
    math::Vec3,
    radiance::UiManager,
    ui::ImmediateWindowOptions,
};

use super::{
    action_clips::CombatActionClips,
    actor_animation::{ActorAnimation, ActorAnimationError},
    actor_tasks::{ActorTaskCallback, ActorTaskMode, ActorTaskQueue},
    ai::EnemyAiProfile,
    arena::{BattleArena, rest_yaw},
    audio_playback::{AudioCue, victory_cleanup_cues},
    battle::CombinedActionPlan,
    blink_travel::ActorBlinkTravel,
    camera::EntryCamera,
    casting::{CastingAnimation, SpellTiming, enemy_cast_animation},
    casting_presentation::{CastingPresentation, CastingStep},
    commands::{
        ActionId, AttackMarkers, BattleCommands, CommandError, CommandEvent, RootScanItem,
        TurnGates, TurnReport,
    },
    effect_instances::EffectGroupIds,
    effect_playback::{PlaybackError, SpellVisualAnchors},
    effect_world::{EffectPlan, EffectWorld, EffectWorldError},
    ending_exp::ExpRowsStep,
    ending_music::EndingMusicState,
    ending_presentation::{BattleEndingHost, EndingHostStep},
    ending_ui::EndingUiInput,
    group_scheduler::{GroupCallback, GroupId, GroupRoot, GroupScheduler},
    guard_presentation::{GuardPresentation, GuardStep},
    lifecycle::{BattleTerminal, TerminalPhase, TerminalSignals},
    melee_presentation::{MeleePresentation, MeleeStep, Phase, ProtectStage, ProtectStep},
    movement::{ActorTravel, StandardTravel, TravelStep, apply_heading, normalize, reflected},
    reaction_presentation::{
        HitReaction, ReactionStep, idle_clip_with, peach_beast_model, play_reaction_idle,
        restore_death_opacity, restore_status_opacity,
    },
    resource_feedback::{FeedbackKind, FloatingFeedback, ResourceFeedback, decay_offsets},
    resources::ResourceNotice,
    settlement::SettlementReport,
    status_opacity::ActorOpacityRestore,
    timeline::ACTOR_SLOTS,
    ui::{BattleUi, BattleUiCommand},
};

#[derive(Default)]
pub struct PresentationHostStep {
    pub entry_finished: bool,
    pub cleanup_audio: Vec<AudioCue>,
    pub effect_audio: Vec<AudioCue>,
    pub melees: Vec<(usize, MeleeStep)>,
    pub guards: Vec<(usize, GuardStep)>,
    pub casts: Vec<(usize, CastingStep)>,
    pub reactions: Vec<(usize, ReactionStep)>,
    lineup_travel: Vec<TravelStep>,
    pub disabled: [bool; ACTOR_SLOTS],
    pub ending: Option<EndingHostStep>,
    pub turns: Option<TurnReport>,
    pub ui_command: Option<Result<ActionId, CommandError>>,
    pub escaped: bool,
    pub consumed_items: Vec<u32>,
    pub(super) nimbus_casts: i32,
    pub(super) combined_actions: Vec<u32>,
    pub(super) wheel_title_event: Option<WheelTitleEvent>,
    pub(super) steal_outcomes: Vec<StealOutcome>,
    pub(super) hemostatic_herb_title_uses: usize,
    pub(super) spirit_restoring_pill_title_uses: usize,
    pub(super) money_heal_title_targets: usize,
    pub(super) poison_cleanse_title_uses: usize,
    pub(super) role_7412_zero_hp_events: usize,
    pub(super) low_cash_transactions: usize,
    pub(super) protect_actions: usize,
    pub(super) attack_title_events: Vec<AttackTitleEvent>,
    pub stolen_items: Vec<(u32, i32)>,
    /// Item IDs whose stacks were stolen by enemy attack `914` or special item `28`.
    pub stolen_player_items: Vec<u32>,
    /// Native `0x4f2e1f -> 0x4f8fa0`: pending in-place boss transforms (`(slot, role_id)`).
    pub boss_transforms: Vec<(usize, u32)>,
    /// Native PAL3A `0x4ea0ac` (`HandleChongLouAnamo`): skill-summoned enemies (`(slot, role_id)`).
    pub summoned_enemies: Vec<(usize, u32)>,
    /// Native PAL3A `0x4f345a..0x4f35ad`: pending in-place party model swaps (`(slot, model)`).
    pub party_transforms: Vec<(usize, &'static str)>,
    pub(super) peach_beast_timeout: bool,
}

impl PresentationHostStep {
    pub fn play_motion_audio(
        &self,
        state: &mut crate::openpal3::states::global_state::GlobalState,
    ) -> std::io::Result<()> {
        for cue in &self.cleanup_audio {
            cue.play(state)?;
        }
        for cue in &self.effect_audio {
            cue.play(state)?;
        }
        for (_, melee) in &self.melees {
            melee.play_motion_audio(state)?;
        }
        for (_, reaction) in &self.reactions {
            reaction.play_audio(state)?;
        }
        for travel in &self.lineup_travel {
            travel.play_audio(state)?;
        }
        Ok(())
    }
}

pub(in crate::openpal3) struct EffectRuntime {
    catalog: std::rc::Rc<fileformats::pal3::effect::EffectCatalog>,
    #[cfg(not(vita))]
    vfs: std::rc::Rc<mini_fs::MiniFs>,
    component_factory: std::rc::Rc<dyn radiance::rendering::ComponentFactory>,
    #[cfg(not(vita))]
    quad_textures: std::collections::BTreeMap<String, super::quad_material::QuadTextureResource>,
    #[cfg(not(vita))]
    particle_assets:
        std::collections::BTreeMap<String, std::rc::Rc<super::particle_playback::ParticleAsset>>,
    #[cfg(not(vita))]
    sparticle_load_attempts: std::collections::BTreeSet<String>,
    #[cfg(not(vita))]
    model_entities: std::collections::BTreeMap<
        u64,
        (
            String,
            u32,
            crosscom::ComRc<radiance::comdef::IEntity>,
            crate::openpal3::presentation::Pal3NodeBlend,
        ),
    >,
    #[cfg(not(vita))]
    camera_catalog: Option<fileformats::pal3::camera::CameraCatalog>,
    plans: std::collections::HashMap<i32, Result<std::rc::Rc<EffectPlan>, EffectWorldError>>,
    ids: EffectGroupIds,
    pub(in crate::openpal3) world: EffectWorld,
}

impl EffectRuntime {
    pub(in crate::openpal3) fn for_assets(
        assets: &crate::openpal3::asset_manager::AssetManager,
        now: f32,
    ) -> Result<Self> {
        let runtime = Self::new(
            assets.combat_effect_catalog(),
            #[cfg(not(vita))]
            assets.vfs_rc(),
            assets.component_factory(),
            now,
        )?;
        #[cfg(not(vita))]
        let runtime = {
            let mut runtime = runtime;
            runtime
                .world
                .set_graphics_particle_rng(assets.weather_graphics().borrow().rng());
            runtime
        };
        Ok(runtime)
    }

    pub(in crate::openpal3) fn new(
        catalog: std::rc::Rc<fileformats::pal3::effect::EffectCatalog>,
        #[cfg(not(vita))] vfs: std::rc::Rc<mini_fs::MiniFs>,
        component_factory: std::rc::Rc<dyn radiance::rendering::ComponentFactory>,
        now: f32,
    ) -> Result<Self> {
        #[cfg(not(vita))]
        let camera_catalog = {
            use common::store_ext::StoreExt2;
            vfs.read_to_end("/basedata/basedata/cbdata/flexcam.dat")
                .ok()
                .and_then(|bytes| fileformats::pal3::camera::CameraCatalog::read(&bytes).ok())
        };
        Ok(Self {
            catalog,
            #[cfg(not(vita))]
            vfs,
            component_factory,
            #[cfg(not(vita))]
            quad_textures: std::collections::BTreeMap::new(),
            #[cfg(not(vita))]
            particle_assets: std::collections::BTreeMap::new(),
            #[cfg(not(vita))]
            sparticle_load_attempts: std::collections::BTreeSet::new(),
            #[cfg(not(vita))]
            model_entities: std::collections::BTreeMap::new(),
            #[cfg(not(vita))]
            camera_catalog,
            plans: std::collections::HashMap::new(),
            ids: EffectGroupIds::default(),
            world: EffectWorld::new(now)
                .map_err(|error| anyhow::anyhow!("Cannot initialize effect world: {error:?}"))?,
        })
    }

    #[cfg(not(vita))]
    pub(in crate::openpal3) fn sync_models(
        &mut self,
        scene: &crosscom::ComRc<radiance::comdef::IScene>,
    ) {
        use radiance::{comdef::IStaticMeshComponent, components::mesh::StaticMeshComponent};

        let apply_pose = |entity: &crosscom::ComRc<radiance::comdef::IEntity>,
                          node_blend: &mut crate::openpal3::presentation::Pal3NodeBlend,
                          pose: &super::model_playback::ModelPose| {
            entity.set_visible(pose.visible);
            entity
                .transform()
                .borrow_mut()
                .set_matrix(pose.radiance_matrix());
            if let Some(mesh) = entity.get_component(IStaticMeshComponent::uuid()) {
                node_blend.set_opacity(
                    entity,
                    mesh.inner::<StaticMeshComponent>(),
                    pose.blend_opacity,
                );
            }
        };
        let active = self.world.active_model_poses();
        let active_ids: std::collections::BTreeSet<u64> =
            active.iter().map(|(id, _)| *id).collect();
        let stale: Vec<u64> = self
            .model_entities
            .keys()
            .copied()
            .filter(|id| !active_ids.contains(id))
            .collect();
        for id in stale {
            if let Some((name, _, _, _)) = self.model_entities.remove(&id) {
                scene.remove_entities_by_name(&name);
            }
        }
        for (id, pose) in active {
            let needs_recreate = self
                .model_entities
                .get(&id)
                .is_some_and(|(_, generation, _, _)| *generation != pose.reset_generation);
            if needs_recreate {
                if let Some((name, _, _, _)) = self.model_entities.remove(&id) {
                    scene.remove_entities_by_name(&name);
                }
            }
            if let Some((_, _, entity, node_blend)) = self.model_entities.get_mut(&id) {
                apply_pose(entity, node_blend, &pose);
            } else {
                let vfs_path = format!(
                    "/basedata/basedata/{}",
                    pose.resource_name.replace('\\', "/")
                );
                let entity_name = format!("battle-effect-model-{id}-{}", pose.reset_generation);
                let loaded = if pose.resource_name.to_ascii_lowercase().ends_with(".pol") {
                    crate::openpal3::loaders::pol::try_create_entity_from_pol_model(
                        &self.component_factory,
                        &self.vfs,
                        &vfs_path,
                        entity_name.clone(),
                        pose.visible,
                    )
                } else {
                    crate::openpal3::scene::try_create_entity_from_cvd_model(
                        self.component_factory.clone(),
                        &self.vfs,
                        &vfs_path,
                        entity_name.clone(),
                        pose.visible,
                    )
                };
                match loaded {
                    Ok(entity) => {
                        let mut node_blend =
                            crate::openpal3::presentation::Pal3NodeBlend::default();
                        apply_pose(&entity, &mut node_blend, &pose);
                        scene.add_entity(entity.clone());
                        self.model_entities
                            .insert(id, (entity_name, pose.reset_generation, entity, node_blend));
                    }
                    Err(error) => {
                        log::warn!(
                            "Skipping effect model {}: cannot load {vfs_path}: {error}",
                            pose.resource_name
                        );
                    }
                }
            }
        }
    }

    fn spawn_stage(
        &mut self,
        anchors: &SpellVisualAnchors,
        stage: fileformats::pal3::effect_link::EffectStage,
        source: usize,
        target: Option<usize>,
        spell: &fileformats::pal3::gdb::MagicDefinition,
    ) -> Result<Option<u32>> {
        self.spawn_action_stage(anchors, stage, source, target, spell.kind == 2)
    }

    fn spawn_action_stage(
        &mut self,
        anchors: &SpellVisualAnchors,
        stage: fileformats::pal3::effect_link::EffectStage,
        source: usize,
        target: Option<usize>,
        targets_enemies: bool,
    ) -> Result<Option<u32>> {
        let Some(positioned) = anchors
            .position_action_stage(stage, source, target, targets_enemies)
            .map_err(|error| anyhow::anyhow!("Invalid spell visual anchor: {error:?}"))?
        else {
            return Ok(None);
        };
        self.spawn_effect_at(positioned.effect_id, positioned.position)
    }

    pub(in crate::openpal3) fn spawn_effect_at(
        &mut self,
        effect_id: i32,
        position: [f32; 3],
    ) -> Result<Option<u32>> {
        let Some(plan) = self.prepare_effect(effect_id)? else {
            return Ok(None);
        };
        let group = self
            .world
            .start(&mut self.ids, plan, position)
            .map_err(|error| anyhow::anyhow!("Cannot start spell effect {effect_id}: {error:?}"))?;
        Ok(Some(group))
    }

    #[cfg(not(vita))]
    fn spawn_effect_without_actor_actions(
        &mut self,
        effect_id: i32,
        position: [f32; 3],
    ) -> Result<()> {
        let plan = EffectPlan::prepare(&self.catalog, effect_id)
            .map_err(|error| anyhow::anyhow!("Cannot prepare effect {effect_id}: {error:?}"))?
            .without_actor_actions();
        if self.prepare_plan(effect_id, &plan)? {
            self.world
                .start(&mut self.ids, std::rc::Rc::new(plan), position)
                .map_err(|error| anyhow::anyhow!("Cannot start effect {effect_id}: {error:?}"))?;
        }
        Ok(())
    }

    pub(in crate::openpal3) fn prepare_effect(
        &mut self,
        effect_id: i32,
    ) -> Result<Option<std::rc::Rc<EffectPlan>>> {
        let plan = self.plans.entry(effect_id).or_insert_with(|| {
            let result = EffectPlan::prepare(&self.catalog, effect_id).map(std::rc::Rc::new);
            if matches!(
                result,
                Err(EffectWorldError::Playback(PlaybackError::UnsupportedKind))
            ) {
                log::warn!("Skipping combat effect {effect_id}: unsupported effect kind");
            }
            result
        });
        let plan = match plan {
            Ok(plan) => plan.clone(),
            Err(EffectWorldError::Playback(PlaybackError::UnsupportedKind)) => return Ok(None),
            Err(error) => bail!("Invalid spell effect {effect_id}: {error:?}"),
        };
        #[cfg(not(vita))]
        if !self.prepare_plan(effect_id, &plan)? {
            return Ok(None);
        }
        Ok(Some(plan))
    }

    #[cfg(not(vita))]
    pub(in crate::openpal3) fn spawn_particle(
        &mut self,
        path: &str,
        position: [f32; 3],
    ) -> Result<u32> {
        if !self.particle_assets.contains_key(path) {
            let asset = std::rc::Rc::new(super::particle_playback::ParticleAsset::load(
                &self.vfs, path,
            )?);
            self.particle_assets
                .insert(asset.par_path.clone(), asset.clone());
            self.world
                .register_particle_asset(asset.par_path.clone(), asset);
        }
        let plan = std::rc::Rc::new(
            EffectPlan::particle(path)
                .map_err(|error| anyhow::anyhow!("Cannot prepare particle {path}: {error:?}"))?,
        );
        if !self.prepare_plan(-1, &plan)? {
            anyhow::bail!("Cannot load particle resources for {path}");
        }
        self.world
            .start(&mut self.ids, plan, position)
            .map_err(|error| anyhow::anyhow!("Cannot start particle {path}: {error:?}"))
    }

    #[cfg(not(vita))]
    fn prepare_plan(&mut self, effect_id: i32, plan: &EffectPlan) -> Result<bool> {
        #[cfg(not(vita))]
        for texture_name in plan.quad_texture_names() {
            if !self.quad_textures.contains_key(&texture_name) {
                match super::quad_material::QuadTextureResource::load(&self.vfs, &texture_name) {
                    Ok(resource) => {
                        self.quad_textures.insert(texture_name, resource);
                    }
                    Err(error) => {
                        if effect_id != -1 {
                            log::warn!(
                                "Skipping quad effect {effect_id}: cannot load texture {texture_name}: {error}"
                            );
                        }
                        return Ok(false);
                    }
                }
            }
        }
        #[cfg(not(vita))]
        for par_name in plan.particle_resource_names() {
            let asset = if let Some(existing) = self.particle_assets.get(&par_name) {
                existing.clone()
            } else {
                match super::particle_playback::ParticleAsset::load(&self.vfs, &par_name) {
                    Ok(loaded) => {
                        let asset = std::rc::Rc::new(loaded);
                        self.particle_assets.insert(par_name.clone(), asset.clone());
                        self.world
                            .register_particle_asset(par_name.clone(), asset.clone());
                        asset
                    }
                    Err(error) => {
                        if effect_id != -1 {
                            log::warn!(
                                "Skipping particle effect {effect_id}: cannot load {par_name}: {error}"
                            );
                        }
                        return Ok(false);
                    }
                }
            };
            for texture_name in &asset.texture_names {
                if !self.quad_textures.contains_key(texture_name) {
                    match super::quad_material::QuadTextureResource::load(&self.vfs, texture_name) {
                        Ok(resource) => {
                            self.quad_textures.insert(texture_name.clone(), resource);
                        }
                        Err(error) => {
                            if effect_id != -1 {
                                log::warn!(
                                    "Skipping particle effect {effect_id}: cannot load texture {texture_name}: {error}"
                                );
                            }
                            return Ok(false);
                        }
                    }
                }
            }
        }
        #[cfg(not(vita))]
        for name in plan.sparticle_resource_names() {
            if !self.sparticle_load_attempts.insert(name.clone()) {
                continue;
            }
            match super::sparticle::SParticleAsset::load(&self.vfs, &name) {
                Ok(asset) => {
                    for texture in &asset.textures {
                        if self.quad_textures.contains_key(texture) {
                            continue;
                        }
                        match super::quad_material::QuadTextureResource::load(&self.vfs, texture) {
                            Ok(resource) => {
                                self.quad_textures.insert(texture.clone(), resource);
                            }
                            Err(error) => log::warn!("Skipping SParticle batch {texture}: {error}"),
                        }
                    }
                    self.world
                        .register_sparticle_asset(name, std::rc::Rc::new(asset));
                }
                Err(error) => log::warn!("Skipping SParticle layer {name}: {error}"),
            }
        }
        Ok(true)
    }

    #[cfg(not(vita))]
    pub(in crate::openpal3) fn submit_scene_quads(
        &mut self,
        engine: &mut dyn radiance::rendering::RenderingEngine,
        camera: &radiance::scene::Camera,
    ) -> Result<usize> {
        if !self.world.has_active_quads() {
            return Ok(0);
        }
        let projection = super::quad_projection::QuadProjection::for_scene(camera);
        self.submit_quads(engine, camera, &projection)
    }

    #[cfg(not(vita))]
    fn submit_quads(
        &mut self,
        engine: &mut dyn radiance::rendering::RenderingEngine,
        camera: &radiance::scene::Camera,
        projection: &super::quad_projection::QuadProjection,
    ) -> Result<usize> {
        let batch = self
            .world
            .prepare_quads(
                &self.quad_textures,
                camera,
                projection,
                super::quad_material::QuadRenderContext::frame_baseline(
                    radiance::rendering::MipmapMode::Disabled,
                ),
            )
            .map_err(|error| anyhow::anyhow!("Cannot prepare effect quads: {error:?}"))?;
        let count = batch.len();
        if count > 0 {
            batch
                .submit(engine)
                .map_err(|_| anyhow::anyhow!("Rendering engine rejected quad submission"))?;
        }
        Ok(count)
    }
}

#[derive(Clone, Copy, Debug)]
struct ActionVisualStage {
    trigger_time: f32,
    stage: fileformats::pal3::effect_link::EffectStage,
    target: Option<usize>,
    targets_enemies: bool,
}

#[derive(Default)]
struct ActionPose {
    skill_impact: Option<SkillImpact>,
    animation: Option<ActorAnimation>,
    visuals: Vec<ActionVisualStage>,
    active_effects: Vec<u32>,
}

struct SkillImpact {
    command: ActionId,
    at: f32,
    wait_for_pose: bool,
}

struct ActionBanner {
    source: usize,
    text: String,
    start: f32,
    duration: f32,
    suppressible: bool,
    is_flee: bool,
    banner: super::spell_name::SpellName,
}

/// Active Combined Action stage hold matching native `0x4ff3d0` (setup),
/// `0x4ff5c0` (wait for pose + spawned effect groups), and `0x4ff740` (restore),
/// keeping the battle timeline paused until participant poses and effects finish.
struct CombinedLayoutHold {
    participants: Vec<usize>,
    hid_slot10: bool,
    impact: Option<CombinedImpact>,
}

struct CombinedImpact {
    command: ActionId,
    at: f32,
    plan: CombinedActionPlan,
}

/// Native skill clip selection:
/// - PAL3 (`0x50f0b2`): `4101` (`0x1005`) plays `skill2` (`z10`); all others play `skill1` (`z09`).
/// - PAL3A (`0x502bc5`): `4106` (`0x100a`) plays `skill2` (`z18`), `4506` (`0x119a`) plays `z171`,
///   and all others play `skill1` (`z17`).
pub(super) fn skill_action_clip(
    game: crate::GameType,
    clips: CombatActionClips,
    skill_id: u32,
) -> (&'static str, Option<&'static str>) {
    match game {
        crate::GameType::PAL3A => match skill_id {
            4106 => (clips.skill2, Some(clips.skill1)),
            4506 => ("z171", Some(clips.skill1)),
            _ => (clips.skill1, None),
        },
        _ => {
            if skill_id == 4101 {
                (clips.skill2, Some(clips.skill1))
            } else {
                (clips.skill1, None)
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LiveGroup {
    Melee { slot: usize, id: ActionId },
    Guard { slot: usize, id: ActionId },
    Cast { slot: usize, id: ActionId },
    Feedback { slot: usize, kind: FeedbackKind },
    WheelTransform(WheelTransformStage),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WheelTransformStage {
    Prelude,
    Pulse,
    Burst,
    Swap,
    End,
}

enum LineupTravel {
    Run(StandardTravel),
    Blink(Box<ActorBlinkTravel>),
}

struct LineupMove {
    waypoint: Option<Vec3>,
    yaw: f32,
    travel: Option<LineupTravel>,
}

fn item_uses_recovery_pose(game: GameType, item: &ItemDefinition) -> bool {
    let restores = |index: usize| {
        item.modes[index] == 2 || (item.modes[index] <= 1 && item.amounts[index] > 0)
    };
    item.category == 1
        && (restores(0)
            || (game == GameType::PAL3A
                && (restores(2)
                    || item.conditions[..26]
                        .iter()
                        .enumerate()
                        .any(|(index, value)| {
                            !matches!(index, 23 | 24) && matches!(value, 1 | 2)
                        }))))
}

fn item_attack_pose_audio(game: GameType, item_id: u32) -> Option<AudioCue> {
    let last_bead = if game == GameType::PAL3A { 6124 } else { 6125 };
    (!(6119..=last_bead).contains(&item_id)).then(|| AudioCue {
        name: "we033".into(),
    })
}

fn project_world_to_ndc(camera: &radiance::scene::Camera, point: [f32; 3]) -> [f32; 2] {
    let anchor = radiance::math::Vec3::new(point[0], point[1], point[2]);
    let world = camera.transform().matrix();
    let delta = radiance::math::Vec3::sub(&anchor, &camera.transform().position());
    let local: [f32; 3] = std::array::from_fn(|axis| {
        (f64::from(delta.x) * f64::from(world[0][axis])
            + f64::from(delta.y) * f64::from(world[1][axis])
            + f64::from(delta.z) * f64::from(world[2][axis])) as f32
    });
    if local.iter().any(|v| !v.is_finite()) || local[2].abs() < f32::EPSILON {
        return [f32::NAN, f32::NAN];
    }
    let projection = camera.projection_matrix();
    std::array::from_fn(|axis| {
        (-f64::from(local[axis]) / f64::from(local[2]) * f64::from(projection[axis][axis])) as f32
    })
}

fn publish_feedback_group(
    groups: &mut GroupScheduler<LiveGroup>,
    feedbacks: &mut [Option<ResourceFeedback>; 256],
    root: &mut dyn GroupRoot,
    slot: usize,
    notice: ResourceNotice,
    now: f32,
) -> bool {
    let kind = match notice.kind {
        FeedbackKind::Miss => 7,
        FeedbackKind::Number { .. } => 6,
        FeedbackKind::Money { .. } | FeedbackKind::Witch { .. } => 8,
    };
    let mut packet = [0u32; 11];
    packet[0] = 0x103;
    packet[2] = slot as u32;
    packet[3] = slot as u32;
    packet[10] = 1;
    let Some(group_id) = groups.allocate(kind, Some(packet), true, root) else {
        return false;
    };
    if groups
        .register(
            group_id,
            GroupCallback::Function(LiveGroup::Feedback {
                slot,
                kind: notice.kind,
            }),
            0.,
            notice.duration,
            root,
        )
        .is_none()
    {
        groups.retire(group_id);
        return false;
    }
    assert!(groups.start(group_id, now));
    feedbacks[group_id.slot] = Some(ResourceFeedback::new(notice.kind, now, notice.duration));
    true
}

/// Actual arena/animation driver for supported ordinary presentations.
/// It neither owns the adventure scene stack nor publishes a battle outcome.
/// Casting without cosmetic VFX is available only through explicit trial admission.
/// Native `ProcShowFiveLineup` (`0x4fce70`), `ProcShowEnemyFiveLineup` (`0x4fcfb0`),
/// `ProcFadeInFiveLineup` (`0x4fd0b0`), and `ProcFadeOutFiveLineup` (`0x4fd1a0`)
/// ground-array alpha curves.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum FiveLineupPulse {
    /// 75% linear rise (`0 -> 255`), 25% linear fall (`255 -> 0`) over `duration`
    /// (4.0s at battle entry, `0x513efb` / `0x513f25`).
    Show { elapsed: f32, duration: f32 },
    /// Linear `0 -> 255` over `duration` (0.5s on Lineup window open, `0x4ddda8`).
    FadeIn { elapsed: f32, duration: f32 },
    /// Linear `255 -> 0` over `duration` (0.5s on Lineup window close, `0x4ddf1e`).
    FadeOut { elapsed: f32, duration: f32 },
}

impl FiveLineupPulse {
    pub(crate) const BATTLE_ENTRY_DURATION: f32 = 4.0;
    pub(crate) const LINEUP_FADE_DURATION: f32 = 0.5;

    pub(crate) fn show(duration: f32) -> Self {
        Self::Show {
            elapsed: 0.0,
            duration,
        }
    }

    pub(crate) fn fade_in(duration: f32) -> Self {
        Self::FadeIn {
            elapsed: 0.0,
            duration,
        }
    }

    pub(crate) fn fade_out(duration: f32) -> Self {
        Self::FadeOut {
            elapsed: 0.0,
            duration,
        }
    }

    pub(crate) fn advance(&mut self, delta: f32) -> bool {
        let delta = delta.max(0.0);
        match self {
            Self::Show { elapsed, duration }
            | Self::FadeIn { elapsed, duration }
            | Self::FadeOut { elapsed, duration } => {
                *elapsed += delta;
                *elapsed < *duration
            }
        }
    }

    pub(crate) fn alpha(&self) -> u8 {
        match *self {
            Self::Show { elapsed, duration } => {
                if duration <= 0.0 || elapsed <= 0.0 || elapsed >= duration {
                    return 0;
                }
                let dur_out = duration * 0.25;
                let dur_in = dur_out * 3.0;
                let value = if elapsed < dur_in {
                    (elapsed / dur_in) * 255.0
                } else {
                    (1.0 - (elapsed - dur_in) / dur_out) * 255.0
                };
                value.round().clamp(0.0, 255.0) as u8
            }
            Self::FadeIn { elapsed, duration } => {
                if duration <= 0.0 || elapsed >= duration {
                    return 255;
                }
                ((elapsed / duration) * 255.0).round().clamp(0.0, 255.0) as u8
            }
            Self::FadeOut { elapsed, duration } => {
                if duration <= 0.0 || elapsed >= duration {
                    return 0;
                }
                ((1.0 - elapsed / duration) * 255.0)
                    .round()
                    .clamp(0.0, 255.0) as u8
            }
        }
    }
}

pub struct BattlePresentationHost {
    arena: BattleArena,
    commands: BattleCommands,
    groups: GroupScheduler<LiveGroup>,
    command_groups: std::collections::HashMap<ActionId, GroupId>,
    feedbacks: Box<[Option<ResourceFeedback>; 256]>,
    feedback_offsets: [f32; ACTOR_SLOTS],
    feedback_draws: Vec<FloatingFeedback>,
    feedback_viewport: [u32; 2],
    money_suffix: String,
    witch_label: String,
    entry: EntryCamera,
    entry_finished: bool,
    time: f32,
    queued: [Option<ActionId>; ACTOR_SLOTS],
    melees: [Option<MeleePresentation>; ACTOR_SLOTS],
    guards: [Option<GuardPresentation>; ACTOR_SLOTS],
    casts: [Option<CastingPresentation>; ACTOR_SLOTS],
    action_poses: [Option<ActionPose>; ACTOR_SLOTS],
    combined_layout: Option<CombinedLayoutHold>,
    waiting_combined: std::collections::VecDeque<(ActionId, usize, u32)>,
    trial_casting: Option<(
        std::rc::Rc<crate::openpal3::loaders::stats::StatsData>,
        std::rc::Rc<fileformats::pal3::effect_link::EffectLinks>,
    )>,
    effects: Option<EffectRuntime>,
    effect_camera: super::camera_playback::EffectCameraPlayer,
    effect_action_starts: [Option<radiance::math::Vec3>; ACTOR_SLOTS],
    stage_quake: super::quake_playback::StageQuake,
    stage_quake_applied_y: f32,
    actor_tasks: [ActorTaskQueue<Phase>; ACTOR_SLOTS],
    reaction_playback: [Option<(u64, u64)>; ACTOR_SLOTS],
    idle_reactions: [Option<HitReaction>; ACTOR_SLOTS],
    enemy_escapes: [Option<StandardTravel>; ACTOR_SLOTS],
    lineup_moves: [Option<LineupMove>; 5],
    guard_idle_playback: [Option<(u64, u64)>; ACTOR_SLOTS],
    preparation_idle_playback: [Option<(u64, u64)>; ACTOR_SLOTS],
    ending: Option<BattleEndingHost>,
    ending_ui: Option<super::trial_result::EndingUiOverlays>,
    blocked: Option<String>,
    ui: BattleUi,
    selected_actor_highlights: [bool; ACTOR_SLOTS],
    flee_supported: bool,
    no_flee: bool,
    flee_labels: (String, String),
    sneak_attack_labels: (String, String),
    /// Native PAL3A `CCBStage::ProcShowForbidName` (`0x4ef20d`):
    /// `(WeForbidEnemy*, EnemyForbidUs*)` indexed by `0=Water, 1=Fire, 2=Wind, 3=Thunder, 4=Earth`.
    forbid_labels: ([String; 5], [String; 5]),
    action_banners: Vec<ActionBanner>,
    turns_allowed: bool,
    round_limit_reached: bool,
    defeat_opacity_restored: bool,
    victory_opacity: Option<[Option<ActorOpacityRestore>; 5]>,
    pending_cleanup_audio: Vec<AudioCue>,
    last_combat_dialog_time: f32,
    last_selected_source: Option<usize>,
    party_lineup_pulse: Option<FiveLineupPulse>,
    enemy_lineup_pulse: Option<FiveLineupPulse>,
    wheel_transform_pending: bool,
    wheel_transform_group: Option<GroupId>,
    lineup_window_open: bool,
}

impl BattlePresentationHost {
    pub fn new(
        arena: BattleArena,
        mut commands: BattleCommands,
        mut entry: EntryCamera,
    ) -> Result<Self> {
        for slot in 0..ACTOR_SLOTS {
            match (commands.battle().actor(slot), arena.actor(slot)) {
                (None, None) => continue,
                (Some(actor), Some(entity)) => {
                    if actor.vitals.current.hp <= 0 && slot >= 5 {
                        bail!("Unsupported initial actor state");
                    }
                    if actor.unsupported_turn_effects {
                        bail!("Unsupported rendered turn effects");
                    }
                    if !(commands.battle().game() == crate::GameType::PAL3A
                        && slot == 2
                        && actor.transformed)
                    {
                        MeleePresentation::preflight_actor(commands.battle(), slot, &entity)?;
                    }
                    HitReaction::preflight(commands.battle(), slot, &entity)?;
                    if slot < 5 && actor.vitals.current.hp <= 0 {
                        let controller = RoleController::get_role_controller(entity)
                            .context("Missing initial KO role controller")?;
                        let role = controller.inner::<RoleController>();
                        if !role.try_play_anim(
                            commands.battle().action_clips().dead,
                            RoleAnimationRepeatMode::Loop,
                        ) {
                            bail!("Missing initial KO animation");
                        }
                    }
                }
                _ => bail!("Battle scalar/arena actor mismatch at slot {slot}"),
            }
        }
        commands.battle_mut().normalize_resources();
        let time = commands.battle().timeline().time();
        let opening = commands.battle().opening();
        entry.update_camera(&mut arena.scene.camera_mut(), time)?;
        commands.set_running(false);
        commands.set_active(false);
        Ok(Self {
            arena,
            commands,
            groups: GroupScheduler::default(),
            command_groups: std::collections::HashMap::new(),
            feedbacks: Box::new(std::array::from_fn(|_| None)),
            feedback_offsets: [0.; ACTOR_SLOTS],
            feedback_draws: Vec::new(),
            feedback_viewport: [800, 600],
            money_suffix: "文".to_string(),
            witch_label: "蛊".to_string(),
            entry,
            entry_finished: false,
            time,
            queued: [None; ACTOR_SLOTS],
            melees: std::array::from_fn(|_| None),
            guards: std::array::from_fn(|_| None),
            casts: std::array::from_fn(|_| None),
            action_poses: std::array::from_fn(|_| None),
            combined_layout: None,
            waiting_combined: Default::default(),
            trial_casting: None,
            effects: None,
            effect_camera: super::camera_playback::EffectCameraPlayer::default(),
            effect_action_starts: [None; ACTOR_SLOTS],
            stage_quake: super::quake_playback::StageQuake::default(),
            stage_quake_applied_y: 0.0,
            actor_tasks: std::array::from_fn(|_| ActorTaskQueue::default()),
            reaction_playback: [None; ACTOR_SLOTS],
            idle_reactions: std::array::from_fn(|_| None),
            enemy_escapes: std::array::from_fn(|_| None),
            lineup_moves: std::array::from_fn(|_| None),
            guard_idle_playback: [None; ACTOR_SLOTS],
            preparation_idle_playback: [None; ACTOR_SLOTS],
            ending: None,
            ending_ui: None,
            blocked: None,
            ui: BattleUi::default(),
            selected_actor_highlights: [false; ACTOR_SLOTS],
            flee_supported: false,
            no_flee: false,
            flee_labels: ("逃跑成功".to_string(), "逃跑失败".to_string()),
            sneak_attack_labels: ("我方偷袭敌方".to_string(), "敌方偷袭我方".to_string()),
            forbid_labels: (
                [
                    "我方封锁敌方水属性仙术".to_string(),
                    "我方封锁敌方火属性仙术".to_string(),
                    "我方封锁敌方风属性仙术".to_string(),
                    "我方封锁敌方雷属性仙术".to_string(),
                    "我方封锁敌方土属性仙术".to_string(),
                ],
                [
                    "敌方封锁我方水属性仙术".to_string(),
                    "敌方封锁我方火属性仙术".to_string(),
                    "敌方封锁我方风属性仙术".to_string(),
                    "敌方封锁我方雷属性仙术".to_string(),
                    "敌方封锁我方土属性仙术".to_string(),
                ],
            ),
            action_banners: Vec::new(),
            turns_allowed: true,
            round_limit_reached: false,
            defeat_opacity_restored: false,
            victory_opacity: None,
            pending_cleanup_audio: Vec::new(),
            last_combat_dialog_time: 0.0,
            last_selected_source: None,
            // Native PAL3 `0x513ed9..0x513f50`: enemy sneak-attack skips the 4.0s
            // battle-entry five-lineup ground pulses.
            party_lineup_pulse: (opening != super::timeline::Opening::EnemiesReady)
                .then(|| FiveLineupPulse::show(FiveLineupPulse::BATTLE_ENTRY_DURATION)),
            enemy_lineup_pulse: (opening != super::timeline::Opening::EnemiesReady)
                .then(|| FiveLineupPulse::show(FiveLineupPulse::BATTLE_ENTRY_DURATION)),
            wheel_transform_pending: false,
            wheel_transform_group: None,
            lineup_window_open: false,
        })
    }

    pub fn arena(&self) -> &BattleArena {
        &self.arena
    }

    /// Native `CCBStage::Render` (`0x505515..0x50559f`): decays active quake
    /// amplitude and temporarily offsets camera eye Y by `sin(t * freq) * amp`.
    fn apply_stage_quake(&mut self, delta_sec: f32) {
        let next_y = self.stage_quake.sample_y_offset(delta_sec, self.time);
        let delta_y = next_y - self.stage_quake_applied_y;
        if delta_y != 0.0 {
            let mut camera = self.arena.scene.camera_mut();
            let mut matrix = *camera.transform().matrix();
            matrix[1][3] += delta_y;
            camera.transform_mut().set_matrix(matrix);
            self.stage_quake_applied_y = next_y;
        }
    }

    /// Applies `CEffAction::RunTask` (`0x4c0c10..0x4c1229`) actor animation,
    /// position, motion-facing, alpha, and final-facing updates to arena actors.
    fn apply_effect_action_commands(
        &mut self,
        commands: Vec<super::action_playback::ActionCommand>,
    ) {
        use super::action_playback::{ActionCommand, ActionPositionStep};
        use super::blink_travel::BlinkAlpha;
        use radiance::math::Vec3;

        for command in commands {
            match command {
                ActionCommand::Start { slot, clip } => {
                    self.effect_action_starts[slot] = None;
                    if let Some(clip) = clip
                        && let Some(entity) = self.arena.actor(slot)
                        && let Some(controller) = RoleController::get_role_controller(entity)
                    {
                        let started = controller
                            .inner::<RoleController>()
                            .try_play_anim(&clip, RoleAnimationRepeatMode::Repeat(1));
                        // The linked combo can take over a participant's clip.
                        // Keep its effect group, but stop polling the displaced pose.
                        if started
                            && self
                                .combined_layout
                                .as_ref()
                                .is_some_and(|layout| layout.participants.contains(&slot))
                            && let Some(pose) = &mut self.action_poses[slot]
                        {
                            pose.animation = None;
                        }
                    }
                }
                ActionCommand::Update {
                    slot,
                    position,
                    always_face_motion,
                    alpha_delta,
                } => {
                    let Some(entity) = self.arena.actor(slot) else {
                        continue;
                    };
                    let prev_native =
                        super::movement::reflected(entity.transform().borrow().position());
                    let next_native = match position {
                        ActionPositionStep::Integrate([dx, dy, dz]) => {
                            Vec3::new(prev_native.x + dx, prev_native.y + dy, prev_native.z + dz)
                        }
                        ActionPositionStep::LerpTo { target, t } => {
                            let start = *self.effect_action_starts[slot].get_or_insert(prev_native);
                            Vec3::new(
                                start.x + (target[0] - start.x) * t,
                                start.y + (target[1] - start.y) * t,
                                start.z + (target[2] - start.z) * t,
                            )
                        }
                    };
                    let transform_cell = entity.transform();
                    let mut transform = transform_cell.borrow_mut();
                    transform.set_position(&super::movement::reflected(next_native));
                    if always_face_motion
                        && (next_native.x != prev_native.x
                            || next_native.y != prev_native.y
                            || next_native.z != prev_native.z)
                    {
                        let dir = super::movement::normalize(Vec3::sub(&next_native, &prev_native));
                        super::movement::apply_heading(
                            &mut transform,
                            super::movement::heading(dir),
                        );
                    }
                    drop(transform);
                    if let Some(delta) = alpha_delta
                        && let Some(controller) = RoleController::get_role_controller(entity)
                    {
                        let role = controller.inner::<RoleController>();
                        let next = (role.model_alpha().unwrap_or(1.0) + delta).clamp(0.0, 1.0);
                        let alpha = match BlinkAlpha::from_native_request(true, next) {
                            BlinkAlpha::Opaque => None,
                            BlinkAlpha::Translucent(value) => Some(value),
                        };
                        let _ = role.set_model_alpha(alpha);
                    }
                }
                ActionCommand::Finish { slot, final_facing } => {
                    self.effect_action_starts[slot] = None;
                    if let Some(yaw) = final_facing
                        && let Some(entity) = self.arena.actor(slot)
                    {
                        super::movement::apply_heading(&mut entity.transform().borrow_mut(), yaw);
                    }
                }
            }
        }
    }

    pub fn install_summoned_enemy(
        &mut self,
        slot: usize,
        model: String,
        entity: crosscom::ComRc<radiance::comdef::IEntity>,
    ) -> Result<()> {
        let pos = self.replace_enemy_presentation(slot, model, entity)?;
        if self.commands.battle().game() == crate::GameType::PAL3A
            && let Some(effects) = &mut self.effects
        {
            // PAL3A CreateMonster (0x4ea0a3) emits smoke at the new slot's rest XYZ.
            effects.spawn_effect_at(321, [-pos.x, pos.y, -pos.z])?;
        }
        Ok(())
    }

    fn replace_enemy_presentation(
        &mut self,
        slot: usize,
        model: String,
        entity: crosscom::ComRc<radiance::comdef::IEntity>,
    ) -> Result<Vec3> {
        let pos = self.arena.replace_enemy_actor(slot, entity)?;
        self.enemy_escapes[slot] = None;
        self.ui.timeline.set_departing(slot, None);
        self.ui.set_slot_model(slot, model);
        self.effect_action_starts[slot] = None;
        self.queued[slot] = None;
        self.melees[slot] = None;
        self.guards[slot] = None;
        self.casts[slot] = None;
        self.selected_actor_highlights[slot] = false;
        self.action_poses[slot] = None;
        self.reaction_playback[slot] = None;
        self.idle_reactions[slot] = None;
        self.guard_idle_playback[slot] = None;
        self.actor_tasks[slot] = ActorTaskQueue::default();
        Ok(pos)
    }

    /// Native `0x4f2e1f -> 0x5136d0 + 0x4f8fa0 -> 0x4f8bb0(slot, role_id)`:
    /// transforms boss `738` in `slot` into `739`, cancels its queued/active
    /// commands, and replaces its 3D entity and per-slot presentation state.
    pub fn apply_boss_transform(
        &mut self,
        slot: usize,
        role_id: u32,
        data: &crate::openpal3::loaders::stats::StatsData,
        entity: crosscom::ComRc<radiance::comdef::IEntity>,
    ) -> Result<()> {
        self.commands.cancel_actor_commands(slot);
        self.commands
            .battle_mut()
            .apply_boss_transform(slot, role_id, data)
            .ok_or_else(|| anyhow::anyhow!("Cannot transform boss slot {slot} into {role_id}"))?;
        let model = data
            .combat_role(role_id)
            .map(|role| role.model.clone())
            .unwrap_or_default();
        self.replace_enemy_presentation(slot, model, entity)
            .map(|_| ())
    }

    /// Native PAL3A `0x4f3463` / `0x4f34db`: replaces a party slot's 3D entity in place
    /// after a transformation or revert (e.g. Wang Pengxu `"103"` <-> `"106"`).
    pub fn apply_party_transform(
        &mut self,
        slot: usize,
        entity: crosscom::ComRc<radiance::comdef::IEntity>,
    ) -> Result<()> {
        let handoff =
            if matches!(slot, 0 | 2) && self.commands.battle().game() == crate::GameType::PAL3A {
                let actor = self
                    .commands
                    .battle()
                    .actor(slot)
                    .context("Missing transforming actor")?;
                let clips = self.commands.battle().action_clips();
                let fatal_revert = slot == 2 && !actor.transformed && actor.vitals.current.hp <= 0;
                let idle = if fatal_revert || (slot == 2 && actor.transformed) {
                    clips.pre_attack
                } else {
                    idle_clip_with(clips, slot, actor)
                };
                let controller = RoleController::get_role_controller(entity.clone())
                    .context("Missing transformed role controller")?;
                if !controller.inner::<RoleController>().prepare_anim(idle) {
                    bail!("Missing transformed role idle {idle}");
                }
                Some((controller, idle, fatal_revert))
            } else {
                None
            };
        self.arena.replace_party_actor(slot, entity)?;
        self.effect_action_starts[slot] = None;
        self.action_poses[slot] = None;
        self.reaction_playback[slot] = None;
        self.idle_reactions[slot] = None;
        self.guard_idle_playback[slot] = None;
        if let Some((controller, idle, fatal_revert)) = handoff {
            self.preparation_idle_playback[slot] = None;
            let role = controller.inner::<RoleController>();
            role.set_auto_play_idle(false);
            role.set_native_presence(1);
            if !role.try_play_anim(idle, RoleAnimationRepeatMode::Loop) {
                bail!("Cannot start transformed role idle {idle}");
            }
            if fatal_revert {
                if let Some(cast) = &mut self.casts[slot] {
                    let entity = self.arena.actor(slot).context("Missing reverted caster")?;
                    cast.rebind_for_death(&self.commands, entity)?;
                } else {
                    self.queue_reaction(slot)?;
                }
            }
        }
        Ok(())
    }

    pub fn set_flee_supported(&mut self, supported: bool) {
        self.flee_supported = supported;
    }

    pub fn set_no_flee(&mut self, no_flee: bool) {
        self.no_flee = no_flee;
    }

    pub(crate) fn load_flee_labels(
        &mut self,
        assets: &crate::openpal3::asset_manager::AssetManager,
    ) {
        use common::store_ext::StoreExt2;
        if let Ok(text) = assets
            .vfs()
            .read_to_end_from_gbk("/basedata/basedata/datascript/lang.txt")
        {
            if let (Ok(success), Ok(fail)) = (
                super::ending_rewards::notice_label(&text, "FleeSuccess"),
                super::ending_rewards::notice_label(&text, "FleeFail"),
            ) {
                self.flee_labels = (success, fail);
            }
            if let Ok(money) = super::ending_rewards::notice_label(&text, "Money") {
                self.money_suffix = money;
            }
            if let Ok(witch) = super::ending_rewards::notice_label(&text, "Witch") {
                self.witch_label = witch;
            }
            if let (Ok(we_sneak), Ok(enemy_sneak)) = (
                super::ending_rewards::notice_label(&text, "WeSneakAttackEnemy"),
                super::ending_rewards::notice_label(&text, "EnemySneakAttackUs"),
            ) {
                self.sneak_attack_labels = (we_sneak, enemy_sneak);
            }
            const WE_FORBID_KEYS: [&str; 5] = [
                "WeForbidEnemyWater",
                "WeForbidEnemyFire",
                "WeForbidEnemyWind",
                "WeForbidEnemyThunder",
                "WeForbidEnemyEarth",
            ];
            const ENEMY_FORBID_KEYS: [&str; 5] = [
                "EnemyForbidUsWater",
                "EnemyForbidUsFire",
                "EnemyForbidUsWind",
                "EnemyForbidUsThunder",
                "EnemyForbidUsEarth",
            ];
            for (idx, (we_key, enemy_key)) in WE_FORBID_KEYS
                .iter()
                .zip(ENEMY_FORBID_KEYS.iter())
                .enumerate()
            {
                if let Ok(label) = super::ending_rewards::notice_label(&text, we_key) {
                    self.forbid_labels.0[idx] = label;
                }
                if let Ok(label) = super::ending_rewards::notice_label(&text, enemy_key) {
                    self.forbid_labels.1[idx] = label;
                }
            }
        }
    }

    pub(crate) fn enable_trial_casting(
        &mut self,
        assets: &crate::openpal3::asset_manager::AssetManager,
    ) -> Result<()> {
        let data = assets.stats_data();
        let links = assets.combat_effect_links();
        let actors = std::array::from_fn(|slot| self.commands.battle().actor(slot).cloned());
        for source in 5..ACTOR_SLOTS {
            let Some(actor) = &actors[source] else {
                continue;
            };
            let role = data
                .combat_role(actor.role_id.context("Missing enemy role")?)
                .context("Unknown enemy role")?;
            let profile = EnemyAiProfile::from_role(role);
            super::ai::choose_offensive_action(
                &actors,
                source,
                &profile,
                &mut super::CombatRng::new(0),
                [true; ACTOR_SLOTS],
                &data,
            )
            .map_err(|error| anyhow::anyhow!("Unsupported trial AI {}: {error:?}", role.id))?;
            let mut preflight_spells = Vec::new();
            for raw_id in profile.spells.into_iter().filter(|&id| id != 0) {
                let raw_spell = data.magic(raw_id).context("Unknown trial spell")?;
                if !super::ai::is_enemy_ai_selectable_spell(raw_spell, data.game()) {
                    continue;
                }
                if super::ai::is_remapped_enemy_spell(raw_id, data.game()) {
                    preflight_spells.extend(super::ai::ENEMY_7711_REMAPPED_SPELLS);
                } else {
                    preflight_spells.push(raw_id);
                }
            }
            for spell_id in preflight_spells {
                let spell = data.magic(spell_id).context("Unknown trial spell")?;
                let targets = match spell.target_mode {
                    1 => super::magic::SpellTargets::Single(source),
                    2 => super::magic::SpellTargets::Group(std::array::from_fn(|slot| {
                        slot >= 5 && actors[slot].is_some()
                    })),
                    3 => super::magic::SpellTargets::Single(
                        (0..5)
                            .find(|&slot| actors[slot].is_some())
                            .context("Missing trial spell target")?,
                    ),
                    4 => super::magic::SpellTargets::Group(std::array::from_fn(|slot| {
                        slot < 5 && actors[slot].is_some()
                    })),
                    _ => bail!("Unsupported trial spell target mode"),
                };
                self.commands
                    .battle()
                    .validate_enemy_spell(source, &profile, spell_id, targets, &data, false)
                    .map_err(|error| {
                        anyhow::anyhow!("Unsupported trial spell {spell_id}: {error:?}")
                    })?;
                let link = links
                    .get(spell_id)
                    .context("Missing authored trial spell timing")?;
                if !(SpellTiming {
                    first_visual: link.stages[0].start_time,
                    second_visual: link.stages[1].start_time,
                    effect: link.effect_time,
                })
                .valid()
                {
                    bail!("Invalid authored trial spell timing");
                }
                let controller = RoleController::get_role_controller(
                    self.arena.actor(source).context("Missing caster entity")?,
                )
                .context("Missing caster controller")?;
                let animation = enemy_cast_animation(&data, profile.role_id, spell_id)
                    .map_err(|error| anyhow::anyhow!("Unsupported trial cast pose: {error:?}"))?;
                let model = controller.inner::<RoleController>().model_name();
                CastingAnimation::new_for_source(controller, animation, true).map_err(|error| {
                    anyhow::anyhow!(
                        "Cannot preload trial casting: {error:?} ({model}/{animation}, enemy {}, spell {spell_id}, slot {source})",
                        profile.role_id
                    )
                })?;
            }
        }
        if self.commands.battle().party_magic().is_some() {
            self.ui.enable_player_spells(data.clone());
        }
        self.flee_supported = true;
        self.load_flee_labels(assets);
        self.effects = Some(EffectRuntime::for_assets(assets, self.time)?);
        self.trial_casting = Some((data, links));
        Ok(())
    }

    pub(crate) fn set_inventory(
        &mut self,
        inventory: crate::openpal3::states::inventory::InventoryState,
    ) {
        self.ui.set_inventory(inventory);
    }

    pub fn effect_world(&self) -> Option<&EffectWorld> {
        self.effects.as_ref().map(|runtime| &runtime.world)
    }

    #[cfg(not(vita))]
    pub fn active_effect_model_count(&self) -> usize {
        self.effects
            .as_ref()
            .map_or(0, |runtime| runtime.model_entities.len())
    }

    pub fn commands(&self) -> &BattleCommands {
        &self.commands
    }

    pub(super) fn take_victory_party_reversions(&mut self) -> Vec<(usize, &'static str)> {
        let battle = self.commands.battle_mut();
        battle.revert_peach_beast_for_victory();
        battle.take_peach_beast_timeout();
        battle.take_pending_party_transforms()
    }

    #[cfg(test)]
    pub(super) fn commands_mut_for_test(&mut self) -> &mut BattleCommands {
        &mut self.commands
    }

    #[cfg(test)]
    pub(super) fn queue_enemy_spell_for_test(&mut self, source: usize, spell: u32, target: usize) {
        let (data, _) = self.trial_casting.as_ref().unwrap();
        let role = self
            .commands
            .battle()
            .actor(source)
            .unwrap()
            .role_id
            .unwrap();
        let profile = EnemyAiProfile::from_role(data.combat_role(role).unwrap());
        self.queued[source] = Some(
            self.commands
                .queue_enemy_spell(
                    source,
                    &profile,
                    spell,
                    super::magic::SpellTargets::Single(target),
                    data,
                )
                .unwrap(),
        );
    }

    pub fn command_ui(&self) -> &BattleUi {
        &self.ui
    }

    pub fn select_source(&mut self, source: usize) -> bool {
        if source >= 5
            || !self.entry_finished
            || self.blocked.is_some()
            || self.ending.is_some()
            || !self.turns_allowed
            || self.round_limit_reached
            || !self.arena.scene.is_active()
            || !self.actor_idle()[source]
        {
            return false;
        }
        let selected = self.ui.select_source(&self.commands, source);
        self.sync_selection_hold();
        selected && self.ui.selected_source() == Some(source)
    }

    pub fn select_attack_target(&mut self, target: usize) -> bool {
        self.ui.begin_attack(&self.commands) && self.ui.choose_target(&self.commands, target)
    }

    pub fn select_defend(&mut self) -> bool {
        self.ui
            .selected_source()
            .is_some_and(|source| self.guard_supported(source))
            && self.ui.choose_defend()
    }

    pub fn select_spell_target(&mut self, spell: u32, target: usize) -> bool {
        self.trial_casting.is_some()
            && self.ui.open_spells(&self.commands)
            && self.ui.begin_spell(&self.commands, spell)
            && self.ui.choose_target(&self.commands, target)
    }

    fn guard_supported(&self, source: usize) -> bool {
        self.arena.actor(source).is_some_and(|entity| {
            GuardPresentation::preflight(self.commands.battle(), source, &entity).is_ok()
        })
    }

    pub fn cancel_guard(&mut self, source: usize) -> Result<()> {
        self.guards
            .get_mut(source)
            .and_then(Option::as_mut)
            .context("Missing owned guard group")?
            .cancel();
        Ok(())
    }

    pub fn cancel_selection(&mut self) {
        self.ui.cancel();
        self.sync_selection_hold();
        self.sync_selected_actor_highlights([false; ACTOR_SLOTS]);
    }

    #[cfg(test)]
    pub(crate) fn selected_actor_highlights(&self) -> [bool; ACTOR_SLOTS] {
        self.selected_actor_highlights
    }

    /// Native `CBStageRole::Render` target-selection highlight pulse:
    /// `PAL3unpacked.exe` `0x50a0d9..0x50a100` (`0x56ffb4`/`0x56ffb0`/`0x56ffac`)
    /// and `PAL3Aunpacked.exe` (`0x15daf0`/`0x15daec`/`0x15dae8`).
    pub(crate) fn selection_highlight_pulse(elapsed: f32) -> f32 {
        (elapsed * 7.8_f32).sin() * 0.35 + 0.65
    }

    fn sync_selected_actor_highlights(&mut self, selected: [bool; ACTOR_SLOTS]) {
        let pulse = Self::selection_highlight_pulse(self.time);
        for slot in 0..ACTOR_SLOTS {
            if selected[slot] {
                if let Some(entity) = self.arena.actor(slot)
                    && let Some(controller) = RoleController::get_role_controller(entity)
                {
                    let _ = controller
                        .inner::<RoleController>()
                        .set_model_tint(Some([pulse, pulse, pulse]));
                }
                let role = self
                    .commands
                    .battle()
                    .actor(slot)
                    .and_then(|actor| actor.role_id);
                let active = self
                    .arena
                    .label_anchor(slot, role)
                    .map(|anchor| (anchor, self.time));
                self.arena.set_target_pointer(slot, active);
            } else {
                if self.selected_actor_highlights[slot]
                    && let Some(entity) = self.arena.actor(slot)
                    && let Some(controller) = RoleController::get_role_controller(entity)
                {
                    let _ = controller.inner::<RoleController>().set_model_tint(None);
                }
                self.arena.set_target_pointer(slot, None);
            }
        }
        self.selected_actor_highlights = selected;
    }

    fn sync_selection_hold(&mut self) {
        if !self
            .commands
            .set_selection_source(self.ui.native_selected_source())
        {
            self.ui.cancel();
            self.commands.set_selection_source(None);
        }
        let lineup_open = self.ui.is_selecting_lineup();
        if lineup_open != self.lineup_window_open {
            self.lineup_window_open = lineup_open;
            self.party_lineup_pulse = Some(if lineup_open {
                FiveLineupPulse::fade_in(FiveLineupPulse::LINEUP_FADE_DURATION)
            } else {
                FiveLineupPulse::fade_out(FiveLineupPulse::LINEUP_FADE_DURATION)
            });
        }
        self.sync_five_lineup_alphas();
    }

    fn advance_five_lineup_pulses(&mut self, delta: f32) {
        if let Some(pulse) = &mut self.party_lineup_pulse
            && !pulse.advance(delta)
        {
            self.party_lineup_pulse = None;
        }
        if let Some(pulse) = &mut self.enemy_lineup_pulse
            && !pulse.advance(delta)
        {
            self.enemy_lineup_pulse = None;
        }
        self.sync_five_lineup_alphas();
    }

    fn sync_five_lineup_alphas(&self) {
        let base_party = if self.lineup_window_open {
            if self.party_lineup_pulse.is_some() {
                0
            } else {
                255
            }
        } else if self.ui.native_selected_source().is_some() {
            super::arena::FIVE_LINEUP_STAGE_ALPHA
        } else {
            0
        };
        let party_alpha = self
            .party_lineup_pulse
            .map_or(0, |pulse| pulse.alpha())
            .max(base_party);
        let enemy_alpha = self.enemy_lineup_pulse.map_or(0, |pulse| pulse.alpha());
        self.arena.set_five_lineup_alpha(party_alpha);
        self.arena.set_enemy_five_lineup_alpha(enemy_alpha);
    }

    pub(crate) fn set_ui_skin(
        &mut self,
        skin: std::rc::Rc<super::ui_skin::BattleUiSkin>,
        models: &[String; ACTOR_SLOTS],
    ) -> Result<()> {
        self.ui.set_skin(skin, &self.commands, models)?;
        self.sync_selection_hold();
        Ok(())
    }

    #[cfg(not(test))]
    pub fn draw_ui(&mut self, ui: &UiManager, names: &[String; ACTOR_SLOTS]) {
        self.draw_controls(ui, names, true);
    }

    #[cfg(test)]
    pub fn draw_ui<const N: usize>(&mut self, ui: &UiManager, names: &[String; N]) {
        let names = std::array::from_fn(|slot| names.get(slot).cloned().unwrap_or_default());
        self.draw_controls(ui, &names, true);
    }

    pub fn play_ui_audio(
        &mut self,
        state: &mut crate::openpal3::states::global_state::GlobalState,
    ) -> std::io::Result<()> {
        for cue in self.ui.take_audio() {
            cue.play(state)?;
        }
        Ok(())
    }

    pub fn effect_time_scale(&self) -> f32 {
        self.effects
            .as_ref()
            .map_or(1.0, |runtime| runtime.world.time_scale())
    }

    pub fn take_effect_bink_cues(&mut self) -> Vec<super::bink_playback::BinkCue> {
        self.effects
            .as_mut()
            .map_or_else(Vec::new, |runtime| runtime.world.take_bink_cues())
    }

    #[cfg(not(vita))]
    pub fn submit_effect_quads(
        &mut self,
        rendering_engine: &mut dyn radiance::rendering::RenderingEngine,
    ) -> Result<usize> {
        let Some(runtime) = self.effects.as_mut() else {
            return Ok(0);
        };
        let camera = self.arena.scene.camera();
        runtime.submit_scene_quads(rendering_engine, &camera)
    }

    pub(crate) fn draw_trial_ui(&mut self, ui: &UiManager, names: &[String; ACTOR_SLOTS]) {
        if self.trial_casting.is_some() && self.ui.skin().is_none() {
            ui.with_immediate_window(
                "PAL3 spell trial",
                ImmediateWindowOptions {
                    auto_resize: true,
                    ..Default::default()
                },
                |imm| {
                    imm.text("Experimental spell presentation");
                    imm.text("Spell audio is active; GPU VFX and tint are not rendered.");
                    for (slot, name) in names.iter().enumerate() {
                        if let Some(actor) = self.commands.battle().actor(slot) {
                            for (index, poison) in ["wind", "thunder", "water", "fire", "earth"]
                                .into_iter()
                                .enumerate()
                            {
                                if actor.poison.active[index] {
                                    imm.text(format!("{name}: {poison} poison"));
                                }
                            }
                        }
                    }
                },
            );
        }
        self.draw_controls(ui, names, true);
    }

    fn draw_controls(&mut self, ui: &UiManager, names: &[String; ACTOR_SLOTS], allow_defend: bool) {
        if !self.entry_finished || self.blocked.is_some() || !self.arena.scene.is_active() {
            self.cancel_selection();
            return;
        }
        if self.ending.is_some() {
            self.cancel_selection();
            self.ui.clear_speech_bubble();
            self.ui.draw_feedbacks(ui, &self.feedback_draws, None);
            self.ui.draw_imbibe_orbs(ui, None);
            if let (Some(ending), Some(overlays)) = (&self.ending, &mut self.ending_ui) {
                let result = overlays.draw(ui, ending.victory_presentation());
                let _ = self.guard_result(result);
            }
            return;
        }
        if !self.turns_allowed || self.round_limit_reached {
            self.cancel_selection();
            return;
        }
        let guard_supported = allow_defend
            && self
                .ui
                .selected_source()
                .is_some_and(|source| self.guard_supported(source));
        self.ui.set_flee_supported(self.flee_supported);
        let scene_hits = self.ui.selecting_scene_target().then(|| {
            let input = ui.frame_input();
            self.arena
                .target_hits(input.viewport.size, [input.pointer.x, input.pointer.y])
        });
        let (source_cancelled, mut hud_inspection) = self.ui.draw_with_hud_inspection(
            ui,
            &self.commands,
            names,
            self.selector_actor_idle(),
            guard_supported,
            scene_hits,
        );
        let selected_source = self.ui.selected_source();
        if selected_source != self.last_selected_source {
            self.last_selected_source = selected_source;
            if let Some(source) = selected_source {
                self.try_show_combat_dialog(source);
            }
        }
        // Native `0x4fd570..0x4fd5ab`: rotate idle source actor toward hovered
        // single target via `Role::FaceTo` (`0x50a2b0`).
        let actor_idle = self.selector_actor_idle();
        if let Some((source, target)) = self.ui.single_target_face_pair(&self.commands)
            && actor_idle[source]
            && let (Some(source_entity), Some(target_entity)) =
                (self.arena.actor(source), self.arena.actor(target))
        {
            let source_pos = source_entity.transform().borrow().position();
            let target_pos = target_entity.transform().borrow().position();
            let diff = radiance::math::Vec3::sub(
                &super::movement::reflected(target_pos),
                &super::movement::reflected(source_pos),
            );
            if super::movement::length(diff) >= f64::from(0.005f32) {
                apply_heading(
                    &mut source_entity.transform().borrow_mut(),
                    super::movement::heading(super::movement::normalize(diff)),
                );
            }
        }
        let [display_w, display_h] = ui.frame_input().viewport.size;
        if display_w.is_finite() && display_h.is_finite() && display_w >= 1. && display_h >= 1. {
            self.feedback_viewport = [display_w as u32, display_h as u32];
        }
        self.ui.draw_spell_names(
            ui,
            self.trial_casting.as_ref().map(|(data, _)| data.as_ref()),
            hud_inspection.as_mut(),
        );
        self.ui.draw_speech_bubble(ui, hud_inspection.as_mut());
        self.ui
            .draw_feedbacks(ui, &self.feedback_draws, hud_inspection.as_mut());
        self.ui.draw_imbibe_orbs(ui, hud_inspection.as_mut());
        self.sync_selection_hold();
        if source_cancelled {
            self.commands.set_paused(
                self.round_limit_reached
                    || self.combined_layout.is_some()
                    || self.wheel_transform_group.is_some(),
            );
        }
        self.sync_selected_actor_highlights(self.ui.selected_scene_actors(&self.commands));
        for (slot, selected) in self
            .ui
            .selected_scene_labels(&self.commands)
            .into_iter()
            .enumerate()
        {
            if !selected {
                continue;
            }
            let is_pal3a = self.commands.battle().game() == crate::GameType::PAL3A;
            let role = (!is_pal3a)
                .then(|| {
                    self.commands
                        .battle()
                        .actor(slot)
                        .and_then(|actor| actor.role_id)
                })
                .flatten();
            if let Some(anchor) = self.arena.label_anchor(slot, role) {
                self.ui.draw_scene_label(
                    ui,
                    &self.commands,
                    &self.arena.scene.camera(),
                    slot,
                    anchor,
                    hud_inspection.as_mut(),
                );
            }
        }
        if let Some(inspection) = hud_inspection {
            ui.draw_passive_inspector(&inspection.finish());
        }
    }

    pub fn set_turns_allowed(&mut self, allowed: bool) {
        self.turns_allowed = allowed;
    }

    pub fn set_max_rounds(&mut self, max_rounds: i32) {
        self.commands.set_max_rounds(max_rounds);
        self.round_limit_reached = false;
    }

    fn actor_idle(&self) -> [bool; ACTOR_SLOTS] {
        std::array::from_fn(|slot| {
            if self.lineup_in_motion(slot) || self.actor_playback(slot).is_err() {
                return false;
            }
            if let Some(cast) = &self.casts[slot] {
                return cast.actor_idle();
            }
            if let Some(guard) = &self.guards[slot] {
                return guard.actor_idle();
            }
            if self.action_poses[slot]
                .as_ref()
                .is_some_and(|pose| pose.animation.is_some())
            {
                return false;
            }
            self.melees[slot].as_ref().map_or_else(
                || self.actor_tasks[slot].is_idle(),
                MeleePresentation::actor_idle,
            )
        })
    }

    fn selector_actor_idle(&self) -> [bool; ACTOR_SLOTS] {
        let mut idle = self.actor_idle();
        // Retain an existing selector through owned damage tasks, not new-source acquisition.
        if let Some(source) = self.ui.selected_source() {
            if self.has_valid_unowned_reaction(source)
                || (self.ui.is_selecting_lineup() && self.lineup_in_motion(source))
            {
                idle[source] = true;
            }
        }
        idle
    }

    fn has_valid_unowned_reaction(&self, source: usize) -> bool {
        self.reaction_playback[source].is_some()
            && self.actor_tasks[source].owner().is_none()
            && self.actor_tasks[source]
                .tasks()
                .iter()
                .all(|task| matches!(task.payload, Phase::Reaction(_)))
            && self.validate_reaction_playback(source).is_ok()
    }

    fn lineup_in_motion(&self, slot: usize) -> bool {
        self.lineup_moves.get(slot).is_some_and(Option::is_some)
    }

    pub fn entry_finished(&self) -> bool {
        self.entry_finished
    }

    pub fn time(&self) -> f32 {
        self.time
    }

    pub fn blocked(&self) -> Option<&str> {
        self.blocked.as_deref()
    }

    pub fn ending(&self) -> Option<&BattleEndingHost> {
        self.ending.as_ref()
    }

    pub fn ending_terminal_signals(&self) -> Option<TerminalSignals> {
        if self.blocked.is_some() || !self.arena.scene.is_active() {
            return None;
        }
        self.ending.as_ref().map(|ending| {
            let mut signals = ending.terminal_signals(self.commands.rounds());
            signals.active_presentations +=
                self.melees.iter().filter(|melee| melee.is_some()).count() as i32
                    + self.guards.iter().filter(|guard| guard.is_some()).count() as i32
                    + self.casts.iter().filter(|cast| cast.is_some()).count() as i32
                    + (0..ACTOR_SLOTS)
                        .filter(|&slot| {
                            !self.actor_tasks[slot].is_idle() || self.idle_reactions[slot].is_some()
                        })
                        .count() as i32;
            signals.active_presentations += self
                .victory_opacity
                .iter()
                .flatten()
                .flatten()
                .filter(|restore| restore.active())
                .count() as i32;
            signals
        })
    }

    /// The native terminal selector supplies the phase, not a caller-chosen
    /// victory. Verified post-attack party returns, enemy reactions, and active
    /// party guard presentations (cancelled by victory 0x4f8af0 -> 0x4fcd50)
    /// may overlap victory; other physical/casting ownership and defeat-side
    /// in-flight group19 ownership must drain first.
    pub fn begin_ending(
        &mut self,
        assets: &crate::openpal3::asset_manager::AssetManager,
        terminal: &BattleTerminal,
        report: Option<&SettlementReport>,
        music: EndingMusicState,
    ) -> Result<()> {
        let pending_returns = self.pending_returns();
        let active_party_guards: [Option<ActionId>; 5] =
            std::array::from_fn(|slot| self.guards[slot].as_ref().map(GuardPresentation::id));
        let pending_guards: [bool; 5] = active_party_guards.map(|id| id.is_some());
        let pending_handoffs: [bool; 5] =
            std::array::from_fn(|slot| pending_returns[slot] || pending_guards[slot]);
        let unsupported_pending =
            self.has_pending_presentations()
                && (terminal.phase() != TerminalPhase::Victory
                    || self.queued.iter().any(Option::is_some)
                    || self.guards[5..].iter().any(Option::is_some)
                    || self.casts.iter().any(Option::is_some)
                    || self.melees.iter().enumerate().any(|(slot, melee)| {
                        melee.is_some() && (slot >= 5 || !pending_returns[slot])
                    })
                    || (0..5).any(|slot| {
                        !self.actor_tasks[slot].is_idle() || self.idle_reactions[slot].is_some()
                    }));
        let unowned_defends = if terminal.phase() == TerminalPhase::Victory {
            self.commands
                .has_unowned_defend_presentations(&active_party_guards)
        } else {
            self.commands.has_pending_defend_presentations()
        };
        if !self.entry_finished
            || self.blocked.is_some()
            || unowned_defends
            || unsupported_pending
            || self.ending.is_some()
            || !self.arena.scene.is_active()
            || terminal.outcome().is_some()
        {
            bail!("Physical arena is not ready for ending ownership");
        }
        for slot in 0..ACTOR_SLOTS {
            self.validate_guard_idle(slot)?;
            self.validate_preparation_idle(slot)?;
            if let Some(guard) = &self.guards[slot] {
                guard.validate_for_ending(&self.commands)?;
            }
        }
        let ending = match (terminal.phase(), report) {
            (TerminalPhase::Victory, Some(report)) => BattleEndingHost::new_victory_with_handoffs(
                assets,
                &self.arena,
                self.commands.battle(),
                report,
                self.time,
                music,
                pending_handoffs,
                std::array::from_fn(|slot| {
                    !pending_guards[slot]
                        && self.guard_idle_playback[slot].is_some()
                        && self
                            .commands
                            .battle()
                            .actor(slot)
                            .is_some_and(|a| a.vitals.defending)
                }),
            )?,
            (TerminalPhase::Defeat, None) => {
                BattleEndingHost::new_defeat(assets, &self.arena, self.time, music)?
            }
            _ => bail!("Unsupported or unstaged terminal ending"),
        };
        if terminal.phase() == TerminalPhase::Victory {
            self.prepare_victory_cleanup()?;
            for guard in self.guards[..5].iter_mut().flatten() {
                guard.cancel();
            }
        } else {
            self.restore_defeat_opacity()?;
        }
        self.ending = Some(ending);
        self.ending_ui = self.ui.skin().map(|skin| skin.result_overlays());
        self.preparation_idle_playback = [None; ACTOR_SLOTS];
        if terminal.phase() == TerminalPhase::Victory {
            self.guard_idle_playback = [None; ACTOR_SLOTS];
        }
        self.cancel_selection();
        self.commands.set_active(false);
        self.commands.set_running(false);
        Ok(())
    }

    /// Separate UI update phase; neither call advances the ending-group clock.
    pub fn advance_ending_rows_to(&mut self, now: f32) -> Result<Option<ExpRowsStep>> {
        let valid = self.blocked.is_none() && self.arena.scene.is_active();
        let result = self
            .ending
            .as_mut()
            .context("No ending UI owner")?
            .advance_rows_to(now, valid);
        self.guard_result(result)
    }

    pub fn advance_ending_gauges(&mut self, delta: f32) -> Result<()> {
        let valid = self.blocked.is_none() && self.arena.scene.is_active();
        let result = self
            .ending
            .as_mut()
            .context("No ending UI owner")?
            .advance_gauges(delta, valid);
        self.guard_result(result)
    }

    pub fn has_pending_presentations(&self) -> bool {
        self.combined_layout.is_some()
            || self.wheel_transform_group.is_some()
            || self.queued.iter().any(Option::is_some)
            || self.melees.iter().any(Option::is_some)
            || self.guards.iter().any(Option::is_some)
            || self.casts.iter().any(Option::is_some)
            || self
                .action_poses
                .iter()
                .any(|pose| pose.as_ref().is_some_and(|pose| pose.animation.is_some()))
            || self.actor_tasks.iter().any(|tasks| !tasks.is_idle())
            || self.idle_reactions.iter().any(Option::is_some)
            || self.enemy_escapes.iter().any(Option::is_some)
            || self.lineup_moves.iter().any(Option::is_some)
    }

    /// Native 0x4f7910 does not wait for enemy group14. The basic trial
    /// freezes the scene at settlement capture; native ending admission is separate.
    fn trial_terminal_blocked(&self) -> bool {
        !self.entry_finished
            || self.combined_layout.is_some()
            || self.wheel_transform_group.is_some()
            || self.queued.iter().flatten().any(|&id| {
                !self
                    .commands
                    .spell_action(id)
                    .is_ok_and(|(source, _)| source >= 5)
            })
            || self.melees.iter().any(Option::is_some)
            || self.guards.iter().any(Option::is_some)
            || self.casts[..5].iter().any(Option::is_some)
            || self.action_poses[..5]
                .iter()
                .any(|pose| pose.as_ref().is_some_and(|pose| pose.animation.is_some()))
            || self.actor_tasks.iter().any(|tasks| !tasks.is_idle())
            || self.idle_reactions.iter().any(Option::is_some)
            || self.enemy_escapes.iter().any(Option::is_some)
    }

    fn pending_ending_handoffs(&self) -> [bool; 5] {
        let returns = self.pending_returns();
        std::array::from_fn(|slot| returns[slot] || self.guards[slot].is_some())
    }

    fn pending_returns(&self) -> [bool; 5] {
        std::array::from_fn(|slot| {
            self.melees[slot]
                .as_ref()
                .and_then(|melee| melee.victory_return_slot(&self.commands))
                == Some(slot)
        })
    }

    /// Admission is capability-gated, not an AI fallback or guessed idle signal.
    pub fn queue_attack(&mut self, source: usize, target: usize) -> Result<ActionId> {
        self.queue_attack_command(source, target)
            .map_err(|error| anyhow::anyhow!("Cannot queue physical presentation: {error:?}"))
    }

    fn queue_attack_command(
        &mut self,
        source: usize,
        target: usize,
    ) -> Result<ActionId, CommandError> {
        if !self.entry_finished
            || self.blocked.is_some()
            || !self.turns_allowed
            || self.round_limit_reached
            || !self.arena.scene.is_active()
            || source >= ACTOR_SLOTS
            || self.lineup_in_motion(source)
            || self.queued[source].is_some()
            || self.melees[source].is_some()
            || self.guards[source].is_some()
            || self.casts[source].is_some()
            || self.ending.is_some()
        {
            return Err(CommandError::NotReady);
        }
        let id = self
            .commands
            .queue_attack_with_markers(source, target, AttackMarkers::NATIVE)?;
        self.queued[source] = Some(id);
        Ok(id)
    }

    fn queue_defend_command(&mut self, source: usize) -> Result<ActionId, CommandError> {
        if source >= 5
            || self.lineup_in_motion(source)
            || !self.entry_finished
            || self.blocked.is_some()
            || self.ending.is_some()
            || !self.turns_allowed
            || self.round_limit_reached
            || !self.arena.scene.is_active()
            || self.queued[source].is_some()
            || self.melees[source].is_some()
            || self.guards[source].is_some()
            || self.casts[source].is_some()
        {
            return Err(CommandError::NotReady);
        }
        if !self.guard_supported(source) {
            return Err(CommandError::UnsupportedPresentation);
        }
        let id = self.commands.queue_defend(source)?;
        self.queued[source] = Some(id);
        Ok(id)
    }

    fn queue_flee_command(&mut self, source: usize) -> Result<ActionId, CommandError> {
        if source >= 5
            || self.lineup_in_motion(source)
            || !self.flee_supported
            || !self.entry_finished
            || self.blocked.is_some()
            || self.ending.is_some()
            || !self.turns_allowed
            || self.round_limit_reached
            || !self.arena.scene.is_active()
            || self.queued[source].is_some()
            || self.melees[source].is_some()
            || self.guards[source].is_some()
            || self.casts[source].is_some()
        {
            return Err(CommandError::NotReady);
        }
        let id = self.commands.queue_flee(source)?;
        self.queued[source] = Some(id);
        Ok(id)
    }

    fn queue_player_item_command(
        &mut self,
        source: usize,
        item: u32,
        targets: super::magic::SpellTargets,
    ) -> Result<ActionId, CommandError> {
        if source >= 5
            || self.lineup_in_motion(source)
            || !self.entry_finished
            || self.blocked.is_some()
            || self.ending.is_some()
            || !self.turns_allowed
            || self.round_limit_reached
            || !self.arena.scene.is_active()
            || self.queued[source].is_some()
            || self.melees[source].is_some()
            || self.guards[source].is_some()
            || self.casts[source].is_some()
        {
            return Err(CommandError::NotReady);
        }
        let (Some(inventory), Some(data)) = (self.ui.inventory_ref(), self.ui.spell_data_ref())
        else {
            return Err(CommandError::UnsupportedPresentation);
        };
        let id = self
            .commands
            .queue_player_item(source, item, targets, inventory, data)?;
        self.queued[source] = Some(id);
        Ok(id)
    }

    fn queue_player_skill_command(
        &mut self,
        source: usize,
        skill: u32,
        targets: super::magic::SpellTargets,
    ) -> Result<ActionId, CommandError> {
        if source >= 5
            || self.lineup_in_motion(source)
            || !self.entry_finished
            || self.blocked.is_some()
            || self.ending.is_some()
            || !self.turns_allowed
            || self.round_limit_reached
            || !self.arena.scene.is_active()
            || self.queued[source].is_some()
            || self.melees[source].is_some()
            || self.guards[source].is_some()
            || self.casts[source].is_some()
        {
            return Err(CommandError::NotReady);
        }
        let Some(data) = self.ui.spell_data_ref() else {
            return Err(CommandError::UnsupportedPresentation);
        };
        let inventory = self.ui.inventory_ref();
        let id = self
            .commands
            .queue_player_skill(source, skill, targets, inventory, data)?;
        self.queued[source] = Some(id);
        Ok(id)
    }

    fn queue_magic_sword_command(&mut self, source: usize) -> Result<ActionId, CommandError> {
        if source != 0
            || self.lineup_in_motion(source)
            || !self.entry_finished
            || self.blocked.is_some()
            || self.ending.is_some()
            || !self.turns_allowed
            || self.round_limit_reached
            || !self.arena.scene.is_active()
            || self.queued[source].is_some()
            || self.melees[source].is_some()
            || self.guards[source].is_some()
            || self.casts[source].is_some()
        {
            return Err(CommandError::NotReady);
        }
        let Some(data) = self.ui.spell_data_ref() else {
            return Err(CommandError::UnsupportedPresentation);
        };
        let id = self.commands.queue_magic_sword(source, data)?;
        self.queued[source] = Some(id);
        Ok(id)
    }

    fn queue_player_spell_command(
        &mut self,
        source: usize,
        spell: u32,
        targets: super::magic::SpellTargets,
    ) -> Result<ActionId, CommandError> {
        if source >= 5
            || self.lineup_in_motion(source)
            || !self.entry_finished
            || self.blocked.is_some()
            || self.ending.is_some()
            || !self.turns_allowed
            || self.round_limit_reached
            || !self.arena.scene.is_active()
            || (!self.actor_idle()[source] && !self.has_valid_unowned_reaction(source))
            || self.queued[source].is_some()
            || self.melees[source].is_some()
            || self.guards[source].is_some()
            || self.casts[source].is_some()
        {
            return Err(CommandError::NotReady);
        }
        let (data, links) = self
            .trial_casting
            .as_ref()
            .ok_or(CommandError::UnsupportedPresentation)?;
        BattleUi::validate_spell_packet(&self.commands, source, spell, targets, data)?;
        let link = links
            .get(spell)
            .ok_or(CommandError::UnsupportedPresentation)?;
        if !(SpellTiming {
            first_visual: link.stages[0].start_time,
            second_visual: link.stages[1].start_time,
            effect: link.effect_time,
        })
        .valid()
        {
            return Err(CommandError::UnsupportedPresentation);
        }
        let controller = self
            .arena
            .actor(source)
            .and_then(RoleController::get_role_controller)
            .ok_or(CommandError::UnsupportedPresentation)?;
        let clips = self.commands.battle().action_clips();
        if !controller
            .inner::<RoleController>()
            .prepare_anim(clips.magic_wait)
        {
            return Err(CommandError::UnsupportedPresentation);
        }
        CastingAnimation::new(controller, clips.magic)
            .map_err(|_| CommandError::UnsupportedPresentation)?;
        let id = self
            .commands
            .queue_player_spell_packet(source, spell, targets, data)?;
        self.queued[source] = Some(id);
        Ok(id)
    }

    /// Caller-driven native noncasting decision; no autonomous retry or fallback.
    pub fn queue_enemy_physical(
        &mut self,
        source: usize,
        data: &crate::openpal3::loaders::stats::StatsData,
    ) -> Result<Option<ActionId>> {
        if source < 5
            || source >= ACTOR_SLOTS
            || !self.entry_finished
            || self.blocked.is_some()
            || self.ending.is_some()
            || !self.turns_allowed
            || self.round_limit_reached
            || self.ui.is_open()
            || !self.arena.scene.is_active()
            || self.queued[source].is_some()
            || self.melees[source].is_some()
            || self.guards[source].is_some()
            || !self.actor_idle()[source]
        {
            bail!("Physical AI actor is not ready");
        }
        let role_id = self
            .commands
            .battle()
            .actor(source)
            .and_then(|actor| actor.role_id)
            .context("Missing physical AI role")?;
        let profile = EnemyAiProfile::from_role(
            data.combat_role(role_id)
                .context("Missing physical AI profile")?,
        );
        let mut at_rest = [false; ACTOR_SLOTS];
        for (slot, rest) in at_rest.iter_mut().enumerate() {
            if self.commands.battle().actor(slot).is_some() {
                *rest = self.arena.actor_at_rest(slot)?;
            }
        }
        let id = self
            .commands
            .queue_enemy_physical_with_markers(
                source,
                &profile,
                at_rest,
                Some(AttackMarkers::NATIVE),
            )
            .map_err(|error| anyhow::anyhow!("Cannot queue physical AI: {error:?}"))?;
        self.queued[source] = id;
        Ok(id)
    }

    fn queue_ready_trial_enemies(&mut self) -> Result<()> {
        if !self.entry_finished
            || self.wheel_transform_group.is_some()
            || !self.turns_allowed
            || self.round_limit_reached
            || self.ui.is_open()
        {
            return Ok(());
        }
        let Some((data, _)) = self.trial_casting.as_ref() else {
            return Ok(());
        };
        let ready: Vec<_> = self
            .commands
            .ready_actors()
            .filter(|&slot| slot >= 5)
            .collect();
        for source in ready {
            if self.actor_idle()[source]
                && self.queued[source].is_none()
                && self.melees[source].is_none()
                && self.guards[source].is_none()
                && self.casts[source].is_none()
                && self.arena.actor_at_rest(source)?
            {
                let role = self
                    .commands
                    .battle()
                    .actor(source)
                    .unwrap()
                    .role_id
                    .unwrap();
                let profile = EnemyAiProfile::from_role(data.combat_role(role).unwrap());
                let at_rest = self.at_rest()?;
                self.queued[source] = self
                    .commands
                    .queue_enemy_offensive_with_markers(
                        source,
                        &profile,
                        at_rest,
                        data,
                        Some(AttackMarkers::NATIVE),
                    )
                    .map_err(|error| {
                        anyhow::anyhow!("Cannot queue trial offensive AI: {error:?}")
                    })?;
            }
        }
        Ok(())
    }

    fn at_rest(&self) -> Result<[bool; ACTOR_SLOTS]> {
        let mut at_rest = [false; ACTOR_SLOTS];
        for (slot, rest) in at_rest.iter_mut().enumerate() {
            if self.commands.battle().actor(slot).is_some() {
                *rest = self.arena.actor_at_rest(slot)?;
            }
        }
        Ok(at_rest)
    }

    /// Called once before the owner ticks the arena scene with the same clock.
    /// Never tick the scene here: doing so would advance rendered markers twice.
    pub fn advance(&mut self, delta_sec: f64) -> Result<PresentationHostStep> {
        self.advance_with_ending_input(delta_sec, EndingUiInput::default(), true)
    }

    pub fn advance_with_ending_input(
        &mut self,
        delta_sec: f64,
        input: EndingUiInput,
        manage_music: bool,
    ) -> Result<PresentationHostStep> {
        self.advance_with_terminal(delta_sec, input, manage_music, None)
    }

    pub(super) fn advance_trial(
        &mut self,
        delta_sec: f64,
        terminal: &mut BattleTerminal,
    ) -> Result<PresentationHostStep> {
        self.advance_with_terminal(delta_sec, EndingUiInput::default(), true, Some(terminal))
    }

    fn advance_with_terminal(
        &mut self,
        delta_sec: f64,
        input: EndingUiInput,
        manage_music: bool,
        terminal: Option<&mut BattleTerminal>,
    ) -> Result<PresentationHostStep> {
        if !delta_sec.is_finite() || delta_sec < 0. {
            bail!("Invalid physical presentation delta");
        }
        let now = (f64::from(self.time) + delta_sec) as f32;
        if !now.is_finite() {
            bail!("Invalid physical presentation clock");
        }
        let update_party = self.entry_finished && self.ending.is_none();
        let result = self.advance_frame(now, delta_sec, input, manage_music, terminal);
        let mut report = self.guard_result(result)?;
        if self.entry_finished && self.ending.is_none() {
            let delta = if update_party { delta_sec as f32 } else { 0. };
            let result = self.ui.advance_party(&self.commands, delta, now);
            self.guard_result(result)?;
        }
        report.cleanup_audio = std::mem::take(&mut self.pending_cleanup_audio);
        report
            .effect_audio
            .extend(self.commands.battle_mut().take_packet_audio());
        report.boss_transforms = self.commands.battle_mut().take_pending_boss_transforms();
        report.summoned_enemies = self.commands.battle_mut().take_pending_summons();
        report.party_transforms = self.commands.battle_mut().take_pending_party_transforms();
        report.peach_beast_timeout = self.commands.battle_mut().take_peach_beast_timeout()
            && report.party_transforms.contains(&(2, "103"));
        report.role_7412_zero_hp_events =
            self.commands.battle_mut().take_role_7412_zero_hp_events();
        report.low_cash_transactions = self.commands.battle_mut().take_low_cash_transactions();
        if self.commands.battle().game() == crate::GameType::PAL3A
            && report.party_transforms.contains(&(2, "106"))
        {
            // PAL3A 0x4e4652 registers the party ground-array pulse on skill 4308 activation.
            self.party_lineup_pulse = Some(FiveLineupPulse::show(2.0));
        }
        #[cfg(not(vita))]
        if self.commands.battle().game() == crate::GameType::PAL3A
            && report.party_transforms.contains(&(2, "103"))
        {
            let result = self.start_wang_pengxu_revert_visual();
            self.guard_result(result)?;
        }
        let imbibe_events = self.commands.battle_mut().take_pending_imbibe_events();
        if !imbibe_events.is_empty() {
            let camera = self.arena.scene.camera();
            for (slot, elements) in imbibe_events {
                let start = self
                    .arena
                    .actor(slot)
                    .map(|actor| {
                        let pos = actor.transform().borrow().position();
                        let ndc = project_world_to_ndc(&camera, [pos.x, pos.y + 80.0, pos.z]);
                        if ndc[0].is_finite() && ndc[1].is_finite() {
                            [
                                ((ndc[0] + 1.0) * 0.5 * 800.0).clamp(0.0, 800.0 - 32.0),
                                ((1.0 - ndc[1]) * 0.5 * 600.0).clamp(0.0, 600.0 - 32.0),
                            ]
                        } else {
                            [400.0, 300.0]
                        }
                    })
                    .unwrap_or([400.0, 300.0]);
                self.ui.spawn_imbibe_orbs(start, elements);
            }
        }
        self.ui.update_imbibe_orbs(delta_sec as f32);
        self.arena.sync_actor_shadows(self.commands.battle());
        Ok(report)
    }

    #[cfg(not(vita))]
    fn start_wang_pengxu_revert_visual(&mut self) -> Result<()> {
        let Some(effects) = &mut self.effects else {
            return Ok(());
        };
        let actor = self
            .arena
            .actor(2)
            .context("Missing reverting Wang Pengxu")?;
        let pos = actor.transform().borrow().position();
        // PAL3A 0x4e4868 uses the beast's current XYZ. Keep the existing pose/model timing.
        effects.spawn_effect_without_actor_actions(605, [-pos.x, pos.y, -pos.z])
    }

    fn guard_result<T>(&mut self, result: Result<T>) -> Result<T> {
        if let Err(error) = &result {
            self.blocked = Some(error.to_string());
            self.commands.set_active(false);
            self.commands.set_running(false);
            self.cancel_selection();
        }
        result
    }

    fn advance_frame(
        &mut self,
        now: f32,
        delta_sec: f64,
        input: EndingUiInput,
        manage_music: bool,
        terminal: Option<&mut BattleTerminal>,
    ) -> Result<PresentationHostStep> {
        if let Some(reason) = &self.blocked {
            bail!("Physical presentation host blocked: {reason}");
        }
        if !self.arena.scene.is_active() {
            bail!("Physical presentation arena is inactive");
        }
        self.validate_frame_owners()?;
        self.time = now;
        self.advance_five_lineup_pulses(delta_sec as f32);
        let mut report = PresentationHostStep::default();
        if self.ending.is_some() {
            return self.advance_ending_frame(now, delta_sec, input, manage_music, report);
        }
        if !self.entry_finished {
            return self.advance_entry_frame(now, report);
        }
        self.poll_wheel_transform();
        let mut items = self
            .commands
            .advance_before_player_manager_items(now)
            .map_err(|error| anyhow::anyhow!("Cannot advance early battle commands: {error:?}"))?;
        self.ui.begin_command_frame();
        if !self.turns_allowed || self.round_limit_reached {
            self.cancel_selection();
        } else if !self.wheel_transform_pending && self.wheel_transform_group.is_none() {
            self.ui
                .select_ready_source(&self.commands, self.actor_idle());
        }
        if self.ui.native_selected_source().is_some() {
            self.ui
                .cancel_unavailable_source(&self.commands, self.selector_actor_idle());
            self.sync_selection_hold();
        }
        self.dispatch_pending_ui_command(&mut report)?;
        self.dispatch_ready_ai_turns();
        self.sync_selection_hold();
        self.commands.set_paused(
            self.ui.is_open()
                || self.round_limit_reached
                || self.combined_layout.is_some()
                || self.wheel_transform_group.is_some(),
        );
        items.extend(
            self.commands
                .expire_defends_for_mode(self.turns_allowed)
                .into_iter()
                .map(RootScanItem::Event),
        );
        items.extend(
            self.commands
                .advance_after_player_manager_items(now)
                .map_err(|error| anyhow::anyhow!("Cannot advance battle clock: {error:?}"))?,
        );
        let mut expired_guards = vec![];
        for item in items {
            let event = match item {
                RootScanItem::Completed(id) => {
                    self.retire_command_group(id);
                    continue;
                }
                RootScanItem::Event(event) => event,
            };
            self.dispatch_command_event(event, now, &mut expired_guards, &mut report)?;
        }
        self.advance_action_banners(now);
        for source in expired_guards {
            self.restore_expired_guard_idle(source)?;
        }
        if let Some(terminal) = terminal {
            // Native context/terminal update precedes group14 timed packets.
            self.accept_rendered_turns(&mut report)?;
            if let Some(phase) = terminal.select(
                self.commands.battle(),
                TerminalSignals {
                    rounds: self.commands.rounds(),
                    blocking_hit_group: self.trial_terminal_blocked(),
                    victory_group_active: false,
                    active_presentations: 0,
                },
            ) {
                if phase == TerminalPhase::Defeat {
                    self.restore_defeat_opacity()?;
                } else if phase == TerminalPhase::Victory {
                    self.prepare_victory_cleanup()?;
                }
                report.entry_finished = true;
                return Ok(report);
            }
            // PAL3 0x513060 runs the ready-actor callback (0x513840) before
            // stage movement (0x4fc0a0). A pending approach must not move
            // the target before the enemy samples its position this frame.
            // A turn-triggered summon has no arena entity until trial handoff.
            if !report
                .turns
                .as_ref()
                .is_some_and(|turns| turns.turns.iter().any(|turn| turn.summoned.is_some()))
            {
                self.queue_ready_trial_enemies()?;
            }
            self.advance_presentations(delta_sec, &mut report)?;
            if report.escaped {
                terminal.select_flee();
            }
        } else {
            self.advance_presentations(delta_sec, &mut report)?;
            self.accept_rendered_turns(&mut report)?;
        }
        report.entry_finished = true;
        Ok(report)
    }

    fn validate_frame_owners(&self) -> Result<()> {
        let ui_owners = self.ui.required_actor_owners(&self.commands);
        for slot in 0..ACTOR_SLOTS {
            self.validate_guard_idle(slot)?;
            self.validate_preparation_idle(slot)?;
            if ui_owners[slot]
                && (self.ui.selected_source() == Some(slot)
                    || self.commands.battle().actor(slot).is_some_and(|actor| {
                        actor.vitals.enabled && !actor.vitals.removed && actor.vitals.current.hp > 0
                    }))
            {
                self.actor_playback(slot)
                    .context("Invalidated UI actor owner")?;
                self.validate_reaction_playback(slot)
                    .context("Invalidated UI reaction owner")?;
            }
            if let Some(id) = self.queued[slot] {
                self.actor_playback(slot)
                    .context("Invalidated queued actor owner")?;
                self.validate_reaction_playback(slot)?;
                if let Some(reaction) = &self.idle_reactions[slot] {
                    reaction.validate(self.commands.battle())?;
                }
                let targets = self.commands.command_targets(id).map_err(|error| {
                    anyhow::anyhow!("Invalid queued command targets: {error:?}")
                })?;
                for (target, selected) in targets.into_iter().enumerate() {
                    if selected
                        && self.commands.battle().actor(target).is_some_and(|actor| {
                            actor.vitals.enabled
                                && !actor.vitals.removed
                                && actor.vitals.current.hp > 0
                        })
                    {
                        self.actor_playback(target)
                            .context("Invalidated queued target owner")?;
                    }
                }
            }
        }
        Ok(())
    }

    fn advance_ending_frame(
        &mut self,
        now: f32,
        delta_sec: f64,
        input: EndingUiInput,
        manage_music: bool,
        mut report: PresentationHostStep,
    ) -> Result<PresentationHostStep> {
        let events = self
            .commands
            .advance_to(now)
            .map_err(|error| anyhow::anyhow!("Cannot advance ending battle clock: {error:?}"))?;
        if events
            .iter()
            .any(|event| !matches!(event, CommandEvent::DefendEnded { .. }))
        {
            bail!("Unexpected physical command after ending admission");
        }
        // Mode change expires the scalar command, not the held model clip.
        // Victory takes that clip directly; defeat runs the normal idle fallback.
        for slot in 0..ACTOR_SLOTS {
            self.restore_expired_guard_idle(slot)?;
        }
        report.entry_finished = true;
        self.advance_presentations(delta_sec, &mut report)?;
        if self.blocked.is_some() {
            return Ok(report);
        }
        let pending_handoffs = self.pending_ending_handoffs();
        let ending_step = self
            .ending
            .as_mut()
            .unwrap()
            .advance_to_with_pending_returns(
                now,
                self.commands.battle(),
                input,
                manage_music,
                pending_handoffs,
            )?;
        if let Some(overlays) = &mut self.ending_ui {
            match &ending_step.group {
                super::ending_presentation::EndingGroupStep::Victory(group_step) => {
                    if let Some(group) = self
                        .ending
                        .as_ref()
                        .and_then(BattleEndingHost::victory_presentation)
                    {
                        overlays.apply_victory(group, &group_step.events)?;
                    }
                }
                super::ending_presentation::EndingGroupStep::Defeat(group_step) => {
                    overlays.apply_defeat(&group_step.events);
                }
            }
        }
        report.ending = Some(ending_step);
        Ok(report)
    }

    fn advance_entry_frame(
        &mut self,
        now: f32,
        mut report: PresentationHostStep,
    ) -> Result<PresentationHostStep> {
        self.cancel_selection();
        self.entry_finished = self
            .entry
            .update_camera(&mut self.arena.scene.camera_mut(), now)?;
        self.stage_quake_applied_y = 0.0;
        self.commands
            .advance_to(now)
            .map_err(|error| anyhow::anyhow!("Cannot advance entry clock: {error:?}"))?;
        if self.entry_finished {
            self.commands.set_running(true);
            self.commands.set_active(true);
            // Native `CCBStage::ProcShowSneakAttackState` (PAL3 `0x4fd290`, caller
            // `0x513eea`/`0x513f67`; PAL3A `0x4ee7b0`): 3.0s suppressed action banner.
            match self.commands.battle().opening() {
                super::timeline::Opening::PartyReady => {
                    let label = self.sneak_attack_labels.0.clone();
                    self.show_action_banner(0, label, now, 3.0, true, false);
                }
                super::timeline::Opening::EnemiesReady => {
                    let label = self.sneak_attack_labels.1.clone();
                    self.show_action_banner(5, label, now, 3.0, true, false);
                }
                super::timeline::Opening::Normal => {}
            }
        }
        report.entry_finished = self.entry_finished;
        Ok(report)
    }

    fn dispatch_pending_ui_command(&mut self, report: &mut PresentationHostStep) -> Result<()> {
        if self.wheel_transform_group.is_some() {
            return Ok(());
        }
        if self.wheel_transform_pending {
            return self.try_start_wheel_transform(report);
        }
        if self.ui.take_cancel_all_ai_request() {
            self.commands.cancel_all_party_ai();
        }
        let Some(command) = self.ui.take_pending() else {
            return Ok(());
        };
        match command {
            BattleUiCommand::SetAi { source, strategy } => {
                self.commands.set_actor_ai(source, strategy);
            }
            BattleUiCommand::SetLineup { role, formation } => {
                self.start_lineup_move(role, formation, report)?;
            }
            BattleUiCommand::SetProtect { target, .. } => {
                self.commands.set_protect_target(target);
            }
            BattleUiCommand::FiveWheelPetal { source, slot } => {
                if self
                    .commands
                    .battle_mut()
                    .activate_five_wheel_petal(source, slot)
                {
                    report.wheel_title_event = Some(WheelTitleEvent::Petal);
                    report.effect_audio.push(AudioCue {
                        name: "wd034".into(),
                    });
                    let element = self.commands.battle().five_lineup_element();
                    self.show_five_lineup_forbid_banner(source, element, self.time);
                    self.party_lineup_pulse = Some(FiveLineupPulse::show(2.0));
                    self.enemy_lineup_pulse = Some(FiveLineupPulse::show(2.0));
                }
            }
            BattleUiCommand::FiveWheelTransform { source } => {
                if self.commands.battle().can_use_five_wheel(source) {
                    self.wheel_transform_pending = true;
                    self.try_start_wheel_transform(report)?;
                }
            }
            _ => {
                let result = match command {
                    BattleUiCommand::Attack { source, target } => {
                        BattleUi::validate_attack_selection(&self.commands, source, target)
                            .and_then(|_| self.queue_attack_command(source, target))
                    }
                    BattleUiCommand::Defend { source } => self.queue_defend_command(source),
                    BattleUiCommand::Flee { source } => self.queue_flee_command(source),
                    BattleUiCommand::Spell {
                        source,
                        spell,
                        targets,
                    } => self.queue_player_spell_command(source, spell, targets),
                    BattleUiCommand::Item {
                        source,
                        item,
                        targets,
                    } => self.queue_player_item_command(source, item, targets),
                    BattleUiCommand::Skill {
                        source,
                        skill,
                        targets,
                    } => self.queue_player_skill_command(source, skill, targets),
                    BattleUiCommand::MagicSword { source } => {
                        self.queue_magic_sword_command(source)
                    }
                    BattleUiCommand::SetAi { .. }
                    | BattleUiCommand::SetLineup { .. }
                    | BattleUiCommand::SetProtect { .. }
                    | BattleUiCommand::FiveWheelPetal { .. }
                    | BattleUiCommand::FiveWheelTransform { .. } => {
                        unreachable!()
                    }
                };
                if result.is_ok() {
                    self.ui.record_pal3a_last_command(&command);
                } else if self.turns_allowed && !self.round_limit_reached {
                    self.ui
                        .restore_rejected_command(&self.commands, command, self.actor_idle());
                }
                report.ui_command = Some(result);
            }
        }
        Ok(())
    }

    fn try_start_wheel_transform(&mut self, report: &mut PresentationHostStep) -> Result<()> {
        let battle = self.commands.battle();
        if !self.turns_allowed
            || self.round_limit_reached
            || !battle.can_use_five_wheel(0)
            || battle.five_wheel_transform_level() == 0
            || !self.wheel_actor_available()
        {
            self.wheel_transform_pending = false;
            return Ok(());
        }
        if !self.actor_idle()[0] || self.actor_tasks[0].owner().is_some() {
            return Ok(());
        }

        use WheelTransformStage::*;
        let group = self
            .groups
            .allocate(0, None, false, &mut self.commands)
            .context("Five-Spirit transform group pool exhausted")?;
        for (stage, delay, duration) in [
            (Prelude, -1., 0.),
            (Pulse, 0., 2.),
            (Burst, 0., 0.),
            (Swap, 0., 0.),
            (End, -1., 0.),
        ] {
            self.groups
                .register(
                    group,
                    GroupCallback::Function(LiveGroup::WheelTransform(stage)),
                    delay,
                    duration,
                    &mut self.commands,
                )
                .context("Cannot register Five-Spirit transform stage")?;
        }
        report.effect_audio.push(AudioCue {
            name: "wd033".into(),
        });
        assert!(self.actor_tasks[0].acquire_group(u64::from(group.generation)));
        assert!(self.groups.start(group, self.time));
        self.wheel_transform_pending = false;
        self.wheel_transform_group = Some(group);
        Ok(())
    }

    fn wheel_actor_available(&self) -> bool {
        self.commands.battle().actor(0).is_some_and(|actor| {
            actor.vitals.enabled && !actor.vitals.removed && actor.vitals.current.hp > 0
        })
    }

    fn poll_wheel_transform(&mut self) {
        let Some(group) = self.wheel_transform_group else {
            return;
        };
        if self.groups.is_allocated(group) {
            self.groups.retire_if_finished_at(group.slot);
        }
        if self.groups.result(group).is_some() {
            self.groups.retire(group);
            self.wheel_transform_group = None;
        }
    }

    fn advance_wheel_transform(
        &mut self,
        group: GroupId,
        report: &mut PresentationHostStep,
    ) -> Result<()> {
        for index in 0..5 {
            let Some(call) = self.groups.callback_at(group, index, self.time) else {
                continue;
            };
            let LiveGroup::WheelTransform(stage) = call.kind.payload() else {
                unreachable!();
            };
            let owner = u64::from(group.generation);
            let owns_actor = self.actor_tasks[0]
                .owner()
                .is_some_and(|(id, _)| id == owner);
            let authorized = owns_actor && self.wheel_actor_available();
            match stage {
                WheelTransformStage::Prelude => {}
                WheelTransformStage::Pulse => {
                    let elapsed = self.time - call.start;
                    self.party_lineup_pulse = (!call.cancelled && elapsed < call.duration)
                        .then_some(FiveLineupPulse::Show {
                            elapsed,
                            duration: call.duration,
                        });
                    self.sync_five_lineup_alphas();
                    if self.party_lineup_pulse.is_some() {
                        continue;
                    }
                }
                WheelTransformStage::Burst | WheelTransformStage::Swap if authorized => {
                    // Forced-end is not a veto on these callbacks: an authorized
                    // actor must still be idle before either can start.
                    if !self.actor_idle()[0] {
                        continue;
                    }
                    if stage == WheelTransformStage::Swap {
                        if self.commands.battle_mut().activate_five_wheel_transform(0) {
                            report.wheel_title_event = Some(WheelTitleEvent::Transform);
                        }
                    } else if let Some(effects) = &mut self.effects {
                        let pos = self
                            .arena
                            .actor(0)
                            .context("Missing Five-Spirit transform actor")?
                            .transform()
                            .borrow()
                            .position();
                        effects.spawn_effect_at(164, [-pos.x, pos.y, -pos.z])?;
                    }
                    // The retail z20/work wait has no verified host equivalent.
                }
                WheelTransformStage::End if owns_actor => {
                    self.actor_tasks[0].release(owner).map_err(|error| {
                        anyhow::anyhow!("Cannot release transform actor: {error:?}")
                    })?;
                }
                _ => {}
            }
            assert!(self.groups.finish(call, 0));
        }
        Ok(())
    }

    fn start_lineup_move(
        &mut self,
        role: usize,
        formation: i32,
        report: &mut PresentationHostStep,
    ) -> Result<()> {
        let partner = (0..5).find(|&slot| {
            slot != role
                && self
                    .commands
                    .battle()
                    .actor(slot)
                    .is_some_and(|actor| actor.formation == formation)
        });
        if !self.commands.swap_party_formation(role, formation) {
            return Ok(());
        }
        let previous = self.arena.rest_positions;
        let destinations = self
            .arena
            .update_party_formation_rest(self.commands.battle());
        let detour = self.commands.battle().game() == crate::GameType::PAL3
            && matches!((role, partner), (0, Some(4)) | (4, Some(0)));
        for slot in [Some(role), partner].into_iter().flatten() {
            if let Some(mut old) = self.lineup_moves[slot].take() {
                self.interrupt_lineup_travel(slot, &mut old, report)?;
            }
            let waypoint = if detour {
                let from = previous[slot].context("Missing lineup origin")?;
                let to = destinations[slot].context("Missing lineup destination")?;
                // Native 0x5018e4 crosses UP with the vector back toward this actor.
                let direction = normalize(Vec3::new(from.x - to.x, 0., from.z - to.z));
                Some(Vec3::new(
                    (from.x + to.x) * 0.5 + direction.z * 30.,
                    (from.y + to.y) * 0.5,
                    (from.z + to.z) * 0.5 - direction.x * 30.,
                ))
            } else {
                None
            };
            self.lineup_moves[slot] = Some(LineupMove {
                waypoint,
                yaw: rest_yaw(slot),
                travel: None,
            });
        }
        Ok(())
    }

    fn interrupt_lineup_travel(
        &self,
        slot: usize,
        movement: &mut LineupMove,
        report: &mut PresentationHostStep,
    ) -> Result<()> {
        match movement.travel.take() {
            Some(LineupTravel::Run(mut run)) => {
                report.lineup_travel.push(run.advance(0., false)?);
            }
            Some(LineupTravel::Blink(_)) => {
                let invulnerable =
                    self.commands.battle().actor(slot).is_some_and(|actor| {
                        actor.vitals.current.hp > 0 && actor.vitals.invulnerable
                    });
                if let Some(entity) = self.arena.actor(slot) {
                    restore_status_opacity(&entity, invulnerable)?;
                }
            }
            None => {}
        }
        Ok(())
    }

    // Effects and combined actions can explicitly replace the party's layout.
    fn finish_lineup_moves_for_snap(&mut self, report: &mut PresentationHostStep) -> Result<()> {
        for slot in 0..5 {
            if let Some(mut movement) = self.lineup_moves[slot].take() {
                self.interrupt_lineup_travel(slot, &mut movement, report)?;
                if self.actor_tasks[slot].is_idle() && self.idle_reactions[slot].is_none() {
                    self.restore_lineup_pose(slot, movement.yaw)?;
                }
            }
        }
        Ok(())
    }

    fn restore_lineup_pose(&self, slot: usize, yaw: f32) -> Result<()> {
        let battle = self.commands.battle();
        let Some(actor) = battle
            .actor(slot)
            .filter(|actor| actor.vitals.current.hp > 0)
        else {
            return Ok(());
        };
        let entity = self
            .arena
            .actor(slot)
            .context("Missing moving lineup actor")?;
        let controller = RoleController::get_role_controller(entity.clone())
            .context("Missing lineup role controller")?;
        let role = controller.inner::<RoleController>();
        let idle = idle_clip_with(battle.action_clips(), slot, actor);
        if peach_beast_model(battle, slot, role) {
            play_reaction_idle(battle, slot, role)?;
        } else if role.active_animation_name() != idle
            && !role.try_play_anim(idle, RoleAnimationRepeatMode::Loop)
        {
            bail!("Cannot restore lineup idle animation at slot {slot}");
        }
        apply_heading(&mut entity.transform().borrow_mut(), yaw);
        Ok(())
    }

    fn advance_lineup_moves(
        &mut self,
        delta_sec: f64,
        report: &mut PresentationHostStep,
    ) -> Result<()> {
        let battle = self.commands.battle();
        let clips = battle.action_clips();
        for slot in 0..5 {
            let Some(mut movement) = self.lineup_moves[slot].take() else {
                continue;
            };
            let Some(actor) = battle.actor(slot).filter(|actor| {
                actor.vitals.enabled && actor.vitals.current.hp > 0 && !actor.vitals.removed
            }) else {
                self.interrupt_lineup_travel(slot, &mut movement, report)?;
                continue;
            };
            if !self.actor_tasks[slot].is_idle() || self.idle_reactions[slot].is_some() {
                self.interrupt_lineup_travel(slot, &mut movement, report)?;
                self.lineup_moves[slot] = Some(movement);
                continue;
            }
            let entity = self
                .arena
                .actor(slot)
                .context("Missing moving lineup actor")?;
            let destination = movement
                .waypoint
                .or(self.arena.rest_positions[slot])
                .context("Missing lineup destination")?;
            if movement.travel.is_none() {
                movement.travel = Some(if slot == 2 {
                    LineupTravel::Blink(Box::new(ActorBlinkTravel::new_with_clips(
                        entity.clone(),
                        slot,
                        destination,
                        movement.yaw,
                        clips,
                    )?))
                } else {
                    LineupTravel::Run(StandardTravel::for_lineup(
                        slot,
                        entity.transform().borrow().position(),
                        destination,
                        battle.game(),
                    )?)
                });
                self.guard_idle_playback[slot] = None;
                self.preparation_idle_playback[slot] = None;
            }
            let controller = RoleController::get_role_controller(entity.clone())
                .context("Missing lineup role controller")?;
            let role = controller.inner::<RoleController>();
            let step = match movement.travel.as_mut().unwrap() {
                LineupTravel::Run(run) => {
                    let step = run.advance(delta_sec, true)?;
                    if step.start_animation
                        && !role.try_play_anim(clips.attack_move, RoleAnimationRepeatMode::Loop)
                    {
                        bail!("Cannot play lineup run animation at slot {slot}");
                    }
                    let transform = entity.transform();
                    let mut transform = transform.borrow_mut();
                    if let Some(yaw) = step.yaw_degrees {
                        apply_heading(&mut transform, yaw);
                    }
                    transform.set_position(&step.position);
                    step
                }
                LineupTravel::Blink(blink) => {
                    let step = blink.advance(delta_sec, true, actor.vitals.invulnerable)?;
                    if let Some((effect_id, pos)) = step.particle
                        && let Some(effects) = &mut self.effects
                    {
                        effects.spawn_effect_at(effect_id as i32, [-pos.x, pos.y, -pos.z])?;
                    }
                    step.travel
                }
            };
            report.lineup_travel.push(step);
            if step.finished && movement.waypoint.take().is_none() {
                self.restore_lineup_pose(slot, movement.yaw)?;
            } else {
                if step.finished {
                    movement.travel = None;
                }
                self.lineup_moves[slot] = Some(movement);
            }
        }
        Ok(())
    }

    fn try_show_combat_dialog(&mut self, speaker: usize) {
        // Native PAL3 `0x4f806b..0x4f8085`: 10.0s cooldown (`[0x56aa3c]`).
        if self.time - self.last_combat_dialog_time < 10.0 {
            return;
        }
        let Some(data) = self.ui.spell_data_ref().cloned() else {
            return;
        };
        let Some(text) =
            BattleUi::select_combat_dialog(self.commands.battle(), &data, speaker, |_| {
                rand::random::<usize>() % 10
            })
        else {
            return;
        };
        let Some(entity) = self.arena.actor(speaker) else {
            return;
        };
        let pos = entity.transform().borrow().position();
        let camera = self.arena.scene.camera();
        // Native `0x4fe315` (`[0x56a77c] = 80.0`), `0x4fe366` (`rand() % 32`), `0x4f83fc` (`2.0s`).
        let ndc = project_world_to_ndc(&camera, [pos.x, pos.y + 80.0, pos.z]);
        if !ndc[0].is_finite() || !ndc[1].is_finite() {
            return;
        }
        let jitter_x = (rand::random::<u32>() % 32) as i32;
        self.ui.show_speech_bubble(text, ndc, jitter_x, 2.0);
        self.last_combat_dialog_time = self.time;
    }

    fn dispatch_ready_ai_turns(&mut self) {
        if !self.turns_allowed
            || self.round_limit_reached
            || self.ui.is_open()
            || self.wheel_transform_group.is_some()
        {
            return;
        }
        let idle = self.actor_idle();
        // Native `0x513925`/`0x513938`/`0x513a7c`/`0x513a8b` -> `0x513ab8`:
        // Hold (state 14) and Sleep (state 17) skip ready turns and reset ATB.
        let skip_ready: Vec<usize> = self
            .commands
            .ready_actors()
            .filter(|&slot| {
                idle[slot]
                    && self
                        .commands
                        .battle()
                        .actor(slot)
                        .is_some_and(|actor| actor.skips_turn())
            })
            .collect();
        for slot in skip_ready {
            self.commands.skip_incapacitated_turn(slot);
        }
        // Native PAL3A `0x507440..0x507610`: dispatch armed Q/R/F quick commands
        // for ready idle party actors not already controlled by Auto-AI/Chaos/Mad.
        if self.commands.battle().game() == crate::GameType::PAL3A {
            let quick_ready: Vec<usize> = self
                .commands
                .ready_actors()
                .filter(|&slot| {
                    slot < 5
                        && idle[slot]
                        && self.ui.has_pal3a_quick_command(slot)
                        && self.commands.battle().actor(slot).is_some_and(|actor| {
                            !actor.skips_turn()
                                && !actor.unsupported_turn_effects
                                && !(actor.ai.enabled || actor.chaos || actor.double_damage)
                        })
                })
                .collect();
            for source in quick_ready {
                if let Some(cmd) = self.ui.take_pal3a_quick_command(&self.commands, source) {
                    let result = match cmd {
                        BattleUiCommand::Attack { source, target } => {
                            self.queue_attack_command(source, target)
                        }
                        BattleUiCommand::Defend { source } => self.queue_defend_command(source),
                        BattleUiCommand::Flee { source } => self.queue_flee_command(source),
                        BattleUiCommand::Spell {
                            source,
                            spell,
                            targets,
                        } => self.queue_player_spell_command(source, spell, targets),
                        BattleUiCommand::Skill {
                            source,
                            skill,
                            targets,
                        } => self.queue_player_skill_command(source, skill, targets),
                        BattleUiCommand::Item {
                            source,
                            item,
                            targets,
                        } => self.queue_player_item_command(source, item, targets),
                        _ => continue,
                    };
                    if result.is_ok() {
                        self.ui.record_pal3a_last_command(&cmd);
                    }
                }
            }
        }
        let ai_ready: Vec<usize> = self
            .commands
            .ready_actors()
            .filter(|&slot| {
                slot < 5
                    && idle[slot]
                    && self.commands.battle().actor(slot).is_some_and(|actor| {
                        !actor.skips_turn()
                            && !actor.unsupported_turn_effects
                            && (actor.ai.enabled || actor.chaos || actor.double_damage)
                    })
            })
            .collect();
        for source in ai_ready {
            self.try_show_combat_dialog(source);
            let choice = super::ai::choose_player_ai_action(
                self.commands.battle(),
                source,
                self.ui.inventory_ref(),
                self.ui.spell_data_ref().map(|v| &**v),
            );
            match choice {
                Some(super::ai::PlayerAiAction::Attack { target }) => {
                    let _ = self.queue_attack_command(source, target);
                }
                Some(super::ai::PlayerAiAction::Spell { spell_id, targets }) => {
                    let _ = self.queue_player_spell_command(source, spell_id, targets);
                }
                Some(super::ai::PlayerAiAction::Skill { skill_id, targets }) => {
                    let _ = self.queue_player_skill_command(source, skill_id, targets);
                }
                Some(super::ai::PlayerAiAction::Item { item_id, targets }) => {
                    let _ = self.queue_player_item_command(source, item_id, targets);
                }
                Some(super::ai::PlayerAiAction::Defend) => {
                    let _ = self.queue_defend_command(source);
                }
                None => {}
            }
        }
    }

    fn advance_action_banners(&mut self, now: f32) {
        let suppressed = self.spell_names_suppressed();
        let mut active_banners = Vec::with_capacity(self.action_banners.len());
        for mut entry in self.action_banners.drain(..) {
            let step = entry.banner.advance(
                now,
                entry.start,
                entry.duration,
                false,
                entry.suppressible && suppressed,
            );
            self.ui.apply_banner_text(entry.source, &entry.text, step);
            if !step.finished {
                active_banners.push(entry);
            }
        }
        self.action_banners = active_banners;
    }

    /// Native PAL3A `CCBStage::ProcShowForbidName` (`0x4ef20d`, `1.8s` at `0x55e76c`).
    fn show_five_lineup_forbid_banner(&mut self, source: usize, element: u8, now: f32) {
        let Some(elem_idx) = element.checked_sub(1).map(usize::from).filter(|&i| i < 5) else {
            return;
        };
        let label = if source < 5 {
            self.forbid_labels.0[elem_idx].clone()
        } else {
            self.forbid_labels.1[elem_idx].clone()
        };
        self.show_action_banner(source, label, now, 1.8, true, false);
    }

    fn show_action_banner(
        &mut self,
        source: usize,
        caption: String,
        now: f32,
        duration: f32,
        suppressible: bool,
        is_flee: bool,
    ) {
        // Native `CBStage` banner callbacks are independent tasks with ref-counted widget
        // visibility (`0x442d50`):
        // - `0x4fd880` (`ProcShowName`: Skill/MagicSword/Combined): 1.0s, suppressed by `0x4c6410+5`.
        // - `0x4fda10` (`ProcShowItemName`: Item): 1.5s, NOT suppressed by `0x4c6410+5`.
        // - `0x5024d0` (Flee): 3.0s, suppressed by `0x4c6410+5`.
        let skipped = suppressible && self.spell_names_suppressed();
        let mut banner = super::spell_name::SpellName::default();
        let step = banner.advance(now, now, duration, false, skipped);
        self.ui.apply_banner_text(source, &caption, step);
        if !step.finished {
            self.action_banners.push(ActionBanner {
                source,
                text: caption,
                start: now,
                duration,
                suppressible,
                is_flee,
                banner,
            });
        }
    }

    fn validate_and_clear_idle_for_dispatch(&mut self, source: usize) -> Result<()> {
        self.validate_reaction_playback(source)?;
        self.validate_guard_idle(source)?;
        if let Some(reaction) = &self.idle_reactions[source] {
            reaction.validate(self.commands.battle())?;
        }
        Ok(())
    }

    fn clear_actor_idle_state(&mut self, source: usize) {
        self.idle_reactions[source] = None;
        self.reaction_playback[source] = None;
        self.guard_idle_playback[source] = None;
        self.preparation_idle_playback[source] = None;
    }

    fn dispatch_command_event(
        &mut self,
        event: CommandEvent,
        now: f32,
        expired_guards: &mut Vec<usize>,
        report: &mut PresentationHostStep,
    ) -> Result<()> {
        match event {
            CommandEvent::Started { id, source, .. } if Some(id) == self.queued[source] => {
                self.queued[source] = None;
                if self.melees[source].is_some() {
                    bail!("Physical actor is still owned at action dispatch");
                }
                self.validate_and_clear_idle_for_dispatch(source)?;
                let group_id = self.allocate_live_group(
                    11,
                    source,
                    false,
                    5,
                    id,
                    LiveGroup::Melee { slot: source, id },
                )?;
                let tasks = std::mem::take(&mut self.actor_tasks[source]);
                let melee = match self.arena.start_melee_with_tasks_and_owner(
                    &mut self.commands,
                    id,
                    u64::from(group_id.generation),
                    tasks,
                ) {
                    Ok(melee) => melee,
                    Err(error) => {
                        self.retire_command_group(id);
                        return Err(error);
                    }
                };
                self.melees[source] = Some(melee);
                self.clear_actor_idle_state(source);
            }
            CommandEvent::Cancelled { id, .. } if self.queued.contains(&Some(id)) => {
                let slot = self
                    .queued
                    .iter()
                    .position(|queued| *queued == Some(id))
                    .unwrap();
                self.queued[slot] = None;
            }
            CommandEvent::DefendStarted { id, source } if Some(id) == self.queued[source] => {
                self.queued[source] = None;
                if self.guards[source].is_some() || self.melees[source].is_some() {
                    bail!("Guard actor is still owned at action dispatch");
                }
                self.validate_and_clear_idle_for_dispatch(source)?;
                let group_id = self.allocate_live_group(
                    19,
                    source,
                    true,
                    3,
                    id,
                    LiveGroup::Guard { slot: source, id },
                )?;
                let tasks = std::mem::take(&mut self.actor_tasks[source]);
                let guard = match GuardPresentation::new_with_owner(
                    &self.commands,
                    id,
                    u64::from(group_id.generation),
                    self.arena.actor(source).context("Missing guard entity")?,
                    tasks,
                ) {
                    Ok(guard) => guard,
                    Err(error) => {
                        self.retire_command_group(id);
                        return Err(error);
                    }
                };
                self.guards[source] = Some(guard);
                self.clear_actor_idle_state(source);
            }
            CommandEvent::DefendEnded { source, .. } => expired_guards.push(source),
            CommandEvent::SpellPreparing { id, source, .. }
                if self.queued[source] == Some(id) && self.trial_casting.is_some() => {}
            CommandEvent::SpellReady {
                id,
                source,
                spell_id,
            } if self.queued[source] == Some(id) && self.trial_casting.is_some() => {
                if self.melees[source].is_some()
                    || self.guards[source].is_some()
                    || self.casts[source].is_some()
                {
                    bail!("Casting actor is still owned at dispatch");
                }
                self.validate_and_clear_idle_for_dispatch(source)?;
                let group_id = self.allocate_live_group(
                    14,
                    source,
                    false,
                    7,
                    id,
                    LiveGroup::Cast { slot: source, id },
                )?;
                let (data, links) = self.trial_casting.as_ref().unwrap();
                let forbid_element = (self.commands.battle().game() == crate::GameType::PAL3A
                    && (0x108..=0x10c).contains(&spell_id))
                .then(|| {
                    data.magic(spell_id).and_then(|spell| {
                        (spell.elements.iter().filter(|&&e| e).count() == 1)
                            .then(|| {
                                spell
                                    .elements
                                    .iter()
                                    .position(|&e| e)
                                    .map(|idx| idx as u8 + 1)
                            })
                            .flatten()
                    })
                })
                .flatten();
                let cast = match CastingPresentation::new_with_owner(
                    &mut self.commands,
                    id,
                    u64::from(group_id.generation),
                    self.arena.actor(source).context("Missing casting entity")?,
                    std::mem::take(&mut self.actor_tasks[source]),
                    now,
                    links,
                    data,
                ) {
                    Ok(cast) => cast,
                    Err(error) => {
                        self.retire_command_group(id);
                        return Err(error);
                    }
                };
                if let Some(element) = forbid_element {
                    self.show_five_lineup_forbid_banner(source, element, now);
                    // PAL3A 0x509046 chooses one ground array by caster slot.
                    let pulse = if source < 5 {
                        &mut self.party_lineup_pulse
                    } else {
                        &mut self.enemy_lineup_pulse
                    };
                    *pulse = Some(FiveLineupPulse::show(2.0));
                }
                self.casts[source] = Some(cast);
                self.queued[source] = None;
                self.clear_actor_idle_state(source);
            }
            CommandEvent::SpellCancelled { id, .. } if self.queued.contains(&Some(id)) => {
                let source = self
                    .queued
                    .iter()
                    .position(|queued| *queued == Some(id))
                    .unwrap();
                self.queued[source] = None;
            }
            CommandEvent::FleePreparing { id, source } if self.queued[source] == Some(id) => {}
            CommandEvent::FleeReady { id, source } if self.queued[source] == Some(id) => {
                self.queued[source] = None;
                let escaped = self
                    .commands
                    .resolve_flee(id, false, self.no_flee)
                    .map_err(|error| anyhow::anyhow!("Flee resolution failed: {error:?}"))?;
                let caption = if escaped {
                    self.flee_labels.0.clone()
                } else {
                    self.flee_labels.1.clone()
                };
                self.show_action_banner(source, caption, now, 3.0, true, true);
                if escaped {
                    report.escaped = true;
                    self.commands.set_running(false);
                }
            }
            CommandEvent::FleeCancelled { id, source } if self.queued[source] == Some(id) => {
                self.queued[source] = None;
            }
            CommandEvent::ItemReady { id, source } if self.queued[source] == Some(id) => {
                self.resolve_item_ready(id, source, now, report)?;
            }
            CommandEvent::ItemCancelled { id, source } if self.queued[source] == Some(id) => {
                self.queued[source] = None;
            }
            CommandEvent::SkillReady { id, source } if self.queued[source] == Some(id) => {
                self.start_skill(id, source, now)?;
            }
            CommandEvent::SkillCancelled { id, source } if self.queued[source] == Some(id) => {
                self.queued[source] = None;
            }
            CommandEvent::MagicSwordReady { id, source } if self.queued[source] == Some(id) => {
                self.resolve_magic_sword_ready(id, source, now, report)?;
            }
            CommandEvent::MagicSwordCancelled { id, source } if self.queued[source] == Some(id) => {
                self.queued[source] = None;
            }
            CommandEvent::CombinedReady {
                id,
                source,
                combined_id,
            } if self.queued[source] == Some(id) => {
                self.resolve_combined_ready(id, source, combined_id, now, report)?;
            }
            _ => bail!("Unexpected command in physical presentation host"),
        }
        Ok(())
    }

    fn resolve_item_ready(
        &mut self,
        id: ActionId,
        source: usize,
        now: f32,
        report: &mut PresentationHostStep,
    ) -> Result<()> {
        self.queued[source] = None;
        report
            .effect_audio
            .extend(self.commands.battle_mut().take_packet_audio());
        let data = self
            .ui
            .spell_data_ref()
            .cloned()
            .ok_or_else(|| anyhow::anyhow!("Item resolution missing StatsData"))?;
        let inventory = self
            .ui
            .inventory_mut()
            .ok_or_else(|| anyhow::anyhow!("Item resolution missing inventory"))?;
        let visible = std::array::from_fn(|slot| self.arena.actor(slot).is_some());
        let groups = &mut self.groups;
        let feedbacks = &mut self.feedbacks;
        let item_report = self
            .commands
            .resolve_player_item_command_with_notices(
                id,
                inventory,
                &data,
                visible,
                |root, target, notice| {
                    publish_feedback_group(groups, feedbacks, root, target, notice, now)
                },
            )
            .map_err(|error| anyhow::anyhow!("Item resolution failed: {error:?}"))?;
        // PAL3A 0x4e3195 admits the single target at rest; 0x4e0b60 credits
        // the item before resource application, even if nothing is restored.
        let title_uses = match item_report.item_id {
            HEMOSTATIC_HERB_ID => Some(&mut report.hemostatic_herb_title_uses),
            SPIRIT_RESTORING_PILL_ID => Some(&mut report.spirit_restoring_pill_title_uses),
            _ => None,
        };
        if self.commands.battle().game() == crate::GameType::PAL3A
            && let Some(uses) = title_uses
            && let [hit] = item_report.targets.as_slice()
            && self.arena.actor(hit.target).is_some()
            && self.arena.actor_at_rest(hit.target)?
        {
            *uses += 1;
        }
        if !super::battle::is_spirit_bead(item_report.item_id) {
            report.consumed_items.push(item_report.item_id);
        }
        report
            .stolen_player_items
            .extend(item_report.stolen_player_items);
        if item_report.formations_shuffled {
            self.finish_lineup_moves_for_snap(report)?;
            self.arena.sync_party_formations(self.commands.battle());
        }
        let item_def = data
            .item(item_report.item_id)
            .context("Resolved item is missing its definition")?;
        if item_report.flee_requested {
            let escaped = !self.no_flee;
            let caption = if escaped {
                report.escaped = true;
                self.flee_labels.0.clone()
            } else {
                self.flee_labels.1.clone()
            };
            self.show_action_banner(source, caption, now, 3.0, true, true);
        } else {
            self.show_action_banner(source, item_def.name.clone(), now, 1.5, false, false);
        }
        let targets_enemies = item_def.category == 2;
        if !report.escaped {
            let game = self.commands.battle().game();
            let clips = self.commands.battle().action_clips();
            let (clip, attack_audio) = if item_uses_recovery_pose(game, item_def) {
                (Some(clips.use_item_recover), None)
            } else {
                let cue = item_attack_pose_audio(game, item_report.item_id);
                (cue.as_ref().map(|_| clips.use_item_attack), cue)
            };
            let primary_target =
                (item_report.targets.len() == 1).then(|| item_report.targets[0].target);
            self.start_action_pose(
                source,
                clip,
                None,
                item_report.item_id,
                primary_target,
                targets_enemies,
                now,
            )?;
            // ItemReady is consumed once, at the PAL3A action-39 phase-4 boundary.
            report.effect_audio.extend(attack_audio);
        }
        report
            .effect_audio
            .extend(self.commands.battle_mut().take_packet_audio());
        let damaged: Vec<usize> = item_report
            .targets
            .iter()
            .filter(|t| t.hp_change < 0)
            .map(|t| t.target)
            .collect();
        self.finish_direct_action_reactions(&damaged, report)
    }

    fn start_skill(&mut self, id: ActionId, source: usize, now: f32) -> Result<()> {
        let (skill_id, targets) = self
            .commands
            .skill_action(id)
            .map_err(|error| anyhow::anyhow!("Skill presentation missing command: {error:?}"))?;
        let skill_def = self
            .ui
            .spell_data_ref()
            .and_then(|data| data.magic(skill_id));
        let targets_enemies =
            skill_def.is_none_or(|def| def.kind == 2 || matches!(def.target_mode, 3 | 4));
        if let Some(name) = skill_def.map(|def| def.name.clone()) {
            self.show_action_banner(source, name, now, 1.0, true, false);
        }
        let clips = self.commands.battle().action_clips();
        let (clip, fallback) = skill_action_clip(self.commands.battle().game(), clips, skill_id);
        let target = match targets {
            super::magic::SpellTargets::Single(target) => Some(target),
            super::magic::SpellTargets::Group(_) => None,
        };
        let delay = self
            .trial_casting
            .as_ref()
            .and_then(|(_, links)| links.get(skill_id))
            .map_or(0.0, |link| link.effect_time.max(0.0));
        self.start_action_pose(
            source,
            Some(clip),
            fallback,
            skill_id,
            target,
            targets_enemies,
            now,
        )?;
        let pose = self.action_poses[source].get_or_insert_with(ActionPose::default);
        pose.skill_impact = Some(SkillImpact {
            command: id,
            at: now + delay,
            // Both native callbacks defer Flying Dragon to the actor's return to idle.
            wait_for_pose: skill_id == 4101,
        });
        Ok(())
    }

    fn resolve_skill_impact(
        &mut self,
        id: ActionId,
        source: usize,
        now: f32,
        report: &mut PresentationHostStep,
    ) -> Result<()> {
        self.queued[source] = None;
        let data = self
            .ui
            .spell_data_ref()
            .cloned()
            .ok_or_else(|| anyhow::anyhow!("Skill resolution missing StatsData"))?;
        let visible = std::array::from_fn(|slot| self.arena.actor(slot).is_some());
        let inventory = self.ui.inventory_ref().cloned();
        let groups = &mut self.groups;
        let feedbacks = &mut self.feedbacks;
        let skill_report = match self.commands.resolve_player_skill_command_with_notices(
            id,
            inventory.as_ref(),
            &data,
            visible,
            |root, target, notice| {
                publish_feedback_group(groups, feedbacks, root, target, notice, now)
            },
        ) {
            Ok(report) => report,
            Err(CommandError::Spell(_)) => {
                // A concurrent action can invalidate the caster, target or cost
                // while the skill is playing.
                self.commands
                    .battle_mut()
                    .timeline_mut()
                    .reset_progress(source);
                self.commands
                    .cancel(id)
                    .map_err(|error| anyhow::anyhow!("Skill cancellation failed: {error:?}"))?;
                return Ok(());
            }
            Err(error) => return Err(anyhow::anyhow!("Skill resolution failed: {error:?}")),
        };
        if let Some(item_id) = skill_report.consumed_item_id {
            if let Some(inv) = self.ui.inventory_mut() {
                inv.remove_one(item_id);
            }
            report.consumed_items.push(item_id);
        }
        report.nimbus_casts += i32::from(skill_report.nimbus_cast);
        report.steal_outcomes.extend(skill_report.steal_outcomes);
        // PAL3A ally dispatch (0x4e286b..0x4e29a4) gates each target before applying HP.
        if self.commands.battle().game() == crate::GameType::PAL3A && skill_report.skill_id == 4106
        {
            for hit in &skill_report.targets {
                if self
                    .commands
                    .battle()
                    .actor(hit.target)
                    .is_some_and(|actor| !actor.magic_barrier)
                    && self.arena.actor(hit.target).is_some()
                    && self.arena.actor_at_rest(hit.target)?
                {
                    report.money_heal_title_targets += 1;
                }
            }
        }
        // PAL3A ally dispatch (0x4e286b..0x4e29a4) gates title 7 on rest and
        // Magic Barrier, not on whether the subsequent poison clear has any effect.
        if self.commands.battle().game() == crate::GameType::PAL3A
            && skill_report.skill_id == 4105
            && let [hit] = skill_report.targets.as_slice()
            && self
                .commands
                .battle()
                .actor(hit.target)
                .is_some_and(|actor| !actor.magic_barrier)
            && self.arena.actor(hit.target).is_some()
            && self.arena.actor_at_rest(hit.target)?
        {
            report.poison_cleanse_title_uses += 1;
        }
        for &(item_id, count) in &skill_report.stolen_items {
            if let Some(inv) = self.ui.inventory_mut() {
                inv.add_stack(item_id, count);
            }
            report.stolen_items.push((item_id, count));
        }
        let damaged: Vec<usize> = skill_report
            .targets
            .iter()
            .filter(|t| t.hp_change < 0)
            .map(|t| t.target)
            .collect();
        self.finish_direct_action_reactions(&damaged, report)
    }

    fn resolve_magic_sword_ready(
        &mut self,
        id: ActionId,
        source: usize,
        now: f32,
        report: &mut PresentationHostStep,
    ) -> Result<()> {
        self.queued[source] = None;
        let data = self
            .ui
            .spell_data_ref()
            .cloned()
            .ok_or_else(|| anyhow::anyhow!("Magic Sword resolution missing StatsData"))?;
        let visible = std::array::from_fn(|slot| self.arena.actor(slot).is_some());
        let groups = &mut self.groups;
        let feedbacks = &mut self.feedbacks;
        let skill_report = self
            .commands
            .resolve_magic_sword_command_with_notices(id, &data, visible, |root, target, notice| {
                publish_feedback_group(groups, feedbacks, root, target, notice, now)
            })
            .map_err(|error| anyhow::anyhow!("Magic Sword resolution failed: {error:?}"))?;
        if let Some(def) = data.magic(skill_report.skill_id) {
            self.show_action_banner(source, def.name.clone(), now, 1.0, true, false);
        }
        let clips = self.commands.battle().action_clips();
        let primary_target =
            (skill_report.targets.len() == 1).then(|| skill_report.targets[0].target);
        self.start_action_pose(
            source,
            Some(clips.weapon_skill),
            Some(clips.skill1),
            skill_report.skill_id,
            primary_target,
            true,
            now,
        )?;
        let damaged: Vec<usize> = skill_report
            .targets
            .iter()
            .filter(|t| t.hp_change < 0)
            .map(|t| t.target)
            .collect();
        self.finish_direct_action_reactions(&damaged, report)
    }

    fn resolve_combined_ready(
        &mut self,
        id: ActionId,
        source: usize,
        combined_id: u32,
        now: f32,
        report: &mut PresentationHostStep,
    ) -> Result<()> {
        if self.combined_layout.is_some() {
            self.waiting_combined.push_back((id, source, combined_id));
            return Ok(());
        }
        self.queued[source] = None;
        let data = self
            .ui
            .spell_data_ref()
            .cloned()
            .ok_or_else(|| anyhow::anyhow!("Combined action resolution missing StatsData"))?;
        let plan = self
            .commands
            .plan_combined_action_command(id, &data)
            .map_err(|error| anyhow::anyhow!("Combined action planning failed: {error:?}"))?;
        if !plan.rule.name.is_empty() {
            self.show_action_banner(source, plan.rule.name.clone(), now, 1.0, true, false);
        }
        let clips = self.commands.battle().action_clips();
        let primary_target = (plan.targets.len() == 1).then(|| plan.targets[0]);
        self.finish_lineup_moves_for_snap(report)?;
        let hid_slot10 = self.arena.apply_combined_action_layout(
            self.commands.battle(),
            plan.rule.target_mode,
            primary_target,
        );
        self.start_action_pose(
            source,
            Some(clips.magic),
            Some(clips.skill1),
            combined_id,
            primary_target,
            plan.rule.target_mode >= 2,
            now,
        )?;
        for &participant in &plan.participants {
            if participant != source {
                self.start_participant_action_pose(participant, clips.magic, Some(clips.skill1));
            }
        }
        let mut hold_slots = plan.participants.clone();
        if !hold_slots.contains(&source) {
            hold_slots.push(source);
        }
        // Both retail group-12 callbacks gate settlement on the link's impact
        // time independently of stage starts and participant animation.
        let delay = self
            .trial_casting
            .as_ref()
            .and_then(|(_, links)| links.get(combined_id))
            .map_or(0.0, |link| link.effect_time.max(0.0));
        self.combined_layout = Some(CombinedLayoutHold {
            participants: hold_slots,
            hid_slot10,
            impact: Some(CombinedImpact {
                command: id,
                at: now + delay,
                plan,
            }),
        });
        self.commands.set_paused(true);
        Ok(())
    }

    fn apply_combined_impact(
        &mut self,
        impact: CombinedImpact,
        now: f32,
        report: &mut PresentationHostStep,
    ) -> Result<()> {
        let visible = std::array::from_fn(|slot| self.arena.actor(slot).is_some());
        let groups = &mut self.groups;
        let feedbacks = &mut self.feedbacks;
        let combined_report = self
            .commands
            .apply_combined_action_command(
                impact.command,
                impact.plan,
                visible,
                |root, target, notice| {
                    publish_feedback_group(groups, feedbacks, root, target, notice, now)
                },
            )
            .map_err(|error| anyhow::anyhow!("Combined action resolution failed: {error:?}"))?;
        report.combined_actions.push(combined_report.combined_id);
        let damaged: Vec<usize> = combined_report
            .targets
            .iter()
            .filter(|t| t.hp_change < 0)
            .map(|t| t.target)
            .collect();
        self.finish_direct_action_reactions(&damaged, report)
    }

    fn finish_direct_action_reactions(
        &mut self,
        damaged_targets: &[usize],
        report: &mut PresentationHostStep,
    ) -> Result<()> {
        self.apply_death_presentations()?;
        for (slot, disabled) in self.commands.normalize_resources().into_iter().enumerate() {
            report.disabled[slot] |= disabled;
        }
        for &target in damaged_targets {
            self.receive_damage(target)?;
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn start_action_pose(
        &mut self,
        source: usize,
        clip: Option<&'static str>,
        fallback_clip: Option<&'static str>,
        action_id: u32,
        primary_target: Option<usize>,
        targets_enemies: bool,
        now: f32,
    ) -> Result<()> {
        let mut visuals = Vec::new();
        let mut active_effects = Vec::new();
        if let (Some((_, links)), Some(effects)) = (&self.trial_casting, &mut self.effects) {
            if let Some(link) = links.get(action_id) {
                for stage in link.stages {
                    if stage.effect_id >= 0 {
                        let trigger_time = now + stage.start_time.max(0.0);
                        if trigger_time <= now {
                            if let Some(group) = effects.spawn_action_stage(
                                self.arena.visual_anchors(),
                                stage,
                                source,
                                primary_target,
                                targets_enemies,
                            )? {
                                active_effects.push(group);
                            }
                        } else {
                            visuals.push(ActionVisualStage {
                                trigger_time,
                                stage,
                                target: primary_target,
                                targets_enemies,
                            });
                        }
                    }
                }
            }
        }
        let animation =
            clip.and_then(|clip| self.start_actor_pose_animation(source, clip, fallback_clip));
        self.action_poses[source] =
            if animation.is_some() || !visuals.is_empty() || !active_effects.is_empty() {
                Some(ActionPose {
                    animation,
                    visuals,
                    active_effects,
                    skill_impact: None,
                })
            } else {
                None
            };
        Ok(())
    }

    fn start_participant_action_pose(
        &mut self,
        slot: usize,
        clip: &'static str,
        fallback_clip: Option<&'static str>,
    ) {
        if self.melees[slot].is_some() || self.guards[slot].is_some() || self.casts[slot].is_some()
        {
            return;
        }
        let Some(animation) = self.start_actor_pose_animation(slot, clip, fallback_clip) else {
            return;
        };
        if let Some(existing) = self.action_poses[slot].as_mut() {
            existing.animation = Some(animation);
        } else {
            self.action_poses[slot] = Some(ActionPose {
                animation: Some(animation),
                ..ActionPose::default()
            });
        }
    }

    fn start_actor_pose_animation(
        &mut self,
        slot: usize,
        clip: &'static str,
        fallback_clip: Option<&'static str>,
    ) -> Option<ActorAnimation> {
        self.commands
            .battle()
            .actor(slot)
            .filter(|actor| {
                actor.vitals.enabled && !actor.vitals.removed && actor.vitals.current.hp > 0
            })
            .and_then(|_| self.arena.actor(slot))
            .and_then(|entity| RoleController::get_role_controller(entity))
            .and_then(|controller| {
                self.idle_reactions[slot] = None;
                self.guard_idle_playback[slot] = None;
                self.preparation_idle_playback[slot] = None;
                match ActorAnimation::start(controller.clone(), clip) {
                    Ok(anim) => Some(anim),
                    Err(ActorAnimationError::MissingAnimation) => {
                        fallback_clip.and_then(|fb| ActorAnimation::start(controller, fb).ok())
                    }
                    Err(_) => None,
                }
            })
    }

    fn advance_action_poses(&mut self, report: &mut PresentationHostStep) -> Result<()> {
        let now = self.time;
        let clips = self.commands.battle().action_clips();
        for slot in 0..ACTOR_SLOTS {
            let Some(pose) = self.action_poses[slot].as_mut() else {
                continue;
            };
            if !pose.visuals.is_empty() {
                if let Some(effects) = &mut self.effects {
                    let anchors = self.arena.visual_anchors();
                    let mut remaining = Vec::new();
                    for visual in pose.visuals.drain(..) {
                        if visual.trigger_time <= now {
                            if let Some(group) = effects.spawn_action_stage(
                                anchors,
                                visual.stage,
                                slot,
                                visual.target,
                                visual.targets_enemies,
                            )? {
                                pose.active_effects.push(group);
                            }
                        } else {
                            remaining.push(visual);
                        }
                    }
                    pose.visuals = remaining;
                } else {
                    pose.visuals.clear();
                }
            }
            if !pose.active_effects.is_empty() {
                if let Some(effects) = &self.effects {
                    pose.active_effects
                        .retain(|&group| effects.world.group_active(group).unwrap_or(false));
                } else {
                    pose.active_effects.clear();
                }
            }
            if let Some(animation) = pose.animation.as_mut() {
                let alive = self.commands.battle().actor(slot).is_some_and(|actor| {
                    actor.vitals.enabled && !actor.vitals.removed && actor.vitals.current.hp > 0
                });
                let finished = !alive
                    || animation
                        .poll()
                        .map_err(|error| {
                            anyhow::anyhow!("Action pose animation failed: {error:?}")
                        })?
                        .finished;
                if finished {
                    pose.animation = None;
                    if alive
                        && let Some(actor) = self.commands.battle().actor(slot)
                        && let Some(entity) = self.arena.actor(slot)
                        && let Some(controller) = RoleController::get_role_controller(entity)
                    {
                        let idle = idle_clip_with(clips, slot, actor);
                        let _ = controller
                            .inner::<RoleController>()
                            .try_play_anim(idle, RoleAnimationRepeatMode::Loop);
                    }
                }
            }
            let impact = if pose.skill_impact.as_ref().is_some_and(|impact| {
                now >= impact.at && (!impact.wait_for_pose || pose.animation.is_none())
            }) {
                pose.skill_impact.take()
            } else {
                None
            };
            if pose.animation.is_none()
                && pose.visuals.is_empty()
                && pose.active_effects.is_empty()
                && pose.skill_impact.is_none()
            {
                self.action_poses[slot] = None;
            }
            if let Some(impact) = impact {
                self.resolve_skill_impact(impact.command, slot, now, report)?;
            }
        }
        if let Some(layout) = &mut self.combined_layout
            && layout
                .impact
                .as_ref()
                .is_some_and(|impact| now >= impact.at)
        {
            let impact = layout.impact.take().unwrap();
            self.apply_combined_impact(impact, now, report)?;
        }
        if let Some(layout) = &self.combined_layout
            && layout.impact.is_none()
            && layout
                .participants
                .iter()
                .all(|&slot| self.action_poses[slot].is_none())
        {
            let layout = self.combined_layout.take().unwrap();
            self.arena
                .restore_combined_action_layout(self.commands.battle(), layout.hid_slot10);
            if let Some((id, source, combined_id)) = self.waiting_combined.pop_front() {
                self.resolve_combined_ready(id, source, combined_id, now, report)?;
            }
        }
        Ok(())
    }

    pub(super) fn flee_banner_active(&self) -> bool {
        self.action_banners.iter().any(|banner| banner.is_flee)
    }

    fn prepare_victory_cleanup(&mut self) -> Result<()> {
        if let Some(layout) = self.combined_layout.take() {
            self.arena
                .restore_combined_action_layout(self.commands.battle(), layout.hid_slot10);
        }
        if self.victory_opacity.is_some() {
            return Ok(());
        }
        let mut restores = std::array::from_fn(|_| None);
        for (slot, restore) in restores.iter_mut().enumerate() {
            if self
                .commands
                .battle()
                .actor(slot)
                .is_some_and(|actor| actor.vitals.enabled)
            {
                *restore = Some(ActorOpacityRestore::new(
                    self.arena
                        .actor(slot)
                        .context("Missing victory opacity actor")?,
                    self.time,
                )?);
            }
        }
        self.pending_cleanup_audio = victory_cleanup_cues(self.commands.battle());
        // Native 0x4f8af0 clears condition23 even when already absent or disabled.
        self.commands.clear_victory_invulnerability();
        for slot in 0..5 {
            if let Some(entity) = self.arena.actor(slot) {
                apply_heading(&mut entity.transform().borrow_mut(), rest_yaw(slot));
            }
        }
        self.victory_opacity = Some(restores);
        Ok(())
    }

    fn restore_defeat_opacity(&mut self) -> Result<()> {
        if self.defeat_opacity_restored {
            return Ok(());
        }
        // Native 0x4f7a83 tests presence only, after selecting defeat phase7.
        for slot in 0..ACTOR_SLOTS {
            if let Some(actor) = self.commands.battle().actor(slot) {
                restore_status_opacity(
                    &self.arena.actor(slot).context("Missing defeat actor")?,
                    actor.vitals.invulnerable,
                )?;
            }
        }
        self.defeat_opacity_restored = true;
        Ok(())
    }

    fn accept_rendered_turns(&mut self, report: &mut PresentationHostStep) -> Result<()> {
        if self.blocked.is_none() {
            let visible = std::array::from_fn(|slot| self.arena.actor(slot).is_some());
            let mut actor_idle = self.actor_idle();
            for (slot, idle) in actor_idle.iter_mut().enumerate().skip(5) {
                if self
                    .commands
                    .battle()
                    .actor(slot)
                    .is_some_and(|actor| actor.turn_escape_chance > 0)
                {
                    // An empty task queue can still belong to an action group between callbacks.
                    *idle &= self.queued[slot].is_none()
                        && self.melees[slot].is_none()
                        && self.casts[slot].is_none();
                }
            }
            let gates = TurnGates {
                actor_idle,
                ui_open: self.ui.is_open(),
                external_mode_allows_turns: self.turns_allowed,
            };
            let now = self.time;
            let groups = &mut self.groups;
            let feedbacks = &mut self.feedbacks;
            let turns = self
                .commands
                .accept_turns_with_notices(gates, visible, |root, target, notice| {
                    publish_feedback_group(groups, feedbacks, root, target, notice, now)
                })
                .map_err(|error| anyhow::anyhow!("Cannot accept rendered actor turn: {error:?}"))?;
            self.round_limit_reached |= turns.round_limit_reached;
            self.apply_death_presentations()?;
            let disabled = self.commands.normalize_resources();
            for (slot, disabled) in disabled.into_iter().enumerate() {
                report.disabled[slot] |= disabled;
            }
            for turn in &turns.turns {
                if let Some(meter) = turn.escape_meter {
                    let slot = turn.source;
                    let entity = self.arena.actor(slot).context("Missing escaping enemy")?;
                    // PAL3 0x5011b0 / 0x50f590: retire only after running to native (800, 0, 800).
                    self.enemy_escapes[slot] = Some(StandardTravel::new(
                        slot,
                        entity.transform().borrow().position(),
                        reflected(radiance::math::Vec3::new(800., 0., 800.)),
                    )?);
                    self.ui.timeline.set_departing(slot, Some(meter));
                    continue;
                }
                for tick in &turn.poison {
                    if tick.hp_change < 0 {
                        self.receive_damage(turn.source)?;
                    }
                }
            }
            report.turns = Some(turns);
        }
        Ok(())
    }

    fn spell_names_suppressed(&self) -> bool {
        self.ending
            .as_ref()
            .and_then(|ending| ending.suppresses_spell_names())
            .or_else(|| self.effect_camera.suppresses_spell_names())
            .unwrap_or_else(|| self.entry.suppresses_spell_names())
    }

    fn advance_presentations(
        &mut self,
        delta_sec: f64,
        report: &mut PresentationHostStep,
    ) -> Result<()> {
        // Native 4fc0a0 scans groups before 5054f0 publishes a new camera flag.
        let names_suppressed = self.spell_names_suppressed();
        self.apply_death_presentations()?;
        for slot in 0..ACTOR_SLOTS {
            if self.melees[slot]
                .as_ref()
                .is_none_or(|melee| melee.death_released())
                && self.guards[slot].is_none()
                && self.casts[slot].is_none()
                && self.action_poses[slot]
                    .as_ref()
                    .is_none_or(|pose| pose.animation.is_none())
            {
                self.advance_unowned(slot, delta_sec, report)?;
            }
        }
        self.advance_lineup_moves(delta_sec, report)?;
        self.advance_action_poses(report)?;
        // Native 4fca80 scans groups in ascending group-slot order (0..256),
        // not actor-slot order. Clearing the text queue precedes 4fca80, and
        // scanning live slots preserves same-scan later-slot execution vs
        // deferred earlier-hole callbacks.
        self.feedback_draws.clear();
        let visible = std::array::from_fn(|slot| self.arena.actor(slot).is_some());
        for group_slot in 0..256 {
            if self.groups.retire_if_finished_at(group_slot).is_some() {
                self.feedbacks[group_slot] = None;
                continue;
            }
            let Some((group_id, live)) = self.groups.running_at(group_slot) else {
                continue;
            };
            match live {
                LiveGroup::Cast { slot, .. } => {
                    self.advance_cast_group(group_id, slot, names_suppressed, visible, report)?;
                }
                LiveGroup::Guard { slot, id } => {
                    self.advance_guard_group(group_id, slot, id, report)?;
                }
                LiveGroup::Melee { slot, id } => {
                    self.advance_melee_group(group_id, slot, id, delta_sec, visible, report)?;
                    if self.blocked.is_some() {
                        break;
                    }
                }
                LiveGroup::Feedback { slot, kind } => {
                    self.advance_feedback_group(group_id, group_slot, slot, kind);
                }
                LiveGroup::WheelTransform(_) => self.advance_wheel_transform(group_id, report)?,
            }
        }
        // Native 503cf0 decays stacking offsets after the group scan.
        decay_offsets(&mut self.feedback_offsets, delta_sec);
        let mut effect_action_commands = Vec::new();
        if let Some(effects) = &mut self.effects {
            let cues = effects
                .world
                .advance_to(self.time)
                .map_err(|error| anyhow::anyhow!("Effect world failed: {error:?}"))?;
            if let Some(impulse) = effects.world.take_quake_impulse() {
                self.stage_quake.trigger(impulse);
            }
            if let Some(command) = effects.world.take_camera_command() {
                match command {
                    super::camera_playback::EffectCameraCommand::Stop => {
                        self.effect_camera.stop();
                    }
                    super::camera_playback::EffectCameraCommand::Run(group_id) => {
                        #[cfg(not(vita))]
                        if let Some(tracks) = effects
                            .camera_catalog
                            .as_ref()
                            .and_then(|catalog| catalog.group(group_id).ok())
                        {
                            self.effect_camera.start(tracks, self.time);
                        }
                    }
                }
            }
            effect_action_commands = effects.world.take_action_commands();
            #[cfg(not(vita))]
            effects.sync_models(&self.arena.scene);
            report.effect_audio.extend(cues);
        }
        if !effect_action_commands.is_empty() {
            self.apply_effect_action_commands(effect_action_commands);
        }
        if self.effect_camera.active() {
            self.effect_camera
                .update_camera(&mut self.arena.scene.camera_mut(), self.time)?;
            self.stage_quake_applied_y = 0.0;
        }
        self.apply_stage_quake(delta_sec as f32);
        for (slot, disabled) in self.commands.normalize_resources().into_iter().enumerate() {
            report.disabled[slot] |= disabled;
        }
        if self.blocked.is_some() {
            return Ok(());
        }
        self.apply_melee_hit_reactions(report)?;
        self.advance_enemy_escapes(delta_sec)?;
        for restore in self.victory_opacity.iter_mut().flatten().flatten() {
            restore.advance_to(self.time, false)?;
        }
        Ok(())
    }

    fn advance_enemy_escapes(&mut self, delta_sec: f64) -> Result<()> {
        for (slot, travel) in self.enemy_escapes.iter_mut().enumerate() {
            let Some(motion) = travel else { continue };
            let entity = self.arena.actor(slot).context("Missing escaping enemy")?;
            let step = motion.advance(delta_sec, true)?;
            if step.start_animation {
                let controller = RoleController::get_role_controller(entity.clone())
                    .context("Missing escaping enemy controller")?;
                if !controller
                    .inner::<RoleController>()
                    .try_play_anim("z3", RoleAnimationRepeatMode::Loop)
                {
                    bail!("Cannot play enemy retreat animation z3 at slot {slot}");
                }
            }
            let transform = entity.transform();
            let mut transform = transform.borrow_mut();
            if let Some(yaw) = step.yaw_degrees {
                apply_heading(&mut transform, yaw);
            }
            transform.set_position(&step.position);
            if step.finished {
                entity.set_visible(false);
                self.ui.timeline.set_departing(slot, None);
                *travel = None;
            }
        }
        Ok(())
    }

    fn advance_cast_group(
        &mut self,
        group_id: GroupId,
        slot: usize,
        names_suppressed: bool,
        visible: [bool; ACTOR_SLOTS],
        report: &mut PresentationHostStep,
    ) -> Result<()> {
        if self.casts[slot]
            .as_ref()
            .is_none_or(|cast| cast.awaiting_peach_beast_death_swap(&self.commands))
        {
            return Ok(());
        }
        // Earlier physical markers in this scan may have killed this
        // caster. Publish that state before admitting a timed packet.
        for (slot, disabled) in self.commands.normalize_resources().into_iter().enumerate() {
            report.disabled[slot] |= disabled;
        }
        let at_rest = self.at_rest()?;
        let current = self.casts[slot].as_mut().unwrap();
        let target = current.target();
        let (data, _) = self
            .trial_casting
            .as_ref()
            .context("Missing casting data")?;
        let now = self.time;
        let groups = &mut self.groups;
        let feedbacks = &mut self.feedbacks;
        let mut step = current.advance_with_notices(
            &mut self.commands,
            now,
            at_rest,
            data,
            names_suppressed,
            visible,
            |root, target, notice| {
                publish_feedback_group(groups, feedbacks, root, target, notice, now)
            },
        )?;
        if !step.visuals.is_empty()
            && let Some(effects) = &mut self.effects
        {
            let spell = data.magic(step.spell_id).context("Unknown spell visual")?;
            for &stage in &step.visuals {
                effects.spawn_stage(self.arena.visual_anchors(), stage, slot, target, spell)?;
            }
        }
        self.ui.advance_spell_name(slot, step.spell_id, step.name);
        if let Some(reaction) = step.reaction.take() {
            report.reactions.push((slot, reaction));
        }
        if step.finished {
            self.actor_tasks[slot] = current.take_tasks();
            self.casts[slot] = None;
            self.groups.complete_group(group_id, 0);
        }
        if let Some(effect) = step
            .callback
            .as_ref()
            .and_then(|callback| callback.effect.as_ref())
        {
            if effect.pal3a_self_destruct
                && let Some(effects) = &mut self.effects
            {
                // HandleSuicide uses the caster's current XYZ before death presentation.
                let caster = self
                    .arena
                    .actor(slot)
                    .context("Missing self-destruct caster")?;
                let pos = caster.transform().borrow().position();
                for id in [324, 325] {
                    effects.spawn_effect_at(id, [-pos.x, pos.y, -pos.z])?;
                }
            }
            if effect.formations_shuffled {
                self.finish_lineup_moves_for_snap(report)?;
                self.arena.sync_party_formations(self.commands.battle());
            }
            if effect.flee_requested {
                let escaped = !self.no_flee;
                let caption = if escaped {
                    report.escaped = true;
                    self.flee_labels.0.clone()
                } else {
                    self.flee_labels.1.clone()
                };
                self.show_action_banner(slot, caption, now, 3.0, true, true);
            }
        }
        self.apply_death_presentations()?;
        let recipients: Vec<_> = step
            .callback
            .as_ref()
            .and_then(|callback| callback.effect.as_ref())
            .map(|effect| {
                effect
                    .targets
                    .iter()
                    // 0x4f2eef adds the actor callback only for negative damage.
                    // Poison application alone does not play a hit animation.
                    .filter(|target| !target.missed && target.hp_change < 0)
                    .map(|target| target.target)
                    .collect()
            })
            .unwrap_or_default();
        for (slot, disabled) in self.commands.normalize_resources().into_iter().enumerate() {
            report.disabled[slot] |= disabled;
        }
        for target in recipients {
            self.receive_damage(target)?;
        }
        report.casts.push((slot, step));
        Ok(())
    }

    fn advance_guard_group(
        &mut self,
        group_id: GroupId,
        slot: usize,
        id: ActionId,
        report: &mut PresentationHostStep,
    ) -> Result<()> {
        let Some(current) = &mut self.guards[slot] else {
            return Ok(());
        };
        let mut step = current.advance(&mut self.commands)?;
        if let Some(reaction) = step.reaction.take() {
            report.reactions.push((slot, reaction));
        }
        if step.finished {
            self.actor_tasks[slot] = current.take_tasks();
            self.guards[slot] = None;
            self.groups.complete_group(group_id, 0);
            self.command_groups.remove(&id);
            if !step.cancelled {
                self.guard_idle_playback[slot] = Some(self.actor_playback(slot)?);
            }
        }
        report.guards.push((slot, step));
        Ok(())
    }

    #[cfg(not(vita))]
    fn spawn_enemy_attack_cues(
        &mut self,
        source: usize,
        target: usize,
        markers: usize,
    ) -> Result<()> {
        if source < 5 || markers == 0 || self.commands.battle().game() != crate::GameType::PAL3A {
            return Ok(());
        }
        let (Some((data, _)), Some(effects)) = (&self.trial_casting, &mut self.effects) else {
            return Ok(());
        };
        let role = self
            .commands
            .battle()
            .actor(source)
            .and_then(|actor| actor.role_id)
            .and_then(|id| data.combat_role(id))
            .context("Missing PAL3A enemy attack role")?;
        // PAL3A 0x5020ac: cues 122 and 126 play audio only, with no ground group.
        let group = match role.normal_attack_cue as i32 {
            121 => 216,
            123 => 273,
            124 => 218,
            125 => 219,
            cue @ 127..=133 => cue + 93,
            _ => return Ok(()),
        };
        let rest = self.arena.rest_positions[target]
            .context("Missing PAL3A enemy attack target rest position")?;
        for _ in 0..markers {
            effects.spawn_effect_at(group, [-rest.x, 0., -rest.z])?;
        }
        Ok(())
    }

    fn advance_protect_admission(
        &mut self,
        source: usize,
        id: ActionId,
        report: &mut PresentationHostStep,
    ) -> Result<()> {
        let battle = self.commands.battle();
        if source < 5 || battle.game() != crate::GameType::PAL3A {
            return Ok(());
        }
        let Some(melee) = self.melees[source]
            .as_ref()
            .filter(|melee| melee.can_schedule_protect(&self.commands))
        else {
            return Ok(());
        };
        let target = melee.target();
        if melee.protect_stage == ProtectStage::Submitted
            || !battle.protect_heroine_slots().contains(&target)
        {
            return Ok(());
        }
        if melee.protect_stage == ProtectStage::Unregistered {
            if !battle.has_protect_eligibility(target)
                || !self.actor_idle()[0]
                || !self.arena.actor_at_rest(0)?
                || !self.arena.actor_at_rest(target)?
            {
                return Ok(());
            }
            let attacker = self
                .arena
                .actor(source)
                .context("Missing Protect attacker")?;
            let heroine = self.arena.actor(target).context("Missing Protect target")?;
            let distance = super::movement::length(Vec3::sub(
                &attacker.transform().borrow().position(),
                &heroine.transform().borrow().position(),
            ));
            if !(distance > 50. && distance < 120.) {
                return Ok(());
            }
            self.melees[source].as_mut().unwrap().protect_stage = ProtectStage::Pending;
        }

        // The child action belongs to Nangong Huang, not the targeted heroine.
        // Its packet names him as source and the heroine as target (0x4f054a).
        if !self.actor_idle()[0]
            || self.queued[0].is_some()
            || !self.commands.battle().actor(0).is_some_and(|actor| {
                actor.vitals.enabled && !actor.vitals.removed && actor.vitals.current.hp > 0
            })
        {
            return Ok(());
        }
        let protector = self.arena.actor(0).context("Missing Protect actor")?;
        let protector_pos = protector.transform().borrow().position();
        let heroine_rest =
            self.arena.rest_positions[target].context("Missing Protect target rest position")?;
        let attacker_rest =
            self.arena.rest_positions[source].context("Missing Protect attacker rest position")?;
        let destination =
            super::movement::protect_destination(protector_pos, heroine_rest, attacker_rest)?;
        let travel = ActorTravel::new_protect(
            protector,
            0,
            destination,
            self.commands.battle().action_clips(),
        )?;
        let tasks = &mut self.actor_tasks[0];
        let owner = id.task_owner();
        if !tasks.acquire(owner, true) {
            return Ok(());
        }
        if let Err(error) = tasks.push(
            owner,
            ActorTaskMode::Append,
            Phase::Protect(ProtectStep::MoveIn(travel)),
        ) {
            let _ = tasks.release(owner);
            bail!("Cannot submit Protect choreography: {error:?}");
        }
        self.clear_actor_idle_state(0);
        self.melees[source].as_mut().unwrap().protect_stage = ProtectStage::Submitted;
        report.protect_actions += 1;
        Ok(())
    }

    fn release_protect_pose(&mut self, slot: usize, attack: Option<ActionId>) -> Result<()> {
        let Some((owner, true)) = self.actor_tasks[slot].owner() else {
            return Ok(());
        };
        let is_protect = matches!(
            self.actor_tasks[slot]
                .tasks()
                .first()
                .map(|task| &task.payload),
            Some(Phase::Protect(_))
        );
        if !is_protect {
            return Ok(());
        }
        if attack.is_some_and(|attack| attack.task_owner() != owner) {
            return Ok(());
        }
        let alive = self.commands.battle().actor(slot).is_some_and(|actor| {
            actor.vitals.enabled && !actor.vitals.removed && actor.vitals.current.hp > 0
        });
        if attack.is_some()
            && alive
            && let Some(rest_pos) = self.arena.rest_positions[slot]
            && !self.arena.actor_at_rest(slot)?
        {
            if matches!(
                self.actor_tasks[slot]
                    .tasks()
                    .first()
                    .map(|task| &task.payload),
                Some(Phase::Protect(ProtectStep::Return(_)))
            ) {
                return Ok(());
            }
            let entity = self.arena.actor(slot).context("Missing Protect actor")?;
            let travel = ActorTravel::new_with_clips(
                entity,
                slot,
                None,
                rest_pos,
                self.commands.battle().action_clips(),
            )?;
            if let Some(task) = self.actor_tasks[slot].tasks_mut().first_mut() {
                task.payload = Phase::Protect(ProtectStep::Return(travel));
            }
            return Ok(());
        }
        let playback = match self.actor_tasks[slot]
            .tasks()
            .first()
            .map(|task| &task.payload)
        {
            Some(Phase::Protect(ProtectStep::Pose(playback))) => *playback,
            _ => None,
        };
        self.actor_tasks[slot]
            .release(owner)
            .map_err(|error| anyhow::anyhow!("Cannot release Protect pose: {error:?}"))?;
        if playback.is_some() && self.actor_playback(slot).ok() == playback && alive {
            let entity = self.arena.actor(slot).context("Missing Protect actor")?;
            let controller = RoleController::get_role_controller(entity)
                .context("Missing Protect controller")?;
            play_reaction_idle(
                self.commands.battle(),
                slot,
                controller.inner::<RoleController>(),
            )?;
        }
        Ok(())
    }

    fn advance_melee_group(
        &mut self,
        group_id: GroupId,
        slot: usize,
        id: ActionId,
        delta_sec: f64,
        visible: [bool; ACTOR_SLOTS],
        report: &mut PresentationHostStep,
    ) -> Result<()> {
        self.advance_protect_admission(slot, id, report)?;
        let Some(current) = &mut self.melees[slot] else {
            return Ok(());
        };
        if let Some((source, target)) = current.pending_approach() {
            current.refresh_approach(self.arena.melee_contact(
                self.commands.battle(),
                source,
                target,
            )?)?;
        }
        let now = self.time;
        let groups = &mut self.groups;
        let feedbacks = &mut self.feedbacks;
        let steal_data = self.ui.spell_data_ref().cloned();
        let steal_inventory = self.ui.inventory_mut().zip(steal_data.as_deref());
        let step = current.advance_with_notices(
            &mut self.commands,
            delta_sec,
            true,
            |target| self.arena.actor_at_rest(target),
            || false,
            visible,
            |root, target, notice| {
                publish_feedback_group(groups, feedbacks, root, target, notice, now)
            },
            steal_inventory,
        )?;
        if let Some((effect_id, pos)) = step.travel_particle
            && let Some(effects) = &mut self.effects
        {
            effects.spawn_effect_at(effect_id as i32, [-pos.x, pos.y, -pos.z])?;
        }
        let title_source = if self.commands.battle().game() == crate::GameType::PAL3A {
            NormalAttackTitleSource::from_slot(slot)
        } else {
            None
        };
        if let Some(source) = title_source {
            for &critical in &step.packet_criticals {
                // PAL3A credits the critical roll first, regardless of the target outcome.
                if critical {
                    report
                        .attack_title_events
                        .push(AttackTitleEvent::for_critical(source));
                }
                report
                    .attack_title_events
                    .push(AttackTitleEvent::Normal(source));
            }
        }
        for hit in &step.hits {
            if let Some(item_id) = hit.stolen_player_item {
                report.stolen_player_items.push(item_id);
            }
            #[cfg(not(vita))]
            if self.commands.battle().game() == crate::GameType::PAL3A
                && slot < 5
                && hit.critical
                && hit.outcome == super::battle::AttackOutcome::Hit
                && let Some(target) = hit.recipient.filter(|&target| target >= 5)
                && self
                    .commands
                    .battle()
                    .actor(slot)
                    .is_some_and(|actor| actor.weapon_subtype != 5)
                && let Some(effects) = &mut self.effects
            {
                // PAL3A 0x4e241a places the critical burst at the struck enemy's current XYZ.
                let entity = self
                    .arena
                    .actor(target)
                    .context("Missing critical-hit target")?;
                let pos = entity.transform().borrow().position();
                effects.spawn_effect_at(470, [-pos.x, pos.y, -pos.z])?;
            }
        }
        if step.cancelled {
            self.blocked = Some(
                step.failure
                    .clone()
                    .unwrap_or_else(|| "Invalidated melee presentation".into()),
            );
            self.commands.set_active(false);
            self.commands.set_running(false);
        }
        if step.released_reaction.is_some() || (step.finished && !current.death_released()) {
            self.actor_tasks[slot] = current.take_tasks();
        }
        #[cfg(not(vita))]
        let target = current.target();
        if step.cancelled {
            self.melees[slot] = None;
            self.retire_command_group(id);
        } else if step.finished {
            self.melees[slot] = None;
            self.groups.complete_group(group_id, 0);
        }
        if slot >= 5 && (step.cancelled || step.finished) {
            self.release_protect_pose(0, Some(id))?;
        }
        if step.cancelled {
            self.cancel_selection();
        }
        #[cfg(not(vita))]
        self.spawn_enemy_attack_cues(slot, target, step.attack_markers)?;
        self.apply_death_presentations()?;
        report.melees.push((slot, step));
        Ok(())
    }

    fn advance_feedback_group(
        &mut self,
        group_id: GroupId,
        group_slot: usize,
        slot: usize,
        kind: FeedbackKind,
    ) {
        let Some(feedback) = self.feedbacks[group_slot].as_mut() else {
            return;
        };
        let anchor = match kind {
            FeedbackKind::Number { .. } => self
                .arena
                .actor(slot)
                .map(|entity| entity.transform().borrow().position())
                .or(self.arena.rest_positions[slot]),
            FeedbackKind::Miss | FeedbackKind::Money { .. } | FeedbackKind::Witch { .. } => {
                self.arena.rest_positions[slot].or_else(|| {
                    self.arena
                        .actor(slot)
                        .map(|entity| entity.transform().borrow().position())
                })
            }
        };
        if let Some(pos) = anchor {
            let camera = self.arena.scene.camera();
            if let Some(draw) = feedback.advance(
                self.time,
                [pos.x, pos.y, pos.z],
                &mut self.feedback_offsets[slot],
                self.commands.rng_mut(),
                |world| project_world_to_ndc(&camera, world),
                self.feedback_viewport,
            ) {
                self.feedback_draws.push(FloatingFeedback {
                    group: group_id,
                    slot,
                    text: kind.text(&self.money_suffix, &self.witch_label),
                    position: draw.position,
                    color: draw.color,
                });
            }
        }
        if feedback.finished() {
            self.groups.finish_first_callback(group_id, 0);
        }
    }

    fn apply_melee_hit_reactions(&mut self, report: &mut PresentationHostStep) -> Result<()> {
        for (_, melee) in &report.melees {
            if let Some(slot) = melee.released_reaction {
                self.queue_reaction(slot)?;
                // Physical release is a central transition, not an actor-task
                // dispatch; group6 can start its reaction in this same scan.
                let mut reaction_report = PresentationHostStep::default();
                self.advance_unowned(slot, 0., &mut reaction_report)?;
                report.reactions.extend(reaction_report.reactions);
            }
            if let Some((slot, reaction)) = &melee.reaction {
                report.reactions.push((
                    *slot,
                    ReactionStep {
                        sound: reaction.sound,
                        footstep_volume: reaction.footstep_volume,
                        over: reaction.over,
                        hidden: reaction.hidden,
                        finished: reaction.finished,
                    },
                ));
            }
            for hit in &melee.hits {
                let Some(slot) = hit.recipient else { continue };
                if melee.queued_reaction == Some(slot) {
                    continue;
                }
                if let Some(recipient) = self.melees[slot]
                    .as_mut()
                    .filter(|melee| !melee.death_released())
                {
                    recipient.receive_hit(&self.commands, hit)?;
                    continue;
                }
                if let Some(recipient) = &mut self.guards[slot] {
                    recipient.receive_hit(&self.commands, hit)?;
                    continue;
                }
                if let Some(recipient) = &mut self.casts[slot] {
                    recipient.receive_damage(&self.commands)?;
                    continue;
                }
                self.queue_reaction(slot)?;
            }
        }
        Ok(())
    }

    fn receive_damage(&mut self, slot: usize) -> Result<()> {
        self.apply_death_presentations()?;
        if let Some(recipient) = self.melees[slot]
            .as_mut()
            .filter(|melee| !melee.death_released())
        {
            recipient.receive_damage(&self.commands)
        } else if let Some(recipient) = &mut self.guards[slot] {
            recipient.receive_damage(&self.commands)
        } else if let Some(recipient) = &mut self.casts[slot] {
            recipient.receive_damage(&self.commands)
        } else {
            if let Some(pose) = self.action_poses[slot].as_mut() {
                pose.animation = None;
            }
            self.queue_reaction(slot)
        }
    }

    fn allocate_live_group(
        &mut self,
        kind: i32,
        source: usize,
        auto_release: bool,
        callbacks: usize,
        action_id: ActionId,
        payload: LiveGroup,
    ) -> Result<GroupId> {
        let mut packet = [0u32; 11];
        packet[2] = source as u32;
        let group_id = self
            .groups
            .allocate(kind, Some(packet), auto_release, &mut self.commands)
            .context("Presentation group pool exhausted")?;
        for index in 0..callbacks {
            let callback = if index + 1 == callbacks {
                GroupCallback::ActorReturn(payload)
            } else {
                GroupCallback::Function(payload)
            };
            self.groups
                .register(group_id, callback, -1., 0., &mut self.commands)
                .context("Cannot register live presentation callback")?;
        }
        assert!(self.groups.start(group_id, self.time));
        self.command_groups.insert(action_id, group_id);
        Ok(group_id)
    }

    fn retire_command_group(&mut self, id: ActionId) {
        if let Some(group_id) = self.command_groups.remove(&id) {
            self.groups.retire(group_id);
        }
    }

    fn apply_death_presentations(&mut self) -> Result<()> {
        for (slot, died) in self.commands.take_deaths().into_iter().enumerate() {
            if died {
                self.ui.notify_death(slot);
                if let Some(guard) = &mut self.guards[slot] {
                    let guard_id = guard.id();
                    guard.cancel_for_death(&mut self.commands)?;
                    self.actor_tasks[slot] = guard.take_tasks();
                    self.guards[slot] = None;
                    self.retire_command_group(guard_id);
                }
                if let Some(pose) = self.action_poses[slot].as_mut() {
                    pose.animation = None;
                }
                restore_death_opacity(&self.arena.actor(slot).context("Missing death actor")?)?;
            }
        }
        Ok(())
    }

    fn actor_playback(&self, slot: usize) -> Result<(u64, u64)> {
        let entity = self.arena.actor(slot).context("Missing reaction entity")?;
        let controller =
            RoleController::get_role_controller(entity).context("Missing reaction controller")?;
        let role = controller.inner::<RoleController>();
        if !role.is_active() || role.auto_play_idle() {
            bail!("Invalidated reaction role");
        }
        Ok((
            role.playback_id(),
            role.active_animation()
                .inner::<AnimatedMeshComponent>()
                .playback_id(),
        ))
    }

    fn validate_reaction_playback(&self, slot: usize) -> Result<()> {
        if let Some(playback) = self.reaction_playback[slot] {
            if self.actor_playback(slot)? != playback {
                bail!("Invalidated unowned reaction playback");
            }
        }
        Ok(())
    }

    fn restore_expired_guard_idle(&mut self, source: usize) -> Result<()> {
        if self.guard_idle_playback[source].is_some() {
            self.validate_guard_idle(source)?;
            let entity = self
                .arena
                .actor(source)
                .context("Missing guard idle actor")?;
            let controller = RoleController::get_role_controller(entity).unwrap();
            let role = controller.inner::<RoleController>();
            let idle = super::reaction_presentation::idle_clip_with(
                self.commands.battle().action_clips(),
                source,
                self.commands.battle().actor(source).unwrap(),
            );
            if (role.active_animation_name() != idle
                || peach_beast_model(self.commands.battle(), source, role))
                && !role.try_play_anim(idle, crate::openpal3::scene::RoleAnimationRepeatMode::Loop)
            {
                bail!("Cannot restore expired guard idle");
            }
            self.guard_idle_playback[source] = None;
        }
        Ok(())
    }

    fn validate_guard_idle(&self, slot: usize) -> Result<()> {
        if self.guard_idle_playback[slot]
            .is_some_and(|playback| self.actor_playback(slot).ok() != Some(playback))
        {
            bail!("Invalidated guard idle playback");
        }
        Ok(())
    }

    fn validate_preparation_idle(&self, slot: usize) -> Result<()> {
        if self.preparation_idle_playback[slot]
            .is_some_and(|playback| self.actor_playback(slot).ok() != Some(playback))
        {
            bail!("Invalidated preparation idle playback");
        }
        Ok(())
    }

    fn advance_preparation_idle(
        &mut self,
        slot: usize,
        report: &mut PresentationHostStep,
    ) -> Result<bool> {
        let preparing = slot < 5
            && self.queued[slot].is_some_and(|id| self.commands.is_spell_preparing(id))
            && self.commands.battle().actor(slot).is_some_and(|actor| {
                actor.vitals.enabled && !actor.vitals.removed && actor.vitals.current.hp > 0
            });
        if !preparing && self.preparation_idle_playback[slot].is_none() {
            return Ok(false);
        }
        self.validate_preparation_idle(slot)?;
        self.validate_guard_idle(slot)?;
        if let Some(reaction) = &self.idle_reactions[slot] {
            reaction.validate(self.commands.battle())?;
        }
        let controller = RoleController::get_role_controller(
            self.arena
                .actor(slot)
                .context("Missing preparation actor")?,
        )
        .context("Missing preparation controller")?;
        let role = controller.inner::<RoleController>();
        let clips = self.commands.battle().action_clips();
        let clip = if preparing {
            clips.magic_wait
        } else {
            super::reaction_presentation::idle_clip_with(
                clips,
                slot,
                self.commands.battle().actor(slot).unwrap(),
            )
        };
        if !preparing && peach_beast_model(self.commands.battle(), slot, role) {
            play_reaction_idle(self.commands.battle(), slot, role)?;
        } else if role.active_animation_name() != clip
            && !role.try_play_anim(clip, RoleAnimationRepeatMode::Loop)
        {
            bail!("Cannot select preparation default {clip}");
        }
        self.preparation_idle_playback[slot] = if preparing {
            Some(self.actor_playback(slot)?)
        } else {
            None
        };
        self.guard_idle_playback[slot] = if !preparing && clip == clips.defence {
            Some(self.actor_playback(slot)?)
        } else {
            None
        };
        if self.idle_reactions[slot].take().is_some() {
            report.reactions.push((
                slot,
                ReactionStep {
                    finished: true,
                    ..Default::default()
                },
            ));
        }
        Ok(true)
    }

    fn queue_reaction(&mut self, slot: usize) -> Result<()> {
        self.release_protect_pose(slot, None)?;
        let entity = self.arena.actor(slot).context("Missing reaction actor")?;
        if self
            .commands
            .battle()
            .actor(slot)
            .is_some_and(|actor| actor.vitals.current.hp <= 0)
            && let Some(controller) = RoleController::get_role_controller(entity.clone())
            && peach_beast_model(
                self.commands.battle(),
                slot,
                controller.inner::<RoleController>(),
            )
        {
            // The death reaction is admitted by the human-model handoff.
            return Ok(());
        }
        self.validate_reaction_playback(slot)?;
        self.validate_guard_idle(slot)?;
        self.validate_preparation_idle(slot)?;
        if let Some(reaction) = &self.idle_reactions[slot] {
            reaction.validate(self.commands.battle())?;
        }
        HitReaction::preflight(self.commands.battle(), slot, &entity)?;
        if self.actor_tasks[slot].owner().is_some() {
            bail!("Unexpected unowned reaction queue owner");
        }
        self.actor_tasks[slot]
            .inject(ActorTaskMode::Interrupt, Phase::Reaction(None))
            .map_err(|error| anyhow::anyhow!("Cannot queue unowned reaction: {error:?}"))?;
        self.reaction_playback[slot] = Some(self.actor_playback(slot)?);
        self.idle_reactions[slot] = None;
        self.guard_idle_playback[slot] = None;
        self.preparation_idle_playback[slot] = None;
        Ok(())
    }

    fn advance_unowned(
        &mut self,
        slot: usize,
        delta_sec: f64,
        report: &mut PresentationHostStep,
    ) -> Result<()> {
        if let Some(task) = self.actor_tasks[slot].tasks_mut().first_mut()
            && let Phase::Protect(step) = &mut task.payload
        {
            let mut enter_pose = false;
            let mut finish_return = false;
            match step {
                ProtectStep::MoveIn(travel) => {
                    let travel_step = travel.advance(delta_sec, true)?;
                    if travel_step.finished {
                        enter_pose = true;
                    }
                }
                ProtectStep::Pose(_) => {}
                ProtectStep::Return(travel) => {
                    let travel_step = travel.advance(delta_sec, true)?;
                    if travel_step.finished {
                        finish_return = true;
                    }
                }
            }
            if enter_pose {
                let entity = self.arena.actor(slot).context("Missing Protect actor")?;
                apply_heading(&mut entity.transform().borrow_mut(), rest_yaw(slot));
                let controller = RoleController::get_role_controller(entity)
                    .context("Missing Protect controller")?;
                let role = controller.inner::<RoleController>();
                let clip = self.commands.battle().action_clips().defence;
                let playback = if role.try_play_anim(clip, RoleAnimationRepeatMode::Loop) {
                    Some((
                        role.playback_id(),
                        role.active_animation()
                            .inner::<AnimatedMeshComponent>()
                            .playback_id(),
                    ))
                } else {
                    log::debug!("PAL3A Protect actor {slot} has no {clip} pose");
                    None
                };
                if let Some(task) = self.actor_tasks[slot].tasks_mut().first_mut() {
                    task.payload = Phase::Protect(ProtectStep::Pose(playback));
                    task.initialized = true;
                }
            } else if finish_return {
                let owner = self.actor_tasks[slot].owner().map(|(owner, _)| owner);
                if let Some(owner) = owner {
                    self.actor_tasks[slot].release(owner).map_err(|error| {
                        anyhow::anyhow!("Cannot release Protect return: {error:?}")
                    })?;
                }
                let entity = self.arena.actor(slot).context("Missing Protect actor")?;
                apply_heading(&mut entity.transform().borrow_mut(), rest_yaw(slot));
                if self.commands.battle().actor(slot).is_some_and(|actor| {
                    actor.vitals.enabled && !actor.vitals.removed && actor.vitals.current.hp > 0
                }) {
                    let controller = RoleController::get_role_controller(entity)
                        .context("Missing Protect controller")?;
                    play_reaction_idle(
                        self.commands.battle(),
                        slot,
                        controller.inner::<RoleController>(),
                    )?;
                }
            }
            return Ok(());
        }
        if self.actor_tasks[slot].is_idle() {
            if self.advance_preparation_idle(slot, report)? {
                return Ok(());
            }
            if let Some(reaction) = &mut self.idle_reactions[slot] {
                let step = reaction.advance(self.commands.battle(), true)?;
                if step.finished {
                    self.idle_reactions[slot] = None;
                }
                report.reactions.push((slot, step));
            } else if slot < 5
                && let Some(actor) = self.commands.battle().actor(slot)
                && actor.vitals.enabled
                && actor.vitals.current.hp > 0
                && !actor.vitals.removed
            {
                let entity = self.arena.actor(slot).context("Missing revived actor")?;
                let controller = RoleController::get_role_controller(entity)
                    .context("Missing revived role controller")?;
                let role = controller.inner::<RoleController>();
                let clips = self.commands.battle().action_clips();
                if role.active_animation_name() == clips.dead {
                    let idle = idle_clip_with(clips, slot, actor);
                    if !role.try_play_anim(idle, RoleAnimationRepeatMode::Loop) {
                        bail!("Cannot restore revived actor idle {idle}");
                    }
                }
            }
            return Ok(());
        }
        self.validate_reaction_playback(slot)?;
        self.idle_reactions[slot] = None;
        let entity = self
            .arena
            .actor(slot)
            .context("Missing unowned reaction actor")?;
        let event = self.actor_tasks[slot].dispatch_event(|phase, initialized| -> Result<_> {
            let Phase::Reaction(reaction) = phase else {
                bail!("Unexpected unowned actor task");
            };
            if !*initialized {
                *reaction = Some(HitReaction::start(self.commands.battle(), slot, entity)?);
                *initialized = true;
            }
            let step = reaction
                .as_mut()
                .context("Missing initialized reaction")?
                .advance(self.commands.battle(), true)?;
            let finished = step.over || step.finished;
            report.reactions.push((slot, step));
            Ok(ActorTaskCallback {
                finished,
                ..Default::default()
            })
        })?;
        if let Some(Phase::Reaction(reaction)) = event.completed {
            self.idle_reactions[slot] = reaction;
        }
        // A callback that finishes this scan does not select a default until
        // the next scan; already-finished allocated tasks do permit it.
        if event.dispatched.is_none() {
            self.advance_preparation_idle(slot, report)?;
        }
        self.reaction_playback[slot] = if self.actor_tasks[slot].is_idle() {
            None
        } else {
            Some(self.actor_playback(slot)?)
        };
        Ok(())
    }
}

#[cfg(test)]
#[path = "presentation_host_tests.rs"]
mod tests;
