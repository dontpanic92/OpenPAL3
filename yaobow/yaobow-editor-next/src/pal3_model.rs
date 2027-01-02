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
    mv3::{MV3_TICKS_PER_SECOND, Mv3File, read_mv3},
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
            cvd_loader::{CvdFile, CvdModel, CvdModelNode, cvd_load_from_reader},
            pol::{create_entity_from_pol_file, visit_pol_texture_paths},
        },
        scene::{
            create_animated_mesh_from_mv3_file, create_entity_from_cvd_file, sample_cvd_animation,
        },
    },
};

use crate::{asset_documents::read_bounded, game_library::GameTitle};

#[derive(Clone, Copy)]
pub enum Pal3ModelFormat {
    Mv3,
    Pol,
    Cvd,
}

impl Pal3ModelFormat {
    pub fn from_path(title: GameTitle, path: &str) -> Option<Self> {
        if !matches!(title, GameTitle::Pal3 | GameTitle::Pal3a) {
            return None;
        }
        match path.rsplit_once('.')?.1.to_ascii_lowercase().as_str() {
            "mv3" => Some(Self::Mv3),
            "pol" => Some(Self::Pol),
            "cvd" => Some(Self::Cvd),
            _ => None,
        }
    }

    fn load(self, vfs: &MiniFs, path: &str) -> Result<Pal3Model> {
        let mut source = Cursor::new(read_bounded(vfs, path, 128 * 1024 * 1024)?);
        let model = match self {
            Self::Mv3 => {
                Pal3Model::Mv3(read_mv3(&mut source).with_context(|| format!("parse {path}"))?)
            }
            Self::Pol => {
                Pal3Model::Pol(read_pol(&mut source).with_context(|| format!("parse {path}"))?)
            }
            Self::Cvd => {
                let has_ani = vfs.open(Path::new(path).with_extension("ani")).is_ok();
                let file = cvd_load_from_reader(&mut source, has_ani)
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

enum Pal3Model {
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
                    let material = file
                        .textures
                        .get(mesh.unknown as usize)
                        .context("MV3 has an invalid material index")?;
                    capture(&path.with_file_name(material.names[0].to_string()?))?;
                }
            }
            Self::Pol(file) => visit_pol_texture_paths(file, path, capture)?,
            Self::Cvd(file) => {
                let dir = path.parent().context("CVD path has no parent")?;
                visit_cvd_models(&file.models, &mut |model| {
                    for material in &model.mesh.materials {
                        if material.triangles.is_some() && !model.mesh.frames.is_empty() {
                            let path = dir.join(&material.texture_name);
                            if capture(&path.with_extension("dds"))?.is_none() {
                                capture(&path)?;
                            }
                        }
                    }
                    Ok(())
                })?;
            }
        }
        Ok(())
    }

    fn duration(&self) -> f32 {
        match self {
            Self::Mv3(file) => file.models[0]
                .frames
                .last()
                .filter(|_| file.models[0].frames.len() > 1)
                .map_or(0., |frame| frame.timestamp as f32 / MV3_TICKS_PER_SECOND),
            Self::Pol(_) => 0.,
            Self::Cvd(file) => {
                fn track<T>(keys: &[T], time: impl Fn(&T) -> f32) -> f32 {
                    keys.first()
                        .zip(keys.last())
                        .map_or(0., |(first, last)| time(last) - time(first))
                }
                let mut duration: f32 = 0.;
                for node in &file.models {
                    let mut pending = vec![node];
                    while let Some(node) = pending.pop() {
                        pending.extend(node.children.iter().flatten());
                        if let Some(model) = &node.model {
                            duration =
                                duration
                                    .max(model.position_keyframes.as_ref().map_or(0., |keys| {
                                        track(&keys.frames, |key| key.timestamp)
                                    }))
                                    .max(model.rotation_keyframes.as_ref().map_or(0., |keys| {
                                        track(&keys.frames, |key| key.timestamp)
                                    }))
                                    .max(model.scale_keyframes.as_ref().map_or(0., |keys| {
                                        track(&keys.frames, |key| key.timestamp)
                                    }))
                                    .max(model.mesh.unknown_data.last().copied().unwrap_or(0.));
                        }
                    }
                }
                duration
            }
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

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::{
        asset_documents::{ExportFormat, export_asset},
        game_library::GameSession,
    };

    pub(crate) const RETAIL_MODELS: [(&str, [&str; 3]); 2] = [
        (
            "YAOBOW_TEST_PAL3",
            [
                "/basedata/basedata/ROLE/101/c01.mv3",
                "/scene/m01/2/2.pol",
                "/scene/m01/1/1.cvd",
            ],
        ),
        (
            "YAOBOW_TEST_PAL3A",
            [
                "/basedata/basedata/ROLE/101/c01.mv3",
                "/scene/m01/2/2.pol",
                "/scene/m01/1/1.cvd",
            ],
        ),
    ];

    #[test]
    #[ignore = "requires local PAL3/PAL3A installations"]
    fn pal3_glb_exports_have_geometry_textures_and_playable_animation_channels() -> Result<()> {
        let out = tempfile::tempdir()?;
        for (fixture, paths) in RETAIL_MODELS {
            let root = std::env::var_os(fixture).with_context(|| format!("set {fixture}"))?;
            let (game, vfs) = GameSession::open(Path::new(&root))?;
            for (index, path) in paths.into_iter().enumerate() {
                let Some(format @ ExportFormat::Glb) =
                    ExportFormat::converted(game.installation.title, path)
                else {
                    anyhow::bail!("GLB conversion missing for {fixture} {path}");
                };
                let output = out.path().join(format!("{fixture}-{index}.glb"));
                export_asset(&vfs, game.installation.title, path, &output, &[], format)
                    .with_context(|| format!("export {fixture} {path}"))?;
                let bytes = std::fs::read(output)?;
                assert_eq!(&bytes[..8], b"glTF\x02\0\0\0");
                let json_end = 20 + u32::from_le_bytes(bytes[12..16].try_into()?) as usize;
                let json: serde_json::Value = serde_json::from_slice(&bytes[20..json_end])?;
                assert!(
                    json["meshes"][0]["primitives"][0]["indices"].is_u64(),
                    "{fixture} {path}"
                );
                assert!(
                    json["images"][0]["bufferView"].is_u64(),
                    "{fixture} {path} exported no embedded texture"
                );
                if path.ends_with(".pol") {
                    assert!(json["animations"].is_null(), "{fixture} {path}");
                    continue;
                }
                let animation = &json["animations"][0];
                let channels = animation["channels"]
                    .as_array()
                    .context("expected animation channels")?;
                let weights = channels
                    .iter()
                    .find(|channel| channel["target"]["path"] == "weights")
                    .with_context(|| format!("missing morph weights for {fixture} {path}"))?;
                let at = |index: &serde_json::Value| index.as_u64().unwrap() as usize;
                let node = &json["nodes"][at(&weights["target"]["node"])];
                let mesh = &json["meshes"][at(&node["mesh"])];
                let targets = mesh["primitives"][0]["targets"]
                    .as_array()
                    .context("expected morph targets")?
                    .len();
                let sampler = &animation["samplers"][at(&weights["sampler"])];
                let input = &json["accessors"][at(&sampler["input"])];
                let output = &json["accessors"][at(&sampler["output"])];
                assert_eq!(at(&output["count"]), at(&input["count"]) * targets);
                let view = &json["bufferViews"][at(&input["bufferView"])];
                let start = json_end
                    + 8
                    + view["byteOffset"].as_u64().unwrap_or(0) as usize
                    + input["byteOffset"].as_u64().unwrap_or(0) as usize;
                let count = at(&input["count"]);
                let times: Vec<_> = bytes[start..start + count * 4]
                    .chunks_exact(4)
                    .map(|chunk| f32::from_le_bytes(chunk.try_into().unwrap()))
                    .collect();
                assert!(
                    times.len() > 1
                        && times[0] >= 0.
                        && times.windows(2).all(|pair| pair[0] < pair[1]),
                    "{fixture} {path}: {times:?}"
                );
            }
        }
        Ok(())
    }
}
