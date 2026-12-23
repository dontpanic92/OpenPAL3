use std::rc::Rc;

use anyhow::Context;
use common::store_ext::StoreExt2;
use crosscom::ComRc;
use fileformats::pal5::special_effect::{TitleLensCue, indexed_model_effect};
use mini_fs::MiniFs;
use radiance::comdef::IScene;
use radiance::math::Mat44;
use radiance::rendering::ComponentFactory;
use radiance::scene::ISceneExt;
use shared::GameType;
use shared::openpal5::asset_loader::AssetLoader;
use shared::openpal5::scene::{DEFAULT_VERTICAL_HALF_TAN, Pal5Scene, SceneLoadOptions};

use super::flash::{TITLE_MAIN, TITLE_OPENING, title_composite};
use crate::openpal5::effect_camera::{EffectCamera, lens_multiplier};
use crate::openpal5::model_effects::TimedModelEffect;

const PAL5_TITLE_ORIGIN: [f32; 3] = [100., 200., 300.];
const PREQUEL_TITLE_ORIGIN: [f32; 3] = [7316., -27., 4275.];
const PAL5_TITLE_SKY: u32 = 2023;
const INITIAL_EFFECT_STEP: f32 = 0.1;

pub struct TitleScene {
    pub scene: ComRc<IScene>,
    pal5_scene: Option<Pal5Scene>,
    camera: Option<EffectCamera>,
    model_effects: Vec<([bool; 2], TimedModelEffect)>,
    lens_cues: [Vec<TitleLensCue>; 2],
    effect_clock: Option<(bool, f32)>,
    elapsed: f32,
}

impl TitleScene {
    pub fn load(
        vfs: Rc<MiniFs>,
        component_factory: Rc<dyn ComponentFactory>,
        game: GameType,
    ) -> Option<(Self, Option<Pal5Scene>)> {
        if game == GameType::PAL5Q {
            return Self::load_prequel(vfs, component_factory)
                .map(|(title, map)| (title, Some(map)))
                .map_err(|error| log::warn!("PAL5Q title scene unavailable: {error:#}"))
                .ok();
        }
        Self::load_pal5(vfs, component_factory)
            .map(|title| (title, None))
            .map_err(|error| log::warn!("PAL5 title scene unavailable: {error:#}"))
            .ok()
    }

    fn load_pal5(
        vfs: Rc<MiniFs>,
        component_factory: Rc<dyn ComponentFactory>,
    ) -> anyhow::Result<Self> {
        let table = vfs.read_to_end("/Config/SETable.tb")?;
        let opening = title_composite(&table, TITLE_OPENING)?;
        let main = title_composite(&table, TITLE_MAIN)?;
        let loader = AssetLoader::new(component_factory, vfs, GameType::PAL5);
        let map_name = loader.map_name(9999).unwrap_or("jiemian");
        let pal5_scene = Pal5Scene::load_environment(&loader, map_name, Some(PAL5_TITLE_SKY));
        let scene = pal5_scene.scene.clone();

        let mut model_effects = vec![];
        let mut landscape_phases = [false; 2];
        let mut seen = std::collections::HashSet::new();
        for &id in opening.model_effects.iter().chain(&main.model_effects) {
            if !seen.insert(id) {
                continue;
            }
            let phases = [
                opening.model_effects.contains(&id),
                main.model_effects.contains(&id),
            ];
            let children = indexed_model_effect(&table, id)
                .with_context(|| format!("invalid PAL5 title backdrop {id}"))?;
            for child in children {
                let role = u32::from(child.model_id);
                let keyed_color = child.keys().any(|key| key.argb != u32::MAX);
                let fallback_clip = (role == 8000).then_some("load/jiemianyun.anm");
                match TimedModelEffect::load(&loader, child, PAL5_TITLE_ORIGIN, fallback_clip) {
                    Ok(effect) => {
                        if role == 7001 {
                            for (has_landscape, in_phase) in landscape_phases.iter_mut().zip(phases)
                            {
                                *has_landscape |= in_phase;
                            }
                        }
                        let entity = effect.entity().clone();
                        if !effect.timing().is_timed() && phases == [true; 2] && !keyed_color {
                            scene.add_entity(entity);
                            continue;
                        }
                        entity.set_visible(false);
                        entity.set_enabled(false);
                        scene.add_entity(entity);
                        model_effects.push((phases, effect));
                    }
                    Err(error) if role == 7001 || phases != [true; 2] => {
                        return Err(error.context(format!("PAL5 title backdrop {id}, role {role}")));
                    }
                    Err(error) => log::warn!("PAL5 title backdrop {id}, role {role}: {error:#}"),
                }
            }
        }
        anyhow::ensure!(
            landscape_phases == [true; 2],
            "PAL5 title backdrop is missing the landscape in a phase"
        );

        let camera = EffectCamera::load(
            &loader,
            main.camera_role,
            main.camera_clip,
            PAL5_TITLE_ORIGIN,
            true,
        )
        .map_err(|error| log::warn!("PAL5 title scene: camera rig unavailable: {error:#}"))
        .ok();
        if let Some(rig) = &camera {
            rig.apply_to_scene(&scene, 0.0);
        } else {
            let mut fallback = Mat44::new_identity();
            fallback[0][0] = -1.0;
            fallback[2][2] = -1.0;
            for (row, value) in PAL5_TITLE_ORIGIN.into_iter().enumerate() {
                fallback[row][3] = value;
            }
            scene.camera_mut().transform_mut().set_matrix(fallback);
        }

        Ok(Self {
            scene,
            pal5_scene: Some(pal5_scene),
            camera,
            model_effects,
            lens_cues: [opening.lens_cues, main.lens_cues],
            effect_clock: None,
            elapsed: 0.0,
        })
    }

    fn load_prequel(
        vfs: Rc<MiniFs>,
        component_factory: Rc<dyn ComponentFactory>,
    ) -> anyhow::Result<(Self, Pal5Scene)> {
        let loader = AssetLoader::new(component_factory, vfs.clone(), GameType::PAL5Q);
        let map_name = loader
            .map_name(9999)
            .ok_or_else(|| anyhow::anyhow!("map 9999 is missing from MapInfo.ini"))?;
        let table = vfs.read_to_end("/Config/SETable.tb")?;
        let opening = title_composite(&table, TITLE_OPENING)?;
        let camera_effect = title_composite(&table, TITLE_MAIN)?;
        let camera = EffectCamera::load(
            &loader,
            camera_effect.camera_role,
            camera_effect.camera_clip,
            PREQUEL_TITLE_ORIGIN,
            false,
        )?;
        // Retail PAL5Q title state (`0x85569f`, `0x85d096`) overrides map PreLit to 7
        // and forces full-quality water reflection/refraction.
        let mut map = Pal5Scene::load_with_options(
            &loader,
            map_name,
            SceneLoadOptions {
                pre_lit_override: Some(7.0),
                force_full_water: true,
            },
        )?;
        let scene = map.scene.clone();
        let mut title = Self {
            scene,
            pal5_scene: None,
            camera: Some(camera),
            model_effects: Vec::new(),
            lens_cues: [opening.lens_cues, camera_effect.lens_cues],
            effect_clock: None,
            elapsed: 0.0,
        };
        title.update_camera(0.0);
        let eye = title.scene.camera().transform().position();
        map.update_grass(0.0, eye);
        let camera = title.scene.camera();
        log::info!(
            "PAL5Q title map 9999 ({map_name}): eye {:?}, vertical view window {:.4}, clip {:.2}..{:.2}, general fog off",
            camera.transform().position(),
            camera.projection_matrix()[1][1].abs().recip(),
            camera.near_clip(),
            camera.far_clip(),
        );
        drop(camera);
        Ok((title, map))
    }

    pub fn update_camera(&mut self, delta_sec: f32) {
        self.elapsed += delta_sec;
        if let Some(camera) = &self.camera {
            camera.apply_to_scene(&self.scene, self.elapsed);
        }
    }

    pub(super) fn update_effects(&mut self, main: bool, delta_sec: f32) {
        let (age, restarted) = match self.effect_clock {
            Some((was_main, age)) if was_main == main => (age + delta_sec.max(0.0), false),
            _ => (INITIAL_EFFECT_STEP, true),
        };
        self.effect_clock = Some((main, age));
        self.scene.camera_mut().set_perspective_vertical_half_tan(
            DEFAULT_VERTICAL_HALF_TAN * lens_multiplier(&self.lens_cues[usize::from(main)], age),
        );
        for (phases, model) in &mut self.model_effects {
            model.update(phases[usize::from(main)], age, restarted);
        }
    }

    pub fn advance_sky(&self, delta_sec: f32) {
        if let Some(scene) = &self.pal5_scene {
            scene.advance_sky(delta_sec);
        }
    }
}
