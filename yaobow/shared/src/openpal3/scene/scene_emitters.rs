use std::{collections::BTreeMap, rc::Rc};

use crosscom::ComRc;
use radiance::{
    comdef::{IEntity, IEntityExt, IScene, ISceneExt},
    math::{Mat44, Vec3},
    rendering::{ClipSpaceQuadDraw, MipmapMode, RenderingEngine},
    scene::Camera,
};

use crate::openpal3::{
    asset_manager::AssetManager,
    combat::{
        audio_playback::AudioCue,
        particle_shapes::ParticleRng,
        presentation_host::EffectRuntime,
        quad_material::{QuadRenderContext, QuadTextureResource},
        quad_projection::{QuadProjection, native_camera_view},
        sparticle::{SParticleAsset, SParticleRuntime},
    },
};

use super::RoleController;

#[derive(Default)]
pub(super) struct SceneEmitters {
    nodes: Vec<Emitter>,
    barrier_fog: Vec<BarrierFog>,
    pending_direct: Vec<(Vec3, i32)>,
    pending_preload: Vec<i32>,
    pending_round: Vec<(Vec3, i32)>,
    round_groups: Vec<u32>,
    playback: Option<EffectRuntime>,
    water_magic: Option<u32>,
    water_magic_failed: bool,
    protagonist_smoke: Option<ProtagonistSmoke>,
    time: f32,
    faulted: bool,
}

struct BarrierFog {
    anchor: ComRc<IEntity>,
    group: Option<u32>,
    failed: bool,
}

struct ProtagonistSmoke {
    enabled: bool,
    particles: SParticleRuntime,
    textures: BTreeMap<String, QuadTextureResource>,
    rng: ParticleRng,
}

impl ProtagonistSmoke {
    fn load(vfs: &mini_fs::MiniFs) -> std::io::Result<Self> {
        let asset = Rc::new(SParticleAsset::load(vfs, "effect/spar/abc.par")?);
        let textures = asset
            .textures
            .iter()
            .map(|name| Ok((name.clone(), QuadTextureResource::load(vfs, name)?)))
            .collect::<std::io::Result<_>>()?;
        Ok(Self {
            enabled: false,
            particles: SParticleRuntime::new(asset),
            textures,
            rng: ParticleRng::new(1),
        })
    }

    fn active_for(&self, controlled_role: i32) -> bool {
        self.enabled && controlled_role == 0
    }

    fn set_enabled(&mut self, enabled: bool) {
        self.particles.reset();
        self.enabled = enabled;
    }

    fn prepare_draws(
        &self,
        camera: &Camera,
        origin: [f32; 3],
    ) -> anyhow::Result<Vec<ClipSpaceQuadDraw>> {
        let mut draws = Vec::new();
        self.particles
            .prepare_draws(
                origin,
                Mat44::new_identity().floats(),
                &native_camera_view(camera).map_err(|error| anyhow::anyhow!("{error:?}"))?,
                &QuadProjection::for_scene(camera),
                &self.textures,
                QuadRenderContext::frame_baseline(MipmapMode::Disabled),
                &mut draws,
            )
            .map_err(|error| anyhow::anyhow!("Cannot prepare protagonist smoke: {error:?}"))?;
        Ok(draws)
    }
}

fn smoke_origin(actor: &Mat44, tag: Option<Mat44>, transformed: bool) -> [f32; 3] {
    // MV3 tags are already reflected into scene space; SPar drawing expects native XYZ.
    let pose = tag.map(|tag| Mat44::multiplied(actor, &tag));
    let origin = pose.as_ref().unwrap_or(actor);
    let height = if pose.is_some() {
        0.
    } else if transformed {
        80.
    } else {
        62.
    };
    [-origin[0][3], origin[1][3] + height, -origin[2][3]]
}

struct Emitter {
    anchor: ComRc<IEntity>,
    effect: i32,
    group: Option<u32>,
    elapsed: f32,
    unsupported: bool,
}

impl SceneEmitters {
    pub(super) fn set_protagonist_smoke(
        &mut self,
        assets: &AssetManager,
        enabled: bool,
    ) -> std::io::Result<()> {
        if enabled && self.protagonist_smoke.is_none() {
            self.protagonist_smoke = Some(ProtagonistSmoke::load(assets.vfs())?);
        }
        if let Some(smoke) = &mut self.protagonist_smoke {
            smoke.set_enabled(enabled);
        }
        Ok(())
    }

    pub(super) fn advance_protagonist_smoke(&mut self, delta: f32, controlled_role: i32) {
        if let Some(smoke) = &mut self.protagonist_smoke
            && smoke.active_for(controlled_role)
            && delta.is_finite()
            && delta > 0.
        {
            smoke.particles.step(delta, &mut smoke.rng);
        }
    }

    pub(super) fn submit_protagonist_smoke(
        &self,
        scene: &ComRc<IScene>,
        engine: &mut dyn RenderingEngine,
        controlled_role: i32,
        protagonist: impl FnOnce() -> Option<ComRc<IEntity>>,
    ) -> anyhow::Result<()> {
        let Some(smoke) = self
            .protagonist_smoke
            .as_ref()
            .filter(|smoke| smoke.active_for(controlled_role) && !smoke.particles.is_empty())
        else {
            return Ok(());
        };
        let actor = protagonist().ok_or_else(|| anyhow::anyhow!("Missing protagonist actor"))?;
        let controller = RoleController::get_role_controller(actor.clone())
            .ok_or_else(|| anyhow::anyhow!("Missing protagonist role controller"))?;
        let controller = controller.inner::<RoleController>();
        let origin = smoke_origin(
            actor.transform().borrow().matrix(),
            controller.attachment_transform("tag_effect"),
            controller.model_name() == "107",
        );
        let draws = smoke.prepare_draws(&scene.camera(), origin)?;
        if !draws.is_empty() {
            engine
                .submit_quads(draws)
                .map_err(|_| anyhow::anyhow!("Rendering engine rejected protagonist smoke"))?;
        }
        Ok(())
    }

    #[cfg(test)]
    pub(super) fn group_for(&self, name: &str) -> Option<u32> {
        self.nodes
            .iter()
            .find(|node| node.anchor.name() == name)?
            .group
    }

    pub(super) fn register(&mut self, anchor: ComRc<IEntity>, effect: i32) {
        self.nodes.push(Emitter {
            anchor,
            effect,
            group: None,
            elapsed: 0.,
            unsupported: false,
        });
    }

    pub(super) fn register_once(&mut self, position: Vec3, effect: i32) {
        self.pending_direct.push((position, effect));
    }

    pub(super) fn register_barrier_fog(&mut self, anchor: ComRc<IEntity>) {
        self.barrier_fog.push(BarrierFog {
            anchor,
            group: None,
            failed: false,
        });
    }

    pub(super) fn break_barrier_fog(&mut self, anchor: &ComRc<IEntity>) {
        if let Some(group) = self.barrier_fog_group(anchor)
            && let Some(playback) = &mut self.playback
        {
            playback.world.stop_particle_loop(group);
        }
    }

    pub(super) fn barrier_fog_has_particles(&self, anchor: &ComRc<IEntity>) -> bool {
        !self.faulted
            && self.barrier_fog_group(anchor).is_some_and(|group| {
                self.playback
                    .as_ref()
                    .is_some_and(|playback| playback.world.particle_group_has_units(group))
            })
    }

    fn barrier_fog_group(&self, anchor: &ComRc<IEntity>) -> Option<u32> {
        self.barrier_fog
            .iter()
            .find(|fog| fog.anchor.name() == anchor.name())?
            .group
    }

    pub(super) fn preload(&mut self, effect: i32) {
        self.pending_preload.push(effect);
    }

    pub(super) fn update_water_magic(
        &mut self,
        assets: &AssetManager,
        scene: &ComRc<IScene>,
        enabled: bool,
        position: Option<Vec3>,
    ) {
        if !enabled {
            if let Some(group) = self.water_magic.take()
                && let Some(playback) = &mut self.playback
            {
                playback.world.remove_group(group);
                playback.sync_models(scene);
            }
            self.water_magic_failed = false;
            return;
        }
        if self.water_magic_failed {
            return;
        }
        let Some(position) = position else { return };
        let position = [-position.x, position.y + 40., -position.z];
        if let Some(group) = self.water_magic {
            if let Some(playback) = &mut self.playback {
                playback.world.set_group_origin(group, position);
            }
            return;
        }
        let result = (|| -> anyhow::Result<u32> {
            if self.playback.is_none() {
                self.playback = Some(EffectRuntime::new(
                    assets.combat_effect_catalog(),
                    assets.vfs_rc(),
                    assets.component_factory(),
                    0.,
                )?);
            }
            self.playback
                .as_mut()
                .unwrap()
                .spawn_particle("effect/gbparticle/slht.par", position)
        })();
        match result {
            Ok(group) => self.water_magic = Some(group),
            Err(error) => {
                let missing = error
                    .downcast_ref::<std::io::Error>()
                    .is_some_and(|error| error.kind() == std::io::ErrorKind::NotFound);
                if assets.game() == crate::GameType::PAL3A && missing {
                    log::debug!("Cannot start PAL3A WaterMagic: {error:#}");
                } else {
                    log::warn!("Cannot start PAL3-family WaterMagic: {error:#}");
                }
                self.water_magic_failed = true;
            }
        }
    }

    pub(super) fn register_round_effect(&mut self, position: Vec3, effect: i32) {
        self.pending_round.push((position, effect));
    }

    pub(super) fn clear_round_effects(&mut self, scene: &ComRc<IScene>) {
        self.pending_round.clear();
        if let Some(playback) = self.playback.as_mut() {
            for group in self.round_groups.drain(..) {
                playback.world.remove_group(group);
            }
            playback.sync_models(scene);
        }
    }

    pub(super) fn update(
        &mut self,
        assets: &AssetManager,
        scene: &ComRc<IScene>,
        delta: f32,
    ) -> Vec<AudioCue> {
        if self.faulted {
            return vec![];
        }
        match self.advance(assets, scene, delta) {
            Ok(cues) => cues,
            Err(error) => {
                log::warn!("Scene effects stopped: {error:#}");
                self.faulted = true;
                vec![]
            }
        }
    }

    fn advance(
        &mut self,
        assets: &AssetManager,
        scene: &ComRc<IScene>,
        delta: f32,
    ) -> anyhow::Result<Vec<AudioCue>> {
        if self.playback.is_none() {
            if self.pending_direct.is_empty()
                && self.pending_preload.is_empty()
                && self.pending_round.is_empty()
                && !self.nodes.iter().any(|node| node.anchor.visible())
                && !self.barrier_fog.iter().any(|fog| fog.anchor.visible())
            {
                return Ok(vec![]);
            }
            self.playback = Some(EffectRuntime::new(
                assets.combat_effect_catalog(),
                assets.vfs_rc(),
                assets.component_factory(),
                0.,
            )?);
        }
        let playback = self.playback.as_mut().unwrap();
        for fog in &mut self.barrier_fog {
            if !fog.anchor.visible() {
                if let Some(group) = fog.group.take() {
                    playback.world.remove_group(group);
                }
            } else {
                let position = fog.anchor.transform().borrow().position();
                let origin = [-position.x, position.y, -position.z];
                if let Some(group) = fog.group {
                    playback.world.set_group_origin(group, origin);
                } else if !fog.failed {
                    match playback.spawn_particle("effect/gbparticle/poisonfog.par", origin) {
                        Ok(group) => fog.group = Some(group),
                        Err(error) => {
                            log::warn!("Cannot start PAL3 barrier fog: {error:#}");
                            fog.failed = true;
                        }
                    }
                }
            }
        }
        for node in self.nodes.iter_mut().filter(|node| !node.anchor.visible()) {
            // PAL3A's object-active handlers explicitly stop the effect. PAL3
            // stops ticking the emitter but leaves its effect manager to drain it.
            if let Some(group) = node.group.take()
                && assets.game() == crate::GameType::PAL3A
            {
                playback.world.remove_group(group);
            }
            node.elapsed = 0.;
        }
        self.time += delta;
        let cues = playback
            .world
            .advance_to(self.time)
            .map_err(|error| anyhow::anyhow!("{error:?}"))?;
        for effect in self.pending_preload.drain(..) {
            if let Err(error) = playback.prepare_effect(effect) {
                log::warn!("Cannot preload scene effect {effect}: {error:#}");
            }
        }
        // The '$' loader calls the effect manager once; it creates no +4 updater.
        for (position, effect) in self.pending_direct.drain(..) {
            Self::spawn(playback, position, effect);
        }
        self.round_groups
            .retain(|&group| playback.world.group_active(group).unwrap_or(true));
        self.round_groups.extend(
            self.pending_round
                .drain(..)
                .filter_map(|(position, effect)| Self::spawn(playback, position, effect)),
        );
        for node in self
            .nodes
            .iter_mut()
            .filter(|node| !node.unsupported && node.anchor.visible())
        {
            let spawn = match node.group {
                None => true,
                // Native 0x4b738f / 0x4a9165: effect 275 restarts on a fixed timer,
                // not when its current group completes. Drop overshoot.
                Some(_) if node.effect == 275 => {
                    node.elapsed += delta;
                    node.elapsed >= 9.5
                }
                Some(group) => !playback
                    .world
                    .group_active(group)
                    .map_err(|error| anyhow::anyhow!("{error:?}"))?,
            };
            if spawn {
                let position = node.anchor.transform().borrow().position();
                node.group = match Self::spawn(playback, position, node.effect) {
                    Some(group) => playback
                        .world
                        .group_active(group)
                        .map_err(|error| anyhow::anyhow!("{error:?}"))?
                        .then_some(group),
                    None => None,
                };
                node.unsupported = node.group.is_none();
                node.elapsed = 0.;
            }
        }
        playback.sync_models(scene);
        Ok(cues)
    }

    fn spawn(playback: &mut EffectRuntime, pos: Vec3, effect: i32) -> Option<u32> {
        match playback.spawn_effect_at(effect, [-pos.x, pos.y, -pos.z]) {
            Ok(group) => group,
            Err(error) => {
                log::warn!("Cannot start scene effect {effect}: {error:#}");
                None
            }
        }
    }

    pub(super) fn submit(
        &mut self,
        scene: &ComRc<IScene>,
        engine: &mut dyn RenderingEngine,
    ) -> anyhow::Result<usize> {
        if let Some(playback) = self.playback.as_mut().filter(|_| !self.faulted) {
            playback.submit_scene_quads(engine, &scene.camera())
        } else {
            Ok(0)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{GameType, openpal3::scene::mechanism_tests::UnusedFactory};
    use radiance::scene::CoreScene;

    #[test]
    fn protagonist_smoke_uses_rotated_tag_or_model_height() {
        let mut actor = Mat44::new_identity();
        actor[0] = [0., 0., 1., 10.];
        actor[1][3] = 20.;
        actor[2] = [-1., 0., 0., 30.];
        let mut tag = Mat44::new_identity();
        tag[0][3] = -4.;
        tag[1][3] = 5.;
        tag[2][3] = -6.;
        assert_eq!(smoke_origin(&actor, Some(tag), true), [-4., 25., -34.]);
        assert_eq!(smoke_origin(&actor, None, false), [-10., 82., -30.]);
        assert_eq!(smoke_origin(&actor, None, true), [-10., 100., -30.]);
    }

    #[test]
    #[ignore = "requires PAL3A_ASSET_PATH"]
    fn shipped_protagonist_smoke_pauses_stops_and_restarts_from_cached_resources() {
        let vfs = Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3A_ASSET_PATH").unwrap(),
            None,
        ));
        let assets = AssetManager::new_for_game(Rc::new(UnusedFactory), vfs, GameType::PAL3A);
        let mut emitters = SceneEmitters::default();
        let camera = Camera::new();
        let origin = [10., 62., -30.];
        let prepare = |emitters: &SceneEmitters| {
            emitters
                .protagonist_smoke
                .as_ref()
                .unwrap()
                .prepare_draws(&camera, origin)
                .unwrap()
        };
        emitters.set_protagonist_smoke(&assets, false).unwrap();
        assert!(emitters.protagonist_smoke.is_none());
        emitters.set_protagonist_smoke(&assets, true).unwrap();
        emitters.advance_protagonist_smoke(0.1, 0);
        let first = prepare(&emitters);
        assert!(!first.is_empty());
        let smoke = emitters.protagonist_smoke.as_ref().unwrap();
        assert!(smoke.active_for(0));
        assert!(!smoke.active_for(1));
        emitters.advance_protagonist_smoke(1.0, 1);
        let paused = prepare(&emitters);
        assert_eq!(first[0].vertices().data(), paused[0].vertices().data());
        emitters.advance_protagonist_smoke(0.1, 0);
        assert_ne!(
            first[0].vertices().data(),
            prepare(&emitters)[0].vertices().data()
        );
        emitters.set_protagonist_smoke(&assets, false).unwrap();
        assert!(prepare(&emitters).is_empty());
        assert!(!emitters.protagonist_smoke.as_ref().unwrap().active_for(0));
        emitters.advance_protagonist_smoke(0.1, 0);
        assert!(prepare(&emitters).is_empty());

        let empty_assets = AssetManager::new_for_game(
            Rc::new(UnusedFactory),
            Rc::new(mini_fs::MiniFs::new(false)),
            GameType::PAL3A,
        );
        emitters.set_protagonist_smoke(&empty_assets, true).unwrap();
        assert!(prepare(&emitters).is_empty());
        emitters.advance_protagonist_smoke(0.1, 0);
        assert!(!prepare(&emitters).is_empty());
        emitters.set_protagonist_smoke(&empty_assets, true).unwrap();
        assert!(prepare(&emitters).is_empty());
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH and PAL3A_ASSET_PATH"]
    fn shipped_water_magic_loads_tracks_and_stops_in_both_titles() {
        for (game, variable) in [
            (GameType::PAL3, "PAL3_ASSET_PATH"),
            (GameType::PAL3A, "PAL3A_ASSET_PATH"),
        ] {
            let vfs = Rc::new(packfs::init_virtual_fs(
                std::env::var(variable).unwrap(),
                None,
            ));
            let assets = AssetManager::new_for_game(Rc::new(UnusedFactory), vfs, game);
            let particle = crate::openpal3::combat::particle_playback::ParticleAsset::load(
                assets.vfs(),
                "effect/gbparticle/slht.par",
            );
            let scene = CoreScene::create();
            let mut emitters = SceneEmitters::default();
            emitters.update_water_magic(&assets, &scene, true, None);
            assert!(emitters.water_magic.is_none());
            emitters.update_water_magic(&assets, &scene, true, Some(Vec3::new(10., 20., 30.)));
            if game == GameType::PAL3A {
                assert!(particle.is_err(), "the PAL3A archive has no slht.par");
                assert!(emitters.water_magic_failed);
                assert!(emitters.water_magic.is_none());
                emitters.update_water_magic(&assets, &scene, false, None);
                assert!(!emitters.water_magic_failed);
                continue;
            }
            assert!(!particle.unwrap().texture_names.is_empty());
            assert!(!emitters.water_magic_failed);
            let group = emitters.water_magic.unwrap();
            emitters.update(&assets, &scene, 0.1);
            assert!(
                emitters
                    .playback
                    .as_ref()
                    .unwrap()
                    .world
                    .group_active(group)
                    .unwrap()
            );
            emitters.update_water_magic(&assets, &scene, true, Some(Vec3::new(50., 60., 70.)));
            assert_eq!(emitters.water_magic, Some(group));
            emitters.update_water_magic(&assets, &scene, false, None);
            assert!(emitters.water_magic.is_none());
            assert!(
                !emitters
                    .playback
                    .as_ref()
                    .unwrap()
                    .world
                    .group_active(group)
                    .unwrap()
            );
        }
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH and PAL3A_ASSET_PATH"]
    fn shipped_scene_effect_preload_does_not_spawn_and_direct_effect_uses_the_cached_plan() {
        for (game, variable, effect) in [
            (GameType::PAL3, "PAL3_ASSET_PATH", 266),
            (GameType::PAL3A, "PAL3A_ASSET_PATH", 205),
        ] {
            let vfs = Rc::new(packfs::init_virtual_fs(
                std::env::var(variable).unwrap(),
                None,
            ));
            let assets = AssetManager::new_for_game(Rc::new(UnusedFactory), vfs, game);
            assert!(assets.combat_effect_catalog().effect(effect).is_some());
            let scene = CoreScene::create();
            let mut emitters = SceneEmitters::default();
            emitters.preload(effect);
            emitters.update(&assets, &scene, 0.);
            assert!(emitters.pending_preload.is_empty());
            let playback = emitters.playback.as_mut().unwrap();
            assert!(!playback.world.group_active(1).unwrap());
            let supported = playback.prepare_effect(effect).unwrap().is_some();
            emitters.register_once(Vec3::new(10., 20., 30.), effect);
            emitters.update(&assets, &scene, 0.);
            assert!(emitters.pending_direct.is_empty());
            assert!(!emitters.faulted);
            assert_eq!(
                emitters
                    .playback
                    .as_ref()
                    .unwrap()
                    .world
                    .group_active(1)
                    .unwrap(),
                supported
            );
        }
    }
}
