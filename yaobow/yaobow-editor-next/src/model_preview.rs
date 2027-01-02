use std::{
    collections::HashMap,
    io::Read,
    path::{Path, PathBuf},
    rc::Rc,
    sync::atomic::{AtomicU64, Ordering},
};

use anyhow::{Context, Result, ensure};
use crosscom::ComRc;
use fileformats::rwbs::{
    clump::Clump, material::Material, read_anm, read_bsp, read_dff, world::World,
};
use mini_fs::{MiniFs, StoreExt};
use radiance::{
    comdef::{
        IAnimatedMeshComponent, IArmatureComponent, IEntity, IScene, ISkinnedMeshComponent,
        IStaticMeshComponent,
    },
    components::mesh::{
        StaticMeshComponent, armature::ArmatureComponent, skinned_mesh::AnimKeyFrame,
    },
    math::{Vec3, transform_aabb},
    rendering::{HostSceneRenderer, MipmapMode, SamplerDef, TextureStore},
    scene::{CoreEntity, CoreScene, IEntityExt, ISceneExt, SceneLight, SceneLighting},
};
use shared::loaders::{
    Pal4TextureResolver, TextureResolver,
    bsp::create_entity_from_bsp_world_data,
    dff::{DffLoaderConfig, create_entity_from_dff_chunks_ref},
};

use crate::pal3_model::{Pal3Animation, Pal3ModelFormat, Pal3Preview};

pub enum ModelClip {
    Skeletal {
        tracks: Vec<Vec<AnimKeyFrame>>,
        duration: f32,
    },
    Embedded {
        duration: f32,
    },
}

impl ModelClip {
    pub fn duration(&self) -> f32 {
        match self {
            Self::Skeletal { duration, .. } | Self::Embedded { duration } => *duration,
        }
    }

    pub fn load(vfs: &MiniFs, path: &str) -> Result<Self> {
        let data = crate::asset_documents::read_bounded(vfs, path, 32 * 1024 * 1024)?;
        let actions = read_anm(&data).with_context(|| format!("Decode animation {path}"))?;
        let action = actions
            .first()
            .context("This animation contains no actions.")?;
        let stride = match action.kf_type {
            1 => 36,
            2 => 24,
            kind => anyhow::bail!("Unsupported animation keyframe type {kind}."),
        };
        for (index, key) in action.keyframes.iter().enumerate() {
            ensure!(
                [
                    key.ts, key.rot.x, key.rot.y, key.rot.z, key.rot.w, key.pos.x, key.pos.y,
                    key.pos.z
                ]
                .into_iter()
                .all(f32::is_finite),
                "Animation keyframe {index} contains non-finite values."
            );
            if key.ts != 0. {
                let offset = key.pref_frame_off as usize;
                let previous = offset / stride;
                ensure!(
                    offset % stride == 0
                        && previous < index
                        && action.keyframes[previous].ts < key.ts,
                    "Animation keyframe {index} has an invalid predecessor."
                );
            }
        }
        let tracks = shared::loaders::anm::load_anm_action(action);
        ensure!(
            tracks.iter().all(|track| track
                .windows(2)
                .all(|pair| pair[0].timestamp < pair[1].timestamp)),
            "Animation tracks contain keys out of order."
        );
        let duration = tracks
            .iter()
            .filter_map(|track| track.last())
            .map(|key| key.timestamp)
            .fold(0., f32::max);
        ensure!(
            duration.is_finite() && duration > 0.,
            "This animation has no playable duration."
        );
        Ok(Self::Skeletal { tracks, duration })
    }

    pub fn install(tracks: &[Vec<AnimKeyFrame>], armature: &ComRc<IArmatureComponent>) {
        let armature = armature.inner::<ArmatureComponent>();
        armature.set_animation(tracks.to_vec(), vec![]);
        armature.set_bones_external_clock(true);
    }
}

pub struct ModelData {
    path: PathBuf,
    geometry: ModelGeometry,
    textures: PreviewTextures,
    texture_namespace: String,
}

enum ModelGeometry {
    Dff(Vec<Clump>),
    Bsp(Box<World>),
    Pal3(Box<Pal3Preview>),
}

#[derive(Default)]
struct PreviewTextures(HashMap<String, Option<Vec<u8>>>);

impl TextureResolver for PreviewTextures {
    fn resolve_texture(&self, _: &MiniFs, _: &Path, name: &str) -> Option<Vec<u8>> {
        self.0.get(name)?.clone()
    }

    fn sampler_override(&self, _: &str) -> Option<SamplerDef> {
        Some(SamplerDef {
            anisotropy: false,
            mipmap_mode: MipmapMode::Disabled,
            ..SamplerDef::DEFAULT
        })
    }
}

impl ModelData {
    pub fn load_pal3(vfs: &MiniFs, path: &str, format: Pal3ModelFormat) -> Result<Self> {
        Ok(Self {
            path: path.into(),
            geometry: ModelGeometry::Pal3(Box::new(Pal3Preview::load(vfs, path, format)?)),
            textures: PreviewTextures::default(),
            texture_namespace: format!("/{}", Self::next_namespace()),
        })
    }

    pub fn embedded_clip(&self) -> Option<ModelClip> {
        let ModelGeometry::Pal3(preview) = &self.geometry else {
            return None;
        };
        let duration = preview.duration();
        (duration.is_finite() && duration > 0.).then_some(ModelClip::Embedded { duration })
    }

    pub fn load(vfs: &MiniFs, path: &str) -> Result<Self> {
        if path
            .rsplit_once('.')
            .is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("bsp"))
        {
            let bytes = crate::asset_documents::read_bounded(vfs, path, 128 * 1024 * 1024)?;
            let world = read_bsp(&bytes)
                .with_context(|| format!("parse {path}"))?
                .into_iter()
                .next()
                .context("This BSP file contains no world geometry.")?;
            return Ok(Self::prepare(
                vfs,
                PathBuf::from(path),
                ModelGeometry::Bsp(Box::new(world)),
            ));
        }
        let mut bytes = Vec::new();
        vfs.open(path)
            .with_context(|| format!("open {path}"))?
            .read_to_end(&mut bytes)
            .with_context(|| format!("read {path}"))?;
        let chunks = read_dff(&bytes).with_context(|| format!("parse {path}"))?;
        ensure!(
            chunks.iter().any(|chunk| !chunk.atomics.is_empty()),
            "This DFF does not contain any meshes."
        );
        for chunk in &chunks {
            ensure!(
                chunk.atomics.iter().all(|atomic| {
                    (atomic.frame as usize) < chunk.frames.len()
                        && (atomic.geometry as usize) < chunk.geometries.len()
                }),
                "{path} has an invalid mesh reference",
            );
            ensure!(
                chunk
                    .frames
                    .iter()
                    .all(|frame| frame.parent < chunk.frames.len() as i32),
                "{path} has an invalid frame parent",
            );
        }
        Ok(Self::prepare(
            vfs,
            PathBuf::from(path),
            ModelGeometry::Dff(chunks),
        ))
    }

    fn next_namespace() -> String {
        static NEXT_PREVIEW: AtomicU64 = AtomicU64::new(0);
        format!(
            "editor-next:model:{}:",
            NEXT_PREVIEW.fetch_add(1, Ordering::Relaxed)
        )
    }

    fn prepare(vfs: &MiniFs, path: PathBuf, mut geometry: ModelGeometry) -> Self {
        let texture_namespace = Self::next_namespace();
        let mut textures = PreviewTextures::default();
        let materials: Box<dyn Iterator<Item = &mut Material>> = match &mut geometry {
            ModelGeometry::Dff(chunks) => Box::new(
                chunks
                    .iter_mut()
                    .flat_map(|chunk| &mut chunk.geometries)
                    .flat_map(|geometry| &mut geometry.materials),
            ),
            ModelGeometry::Bsp(world) => Box::new(world.materials.iter_mut()),
            ModelGeometry::Pal3(_) => unreachable!("PAL3 previews prepare their own textures"),
        };
        for material in materials {
            for texture in [
                &mut material.texture,
                &mut material.bump_map,
                &mut material.dual_uv_texture,
            ]
            .into_iter()
            .flatten()
            {
                for name in [&mut texture.name, &mut texture.mask_name] {
                    if !name.is_empty() {
                        // The loader's texture cache is process-wide and retail
                        // models can use the same name for unrelated textures.
                        let key = format!("{texture_namespace}{name}");
                        textures.0.entry(key.clone()).or_insert_with(|| {
                            Pal4TextureResolver.resolve_texture(vfs, &path, name)
                        });
                        *name = key;
                    }
                }
            }
        }
        Self {
            path,
            geometry,
            textures,
            texture_namespace,
        }
    }

    pub fn scene(&self, renderer: &HostSceneRenderer) -> Result<ModelScene> {
        let scene = CoreScene::create();
        let factory = renderer.factory();
        let vfs = MiniFs::new(false);
        let name = self.path.display().to_string();
        let config = DffLoaderConfig::new(&self.textures);
        let (model, embedded_animation) = match &self.geometry {
            ModelGeometry::Dff(chunks) => (
                create_entity_from_dff_chunks_ref(
                    &factory, &vfs, &self.path, name, true, &config, chunks,
                ),
                None,
            ),
            ModelGeometry::Bsp(world) => {
                let entity = CoreEntity::create(name, true);
                create_entity_from_bsp_world_data(
                    &factory,
                    &vfs,
                    &self.path,
                    entity.clone(),
                    &config,
                    world,
                );
                (entity, None)
            }
            ModelGeometry::Pal3(preview) => {
                let result = preview.entity(&factory, &self.path, &self.texture_namespace);
                if result.is_err() {
                    TextureStore::evict_named_prefix(&self.texture_namespace);
                }
                result?
            }
        };
        // Vulkan consumes the decoded pixels. Keep the definitions for this
        // scene, not in the global cache where the next renderer would find them.
        TextureStore::evict_named_prefix(&self.texture_namespace);
        scene.add_entity(model.clone());
        scene.load();
        let mut pending = vec![model.clone()];
        let mut armatures = Vec::new();
        while let Some(entity) = pending.pop() {
            if let Some(armature) = entity
                .get_component(IArmatureComponent::uuid())
                .and_then(|component| component.query_interface::<IArmatureComponent>())
            {
                armatures.push(armature);
            }
            let has_drawable_mesh = entity
                .get_component(ISkinnedMeshComponent::uuid())
                .is_some()
                || entity
                    .get_component(IAnimatedMeshComponent::uuid())
                    .is_some()
                || entity
                    .get_component(IStaticMeshComponent::uuid())
                    .is_some_and(|mesh| {
                        mesh.inner::<StaticMeshComponent>()
                            .get_geometries()
                            .iter()
                            .any(|geometry| !geometry.indices.is_empty())
                    });
            if has_drawable_mesh && entity.get_rendering_component().is_none() {
                scene.unload();
                anyhow::bail!(
                    "The model contains mesh data, but the preview could not upload it to the GPU."
                );
            }
            pending.extend(entity.children());
        }
        scene.update(0.);
        let Some(framing) = Framing::of(&model) else {
            scene.unload();
            anyhow::bail!("The preview could not find a drawable mesh with valid bounds.");
        };
        if matches!(&self.geometry, ModelGeometry::Pal3(_)) {
            let offset = Vec3::new(framing.radius, framing.radius * 1.5, framing.radius);
            let key = SceneLight::new(Vec3::add(&framing.center, &offset), [0.55; 3]);
            let mut lighting = SceneLighting::new([0.85; 3], vec![key]);
            lighting.emissive_scale = 1.;
            scene.set_lighting(lighting);
            scene
                .inner::<CoreScene>()
                .set_scene_preparer(Rc::new(shared::openpal3::presentation::Pal3ScenePreparer));
        }
        Ok(ModelScene {
            scene,
            framing,
            armatures,
            embedded_animation,
        })
    }
}

pub struct ModelScene {
    pub scene: ComRc<IScene>,
    pub framing: Framing,
    pub armatures: Vec<ComRc<IArmatureComponent>>,
    pub embedded_animation: Option<Pal3Animation>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game_library::GameSession;

    #[test]
    #[ignore = "requires a local PAL4 installation"]
    fn prepares_actor_mesh_and_textures() -> Result<()> {
        let root = std::env::var_os("YAOBOW_TEST_PAL4").context("set YAOBOW_TEST_PAL4")?;
        let (game, vfs) = GameSession::open(Path::new(&root))?;
        let asset = game
            .index
            .assets
            .iter()
            .find(|asset| {
                asset
                    .path
                    .eq_ignore_ascii_case("/gamedata/PALActor/101/101.dff")
            })
            .context("PAL4 actor 101 not found")?;
        let model = ModelData::load(&vfs, &asset.path)?;
        assert!(matches!(&model.geometry, ModelGeometry::Dff(chunks)
            if chunks.iter().any(|chunk| !chunk.atomics.is_empty())));
        assert!(
            model
                .textures
                .0
                .values()
                .flatten()
                .any(|bytes| !bytes.is_empty())
        );
        Ok(())
    }
}

pub struct Framing {
    pub center: Vec3,
    pub radius: f32,
}

impl Framing {
    fn of(model: &ComRc<IEntity>) -> Option<Self> {
        let mut min = [f32::INFINITY; 3];
        let mut max = [f32::NEG_INFINITY; 3];
        let mut pending = vec![model.clone()];
        while let Some(entity) = pending.pop() {
            pending.extend(entity.children());
            if let Some(component) = entity.get_rendering_component() {
                let world = entity.world_transform();
                for object in component.vulkan_render_objects() {
                    if let Some((lo, hi)) = object.vertices().aabb_min_max() {
                        let (lo, hi) = transform_aabb(lo, hi, world.matrix());
                        for axis in 0..3 {
                            min[axis] = min[axis].min(lo[axis]);
                            max[axis] = max[axis].max(hi[axis]);
                        }
                    }
                }
            }
        }
        if !min.into_iter().chain(max).all(f32::is_finite) {
            return None;
        }
        let [x, y, z] = std::array::from_fn(|i| min[i] * 0.5 + max[i] * 0.5);
        let [dx, dy, dz] = std::array::from_fn(|i| max[i] * 0.5 - min[i] * 0.5);
        let radius = dx.hypot(dy).hypot(dz);
        radius.is_finite().then_some(Self {
            center: Vec3::new(x, y, z),
            radius: radius.max(0.01),
        })
    }
}
