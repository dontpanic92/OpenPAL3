use std::{
    collections::HashMap,
    io::{self, Cursor, Read},
    path::{Path, PathBuf},
    rc::Rc,
    sync::Arc,
};

use anyhow::{Context, Result, ensure};
use crosscom::ComRc;
use fileformats::{
    mv3::{Mv3File, read_mv3},
    pol::{PolFile, read_pol},
};
use mini_fs::{MiniFs, RamFs, StoreExt};
use radiance::{
    comdef::{IAnimatedMeshComponent, IComponent, IEntity},
    components::mesh::AnimatedMeshComponent,
    rendering::ComponentFactory,
    scene::CoreEntity,
};
use shared::{
    exporters::gltf::{export_cvd_to_glb, export_mv3_to_glb, export_pol_to_glb},
    openpal3::{
        loaders::{
            cvd_loader::{
                CvdFile, CvdModel, CvdModelNode, cvd_load_from_asset_reader,
                visit_cvd_texture_paths,
            },
            pol::{create_entity_from_pol_file, visit_pol_texture_paths},
        },
        scene::{
            create_animated_mesh_from_mv3_file, create_entity_from_cvd_file,
            cvd_embedded_animation_duration, sample_cvd_animation,
        },
    },
};

use crate::preview::read_bounded;
use shared::GameType;

#[derive(Clone, Copy)]
pub enum Pal3ModelFormat {
    Mv3,
    Pol,
    Cvd,
}

impl Pal3ModelFormat {
    pub fn from_path(title: GameType, path: &str) -> Option<Self> {
        if !title.is_pal3_family() {
            return None;
        }
        Self::from_extension(&crate::preview::extension(path)?)
    }

    pub(crate) fn from_extension(extension: &str) -> Option<Self> {
        match extension {
            "mv3" => Some(Self::Mv3),
            "pol" => Some(Self::Pol),
            "cvd" => Some(Self::Cvd),
            _ => None,
        }
    }

    pub fn load(self, vfs: &MiniFs, path: &str) -> Result<Pal3Model> {
        let mut source = Cursor::new(read_bounded(vfs, path, 128 * 1024 * 1024)?);
        let model = match self {
            Self::Mv3 => {
                Pal3Model::Mv3(read_mv3(&mut source).with_context(|| format!("parse {path}"))?)
            }
            Self::Pol => {
                Pal3Model::Pol(read_pol(&mut source).with_context(|| format!("parse {path}"))?)
            }
            Self::Cvd => {
                let file = cvd_load_from_asset_reader(vfs, Path::new(path), &mut source)
                    .map_err(|error| anyhow::anyhow!("parse {path}: {error}"))?;
                Pal3Model::Cvd(file)
            }
        };
        model
            .validate()
            .with_context(|| format!("validate {path}"))?;
        Ok(model)
    }

    pub fn export(self, vfs: &MiniFs, path: &str) -> Result<Vec<u8>> {
        let model = self.load(vfs, path)?;
        let path = Path::new(path);
        match model {
            Pal3Model::Mv3(model) => export_mv3_to_glb(&model, vfs, path),
            Pal3Model::Pol(model) => export_pol_to_glb(&model, vfs, path),
            Pal3Model::Cvd(model) => export_cvd_to_glb(&model, vfs, path),
        }
    }
}

pub enum Pal3Model {
    Mv3(Mv3File),
    Pol(PolFile),
    Cvd(CvdFile),
}

fn visit_cvd_models(
    nodes: &[CvdModelNode],
    visit: &mut impl FnMut(&CvdModel) -> Result<()>,
) -> Result<()> {
    for node in nodes {
        if let Some(model) = &node.model {
            visit(model)?;
        }
        if let Some(children) = &node.children {
            visit_cvd_models(children, visit)?;
        }
    }
    Ok(())
}

impl Pal3Model {
    fn validate(&self) -> Result<()> {
        match self {
            Self::Mv3(file) => {
                let first = file.models.first().context("MV3 contains no models")?;
                ensure!(first.frame_count > 0, "MV3 contains no animation frames");
                for model in &file.models {
                    ensure!(
                        model.frame_count >= first.frame_count,
                        "MV3 part has missing frames"
                    );
                    for mesh in &model.meshes {
                        for triangle in &mesh.triangles {
                            ensure!(
                                triangle
                                    .indices
                                    .iter()
                                    .all(|&i| u32::from(i) < model.vertex_per_frame)
                                    && triangle
                                        .texcoord_indices
                                        .iter()
                                        .all(|&i| u32::from(i) < model.texcoord_count),
                                "MV3 triangle has an invalid vertex or UV index"
                            );
                        }
                    }
                }
            }
            Self::Pol(file) => {
                for mesh in &file.meshes {
                    for material in &mesh.material_info {
                        ensure!(
                            material.triangles.iter().all(|triangle| triangle
                                .indices
                                .iter()
                                .all(|&i| usize::from(i) < mesh.vertices.len())),
                            "POL triangle has an invalid vertex index"
                        );
                    }
                }
            }
            Self::Cvd(file) => visit_cvd_models(&file.models, &mut |model| {
                let mesh = &model.mesh;
                ensure!(
                    mesh.materials
                        .iter()
                        .all(
                            |material| material.triangles.iter().flatten().all(|triangle| {
                                triangle
                                    .indices
                                    .iter()
                                    .all(|&i| u32::from(i) < mesh.vertex_count)
                            })
                        ),
                    "CVD triangle has an invalid vertex index"
                );
                Ok(())
            })?,
        }
        Ok(())
    }

    fn texture_paths(
        &self,
        path: &Path,
        mut capture: impl FnMut(&Path) -> Result<Option<Arc<[u8]>>>,
    ) -> Result<()> {
        match self {
            Self::Mv3(file) => {
                for mesh in file.models.iter().flat_map(|model| &model.meshes) {
                    let material = file.mesh_texture(mesh)?;
                    capture(&path.with_file_name(material.primary_name()?))?;
                }
            }
            Self::Pol(file) => visit_pol_texture_paths(file, path, capture)?,
            Self::Cvd(file) => {
                visit_cvd_texture_paths(file, path, |path| Ok(capture(path)?.is_some()))?
            }
        }
        Ok(())
    }

    fn duration(&self) -> f32 {
        match self {
            Self::Mv3(file) => file.embedded_animation_duration(),
            Self::Pol(_) => 0.,
            Self::Cvd(file) => cvd_embedded_animation_duration(file),
        }
    }
}

pub struct Pal3Preview {
    model: Pal3Model,
    textures: HashMap<PathBuf, Option<Arc<[u8]>>>,
}

impl Pal3Preview {
    pub fn load(vfs: &MiniFs, path: &str, format: Pal3ModelFormat) -> Result<Self> {
        let model = format.load(vfs, path)?;
        let mut textures = HashMap::new();
        let mut remaining = 256 * 1024 * 1024;
        model.texture_paths(Path::new(path), |path| {
            if let Some(bytes) = textures.get(path) {
                return Ok(Option::<Arc<[u8]>>::clone(bytes));
            }
            let bytes = match vfs.open(path) {
                Ok(file) => {
                    let mut bytes = Vec::new();
                    file.take(remaining + 1)
                        .read_to_end(&mut bytes)
                        .with_context(|| format!("read model texture {}", path.display()))?;
                    ensure!(
                        bytes.len() as u64 <= remaining,
                        "Model texture dependencies exceed 256 MiB"
                    );
                    remaining -= bytes.len() as u64;
                    Some(Arc::<[u8]>::from(bytes))
                }
                Err(error) if error.kind() == io::ErrorKind::NotFound => None,
                Err(error) => {
                    return Err(error)
                        .with_context(|| format!("open model texture {}", path.display()));
                }
            };
            textures.insert(path.to_owned(), bytes.clone());
            Ok(bytes)
        })?;
        Ok(Self { model, textures })
    }

    pub fn duration(&self) -> f32 {
        self.model.duration()
    }

    pub fn entity(
        &self,
        factory: &Rc<dyn ComponentFactory>,
        path: &Path,
        namespace: &str,
    ) -> Result<(ComRc<IEntity>, Option<Pal3Animation>)> {
        // Replay only the worker's snapshot, under a unique texture-cache
        // prefix. No installation archive handles cross to the UI.
        let mut files = RamFs::new();
        for (path, bytes) in &self.textures {
            if let Some(bytes) = bytes {
                files.touch(path.strip_prefix("/").unwrap_or(path), bytes.as_ref());
            }
        }
        let vfs = MiniFs::new(false).mount(namespace, files);
        let namespaced_path = Path::new(namespace).join(path.strip_prefix("/").unwrap_or(path));
        let name = path.display().to_string();
        let path = &namespaced_path;
        Ok(match &self.model {
            Pal3Model::Mv3(file) => {
                let entity = CoreEntity::create(name, true);
                let mesh =
                    create_animated_mesh_from_mv3_file(entity.clone(), factory, &vfs, path, file)?;
                mesh.inner::<AnimatedMeshComponent>()
                    .set_playback_paused(true);
                entity.add_component(
                    IAnimatedMeshComponent::uuid(),
                    mesh.query_interface::<IComponent>()
                        .context("MV3 mesh has no component interface")?,
                );
                (entity, Some(Pal3Animation::Mv3(mesh)))
            }
            Pal3Model::Pol(file) => (
                create_entity_from_pol_file(factory, &vfs, path, name, file),
                None,
            ),
            Pal3Model::Cvd(file) => {
                let entity = create_entity_from_cvd_file(factory.clone(), &vfs, path, name, file);
                let animation = Pal3Animation::Cvd(entity.clone());
                (entity, Some(animation))
            }
        })
    }
}

pub enum Pal3Animation {
    Mv3(ComRc<IAnimatedMeshComponent>),
    Cvd(ComRc<IEntity>),
}

impl Pal3Animation {
    pub fn sample(&self, time: f32) {
        match self {
            Self::Mv3(mesh) => mesh
                .inner::<AnimatedMeshComponent>()
                .sample_morph_pose(time),
            Self::Cvd(entity) => sample_cvd_animation(entity, time),
        }
    }
}
