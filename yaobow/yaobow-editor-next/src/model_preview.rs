use std::{
    collections::HashMap,
    io::Read,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

use anyhow::{Context, Result, ensure};
use crosscom::ComRc;
use fileformats::rwbs::{clump::Clump, read_dff};
use mini_fs::{MiniFs, StoreExt};
use radiance::{
    comdef::{IEntity, IScene, ISkinnedMeshComponent, IStaticMeshComponent},
    components::mesh::StaticMeshComponent,
    math::{Vec3, transform_aabb},
    rendering::{HostSceneRenderer, MipmapMode, SamplerDef, TextureStore},
    scene::{CoreScene, IEntityExt},
};
use shared::loaders::{
    Pal4TextureResolver, TextureResolver,
    dff::{DffLoaderConfig, create_entity_from_dff_chunks_ref},
};

pub struct ModelData {
    path: PathBuf,
    chunks: Vec<Clump>,
    textures: PreviewTextures,
    texture_namespace: String,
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
    pub fn load(vfs: &MiniFs, path: &str) -> Result<Self> {
        let mut bytes = Vec::new();
        vfs.open(path)
            .with_context(|| format!("open {path}"))?
            .read_to_end(&mut bytes)
            .with_context(|| format!("read {path}"))?;
        let mut chunks = read_dff(&bytes).with_context(|| format!("parse {path}"))?;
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
        let path = PathBuf::from(path);
        static NEXT_PREVIEW: AtomicU64 = AtomicU64::new(0);
        let texture_namespace = format!(
            "editor-next:model:{}:",
            NEXT_PREVIEW.fetch_add(1, Ordering::Relaxed)
        );
        let mut textures = PreviewTextures::default();
        for material in chunks
            .iter_mut()
            .flat_map(|chunk| &mut chunk.geometries)
            .flat_map(|geometry| &mut geometry.materials)
        {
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
        Ok(Self {
            path,
            chunks,
            textures,
            texture_namespace,
        })
    }

    pub fn scene(&self, renderer: &HostSceneRenderer) -> Result<(ComRc<IScene>, Framing)> {
        let scene = CoreScene::create();
        let model = create_entity_from_dff_chunks_ref(
            &renderer.factory(),
            &MiniFs::new(false),
            &self.path,
            self.path.display().to_string(),
            true,
            &DffLoaderConfig::new(&self.textures),
            &self.chunks,
        );
        // Vulkan consumes the decoded pixels. Keep the definitions for this
        // scene, not in the global cache where the next renderer would find them.
        TextureStore::evict_named_prefix(&self.texture_namespace);
        scene.add_entity(model.clone());
        scene.load();
        let mut pending = vec![model.clone()];
        while let Some(entity) = pending.pop() {
            let has_drawable_mesh = entity
                .get_component(ISkinnedMeshComponent::uuid())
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
        Ok((scene, framing))
    }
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
            .assets
            .iter()
            .find(|asset| {
                asset
                    .path
                    .eq_ignore_ascii_case("/gamedata/PALActor/101/101.dff")
            })
            .context("PAL4 actor 101 not found")?;
        let model = ModelData::load(&vfs, &asset.path)?;
        assert!(model.chunks.iter().any(|chunk| !chunk.atomics.is_empty()));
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
