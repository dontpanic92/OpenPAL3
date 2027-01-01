use std::{collections::BTreeMap, sync::Arc};

use anyhow::{Context, Result, ensure};
use crosscom::ComRc;
use radiance::{
    comdef::{IComponent, IEntity, IEntityExt, IScene, ISkyboxComponent, IStaticMeshComponent},
    components::{
        mesh::{Geometry, StaticMeshComponent, TexCoord},
        skybox::SkyboxComponent,
    },
    math::Vec3,
    rendering::{
        BlendMode, CullMode, DepthMode, MaterialDef, MaterialParams, TEXTURED_NO_LIGHT_PROGRAM,
        TextureDef, TextureStore,
    },
    scene::CoreEntity,
};

use crate::openpal3::asset_manager::AssetManager;

const SPAN: f32 = 4500.;
const SLOTS: usize = 54;

#[derive(Debug)]
pub(crate) struct SkyEffectSpec {
    pub phase: f32,
    pub interval: f32,
    pub fps: f32,
    pub scale: f32,
    pub v: f32,
    pub u: f32,
    pub face: i32,
}

impl SkyEffectSpec {
    fn corners(&self, width: f32, height: f32) -> [Vec3; 4] {
        let half = SPAN / 2.;
        let x = half + self.u;
        let y = half + self.v;
        let point = |u, v| match self.face {
            1 => Vec3::new(x - u, y - v, half),
            2 => Vec3::new(half, y - v, x - (width - u)),
            3 => Vec3::new(x - (width - u), y - v, -half),
            4 => Vec3::new(x - u, half, y - v),
            _ => unreachable!("unsupported sky effect face was not rejected"),
        };
        if self.face == 4 {
            [(0., height), (0., 0.), (width, 0.), (width, height)]
        } else {
            [(0., height), (width, height), (width, 0.), (0., 0.)]
        }
        .map(|(u, v)| point(u, v))
    }
}

struct SkyAtlas {
    texture: Arc<TextureDef>,
    dimensions: [u32; 2],
    grid: [u32; 2],
    frames: u32,
}

impl SkyAtlas {
    fn load(assets: &AssetManager, name: &str) -> Result<Self> {
        let (prefix, frames) = name.split_once('_').context("missing frame count")?;
        ensure!(
            !prefix.is_empty() && prefix.bytes().all(|c| c.is_ascii_alphanumeric()),
            "invalid sky effect texture prefix"
        );
        let count = frames.parse::<u32>().context("invalid frame count")?;
        ensure!(
            (1..=64).contains(&count),
            "unsupported sky effect frame count {count}"
        );
        let cols = count.min(4);
        let rows = count.div_ceil(cols);
        let grid = [cols, rows];
        let mut frames = (1..=count).map(|frame| {
            let path =
                format!("/basedata/basedata/EffectScn/skybox/effect/{name}/{prefix}{frame:04}.tga");
            super::effect::load_texture(assets.vfs(), path.as_ref())
                .with_context(|| format!("cannot load {path}"))
        });
        let first = frames.next().unwrap()?;
        let (width, height) = first.dimensions();
        let mut image = image::RgbaImage::new(width * cols, height * rows);
        for (i, frame) in std::iter::once(Ok(first)).chain(frames).enumerate() {
            let frame = frame?;
            ensure!(
                frame.dimensions() == (width, height),
                "inconsistent sky effect frame dimensions"
            );
            let i = i as u32;
            image::imageops::replace(
                &mut image,
                &frame,
                (i % cols * width).into(),
                (i / cols * height).into(),
            );
        }
        let texture_name = format!("pal3a-sky-effect:{name}");
        #[cfg(vitagl)]
        let texture = TextureStore::get_or_update_straight(&texture_name, || Some(image));
        #[cfg(not(vitagl))]
        let texture = TextureStore::get_or_update(&texture_name, || Some(image));
        Ok(Self {
            texture,
            dimensions: [width, height],
            grid,
            frames: count,
        })
    }
}

#[derive(Default)]
pub(super) struct SceneSkyEffects {
    atlases: BTreeMap<String, SkyAtlas>,
    effects: Vec<SkyEffect>,
}

impl SceneSkyEffects {
    pub(super) fn add(
        &mut self,
        assets: &AssetManager,
        scene: &ComRc<IScene>,
        name: &str,
        spec: SkyEffectSpec,
    ) -> Result<()> {
        if self.effects.len() == SLOTS {
            return Ok(());
        }
        ensure!(
            (1..=4).contains(&spec.face),
            "unsupported sky effect face {}",
            spec.face
        );
        ensure!(
            [
                spec.phase,
                spec.interval,
                spec.fps,
                spec.scale,
                spec.u,
                spec.v
            ]
            .into_iter()
            .all(f32::is_finite),
            "non-finite sky effect argument"
        );
        let atlas = match self.atlases.entry(name.to_owned()) {
            std::collections::btree_map::Entry::Occupied(entry) => entry.into_mut(),
            std::collections::btree_map::Entry::Vacant(entry) => {
                entry.insert(SkyAtlas::load(assets, name)?)
            }
        };
        let scale = if spec.scale > 0. { spec.scale } else { 1. };
        let [width, height] = atlas.dimensions.map(|d| (d as f32 * scale).min(SPAN));
        let corners = spec.corners(width, height);
        let [u, v] = atlas.dimensions.map(|d| 0.5 / d as f32);
        let name = format!("PAL3A_SKY_EFFECT_{}", self.effects.len());
        let uv_scale = atlas.grid.map(|d| 1. / d as f32);
        let material = MaterialDef::builder(&TEXTURED_NO_LIGHT_PROGRAM)
            .debug_name(name.clone())
            .textures(vec![atlas.texture.clone()])
            .blend(BlendMode::AlphaBlend)
            .cull(CullMode::None)
            .depth(DepthMode::Skybox)
            .params(MaterialParams {
                fog_exempt: true,
                uv_scale,
                ..Default::default()
            })
            .build()
            .make_unique();
        let geometry = Geometry::new(
            &corners,
            None,
            &[vec![
                TexCoord::new(u, 1. - v),
                TexCoord::new(1. - u, 1. - v),
                TexCoord::new(1. - u, v),
                TexCoord::new(u, v),
            ]],
            vec![0, 1, 2, 0, 2, 3],
            material,
        );
        let entity = CoreEntity::create(name, true);
        entity.add_component(
            IStaticMeshComponent::uuid(),
            ComRc::from_object(StaticMeshComponent::new(
                entity.clone(),
                vec![geometry],
                assets.component_factory(),
            )),
        );
        entity.add_component(
            ISkyboxComponent::uuid(),
            SkyboxComponent::create(entity.clone())
                .query_interface::<IComponent>()
                .unwrap(),
        );
        scene.add_entity(entity.clone());
        self.effects.push(SkyEffect {
            entity,
            grid: atlas.grid,
            frames: atlas.frames,
            spec,
            clock: SkyEffectClock::default(),
        });
        Ok(())
    }

    pub(super) fn update(&mut self, delta: f32) {
        for effect in &mut self.effects {
            let frame = effect.clock.advance(&effect.spec, effect.frames, delta);
            effect.entity.set_visible(frame.is_some());
            if let Some(frame) = frame
                && let Some(rendering) = effect.entity.get_rendering_component()
            {
                let [cols, rows] = effect.grid;
                let scale = [1. / cols as f32, 1. / rows as f32];
                let offset = [
                    (frame % cols) as f32 * scale[0],
                    (frame / cols) as f32 * scale[1],
                ];
                for object in rendering.render_objects() {
                    object.as_dyn().set_uv_xform(scale, offset);
                }
            }
        }
    }
}

struct SkyEffect {
    entity: ComRc<IEntity>,
    grid: [u32; 2],
    frames: u32,
    spec: SkyEffectSpec,
    clock: SkyEffectClock,
}

#[derive(Default)]
struct SkyEffectClock {
    phase_elapsed: f32,
    crossed_phase: bool,
    frame_elapsed: f32,
    frame: u32,
    rest: Option<f32>,
}

impl SkyEffectClock {
    fn advance(&mut self, spec: &SkyEffectSpec, frames: u32, delta: f32) -> Option<u32> {
        let phase = f64::from(self.phase_elapsed) + f64::from(delta);
        self.phase_elapsed = phase as f32;
        if phase < f64::from(spec.phase) {
            self.crossed_phase = false;
        } else if !self.crossed_phase {
            self.crossed_phase = true;
            self.phase_elapsed = 0.;
            self.frame_elapsed = 0.;
        }
        if let Some(rest) = self.rest {
            let remaining = f64::from(rest) - f64::from(delta);
            self.rest = (remaining > 0.).then_some(remaining as f32);
        } else {
            let elapsed = f64::from(self.frame_elapsed) + f64::from(delta);
            self.frame_elapsed = elapsed as f32;
            // The native clock advances by at most one frame and discards overshoot.
            if elapsed > 1. / f64::from(spec.fps) {
                self.frame += 1;
                self.frame_elapsed = 0.;
                if self.frame == frames {
                    self.frame = 0;
                    self.rest = Some(spec.interval);
                }
            }
        }
        self.rest.is_none().then_some(self.frame)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use radiance::comdef::ISceneExt;
    use std::rc::Rc;

    fn spec() -> SkyEffectSpec {
        SkyEffectSpec {
            phase: 0.,
            interval: 1.,
            fps: 8.,
            scale: 3.,
            v: -2800.,
            u: -1800.,
            face: 1,
        }
    }

    #[test]
    fn pal3a_opcode_167_clock_matches_native_frame_boundary_and_rest() {
        let spec = spec();
        let mut clock = SkyEffectClock::default();
        assert_eq!(clock.advance(&spec, 8, 0.125), Some(0));
        assert_eq!(clock.advance(&spec, 8, 0.25), Some(1));
        assert_eq!(clock.advance(&spec, 8, 0.), Some(1));
        for frame in 2..8 {
            assert_eq!(clock.advance(&spec, 8, 0.25), Some(frame));
        }
        assert_eq!(clock.advance(&spec, 8, 0.25), None);
        for _ in 0..3 {
            assert_eq!(clock.advance(&spec, 8, 0.25), None);
        }
        assert_eq!(clock.advance(&spec, 8, 0.25), Some(0));

        let phased = SkyEffectSpec {
            phase: 0.375,
            fps: 4.,
            ..spec
        };
        let mut clock = SkyEffectClock::default();
        for _ in 0..4 {
            assert_eq!(clock.advance(&phased, 8, 0.125), Some(0));
        }
        assert_eq!(clock.advance(&phased, 8, 0.125), Some(1));
    }

    #[test]
    #[ignore = "requires PAL3A_ASSET_PATH"]
    fn shipped_pal3a_opcode_167_builds_lightning_sky_quads() {
        let assets = AssetManager::new_for_game(
            Rc::new(crate::openpal3::scene::mechanism_tests::UnusedFactory),
            Rc::new(packfs::init_virtual_fs(
                std::env::var("PAL3A_ASSET_PATH").unwrap(),
                None,
            )),
            crate::GameType::PAL3A,
        );
        let scene = radiance::scene::CoreScene::create();
        scene.load();
        let mut effects = SceneSkyEffects::default();
        for key in ["L1_8", "L2_8", "L3_8"] {
            effects.add(&assets, &scene, key, spec()).unwrap();
            let atlas = &effects.atlases[key];
            assert_eq!(
                (atlas.dimensions, atlas.grid, atlas.frames),
                ([64, 256], [4, 2], 8)
            );
            assert!(atlas.texture.is_loaded());
        }
        let entity = scene.entities()[0].clone();
        let rendering = entity.get_rendering_component().unwrap();
        assert_eq!(
            rendering.render_objects()[0].as_dyn().local_aabb(),
            Some(([258., -1318., 2250.], [450., -550., 2250.]))
        );
        for _ in 0..8 {
            effects.update(0.25);
        }
        assert!(!entity.visible());
        effects.update(1.);
        assert!(entity.visible());
        for _ in 0..SLOTS {
            effects.add(&assets, &scene, "L1_8", spec()).unwrap();
        }
        assert_eq!(scene.entities().len(), SLOTS);
        scene.unload();
        assert!(scene.entities().is_empty());
    }
}
