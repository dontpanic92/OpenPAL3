use std::{
    collections::{BTreeMap, BTreeSet},
    rc::Rc,
};

#[cfg(not(vita))]
use fileformats::pal3::effect::EffectTrack;
use fileformats::pal3::effect::{EffectCatalog, EffectKind, EffectObject, EffectTemplate};

use super::{
    action_playback::{ActionCommand, ActionPlayback},
    audio_playback::{AudioCue, AudioPlayback},
    bink_playback::{BinkCue, BinkPlayback},
    camera_playback::{CameraPlayback, EffectCameraCommand},
    cylinder_playback::{CylinderPlayback, CylinderTemplate},
    effect_instances::{EffectGroupIds, EffectInstancePool, InstanceError},
    effect_playback::{CallbackPlayback, PlaybackError, nested_effects},
    explosive_playback::{ExplosivePlayback, ExplosiveTemplate},
    grid_playback::{GridPlayback, GridTemplate},
    meteor_playback::{MeteorPlayback, MeteorTemplate},
    model_playback::{ModelPlayback, ModelPose, ModelTemplate},
    particle_playback::{ParticlePlayback, ParticleTemplate},
    quad_geometry::QuadTemplate,
    quad_primitives::QuadPrimitives,
    quad_timeline::QuadTimeline,
    quake_playback::{QuakeImpulse, QuakePlayback},
    shock_playback::{ShockPlayback, ShockTemplate},
    time_playback::TimePlayback,
};
#[cfg(not(vita))]
use super::{
    particle_playback::ParticleAsset, particle_shapes::ParticleRng, sparticle::SParticleAsset,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EffectWorldError {
    UnknownEffect(i32),
    Cycle(i32),
    Playback(PlaybackError),
    Instances(InstanceError),
    Faulted,
}

impl From<PlaybackError> for EffectWorldError {
    fn from(error: PlaybackError) -> Self {
        Self::Playback(error)
    }
}

impl From<InstanceError> for EffectWorldError {
    fn from(error: InstanceError) -> Self {
        Self::Instances(error)
    }
}

#[derive(Clone)]
struct PlannedObject {
    template: EffectTemplate,
    object: EffectObject,
}

impl PlannedObject {
    fn instantiate(
        &self,
        origin: [f32; 3],
        group: u32,
        now: f32,
    ) -> Result<Playback, EffectWorldError> {
        Ok(match self.template.kind {
            EffectKind::Callback => Playback::Callback(CallbackPlayback::from_template(
                &self.template,
                &self.object,
                origin,
                group,
                now,
            )?),
            EffectKind::Audio => Playback::Audio(AudioPlayback::from_template(
                &self.template,
                &self.object,
                now,
            )?),
            EffectKind::Quad => Playback::Quad(QuadPlayback::new(self, origin, now)?),
            EffectKind::Cylinder => {
                let template = Rc::new(CylinderTemplate::from_template(&self.template)?);
                let mut playback = CylinderPlayback::new(template, origin, now)?;
                for track in &self.object.tracks {
                    playback.schedule(track)?;
                }
                Playback::Cylinder(playback)
            }
            EffectKind::Shock => {
                let template = Rc::new(ShockTemplate::from_template(&self.template)?);
                let mut playback = ShockPlayback::new(template, origin, now)?;
                for track in &self.object.tracks {
                    playback.schedule(track)?;
                }
                Playback::Shock(playback)
            }
            EffectKind::Explosive => {
                let template = Rc::new(ExplosiveTemplate::from_template(&self.template)?);
                let mut playback = ExplosivePlayback::new(template, origin, now)?;
                for track in &self.object.tracks {
                    playback.schedule(track)?;
                }
                Playback::Explosive(playback)
            }
            EffectKind::Grid => {
                let template = Rc::new(GridTemplate::from_template(&self.template)?);
                let mut playback = GridPlayback::new(template, origin, now)?;
                for track in &self.object.tracks {
                    playback.schedule(track)?;
                }
                Playback::Grid(playback)
            }
            EffectKind::Meteor => {
                let template = Rc::new(MeteorTemplate::from_template(&self.template)?);
                let mut playback = MeteorPlayback::new(template, origin, now)?;
                for track in &self.object.tracks {
                    playback.schedule(track)?;
                }
                Playback::Meteor(playback)
            }
            EffectKind::Model => {
                let template = Rc::new(ModelTemplate::from_template(&self.template)?);
                let mut playback = ModelPlayback::new(template, origin, now)?;
                for track in &self.object.tracks {
                    playback.schedule(track)?;
                }
                Playback::Model(playback)
            }
            EffectKind::Quake => {
                let mut playback = QuakePlayback::new(&self.template, now)?;
                for track in &self.object.tracks {
                    playback.schedule(track)?;
                }
                Playback::Quake(playback)
            }
            EffectKind::Camera => {
                let mut playback = CameraPlayback::new(&self.template, now)?;
                for track in &self.object.tracks {
                    playback.schedule(track)?;
                }
                Playback::Camera(playback)
            }
            EffectKind::Action => {
                let mut playback = ActionPlayback::new(&self.template, now)?;
                for track in &self.object.tracks {
                    playback.schedule(track)?;
                }
                Playback::Action(playback)
            }
            EffectKind::Bink => {
                let mut playback = BinkPlayback::new(&self.template, now)?;
                for track in &self.object.tracks {
                    playback.schedule(track)?;
                }
                Playback::Bink(playback)
            }
            EffectKind::Time => {
                let mut playback = TimePlayback::new(&self.template, now)?;
                for track in &self.object.tracks {
                    playback.schedule(track)?;
                }
                Playback::Time(playback)
            }
            EffectKind::Particle | EffectKind::SParticle => Playback::Particle(
                ParticlePlayback::new(&self.template, &self.object.tracks, origin, now)?,
            ),
            _ => return Err(PlaybackError::UnsupportedKind.into()),
        })
    }
}

/// Immutable, fully checked reachable graph of the objects we can play.
pub struct EffectPlan {
    root: i32,
    effects: BTreeMap<i32, Vec<PlannedObject>>,
    defer_explosive_start: bool,
}

impl EffectPlan {
    #[cfg(not(vita))]
    pub(super) fn particle(path: &str) -> Result<Self, EffectWorldError> {
        let mut template = EffectTemplate {
            id: u32::MAX,
            kind: EffectKind::Particle,
            name: String::new(),
            audio_prefix: None,
            resource_name: Some(path.into()),
            properties: [0; 28],
        };
        template.properties[8] = 1f32.to_bits();
        let mut track = EffectTrack { words: [0; 31] };
        track.words[19] = 1_000_000f32.to_bits();
        Self::prepare_with(-1, |_| {
            Ok(vec![PlannedObject {
                template: template.clone(),
                object: EffectObject {
                    template_id: u32::MAX,
                    tracks: vec![track.clone()],
                },
            }])
        })
    }

    pub fn prepare(catalog: &EffectCatalog, root: i32) -> Result<Self, EffectWorldError> {
        let mut plan = Self::prepare_with(root, |id| {
            catalog
                .effect(id)
                .ok_or(EffectWorldError::UnknownEffect(id))?
                .objects
                .iter()
                .map(|object| {
                    Ok(PlannedObject {
                        template: catalog
                            .template(object.template_id)
                            .ok_or(PlaybackError::UnknownTemplate)?
                            .clone(),
                        object: object.clone(),
                    })
                })
                .collect()
        })?;
        plan.defer_explosive_start = catalog.is_pal3a() && root == 470;
        Ok(plan)
    }

    #[cfg(not(vita))]
    pub(super) fn without_actor_actions(mut self) -> Self {
        for objects in self.effects.values_mut() {
            objects.retain(|object| object.template.kind != EffectKind::Action);
        }
        self
    }

    fn prepare_with(
        root: i32,
        mut resolve: impl FnMut(i32) -> Result<Vec<PlannedObject>, EffectWorldError>,
    ) -> Result<Self, EffectWorldError> {
        fn visit(
            id: i32,
            effects: &mut BTreeMap<i32, Vec<PlannedObject>>,
            visiting: &mut BTreeSet<i32>,
            resolve: &mut impl FnMut(i32) -> Result<Vec<PlannedObject>, EffectWorldError>,
        ) -> Result<(), EffectWorldError> {
            if effects.contains_key(&id) {
                return Ok(());
            }
            if !visiting.insert(id) {
                return Err(EffectWorldError::Cycle(id));
            }
            let objects = resolve(id)?;
            #[cfg(vita)]
            let mut objects = objects;
            #[cfg(vita)]
            objects.retain(|object| object.template.kind != EffectKind::SParticle);
            for object in &objects {
                // Vita has no quad/cylinder/shock/explosive/meteor/particle renderer.
                #[cfg(vita)]
                if matches!(
                    object.template.kind,
                    EffectKind::Quad
                        | EffectKind::Cylinder
                        | EffectKind::Shock
                        | EffectKind::Explosive
                        | EffectKind::Meteor
                        | EffectKind::Particle
                ) {
                    return Err(PlaybackError::UnsupportedKind.into());
                }
                object.instantiate([0.; 3], 1, 0.)?;
                if object.template.kind == EffectKind::Callback {
                    for child in object
                        .object
                        .tracks
                        .iter()
                        .flat_map(|track| nested_effects(track, [0.; 3], 1))
                    {
                        visit(child.effect_id, effects, visiting, resolve)?;
                    }
                }
            }
            visiting.remove(&id);
            effects.insert(id, objects);
            Ok(())
        }
        let mut effects = BTreeMap::new();
        visit(root, &mut effects, &mut BTreeSet::new(), &mut resolve)?;
        Ok(Self {
            root,
            effects,
            defer_explosive_start: false,
        })
    }

    #[cfg(not(vita))]
    pub fn quad_texture_names(&self) -> Vec<String> {
        let mut names = BTreeSet::new();
        for objects in self.effects.values() {
            for object in objects {
                if object.template.kind == EffectKind::Quad
                    && let Ok(quad) = QuadTemplate::from_template(&object.template)
                {
                    names.insert(quad.texture_name);
                } else if object.template.kind == EffectKind::Cylinder
                    && let Ok(cylinder) = CylinderTemplate::from_template(&object.template)
                {
                    names.insert(cylinder.texture_name);
                } else if object.template.kind == EffectKind::Shock
                    && let Ok(shock) = ShockTemplate::from_template(&object.template)
                {
                    names.insert(shock.texture_name);
                } else if object.template.kind == EffectKind::Explosive
                    && let Ok(explosive) = ExplosiveTemplate::from_template(&object.template)
                {
                    names.insert(explosive.texture_name);
                } else if object.template.kind == EffectKind::Grid
                    && let Ok(grid) = GridTemplate::from_template(&object.template)
                {
                    names.insert(grid.texture_name);
                } else if object.template.kind == EffectKind::Meteor
                    && let Ok(meteor) = MeteorTemplate::from_template(&object.template)
                {
                    names.insert(meteor.texture_name);
                }
            }
        }
        names.into_iter().collect()
    }

    #[cfg(not(vita))]
    pub fn particle_resource_names(&self) -> Vec<String> {
        self.particle_names_for_kind(EffectKind::Particle)
    }

    #[cfg(not(vita))]
    pub(super) fn sparticle_resource_names(&self) -> Vec<String> {
        self.particle_names_for_kind(EffectKind::SParticle)
    }

    #[cfg(not(vita))]
    fn particle_names_for_kind(&self, kind: EffectKind) -> Vec<String> {
        let mut names = BTreeSet::new();
        for objects in self.effects.values() {
            for object in objects {
                if object.template.kind == kind
                    && let Ok(particle) = ParticleTemplate::from_template(&object.template)
                {
                    names.insert(particle.resource_name);
                }
            }
        }
        names.into_iter().collect()
    }

    pub fn model_resource_names(&self) -> Vec<String> {
        let mut names = BTreeSet::new();
        for objects in self.effects.values() {
            for object in objects {
                if object.template.kind == EffectKind::Model
                    && let Ok(model) = ModelTemplate::from_template(&object.template)
                {
                    names.insert(model.resource_name);
                }
            }
        }
        names.into_iter().collect()
    }
}

enum Playback {
    Callback(CallbackPlayback),
    Audio(AudioPlayback),
    Quad(QuadPlayback),
    Cylinder(CylinderPlayback),
    Shock(ShockPlayback),
    Explosive(ExplosivePlayback),
    Grid(GridPlayback),
    Meteor(MeteorPlayback),
    Model(ModelPlayback),
    Quake(QuakePlayback),
    Camera(CameraPlayback),
    Action(ActionPlayback),
    Bink(BinkPlayback),
    Time(TimePlayback),
    Particle(ParticlePlayback),
}

struct QuadPlayback {
    timeline: QuadTimeline,
    primitives: QuadPrimitives,
}

impl QuadPlayback {
    fn new(object: &PlannedObject, origin: [f32; 3], clock: f32) -> Result<Self, PlaybackError> {
        let template = Rc::new(QuadTemplate::from_template(&object.template)?);
        let mut playback = Self {
            timeline: QuadTimeline::new(clock)?,
            primitives: QuadPrimitives::new(template, origin)?,
        };
        for track in &object.object.tracks {
            playback.timeline.queue(track)?;
        }
        Ok(playback)
    }

    fn reset(&mut self, object: &PlannedObject, origin: [f32; 3]) -> Result<(), PlaybackError> {
        self.primitives.reset(origin)?;
        self.timeline.reset(|_| {});
        for track in &object.object.tracks {
            self.timeline.queue(track)?;
        }
        Ok(())
    }

    fn advance_to(&mut self, now: f32) -> Result<bool, PlaybackError> {
        let mut result = Ok(());
        self.timeline.advance_with(now, |event| {
            if result.is_ok() {
                result = self.primitives.apply(now, event);
            }
        })?;
        result?;
        Ok(self.timeline.finished())
    }
}

struct Instance {
    plan: Rc<EffectPlan>,
    playback: Playback,
    clock: f32,
}

/// Owns effect tracks, not sound voices. Returned cues use the existing global
/// audio bank; collecting/clearing a finished track must not stop its sample.
pub struct EffectWorld {
    pool: EffectInstancePool<Instance>,
    #[cfg(not(vita))]
    particle_assets: BTreeMap<String, Rc<ParticleAsset>>,
    #[cfg(not(vita))]
    sparticle_assets: BTreeMap<String, Rc<SParticleAsset>>,
    #[cfg(not(vita))]
    particle_rng: ParticleRng,
    #[cfg(not(vita))]
    graphics_particle_rng: Option<super::particle_shapes::GraphicsParticleRng>,
    #[cfg(not(vita))]
    sparticle_rng: ParticleRng,
    pending_quake: Option<QuakeImpulse>,
    pending_camera_command: Option<EffectCameraCommand>,
    pending_action_commands: Vec<ActionCommand>,
    pending_bink_cues: Vec<BinkCue>,
    time_scale: f32,
    time: f32,
    faulted: bool,
}

impl EffectWorld {
    pub fn new(now: f32) -> Result<Self, EffectWorldError> {
        Ok(Self {
            pool: EffectInstancePool::new(now)?,
            #[cfg(not(vita))]
            particle_assets: BTreeMap::new(),
            #[cfg(not(vita))]
            sparticle_assets: BTreeMap::new(),
            #[cfg(not(vita))]
            particle_rng: ParticleRng::new(1),
            #[cfg(not(vita))]
            graphics_particle_rng: None,
            #[cfg(not(vita))]
            sparticle_rng: ParticleRng::new(1),
            pending_quake: None,
            pending_camera_command: None,
            pending_action_commands: Vec::new(),
            pending_bink_cues: Vec::new(),
            time_scale: 1.0,
            time: now,
            faulted: false,
        })
    }

    #[cfg(not(vita))]
    pub(super) fn set_graphics_particle_rng(
        &mut self,
        rng: super::particle_shapes::GraphicsParticleRng,
    ) {
        self.graphics_particle_rng = Some(rng);
    }

    pub fn take_quake_impulse(&mut self) -> Option<QuakeImpulse> {
        self.pending_quake.take()
    }

    pub fn take_camera_command(&mut self) -> Option<EffectCameraCommand> {
        self.pending_camera_command.take()
    }

    pub fn take_action_commands(&mut self) -> Vec<ActionCommand> {
        std::mem::take(&mut self.pending_action_commands)
    }

    pub fn take_bink_cues(&mut self) -> Vec<BinkCue> {
        std::mem::take(&mut self.pending_bink_cues)
    }

    pub fn time_scale(&self) -> f32 {
        self.time_scale
    }

    #[cfg(not(vita))]
    pub fn register_particle_asset(&mut self, name: String, asset: Rc<ParticleAsset>) {
        self.particle_assets.insert(name, asset);
    }

    #[cfg(not(vita))]
    pub(super) fn register_sparticle_asset(&mut self, name: String, asset: Rc<SParticleAsset>) {
        self.sparticle_assets.insert(name, asset);
    }

    pub fn start(
        &mut self,
        ids: &mut EffectGroupIds,
        plan: Rc<EffectPlan>,
        origin: [f32; 3],
    ) -> Result<u32, EffectWorldError> {
        if self.faulted {
            return Err(EffectWorldError::Faulted);
        }
        if origin.iter().any(|value| !value.is_finite()) {
            return Err(PlaybackError::InvalidParameters.into());
        }
        self.pool.check_admission(plan.effects[&plan.root].len())?;
        let group = ids.resolve(0)?;
        let root = plan.root;
        Self::spawn(
            &mut self.pool,
            #[cfg(not(vita))]
            &self.particle_assets,
            #[cfg(not(vita))]
            &self.sparticle_assets,
            plan,
            root,
            origin,
            group,
        )?;
        Ok(group)
    }

    fn prepare_instances(
        plan: &EffectPlan,
        effect: i32,
        origin: [f32; 3],
        group: u32,
    ) -> Result<Vec<Playback>, EffectWorldError> {
        if origin.iter().any(|value| !value.is_finite()) {
            return Err(PlaybackError::InvalidParameters.into());
        }
        plan.effects
            .get(&effect)
            .ok_or(EffectWorldError::UnknownEffect(effect))?
            .iter()
            .map(|object| object.instantiate(origin, group, 0.))
            .collect()
    }

    fn spawn(
        pool: &mut EffectInstancePool<Instance>,
        #[cfg(not(vita))] particle_assets: &BTreeMap<String, Rc<ParticleAsset>>,
        #[cfg(not(vita))] sparticle_assets: &BTreeMap<String, Rc<SParticleAsset>>,
        plan: Rc<EffectPlan>,
        effect: i32,
        origin: [f32; 3],
        group: u32,
    ) -> Result<(), EffectWorldError> {
        let prepared = Self::prepare_instances(&plan, effect, origin, group)?;
        pool.check_admission(prepared.len())?;
        for (playback, object) in prepared.into_iter().zip(&plan.effects[&effect]) {
            pool.insert_with(object.template.kind, object.template.id, group, |old| {
                // Native reset preserves the object's last scan clock; a new
                // object's constructor starts at zero, not admission time.
                let clock = old.as_ref().map_or(0., |instance| instance.clock);
                let mut playback = if let Some(Instance {
                    playback: Playback::Quad(mut quad),
                    ..
                }) = old
                {
                    quad.reset(object, origin)
                        .map_err(|_| InstanceError::Initialization)?;
                    Playback::Quad(quad)
                } else if let Some(Instance {
                    playback: Playback::Cylinder(mut cylinder),
                    ..
                }) = old
                {
                    cylinder
                        .reset(origin, clock)
                        .map_err(|_| InstanceError::Initialization)?;
                    for track in &object.object.tracks {
                        cylinder
                            .schedule(track)
                            .map_err(|_| InstanceError::Initialization)?;
                    }
                    Playback::Cylinder(cylinder)
                } else if let Some(Instance {
                    playback: Playback::Shock(mut shock),
                    ..
                }) = old
                {
                    shock
                        .reset(origin, clock)
                        .map_err(|_| InstanceError::Initialization)?;
                    for track in &object.object.tracks {
                        shock
                            .schedule(track)
                            .map_err(|_| InstanceError::Initialization)?;
                    }
                    Playback::Shock(shock)
                } else if let Some(Instance {
                    playback: Playback::Explosive(mut explosive),
                    ..
                }) = old
                {
                    explosive
                        .reset(origin, clock)
                        .map_err(|_| InstanceError::Initialization)?;
                    for track in &object.object.tracks {
                        explosive
                            .schedule(track)
                            .map_err(|_| InstanceError::Initialization)?;
                    }
                    Playback::Explosive(explosive)
                } else if let Some(Instance {
                    playback: Playback::Grid(mut grid),
                    ..
                }) = old
                {
                    grid.reset(origin, clock)
                        .map_err(|_| InstanceError::Initialization)?;
                    for track in &object.object.tracks {
                        grid.schedule(track)
                            .map_err(|_| InstanceError::Initialization)?;
                    }
                    Playback::Grid(grid)
                } else if let Some(Instance {
                    playback: Playback::Meteor(mut meteor),
                    ..
                }) = old
                {
                    meteor
                        .reset(origin, clock)
                        .map_err(|_| InstanceError::Initialization)?;
                    for track in &object.object.tracks {
                        meteor
                            .schedule(track)
                            .map_err(|_| InstanceError::Initialization)?;
                    }
                    Playback::Meteor(meteor)
                } else if let Some(Instance {
                    playback: Playback::Model(mut model),
                    ..
                }) = old
                {
                    model
                        .reset(origin, clock)
                        .map_err(|_| InstanceError::Initialization)?;
                    for track in &object.object.tracks {
                        model
                            .schedule(track)
                            .map_err(|_| InstanceError::Initialization)?;
                    }
                    Playback::Model(model)
                } else if let Some(Instance {
                    playback: Playback::Quake(mut quake),
                    ..
                }) = old
                {
                    quake
                        .reset(clock)
                        .map_err(|_| InstanceError::Initialization)?;
                    for track in &object.object.tracks {
                        quake
                            .schedule(track)
                            .map_err(|_| InstanceError::Initialization)?;
                    }
                    Playback::Quake(quake)
                } else if let Some(Instance {
                    playback: Playback::Camera(mut camera),
                    ..
                }) = old
                {
                    camera
                        .reset(clock)
                        .map_err(|_| InstanceError::Initialization)?;
                    for track in &object.object.tracks {
                        camera
                            .schedule(track)
                            .map_err(|_| InstanceError::Initialization)?;
                    }
                    Playback::Camera(camera)
                } else if let Some(Instance {
                    playback: Playback::Action(mut action),
                    ..
                }) = old
                {
                    action
                        .reset(clock)
                        .map_err(|_| InstanceError::Initialization)?;
                    for track in &object.object.tracks {
                        action
                            .schedule(track)
                            .map_err(|_| InstanceError::Initialization)?;
                    }
                    Playback::Action(action)
                } else if let Some(Instance {
                    playback: Playback::Bink(mut bink),
                    ..
                }) = old
                {
                    bink.reset(clock)
                        .map_err(|_| InstanceError::Initialization)?;
                    for track in &object.object.tracks {
                        bink.schedule(track)
                            .map_err(|_| InstanceError::Initialization)?;
                    }
                    Playback::Bink(bink)
                } else if let Some(Instance {
                    playback: Playback::Time(mut time),
                    ..
                }) = old
                {
                    time.reset(clock)
                        .map_err(|_| InstanceError::Initialization)?;
                    for track in &object.object.tracks {
                        time.schedule(track)
                            .map_err(|_| InstanceError::Initialization)?;
                    }
                    Playback::Time(time)
                } else if let Some(Instance {
                    playback: Playback::Particle(mut particle),
                    ..
                }) = old
                {
                    particle
                        .reset(&object.object.tracks, origin)
                        .map_err(|_| InstanceError::Initialization)?;
                    Playback::Particle(particle)
                } else if clock == 0. {
                    playback
                } else {
                    object
                        .instantiate(origin, group, clock)
                        .map_err(|_| InstanceError::Initialization)?
                };
                if plan.defer_explosive_start
                    && let Playback::Explosive(explosive) = &mut playback
                {
                    explosive.defer_task_start();
                }
                #[cfg(not(vita))]
                if let Playback::Particle(particle) = &mut playback {
                    if object.template.kind == EffectKind::SParticle {
                        if let Some(asset) = sparticle_assets.get(particle.resource_name()) {
                            particle.attach_sparticle(asset.clone());
                        }
                    } else if let Some(asset) = particle_assets.get(particle.resource_name()) {
                        particle
                            .attach_asset(asset.clone())
                            .map_err(|_| InstanceError::Initialization)?;
                    }
                }
                Ok(Instance {
                    plan: plan.clone(),
                    playback,
                    clock,
                })
            })?;
        }
        Ok(())
    }

    pub fn group_active(&self, group: u32) -> Result<bool, EffectWorldError> {
        if self.faulted {
            return Err(EffectWorldError::Faulted);
        }
        Ok(self.pool.group_active(group))
    }

    #[cfg(not(vita))]
    pub(in crate::openpal3) fn stop_particle_loop(&mut self, group: u32) {
        let id = self.pool.instances().find_map(|(id, instance)| {
            (instance.group_id == group && !instance.finished).then_some(id)
        });
        if let Some(id) = id
            && let Ok(instance) = self.pool.payload_mut(id)
            && let Playback::Particle(particle) = &mut instance.playback
        {
            particle.stop_first_emitter_loop();
        }
    }

    #[cfg(not(vita))]
    pub(in crate::openpal3) fn particle_group_has_units(&self, group: u32) -> bool {
        self.pool.instances().any(|(_, instance)| {
            instance.group_id == group
                && !instance.finished
                && matches!(&instance.payload.playback, Playback::Particle(particle) if particle.first_group_has_particles())
        })
    }

    #[cfg(not(vita))]
    pub(in crate::openpal3) fn set_group_origin(&mut self, group: u32, origin: [f32; 3]) {
        let ids: Vec<_> = self
            .pool
            .instances()
            .filter_map(|(id, instance)| {
                (instance.group_id == group && !instance.finished).then_some(id)
            })
            .collect();
        for id in ids {
            if let Ok(instance) = self.pool.payload_mut(id)
                && let Playback::Particle(particle) = &mut instance.playback
            {
                particle.set_origin(origin);
            }
        }
    }

    #[cfg(not(vita))]
    pub(in crate::openpal3) fn remove_group(&mut self, group: u32) {
        self.pool.remove_group(group);
    }

    pub fn advance_to(&mut self, now: f32) -> Result<Vec<AudioCue>, EffectWorldError> {
        if self.faulted {
            return Err(EffectWorldError::Faulted);
        }
        if !now.is_finite() || now < self.time {
            return Err(PlaybackError::InvalidClock.into());
        }
        let mut cues = Vec::new();
        let mut quake_impulse = None;
        let mut camera_command = None;
        let mut action_commands = Vec::new();
        let mut bink_cues = Vec::new();
        let time_scale = &mut self.time_scale;
        #[cfg(not(vita))]
        let particle_assets = &self.particle_assets;
        #[cfg(not(vita))]
        let sparticle_assets = &self.sparticle_assets;
        #[cfg(not(vita))]
        let particle_rng = &mut self.particle_rng;
        #[cfg(not(vita))]
        let graphics_particle_rng = self.graphics_particle_rng.as_ref();
        #[cfg(not(vita))]
        let sparticle_rng = &mut self.sparticle_rng;
        let result: Result<(), EffectWorldError> = self.pool.advance_with(now, |pool, id, now| {
            let instance = pool.payload_mut(id)?;
            let plan = instance.plan.clone();
            instance.clock = now;
            match &mut instance.playback {
                Playback::Callback(playback) => {
                    let children = playback.advance_to(now)?;
                    let finished = playback.finished();
                    for child in children {
                        Self::spawn(
                            pool,
                            #[cfg(not(vita))]
                            particle_assets,
                            #[cfg(not(vita))]
                            sparticle_assets,
                            plan.clone(),
                            child.effect_id,
                            child.position,
                            child.group_id,
                        )?;
                    }

                    Ok(finished)
                }
                Playback::Audio(playback) => {
                    cues.extend(playback.advance_to(now)?);
                    Ok(playback.finished())
                }
                Playback::Quad(playback) => Ok(playback.advance_to(now)?),
                Playback::Cylinder(playback) => {
                    playback.advance_to(now)?;
                    Ok(playback.finished())
                }
                Playback::Shock(playback) => {
                    #[cfg(not(vita))]
                    {
                        playback.advance_to(now, particle_rng)?;
                    }
                    #[cfg(vita)]
                    {
                        let mut rng = super::particle_shapes::ParticleRng::new(1);
                        playback.advance_to(now, &mut rng)?;
                    }
                    Ok(playback.finished())
                }
                Playback::Explosive(playback) => {
                    #[cfg(not(vita))]
                    {
                        playback.advance_to(now, particle_rng)?;
                    }
                    #[cfg(vita)]
                    {
                        let mut rng = super::particle_shapes::ParticleRng::new(1);
                        playback.advance_to(now, &mut rng)?;
                    }
                    Ok(playback.finished())
                }
                Playback::Grid(playback) => {
                    playback.advance_to(now)?;
                    Ok(playback.finished())
                }
                Playback::Meteor(playback) => {
                    playback.advance_to(now)?;
                    Ok(playback.finished())
                }
                Playback::Model(playback) => {
                    playback.advance_to(now)?;
                    Ok(playback.is_finished())
                }
                Playback::Quake(playback) => {
                    if let Some(impulse) = playback.advance_to(now)? {
                        quake_impulse = Some(impulse);
                    }
                    Ok(playback.finished())
                }
                Playback::Camera(playback) => {
                    if let Some(command) = playback.advance_to(now)? {
                        camera_command = Some(command);
                    }
                    Ok(playback.finished())
                }
                Playback::Action(playback) => {
                    action_commands.extend(playback.advance_to(now)?);
                    Ok(playback.finished())
                }
                Playback::Bink(playback) => {
                    bink_cues.extend(playback.advance_to(now)?);
                    Ok(playback.finished())
                }
                Playback::Time(playback) => {
                    playback.advance_to(now, time_scale)?;
                    Ok(playback.finished())
                }
                Playback::Particle(playback) => {
                    #[cfg(not(vita))]
                    {
                        if playback.is_simple() {
                            Ok(playback.advance_to(now, sparticle_rng)?)
                        } else if let Some(rng) = graphics_particle_rng {
                            Ok(playback.advance_to(now, &mut rng.borrow_mut())?)
                        } else {
                            Ok(playback.advance_to(now, particle_rng)?)
                        }
                    }
                    #[cfg(vita)]
                    Ok(playback.advance_to(now)?)
                }
            }
        });
        if quake_impulse.is_some() {
            self.pending_quake = quake_impulse;
        }
        if camera_command.is_some() {
            self.pending_camera_command = camera_command;
        }
        if !action_commands.is_empty() {
            self.pending_action_commands.extend(action_commands);
        }
        if !bink_cues.is_empty() {
            self.pending_bink_cues.extend(bink_cues);
        }
        self.time = now;
        if result.is_err() {
            // Partial frame progress cannot safely be retried as a new frame.
            self.faulted = true;
        }
        result?;
        Ok(cues)
    }

    /// World-space quads, cylinders, and particles in ascending native instance-slot order.
    /// Resources must already be loaded; preparation never submits a partial frame.
    #[cfg(not(vita))]
    pub fn has_active_quads(&mut self) -> bool {
        self.pool.active_payloads_mut().any(|instance| {
            matches!(
                instance.playback,
                Playback::Quad(_)
                    | Playback::Cylinder(_)
                    | Playback::Shock(_)
                    | Playback::Explosive(_)
                    | Playback::Grid(_)
                    | Playback::Meteor(_)
                    | Playback::Particle(_)
            )
        })
    }

    #[cfg(not(vita))]
    pub fn prepare_quads(
        &mut self,
        resources: &BTreeMap<String, super::quad_material::QuadTextureResource>,
        camera: &radiance::scene::Camera,
        projection: &super::quad_projection::QuadProjection,
        context: super::quad_material::QuadRenderContext,
    ) -> Result<super::quad_draw::QuadRenderBatch, EffectWorldError> {
        if self.faulted {
            return Err(EffectWorldError::Faulted);
        }
        let view = super::quad_projection::native_camera_view(camera)?;
        let cam_pos = camera.transform().position();
        let native_camera_pos = [-cam_pos.x, cam_pos.y, -cam_pos.z];
        let mut draws = Vec::new();
        for instance in self.pool.active_payloads_mut() {
            match &mut instance.playback {
                Playback::Quad(quad) => {
                    let resource = resources
                        .get(quad.primitives.texture_name())
                        .ok_or(PlaybackError::InvalidParameters)?;
                    if quad.primitives.texture_name() != resource.authored_name {
                        return Err(PlaybackError::InvalidParameters.into());
                    }
                    let mut prepared = Ok(());
                    quad.primitives.draw_with(view, |submission| {
                        if prepared.is_err() {
                            return;
                        }
                        prepared = submission
                            .gpu_draw(projection, resource.texture.clone(), context)
                            .and_then(|draw| {
                                draws
                                    .try_reserve(1)
                                    .map_err(|_| PlaybackError::AllocationFailed)?;
                                draws.push(draw);
                                Ok(())
                            });
                    })?;
                    prepared?;
                }
                Playback::Cylinder(cylinder) => {
                    let resource = resources
                        .get(cylinder.texture_name())
                        .ok_or(PlaybackError::InvalidParameters)?;
                    if cylinder.texture_name() != resource.authored_name {
                        return Err(PlaybackError::InvalidParameters.into());
                    }
                    cylinder.prepare_draws(
                        view,
                        projection,
                        resource.texture.clone(),
                        context,
                        &mut draws,
                    )?;
                }
                Playback::Shock(shock) => {
                    let resource = resources
                        .get(shock.texture_name())
                        .ok_or(PlaybackError::InvalidParameters)?;
                    if shock.texture_name() != resource.authored_name {
                        return Err(PlaybackError::InvalidParameters.into());
                    }
                    shock.prepare_draws(
                        view,
                        projection,
                        resource.texture.clone(),
                        context,
                        &mut draws,
                    )?;
                }
                Playback::Explosive(explosive) => {
                    let resource = resources
                        .get(explosive.texture_name())
                        .ok_or(PlaybackError::InvalidParameters)?;
                    if explosive.texture_name() != resource.authored_name {
                        return Err(PlaybackError::InvalidParameters.into());
                    }
                    explosive.prepare_draws(
                        view,
                        projection,
                        resource.texture.clone(),
                        context,
                        &mut draws,
                    )?;
                }
                Playback::Grid(grid) => {
                    let resource = resources
                        .get(grid.texture_name())
                        .ok_or(PlaybackError::InvalidParameters)?;
                    if grid.texture_name() != resource.authored_name {
                        return Err(PlaybackError::InvalidParameters.into());
                    }
                    grid.prepare_draws(
                        view,
                        projection,
                        resource.texture.clone(),
                        context,
                        &mut draws,
                    )?;
                }
                Playback::Meteor(meteor) => {
                    let resource = resources
                        .get(meteor.texture_name())
                        .ok_or(PlaybackError::InvalidParameters)?;
                    if meteor.texture_name() != resource.authored_name {
                        return Err(PlaybackError::InvalidParameters.into());
                    }
                    meteor.prepare_draws(
                        view,
                        native_camera_pos,
                        projection,
                        resource.texture.clone(),
                        context,
                        &mut draws,
                    )?;
                }
                Playback::Particle(particle) => {
                    particle.prepare_draws(&view, projection, resources, context, &mut draws)?;
                }
                Playback::Callback(_)
                | Playback::Audio(_)
                | Playback::Model(_)
                | Playback::Quake(_)
                | Playback::Camera(_)
                | Playback::Action(_)
                | Playback::Bink(_)
                | Playback::Time(_) => {}
            }
        }
        Ok(super::quad_draw::QuadRenderBatch::from_draws(draws))
    }

    pub fn active_model_poses(&mut self) -> Vec<(u64, ModelPose)> {
        let mut poses = Vec::new();
        for instance in self.pool.active_payloads_mut() {
            if let Playback::Model(model) = &instance.playback {
                poses.push((model.instance_id(), model.pose()));
            }
        }
        poses
    }

    pub fn collect_finished(&mut self) {
        self.pool.collect_finished();
    }

    pub fn clear(&mut self) {
        self.pool.clear();
        self.pending_quake = None;
        self.pending_camera_command = None;
        self.pending_action_commands.clear();
        self.pending_bink_cues.clear();
        self.time_scale = 1.0;
        self.faulted = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fileformats::pal3::effect::EffectTrack;
    use serde_json::{Value, json};

    #[cfg(not(vita))]
    #[derive(Default)]
    struct Sink {
        draws: Vec<radiance::rendering::ClipSpaceQuadDraw>,
    }

    #[cfg(not(vita))]
    impl radiance::rendering::RenderingEngine for Sink {
        fn submit_quads(
            &mut self,
            draws: Vec<radiance::rendering::ClipSpaceQuadDraw>,
        ) -> Result<(), Vec<radiance::rendering::ClipSpaceQuadDraw>> {
            self.draws = draws;
            Ok(())
        }

        fn begin_frame(&mut self) {}
        fn end_frame(&mut self) {}
        fn render(
            &mut self,
            _: Option<crosscom::ComRc<radiance::comdef::IScene>>,
            _: radiance::scene::Viewport,
            _: radiance::imgui::ImguiFrame,
        ) {
            unreachable!()
        }
        fn view_extent(&self) -> (u32, u32) {
            unreachable!()
        }
        fn component_factory(&self) -> Rc<dyn radiance::rendering::ComponentFactory> {
            unreachable!()
        }
        fn render_scene_to_target(
            &mut self,
            _: crosscom::ComRc<radiance::comdef::IScene>,
            _: &mut dyn radiance::rendering::RenderTarget,
        ) {
            unreachable!()
        }
    }

    #[cfg(not(vita))]
    fn quad_camera() -> radiance::scene::Camera {
        let mut camera = radiance::scene::Camera::new();
        let mut transform = radiance::math::Mat44::new_identity();
        transform[0][0] = -1.;
        transform[2][2] = -1.;
        camera.transform_mut().set_matrix(transform);
        camera
    }

    fn object(kind: EffectKind, id: u32, child: f32) -> PlannedObject {
        let mut words = [0; 31];
        words[0] = child.to_bits();
        words[22] = 1;
        PlannedObject {
            template: EffectTemplate {
                id,
                kind,
                name: String::new(),
                audio_prefix: (kind == EffectKind::Audio).then(|| "wd".into()),
                resource_name: None,
                properties: [0; 28],
            },
            object: EffectObject {
                template_id: id,
                tracks: vec![EffectTrack { words }],
            },
        }
    }

    fn plan(
        root: i32,
        definitions: &BTreeMap<i32, Vec<PlannedObject>>,
    ) -> Result<EffectPlan, EffectWorldError> {
        EffectPlan::prepare_with(root, |id| {
            definitions
                .get(&id)
                .cloned()
                .ok_or(EffectWorldError::UnknownEffect(id))
        })
    }

    #[test]
    fn full_graph_preflight_rejects_unsupported_missing_cyclic_and_invalid_descendants() {
        let root = object(EffectKind::Callback, 1, 1.);
        let unknown = EffectKind::Unknown(0xdead_beef);
        let mut definitions = BTreeMap::from([(0, vec![root]), (1, vec![object(unknown, 2, 0.)])]);
        for kind in [unknown] {
            definitions.insert(1, vec![object(kind, 2, 0.)]);
            assert!(matches!(
                plan(0, &definitions),
                Err(EffectWorldError::Playback(PlaybackError::UnsupportedKind))
            ));
        }
        definitions.remove(&1);
        assert!(matches!(
            plan(0, &definitions),
            Err(EffectWorldError::UnknownEffect(1))
        ));
        definitions.insert(1, vec![object(EffectKind::Callback, 1, 2.)]);
        definitions.insert(2, vec![object(EffectKind::Callback, 1, 1.)]);
        assert!(matches!(
            plan(0, &definitions),
            Err(EffectWorldError::Cycle(1))
        ));
        definitions.insert(2, vec![object(EffectKind::Audio, 2, f32::NAN)]);
        assert!(matches!(
            plan(0, &definitions),
            Err(EffectWorldError::Playback(PlaybackError::InvalidParameters))
        ));
        definitions.insert(2, vec![object(EffectKind::Audio, 2, 168.)]);
        definitions
            .get_mut(&0)
            .unwrap()
            .push(object(EffectKind::Callback, 1, 2.));
        assert_eq!(plan(0, &definitions).unwrap().effects.len(), 3);
        #[cfg(not(vita))]
        {
            definitions
                .get_mut(&1)
                .unwrap()
                .push(quad_object(3, "test\\preflight\\quad.tga"));
            assert!(plan(0, &definitions).is_ok());
            definitions
                .get_mut(&2)
                .unwrap()
                .push(object(unknown, 4, 0.));
            assert!(matches!(
                plan(0, &definitions),
                Err(EffectWorldError::Playback(PlaybackError::UnsupportedKind))
            ));
        }
    }

    #[test]
    fn invalid_roots_and_batch_capacity_cannot_publish_half_a_root() {
        let plan = Rc::new(
            plan(
                0,
                &BTreeMap::from([(0, vec![object(EffectKind::Audio, 2, 168.); 2])]),
            )
            .unwrap(),
        );
        let mut world = EffectWorld::new(0.).unwrap();
        let mut ids = EffectGroupIds::default();
        assert_eq!(
            world.start(&mut ids, plan.clone(), [f32::NAN; 3]),
            Err(PlaybackError::InvalidParameters.into())
        );
        for _ in 0..2047 {
            world
                .pool
                .insert_with(EffectKind::Audio, 2, 71, |_| {
                    Ok(Instance {
                        plan: plan.clone(),
                        playback: Playback::Audio(AudioPlayback::new("wd".into(), 0.).unwrap()),
                        clock: 0.,
                    })
                })
                .unwrap();
        }
        assert_eq!(
            world.start(&mut ids, plan, [0.; 3]),
            Err(InstanceError::Full.into())
        );
        assert_eq!(world.pool.instances().count(), 2047);
        assert_eq!(world.group_active(71), Ok(true));
        assert_eq!(ids.resolve(0), Ok(1));
    }

    #[test]
    fn failed_descendant_frame_cannot_be_retried_or_report_false_completion() {
        let mut root = object(EffectKind::Callback, 1, 1.);
        root.object.tracks[0].words[1] = f32::MAX.to_bits();
        let mut child = object(EffectKind::Callback, 1, 0.);
        child.template.properties[4] = f32::MAX.to_bits();
        let plan = Rc::new(plan(0, &BTreeMap::from([(0, vec![root]), (1, vec![child])])).unwrap());
        let mut world = EffectWorld::new(0.).unwrap();
        let mut ids = EffectGroupIds::default();
        let group = world.start(&mut ids, plan.clone(), [0.; 3]).unwrap();
        assert_eq!(
            world.advance_to(f32::NAN),
            Err(PlaybackError::InvalidClock.into())
        );
        world.advance_to(0.125).unwrap();
        assert_eq!(
            world.advance_to(0.25),
            Err(PlaybackError::InvalidParameters.into())
        );
        assert_eq!(world.advance_to(0.25), Err(EffectWorldError::Faulted));
        assert_eq!(world.group_active(group), Err(EffectWorldError::Faulted));
        assert_eq!(
            world.start(&mut ids, plan, [0.; 3]),
            Err(EffectWorldError::Faulted)
        );
        world.clear();
        assert_eq!(world.group_active(group), Ok(false));
    }

    #[cfg(not(vita))]
    fn quad_object(id: u32, name: &str) -> PlannedObject {
        let mut object = object(EffectKind::Quad, id, 0.);
        object.template.resource_name = Some(name.into());
        object.template.properties[..3].copy_from_slice(&[1, 1, 1]);
        object.template.properties[8] = 2f32.to_bits();
        object.template.properties[9] = 0xff403020;
        object.template.properties[10] = 4;
        object.template.properties[11] = 1;
        object.object.tracks[0].words[18] = (-1f32).to_bits();
        object.object.tracks[0].words[19] = f32::MAX.to_bits();
        object.object.tracks[0].words[20] = 1;
        object
    }

    #[cfg(not(vita))]
    fn quad_resource(name: &str) -> super::super::quad_material::QuadTextureResource {
        super::super::quad_material::QuadTextureResource::load_with(name, |path| {
            if path.ends_with(".dds") {
                return Err(std::io::ErrorKind::NotFound.into());
            }
            let mut bytes = vec![0; 18];
            bytes[2] = 2;
            bytes[12] = 1;
            bytes[14] = 1;
            bytes[16] = 32;
            bytes.extend([10, 20, 30, 255]);
            Ok(bytes)
        })
        .unwrap()
    }

    #[cfg(not(vita))]
    #[test]
    fn quad_world_preparation_is_retryable_and_owns_packets_across_world_clear() {
        use super::super::{quad_material::QuadRenderContext, quad_projection::QuadProjection};
        use radiance::rendering::MipmapMode;
        let a = "test\\quad-world\\a.tga";
        let b = "test\\quad-world\\b.tga";
        let prepared = Rc::new(
            plan(
                0,
                &BTreeMap::from([(0, vec![quad_object(1, a), quad_object(2, b)])]),
            )
            .unwrap(),
        );
        let mut world = EffectWorld::new(0.).unwrap();
        let group = world
            .start(&mut EffectGroupIds::default(), prepared, [10., 20., -30.])
            .unwrap();
        world.advance_to(0.125).unwrap();
        world.advance_to(0.25).unwrap();
        let camera = quad_camera();
        let projection = QuadProjection::perspective(60., 192, 108, 1., 1000., 0).unwrap();
        let context = QuadRenderContext::frame_baseline(MipmapMode::Disabled);
        let mut resources = BTreeMap::from([(a.into(), quad_resource(a))]);
        assert!(matches!(
            world.prepare_quads(&resources, &camera, &projection, context),
            Err(EffectWorldError::Playback(PlaybackError::InvalidParameters))
        ));
        resources.insert(b.into(), quad_resource(b));
        assert!(
            world
                .prepare_quads(
                    &resources,
                    &camera,
                    &projection,
                    QuadRenderContext {
                        fog_enabled: true,
                        ..context
                    }
                )
                .is_ok()
        );
        assert_eq!(world.group_active(group), Ok(true));
        let batch = world
            .prepare_quads(&resources, &camera, &projection, context)
            .unwrap();
        world.clear();
        assert_eq!(world.group_active(group), Ok(false));
        drop(world);
        let a_texture = resources[a].texture.clone();
        let b_texture = resources[b].texture.clone();
        drop(resources);
        let mut sink = Sink::default();
        batch.submit(&mut sink).ok().unwrap();
        assert_eq!(sink.draws.len(), 2);
        for (draw, texture) in sink.draws.iter().zip([a_texture, b_texture]) {
            assert_eq!(draw.vertices().count(), 6);
            assert!(std::sync::Arc::ptr_eq(
                &draw.material().textures()[0],
                &texture
            ));
        }
    }

    #[cfg(not(vita))]
    #[test]
    fn quad_update_failure_blocks_rendering_and_completion_until_teardown() {
        use super::super::{quad_material::QuadRenderContext, quad_projection::QuadProjection};
        use radiance::rendering::MipmapMode;
        let mut quad = quad_object(1, "test\\quad-world\\overflow.tga");
        quad.template.properties[3] = f32::MAX.to_bits();
        let prepared = Rc::new(plan(0, &BTreeMap::from([(0, vec![quad])])).unwrap());
        let mut world = EffectWorld::new(0.).unwrap();
        let group = world
            .start(&mut EffectGroupIds::default(), prepared, [0.; 3])
            .unwrap();
        world.advance_to(0.125).unwrap();
        world.advance_to(0.25).unwrap();
        assert_eq!(
            world.advance_to(2.),
            Err(PlaybackError::InvalidParameters.into())
        );
        assert_eq!(world.advance_to(2.), Err(EffectWorldError::Faulted));
        assert_eq!(world.group_active(group), Err(EffectWorldError::Faulted));
        let projection = QuadProjection::perspective(60., 192, 108, 1., 1000., 0).unwrap();
        let context = QuadRenderContext::frame_baseline(MipmapMode::Disabled);
        assert!(matches!(
            world.prepare_quads(&BTreeMap::new(), &quad_camera(), &projection, context),
            Err(EffectWorldError::Faulted)
        ));
        world.clear();
        assert_eq!(world.group_active(group), Ok(false));
        assert!(
            world
                .prepare_quads(&BTreeMap::new(), &quad_camera(), &projection, context)
                .is_ok()
        );
    }

    #[test]
    #[ignore = "requires PAL3_EFFECT_WORLD_ORACLE"]
    fn original_composed_pool_callbacks_audio_clocks_and_descendants_match() {
        let path = std::env::var("PAL3_EFFECT_WORLD_ORACLE").expect("PAL3_EFFECT_WORLD_ORACLE");
        let fixtures: Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        check_original_world(fixtures, false, None);
    }

    #[cfg(not(vita))]
    #[test]
    #[ignore = "requires PAL3_QUAD_WORLD_ORACLE and PAL3_ASSET_PATH"]
    fn original_composed_quad_world_reuse_clocks_children_and_ordered_render_batches_match() {
        let path = std::env::var("PAL3_QUAD_WORLD_ORACLE").unwrap();
        let fixtures: Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        check_original_world(fixtures, true, None);
    }

    #[cfg(not(vita))]
    #[test]
    #[ignore = "requires PAL3_QUAD_AUTHORED_ORACLE and PAL3_ASSET_PATH"]
    fn original_authored_quad_graphs_match_catalog_manager_and_frame_submissions() {
        let fixtures: Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_QUAD_AUTHORED_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        assert!(fixtures["native_eye"].is_array());
        let export = std::env::var("PAL3_QUAD_AUTHORED_FRAME_EXPORT").ok();
        check_original_world(fixtures, true, export.as_deref());
    }

    fn check_original_world(fixtures: Value, staged_quads: bool, export: Option<&str>) {
        let templates: BTreeMap<u32, EffectTemplate> = fixtures["templates"]
            .as_array()
            .unwrap()
            .iter()
            .map(|template| {
                let id = template["template_id"].as_u64().unwrap() as u32;
                (
                    id,
                    EffectTemplate {
                        id,
                        kind: match template["kind_name"].as_str().unwrap() {
                            "Callback" => EffectKind::Callback,
                            "Audio" => EffectKind::Audio,
                            "Quad" => EffectKind::Quad,
                            other => panic!("Unsupported oracle template {other}"),
                        },
                        name: template["name"].as_str().unwrap().into(),
                        audio_prefix: template["audio_prefix"].as_str().map(str::to_owned),
                        resource_name: template["resource_name"].as_str().map(str::to_owned),
                        properties: std::array::from_fn(|i| {
                            template["properties"][i].as_u64().unwrap() as u32
                        }),
                    },
                )
            })
            .collect();
        #[cfg(not(vita))]
        let resources: BTreeMap<String, super::super::quad_material::QuadTextureResource> =
            if staged_quads {
                use mini_fs::StoreExt;
                use std::io::Read;
                let vfs = packfs::init_virtual_fs(std::env::var("PAL3_ASSET_PATH").unwrap(), None);
                templates
                    .values()
                    .filter(|template| template.kind == EffectKind::Quad)
                    .map(|template| {
                        let name = template.resource_name.as_ref().unwrap();
                        let resource = super::super::quad_material::QuadTextureResource::load_with(
                            name,
                            |path| {
                                let mut bytes = Vec::new();
                                vfs.open(path)?.read_to_end(&mut bytes)?;
                                Ok(bytes)
                            },
                        )
                        .unwrap();
                        (name.clone(), resource)
                    })
                    .collect()
            } else {
                BTreeMap::new()
            };
        #[cfg(not(vita))]
        let mut camera = quad_camera();
        #[cfg(not(vita))]
        let authored_catalog = fixtures["native_eye"].as_array().map(|eye| {
            use common::store_ext::StoreExt2;
            let vfs = packfs::init_virtual_fs(std::env::var("PAL3_ASSET_PATH").unwrap(), None);
            let catalog = EffectCatalog::read(
                &vfs.read_to_end("/basedata/basedata/cbdata/flexeff.data")
                    .unwrap(),
            )
            .unwrap();
            for (id, template) in &templates {
                assert_eq!(catalog.template(*id), Some(template));
            }
            for root in fixtures["supported_roots"].as_array().unwrap() {
                let root = root.as_i64().unwrap() as i32;
                assert!(EffectPlan::prepare(&catalog, root).is_ok(), "root {root}");
            }
            assert!(matches!(
                EffectPlan::prepare(&catalog, 338),
                Err(EffectWorldError::Playback(PlaybackError::UnsupportedKind))
            ));
            let mut transform = radiance::math::Mat44::new_identity();
            transform[0][0] = -1.;
            transform[2][2] = -1.;
            for axis in 0..3 {
                transform[axis][3] =
                    eye[axis].as_f64().unwrap() as f32 * if axis == 1 { 1. } else { -1. };
            }
            camera.transform_mut().set_matrix(transform);
            catalog
        });
        #[cfg(not(vita))]
        let (width, height) = if authored_catalog.is_some() {
            (128, 128)
        } else {
            (192, 108)
        };
        #[cfg(not(vita))]
        let projection = super::super::quad_projection::QuadProjection::perspective(
            60., width, height, 1., 1000., 0,
        )
        .unwrap();
        #[cfg(not(vita))]
        let mut gpu_frames = Vec::new();
        for (case, input) in fixtures["cases"].as_array().unwrap().iter().enumerate() {
            let definitions: BTreeMap<i32, Vec<PlannedObject>> = input["definitions"]
                .as_object()
                .unwrap()
                .iter()
                .map(|(id, objects)| {
                    (
                        id.parse().unwrap(),
                        objects
                            .as_array()
                            .unwrap()
                            .iter()
                            .map(|object| {
                                let template_id = object["template_id"].as_u64().unwrap() as u32;
                                PlannedObject {
                                    template: templates[&template_id].clone(),
                                    object: EffectObject {
                                        template_id,
                                        tracks: object["tracks"]
                                            .as_array()
                                            .unwrap()
                                            .iter()
                                            .map(|track| EffectTrack {
                                                words: std::array::from_fn(|i| {
                                                    track[i].as_u64().unwrap() as u32
                                                }),
                                            })
                                            .collect(),
                                    },
                                }
                            })
                            .collect(),
                    )
                })
                .collect();
            #[cfg(not(vita))]
            if let Some(catalog) = &authored_catalog {
                for (id, objects) in &definitions {
                    assert_eq!(
                        catalog.effect(*id).unwrap().objects,
                        objects.iter().map(|o| o.object.clone()).collect::<Vec<_>>(),
                        "authored effect {id}"
                    );
                }
            }
            let mut world = EffectWorld::new(0.).unwrap();
            let mut ids = EffectGroupIds::default();
            let mut groups = BTreeSet::from([0]);
            for (frame, expected) in input["frames"].as_array().unwrap().iter().enumerate() {
                let action = &expected["action"];
                let mut returned = None;
                let mut cues = Vec::<String>::new();
                match action[0].as_str().unwrap() {
                    "start" => {
                        let effect = action[1].as_i64().unwrap() as i32;
                        let origin =
                            std::array::from_fn(|axis| action[2][axis].as_f64().unwrap() as f32);
                        let prepared = plan(effect, &definitions).unwrap();
                        #[cfg(not(vita))]
                        let prepared = if let Some(catalog) = &authored_catalog {
                            EffectPlan::prepare(catalog, effect).unwrap()
                        } else {
                            prepared
                        };
                        let group = world.start(&mut ids, Rc::new(prepared), origin).unwrap();
                        groups.insert(group);
                        returned = Some(group);
                    }
                    "tick" => {
                        cues = world
                            .advance_to(action[1].as_f64().unwrap() as f32)
                            .unwrap()
                            .into_iter()
                            .map(|cue| cue.name)
                            .collect()
                    }
                    "collect" => world.collect_finished(),
                    "clear" => world.clear(),
                    _ => panic!("Unknown action {action}"),
                }
                let entries: Vec<Value> = world.pool.instances().map(|(id, instance)| {
                                        let ended = match &instance.payload.playback {
                                            Playback::Callback(playback) => playback.finished(),
                                            Playback::Audio(playback) => playback.finished(),
                                            Playback::Quad(playback) => playback.timeline.finished(),
                                            Playback::Cylinder(playback) => playback.finished(),
                                            Playback::Shock(playback) => playback.finished(),
                                            Playback::Explosive(playback) => playback.finished(),
                                            Playback::Grid(playback) => playback.finished(),
                                            Playback::Meteor(playback) => playback.finished(),
                                            Playback::Model(playback) => playback.is_finished(),
                                            Playback::Quake(playback) => playback.finished(),
                                            Playback::Camera(playback) => playback.finished(),
                                            Playback::Action(playback) => playback.finished(),
                                            Playback::Bink(playback) => playback.finished(),
                                            Playback::Time(playback) => playback.finished(),
                                            Playback::Particle(playback) => playback.finished(),
                                        };
                                        json!({
                                            "slot": id.slot, "template_id": instance.template_id, "group": instance.group_id,
                                            "finished": instance.finished, "ended": ended, "clock": instance.payload.clock,
                                        })
                                    }).collect();
                let active: BTreeMap<String, bool> = groups
                    .iter()
                    .map(|&group| (group.to_string(), world.group_active(group).unwrap()))
                    .collect();
                let state = json!({ "entries": entries, "groups": active });
                #[cfg(not(vita))]
                if staged_quads {
                    use super::super::quad_material::{QuadMaterial, QuadRenderContext};
                    use radiance::rendering::{BlendMode, DepthMode, MipmapMode};
                    let mut sink = Sink::default();
                    world
                        .prepare_quads(
                            &resources,
                            &camera,
                            &projection,
                            QuadRenderContext::frame_baseline(MipmapMode::Disabled),
                        )
                        .unwrap()
                        .submit(&mut sink)
                        .ok()
                        .unwrap();
                    let draws = expected["state"]["draws"].as_array().unwrap();
                    assert_eq!(sink.draws.len(), draws.len(), "case {case}, frame {frame}");
                    for (actual, native) in sink.draws.iter().zip(draws) {
                        let mut vertices = Vec::new();
                        for quad in native["quads"].as_array().unwrap() {
                            let words: Vec<u32> = quad["words"]
                                .as_array()
                                .unwrap()
                                .iter()
                                .map(|word| word.as_u64().unwrap() as u32)
                                .collect();
                            for corner in [0, 1, 3, 3, 1, 2] {
                                for word in [
                                    words[corner * 3],
                                    words[corner * 3 + 1],
                                    words[corner * 3 + 2],
                                    words[16],
                                    words[12 + if corner == 0 || corner == 3 { 0 } else { 2 }],
                                    words[12 + if corner < 2 { 1 } else { 3 }],
                                ] {
                                    vertices.extend(word.to_le_bytes());
                                }
                            }
                        }
                        assert_eq!(
                            actual.vertices().data(),
                            vertices,
                            "case {case}, frame {frame}"
                        );
                        let view = std::array::from_fn(|row| {
                            std::array::from_fn(|column| {
                                f32::from_bits(
                                    native["transform"][row * 4 + column].as_u64().unwrap() as u32,
                                )
                            })
                        });
                        assert_eq!(
                            *actual.local_to_clip(),
                            projection.clip_transform(view).unwrap()
                        );
                        let material_slot = native["material_slot"].as_u64().unwrap() as usize;
                        let material = QuadMaterial::from_slot(material_slot).unwrap();
                        assert_eq!(actual.material().debug_name(), material.resource_name);
                        assert_eq!(
                            actual.material().blend(),
                            if material_slot % 2 == 0 {
                                BlendMode::Additive
                            } else {
                                BlendMode::AlphaBlend
                            },
                        );
                        assert_eq!(
                            actual.material().depth(),
                            if material_slot < 2 {
                                DepthMode::Disabled
                            } else {
                                DepthMode::TestOnly
                            },
                        );
                        assert_eq!(
                            actual.material().samplers(),
                            [QuadRenderContext::frame_baseline(MipmapMode::Disabled).sampler],
                        );
                        let slot = native["instance_slot"].as_u64().unwrap();
                        let entry = expected["state"]["entries"]
                            .as_array()
                            .unwrap()
                            .iter()
                            .find(|entry| entry["slot"] == slot)
                            .unwrap();
                        let template = &templates[&(entry["template_id"].as_u64().unwrap() as u32)];
                        let resource = &resources[template.resource_name.as_ref().unwrap()];
                        assert!(std::sync::Arc::ptr_eq(
                            &actual.material().textures()[0],
                            &resource.texture
                        ));
                    }
                    if export.is_some() {
                        gpu_frames.push(json!({
                            "case": case,
                            "frame": frame,
                            "draws": sink.draws.iter().zip(draws).map(|(draw, native)| {
                                json!({
                                    "vertices": draw.vertices().data(),
                                    "matrix": draw.local_to_clip(),
                                    "material_slot": native["material_slot"],
                                    "texture": resources.values().position(|resource| {
                                        std::sync::Arc::ptr_eq(
                                            &draw.material().textures()[0], &resource.texture,
                                        )
                                    }).unwrap(),
                                })
                            }).collect::<Vec<_>>(),
                        }));
                    }
                }
                let mut expected = expected.clone();
                if staged_quads {
                    expected["state"].as_object_mut().unwrap().remove("draws");
                }
                assert_eq!(
                    json!({
                        "action": action, "returned": returned, "cues": cues, "state": state,
                    }),
                    expected,
                    "case {case}, frame {frame}: {action}"
                );
            }
        }
        #[cfg(not(vita))]
        if let Some(path) = export {
            let textures: Vec<Value> = resources
                .values()
                .map(|resource| {
                    resource.texture.with_image(|image| {
                        let image = image.unwrap();
                        json!({
                            "name": resource.texture.cache_key(),
                            "width": image.width(),
                            "height": image.height(),
                            "rgba": image.as_raw(),
                        })
                    })
                })
                .collect();
            std::fs::write(
                path,
                serde_json::to_vec(&json!({
                    "width": width, "height": height,
                    "textures": textures, "frames": gpu_frames,
                }))
                .unwrap(),
            )
            .unwrap();
        }
    }
}
