use crosscom::ComRc;
use radiance::{
    comdef::{IEntity, IEntityExt, IScene, ISceneExt},
    rendering::RenderingEngine,
};

use crate::openpal3::{
    asset_manager::AssetManager,
    combat::{audio_playback::AudioCue, presentation_host::EffectRuntime},
};

#[derive(Default)]
pub(super) struct SceneEmitters {
    nodes: Vec<Emitter>,
    playback: Option<EffectRuntime>,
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
            if !self.nodes.iter().any(|node| node.anchor.visible()) {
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
                let pos = node.anchor.transform().borrow().position();
                let group = playback.spawn_effect_at(node.effect, [-pos.x, pos.y, -pos.z]);
                node.group = match group {
                    Ok(Some(group)) => playback
                        .world
                        .group_active(group)
                        .map_err(|error| anyhow::anyhow!("{error:?}"))?
                        .then_some(group),
                    Ok(None) => None,
                    Err(error) => {
                        log::warn!("Cannot start scene effect {}: {error:#}", node.effect);
                        None
                    }
                };
                node.unsupported = node.group.is_none();
                node.elapsed = 0.;
            }
        }
        playback.sync_models(scene);
        Ok(cues)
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
