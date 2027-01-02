use std::{
    cell::OnceCell,
    path::{Path, PathBuf},
    rc::Rc,
    sync::atomic::{AtomicU64, Ordering},
};

use anyhow::{Context, Result, ensure};
use crosscom::ComRc;
use editor_core::{
    installation::mount_library_assets,
    preview::read_anm_tracks,
    renderware::{RenderwareGeometry, RenderwarePreview},
    scene::{NodeInspection, Pal4SceneBlock, SceneNode},
};
use mini_fs::MiniFs;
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
    TextureResolver,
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
        let tracks = read_anm_tracks(vfs, path)?.context("This animation contains no actions.")?;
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
    texture_namespace: String,
}

enum ModelGeometry {
    Renderware(RenderwarePreview),
    Pal3(Box<Pal3Preview>),
    Pal4Field(PathBuf),
}

struct PreviewTextures<'a>(&'a RenderwarePreview);

impl TextureResolver for PreviewTextures<'_> {
    fn resolve_texture(&self, _: &MiniFs, _: &Path, name: &str) -> Option<Vec<u8>> {
        self.0.texture(name).map(<[u8]>::to_vec)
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
    pub fn pal4_field(root: PathBuf, path: &str) -> Self {
        Self {
            path: path.into(),
            geometry: ModelGeometry::Pal4Field(root),
            texture_namespace: String::new(),
        }
    }

    pub fn load_pal3(vfs: &MiniFs, path: &str, format: Pal3ModelFormat) -> Result<Self> {
        Ok(Self {
            path: path.into(),
            geometry: ModelGeometry::Pal3(Box::new(Pal3Preview::load(vfs, path, format)?)),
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
        let texture_namespace = Self::next_namespace();
        Ok(Self {
            path: path.into(),
            geometry: ModelGeometry::Renderware(RenderwarePreview::load(
                vfs,
                path,
                &texture_namespace,
            )?),
            texture_namespace,
        })
    }

    fn next_namespace() -> String {
        static NEXT_PREVIEW: AtomicU64 = AtomicU64::new(0);
        format!(
            "editor-next:model:{}:",
            NEXT_PREVIEW.fetch_add(1, Ordering::Relaxed)
        )
    }

    pub fn scene(
        &self,
        renderer: &HostSceneRenderer,
        field_mount: &OnceCell<Rc<MiniFs>>,
    ) -> Result<ModelScene> {
        if let ModelGeometry::Pal4Field(root) = &self.geometry {
            let vfs = match field_mount.get() {
                Some(vfs) => vfs.clone(),
                None => {
                    let mounts = mount_library_assets(root, Some(shared::GameType::PAL4))?;
                    field_mount.get_or_init(|| Rc::new(mounts.vfs)).clone()
                }
            };
            let path = self.path.to_string_lossy();
            let block = Pal4SceneBlock::from_path(&path).context("Not a PAL4 field scene block")?;
            return TextureStore::with_isolated_cache(|| {
                let scene = block
                    .load_read_only(renderer.factory(), vfs)
                    .with_context(|| format!("load PAL4 field scene {path}"))?;
                scene.load();
                scene.update(0.);
                let Some(framing) = Pal4SceneBlock::world_root(&scene)
                    .as_ref()
                    .and_then(Framing::of)
                else {
                    scene.unload();
                    anyhow::bail!("The PAL4 field scene has no drawable world geometry.");
                };
                let mut outline: Vec<SceneEntry> = Vec::new();
                for node in SceneNode::outline(&scene) {
                    outline.push(SceneEntry {
                        depth: node.parent.map_or(0, |id| outline[id].depth + 1),
                        parent: node.parent,
                        info: node.inspect(),
                        name: node.name,
                    });
                }
                Ok(ModelScene {
                    scene,
                    framing,
                    outline: Some(outline.into()),
                    armatures: vec![],
                    embedded_animation: None,
                })
            });
        }
        let scene = CoreScene::create();
        let factory = renderer.factory();
        let vfs = MiniFs::new(false);
        let name = self.path.display().to_string();
        let (model, embedded_animation) = match &self.geometry {
            ModelGeometry::Renderware(preview) => {
                let resolver = PreviewTextures(preview);
                let config = DffLoaderConfig::new(&resolver);
                let entity = match &preview.geometry {
                    RenderwareGeometry::Dff(chunks) => create_entity_from_dff_chunks_ref(
                        &factory, &vfs, &self.path, name, true, &config, chunks,
                    ),
                    RenderwareGeometry::Bsp(world) => {
                        let entity = CoreEntity::create(name, true);
                        create_entity_from_bsp_world_data(
                            &factory,
                            &vfs,
                            &self.path,
                            entity.clone(),
                            &config,
                            world,
                        );
                        entity
                    }
                };
                (entity, None)
            }
            ModelGeometry::Pal3(preview) => {
                let result = preview.entity(&factory, &self.path, &self.texture_namespace);
                if result.is_err() {
                    TextureStore::evict_named_prefix(&self.texture_namespace);
                }
                result?
            }
            ModelGeometry::Pal4Field(_) => unreachable!("field scenes are prepared above"),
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
            outline: None,
            armatures,
            embedded_animation,
        })
    }
}

pub struct ModelScene {
    pub scene: ComRc<IScene>,
    pub framing: Framing,
    pub outline: Option<Rc<[SceneEntry]>>,
    pub armatures: Vec<ComRc<IArmatureComponent>>,
    pub embedded_animation: Option<Pal3Animation>,
}

pub struct SceneEntry {
    pub depth: usize,
    pub parent: Option<usize>,
    pub name: String,
    pub info: NodeInspection,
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
        let ModelGeometry::Renderware(preview) = &model.geometry else {
            panic!("expected RenderWare preview");
        };
        let RenderwareGeometry::Dff(chunks) = &preview.geometry else {
            panic!("expected DFF geometry");
        };
        assert!(chunks.iter().any(|chunk| !chunk.atomics.is_empty()));
        assert!(
            chunks
                .iter()
                .flat_map(|chunk| &chunk.geometries)
                .flat_map(|geometry| &geometry.materials)
                .filter_map(|material| material.texture.as_ref())
                .any(|texture| preview
                    .texture(&texture.name)
                    .is_some_and(|bytes| !bytes.is_empty()))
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
