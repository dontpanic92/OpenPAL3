use crosscom::ComRc;
use radiance::{
    comdef::{IEntity, IEntityExt, IScene, ISceneExt},
    math::Vec3,
    rendering::RenderingEngine,
};

use crate::openpal3::{
    asset_manager::AssetManager,
    combat::{audio_playback::AudioCue, presentation_host::EffectRuntime},
};

#[derive(Default)]
pub(super) struct SceneEmitters {
    nodes: Vec<Emitter>,
    pending_direct: Vec<(Vec3, i32)>,
    pending_preload: Vec<i32>,
    pending_round: Vec<(Vec3, i32)>,
    round_groups: Vec<u32>,
    playback: Option<EffectRuntime>,
    water_magic: Option<u32>,
    water_magic_failed: bool,
    time: f32,
    faulted: bool,
}

struct Emitter {
    anchor: ComRc<IEntity>,
    effect: i32,
    group: Option<u32>,
    elapsed: f32,
    unsupported: bool,
}

impl SceneEmitters {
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
    use std::rc::Rc;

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
                assets.vfs(), "effect/gbparticle/slht.par",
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
            assert!(emitters.playback.as_ref().unwrap().world.group_active(group).unwrap());
            emitters.update_water_magic(&assets, &scene, true, Some(Vec3::new(50., 60., 70.)));
            assert_eq!(emitters.water_magic, Some(group));
            emitters.update_water_magic(&assets, &scene, false, None);
            assert!(emitters.water_magic.is_none());
            assert!(!emitters.playback.as_ref().unwrap().world.group_active(group).unwrap());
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
