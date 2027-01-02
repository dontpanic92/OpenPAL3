use std::{cell::Cell, collections::HashMap, io::Read, path::Path, rc::Rc, sync::Arc};

use crate::compat::rw::deferred::RwDeferredEntityExt;
use anyhow::Context;
use crosscom::ComRc;
use fileformats::rwbs::{
    Matrix44f, TexCoord, Triangle, Vec3f,
    clump::Clump,
    extension::{
        Extension, SkinPlugin, UserData, first_userdata_string, userdata_entry_first_strings,
    },
    frame::Frame,
    geometry::Geometry,
    material::Material,
    read_dff,
};
use mini_fs::{MiniFs, StoreExt};
use radiance::{
    comdef::{
        IArmatureComponent, IBillboardComponent, IComponent, IEntity, IHAnimBoneComponent,
        ISkinnedMeshComponent, IStaticMeshComponent,
    },
    components::mesh::{
        StaticMeshComponent,
        skinned_mesh::{
            ArmatureComponent, HAnimBoneComponent, IArmatureComponentExt, SkinnedMeshComponent,
        },
    },
    math::{Mat44, Vec3},
    rendering::{
        AddressMode, AlphaKind, BlendMode, ComponentFactory, CullMode, FilterMode, MaterialDef,
        SamplerDef, TextureDef,
    },
    scene::CoreEntity,
};

use super::FoliageResolver;
use super::TextureResolver;
use radiance::comdef::{IEntityExt, IHAnimBoneComponentExt};

mod pal4_reflection;
use pal4_reflection::{GeometryReflection, Pal4Reflection};

pub struct DffLoaderConfig<'a> {
    pub texture_resolver: &'a dyn TextureResolver,
    /// Omit meshes on authored `@` part slots from the normal scene draw,
    /// without removing their frames or HAnim tracks.
    pub hide_tagged_part_meshes: bool,
    /// Use PAL5-family prelight and material `prt` rules.
    pub pal5_material_rules: bool,
    /// Omit PAL5-family rigid helpers rejected by both native draw list modes.
    pub hide_pal5_percent_helpers: bool,
    /// When `true`, the translation column of every clump-root frame
    /// (`parent == -1`) is forced to zero before being applied to the
    /// frame's entity. PAL4 game-object DFFs bake a small "world-rest"
    /// pivot into the root frame; the original engine binds geometry
    /// directly at the caller-supplied world position and ignores the
    /// pivot, so without this flag meshes end up at
    /// `entry.position + R·frames[0].pos` — a small, mostly-vertical
    /// gap. Actor/world/water DFFs do not have this pivot and should
    /// leave the flag `false`. Frame *rotation* is untouched so
    /// authored axis conventions are preserved.
    pub ignore_root_frame_translation: bool,
    /// PAL4 BSP texture scoping and optional authored lightmap pass.
    pub bsp_material_mode: Option<BspMaterialMode>,

    /// When `true`, plain (non-lightmap) textured DFF materials are built
    /// with the dynamically-lit shader ([`TEXTURED_DYNAMIC_LIT_PROGRAM`])
    /// instead of the unlit one, and the mesh's vertex normals are forwarded
    /// to the GPU. This makes scene objects (buildings, props) respond to the
    /// scene's directional sun + ambient (`SceneLighting`) the same way PAL3
    /// actors and PAL5 terrain do. Requires the DFF geometry to carry
    /// normals; materials without normals fall back to the unlit shader.
    /// Default `false` so PAL3/PAL4/SWD keep their existing unlit/baked look.
    pub dynamic_lighting: bool,

    /// Enable PAL5's implicit `<texture>_N.dds` sidecars and prelit-mesh path.
    /// Explicit MatFX normal textures do not need this opt-in.
    pub normal_maps: bool,
    /// The authored PAL5 role record enables custom clump pipeline setup.
    pub pal5_clump_pipeline: bool,
    pub billboard_lighting: Option<BillboardLighting>,

    /// When `true`, every `MaterialDef` built from this DFF is stamped with
    /// [`MaterialParams::fog_exempt`], so the world-geometry shaders skip the
    /// scene's linear distance fog for this model. Used for the PAL5 skybox,
    /// whose camera-locked dome encloses the whole scene and would otherwise
    /// read as a constant far-distance fog wash. Default `false`.
    pub fog_exempt: bool,

    /// Generates PAL5 wind cards from `[W]/[w]{t<id>}` frame tags and the
    /// corresponding `Config/uvlist.tb` sprite, not the DFF marker mesh.
    pub foliage_resolver: Option<FoliageCards<'a>>,
}

#[derive(Clone, Copy)]
pub enum BspMaterialMode {
    Diffuse,
    Lightmapped {
        saturation: [f32; 3],
        brightness: f32,
    },
}

#[derive(Clone, Copy)]
pub struct FoliageCards<'a> {
    pub resolver: &'a dyn FoliageResolver,
    pub placement_height_scale: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Pal5RigidGloss {
    Lit,
    Baked,
}

#[derive(Clone, Copy)]
pub struct BillboardLighting {
    pub crown_lift: f32,
    pub shadow_alpha_ref: f32,
    pub static_lod: bool,
}

impl<'a> DffLoaderConfig<'a> {
    pub fn new(texture_resolver: &'a dyn TextureResolver) -> Self {
        Self {
            texture_resolver,
            hide_tagged_part_meshes: false,
            pal5_material_rules: false,
            hide_pal5_percent_helpers: false,
            ignore_root_frame_translation: false,
            bsp_material_mode: None,
            dynamic_lighting: false,
            normal_maps: false,
            pal5_clump_pipeline: false,
            billboard_lighting: None,
            fog_exempt: false,
            foliage_resolver: None,
        }
    }
}

pub fn create_entity_from_dff_model<P: AsRef<Path>>(
    component_factory: &Rc<dyn ComponentFactory>,
    vfs: &MiniFs,
    path: P,
    name: String,
    visible: bool,
    config: &DffLoaderConfig,
) -> anyhow::Result<ComRc<IEntity>> {
    let path = path.as_ref();
    let chunks = read_dff_model(vfs, path)?;
    Ok(create_dff_entity(
        component_factory,
        vfs,
        path,
        name,
        visible,
        config,
        &chunks,
        DffHooks::None,
        &[],
    ))
}

#[cfg(feature = "pal4")]
pub(crate) fn create_pal4_effect_entity_from_dff_model(
    component_factory: &Rc<dyn ComponentFactory>,
    vfs: &MiniFs,
    path: &Path,
    name: String,
    config: &DffLoaderConfig,
) -> anyhow::Result<ComRc<IEntity>> {
    let chunks = read_dff_model(vfs, path)?;
    Ok(create_dff_entity(
        component_factory,
        vfs,
        path,
        name,
        true,
        config,
        &chunks,
        DffHooks::Pal4Effect,
        &[],
    ))
}

#[cfg(feature = "pal4")]
pub(crate) fn create_pal4_object_entity_from_dff_chunks(
    component_factory: &Rc<dyn ComponentFactory>,
    vfs: &MiniFs,
    path: &Path,
    name: String,
    config: &DffLoaderConfig,
    chunks: &[Clump],
) -> ComRc<IEntity> {
    create_dff_entity(
        component_factory,
        vfs,
        path,
        name,
        true,
        config,
        chunks,
        DffHooks::Pal4Object,
        &[],
    )
}

fn read_dff_model(vfs: &MiniFs, path: &Path) -> anyhow::Result<Vec<Clump>> {
    let mut data = vec![];
    vfs.open(path)
        .with_context(|| format!("opening DFF {}", path.display()))?
        .read_to_end(&mut data)
        .with_context(|| format!("reading DFF {}", path.display()))?;
    read_dff(&data).with_context(|| format!("parsing DFF {}", path.display()))
}

pub fn create_entity_from_dff_chunks(
    component_factory: &Rc<dyn ComponentFactory>,
    vfs: &MiniFs,
    path: &Path,
    name: String,
    visible: bool,
    config: &DffLoaderConfig,
    chunks: Vec<Clump>,
) -> ComRc<IEntity> {
    create_entity_from_dff_chunks_ref(component_factory, vfs, path, name, visible, config, &chunks)
}

pub fn create_entity_from_dff_chunks_ref(
    component_factory: &Rc<dyn ComponentFactory>,
    vfs: &MiniFs,
    path: &Path,
    name: String,
    visible: bool,
    config: &DffLoaderConfig,
    chunks: &[Clump],
) -> ComRc<IEntity> {
    create_dff_entity(
        component_factory,
        vfs,
        path,
        name,
        visible,
        config,
        chunks,
        DffHooks::None,
        &[],
    )
}

#[cfg(feature = "pal4")]
pub(crate) fn create_pal4_world_layer_from_dff_chunks(
    component_factory: &Rc<dyn ComponentFactory>,
    vfs: &MiniFs,
    path: &Path,
    name: String,
    config: &DffLoaderConfig,
    chunks: &[Clump],
    field: bool,
) -> ComRc<IEntity> {
    create_dff_entity(
        component_factory,
        vfs,
        path,
        name,
        true,
        config,
        chunks,
        if field {
            DffHooks::Pal4FieldWorldLayer
        } else {
            DffHooks::Pal4WorldLayer
        },
        &[],
    )
}

#[cfg(feature = "pal4")]
pub(crate) fn create_pal4_actor_entity_from_dff_chunks(
    component_factory: &Rc<dyn ComponentFactory>,
    vfs: &MiniFs,
    path: &Path,
    name: String,
    config: &DffLoaderConfig,
    chunks: &[Clump],
    field: bool,
) -> (ComRc<IEntity>, Pal4ActorMaterialBindings) {
    let face = if field {
        pal4_face_atomic(chunks)
    } else {
        None
    };
    let legs = pal4_marked_atomic(chunks, "LEG");
    let face_draw = Cell::new(None);
    let legs_draw = Cell::new(None);
    let entity = create_dff_entity(
        component_factory,
        vfs,
        path,
        name,
        true,
        config,
        chunks,
        if field {
            DffHooks::Pal4FieldActor
        } else {
            DffHooks::Pal4
        },
        &[
            face.as_ref().map(|(index, _)| (*index, (0, &face_draw))),
            legs.as_ref().map(|(index, _)| (*index, (0, &legs_draw))),
        ],
    );
    let bind = |marker: Option<(usize, String)>, draw: Cell<Option<DffMaterialDraw>>| {
        marker.and_then(|(_, default)| draw.into_inner().map(|draw| (default, draw)))
    };
    (
        entity,
        Pal4ActorMaterialBindings {
            face: bind(face, face_draw),
            legs: bind(legs, legs_draw),
        },
    )
}

#[cfg(feature = "pal4")]
pub(crate) struct Pal4ActorMaterialBindings {
    pub(crate) face: Option<(String, DffMaterialDraw)>,
    pub(crate) legs: Option<(String, DffMaterialDraw)>,
}

type MaterialCapture<'a> = (u16, &'a Cell<Option<DffMaterialDraw>>);
type AtomicMaterialCapture<'a> = Option<(usize, MaterialCapture<'a>)>;

#[cfg(feature = "swd5-runtime")]
pub(crate) fn create_entity_with_material_draw(
    component_factory: &Rc<dyn ComponentFactory>,
    vfs: &MiniFs,
    path: &Path,
    name: String,
    config: &DffLoaderConfig,
    chunks: &[Clump],
    slot: Option<(usize, u16)>,
) -> (ComRc<IEntity>, Option<DffMaterialDraw>) {
    let draw = Cell::new(None);
    let entity = create_dff_entity(
        component_factory,
        vfs,
        path,
        name,
        true,
        config,
        chunks,
        DffHooks::None,
        &[slot.map(|(atomic, material)| (atomic, (material, &draw)))],
    );
    (entity, draw.into_inner())
}

#[cfg(feature = "swd5-runtime")]
pub(crate) fn create_entity_with_shared_skin_pose(
    component_factory: &Rc<dyn ComponentFactory>,
    vfs: &MiniFs,
    path: &Path,
    name: String,
    config: &DffLoaderConfig,
    chunks: &[Clump],
    pose_source: &ComRc<IArmatureComponent>,
) -> ComRc<IEntity> {
    create_dff_entity(
        component_factory,
        vfs,
        path,
        name,
        true,
        config,
        chunks,
        DffHooks::SharedSkinPose(pose_source),
        &[],
    )
}

#[cfg(feature = "pal4")]
fn pal4_face_atomic(chunks: &[Clump]) -> Option<(usize, String)> {
    pal4_marked_atomic(chunks, "FACE")
}

#[cfg(feature = "pal4")]
fn pal4_marked_atomic(chunks: &[Clump], marker: &str) -> Option<(usize, String)> {
    let clump = chunks.first()?;
    // The retail clump reader inserts each streamed atomic at the list head.
    for (atomic_index, atomic) in clump.atomics.iter().enumerate().rev() {
        let Some(geometry) = clump.geometries.get(atomic.geometry as usize) else {
            continue;
        };
        let marked = geometry.extensions.iter().any(|extension| {
            // The native accessor uses the entry's index again to select a value.
            matches!(extension, Extension::UserDataPlugin(data) if data.indexed_strings()
                .iter().any(|name| name.len() > marker.len() && name.starts_with(marker)))
        });
        if marked {
            let Some(texture) = geometry.materials.first().and_then(|m| m.texture.as_ref()) else {
                log::warn!("PAL4 {marker} geometry has no base texture on material zero");
                return None;
            };
            return Some((atomic_index, texture.name.clone()));
        }
    }
    None
}

#[cfg(all(test, feature = "pal4"))]
#[test]
#[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
fn stock_actor_emotion_uses_first_marked_atomic_and_authored_default() {
    let vfs = packfs::init_virtual_fs(std::env::var("PAL4_ASSET_ROOT").unwrap(), None);
    let mut clumps = read_dff_model(&vfs, Path::new("/gamedata/PALActor/101/101.dff")).unwrap();
    assert_eq!(pal4_face_atomic(&clumps), Some((106, "101_1".to_owned())),);
    let mut other = read_dff_model(&vfs, Path::new("/gamedata/PALActor/339/339.dff")).unwrap();
    let mut atomic = other[0].atomics.remove(3);
    let geometry = other[0].geometries.remove(atomic.geometry as usize);
    let index = clumps[0].atomics.len();
    atomic.geometry = clumps[0].geometries.len() as u32;
    clumps[0].geometries.push(geometry);
    clumps[0].atomics.push(atomic);
    assert_eq!(pal4_face_atomic(&clumps), Some((index, "339".to_owned())));
}

#[derive(Clone)]
pub(crate) struct DffMaterialDraw {
    component: ComRc<IComponent>,
    index: usize,
    material: MaterialDef,
    skinned: bool,
}

impl DffMaterialDraw {
    #[cfg(any(feature = "pal4", feature = "swd5-runtime"))]
    pub(crate) fn set_base_texture(&self, texture: Arc<TextureDef>) {
        let material = self.material.clone().with_texture(0, texture);
        if self.skinned {
            self.component
                .inner::<SkinnedMeshComponent>()
                .override_material(self.index, material);
        } else {
            self.component
                .inner::<StaticMeshComponent>()
                .override_material(self.index, material);
        }
    }

    #[cfg(feature = "pal4")]
    pub(crate) fn uses_straight_alpha(&self) -> bool {
        #[cfg(any(vulkan, vita))]
        if self.material.program() == &crate::programs::PAL4_ACTOR_LIT_PROGRAM {
            return true;
        }
        false
    }
}

#[cfg(feature = "pal4")]
pub(crate) struct Pal4GobTexture<'a> {
    original: &'a dyn TextureResolver,
    key: &'a str,
    binding: String,
    bytes: Vec<u8>,
}

#[cfg(feature = "pal4")]
impl<'a> Pal4GobTexture<'a> {
    pub(crate) fn bind(
        vfs: &MiniFs,
        model: &Path,
        original: &'a dyn TextureResolver,
        chunks: &mut [Clump],
        key: &'a str,
    ) -> anyhow::Result<Option<Self>> {
        use common::store_ext::StoreExt2;
        use fileformats::rwbs::material::Texture;

        if key.is_empty() {
            return Ok(None);
        }
        let [clump] = chunks else {
            // The keyed retail assets surveyed all contain one streamed clump.
            return Ok(None);
        };
        let Some(base) = pal4_reflection::clump_base_texture(clump) else {
            return Ok(None);
        };
        // The GOB wrapper compares against the constructor's base stem before it opens a replacement.
        if base.name.is_empty()
            || pal4_reflection::texture_stem(original.source_texture_name(&base.name)) == Some(key)
            || decode_texture(vfs, model, &base.name, original).is_none()
            || !pal4_reflection::clump_textures_match(clump, vfs, model, original, &base.name)?
        {
            return Ok(None);
        }
        let key_path = Path::new(key);
        anyhow::ensure!(
            !key.contains(['\\', '/', ':', '\0'])
                && matches!(
                    key_path.components().next(),
                    Some(std::path::Component::Normal(_))
                ),
            "invalid secondary texture key {key:?}"
        );
        let folder = model.parent().context("missing model folder")?;
        let bytes = ["dds", "png"]
            .into_iter()
            .find_map(|extension| {
                let path = folder.join(format!("{key}.{extension}"));
                match vfs.read_to_end(&path) {
                    Ok(bytes) if decode_texture_bytes(&bytes).is_some() => Some(bytes),
                    Ok(_) => {
                        log::warn!("Failed to decode PAL4 GOB texture {path:?}");
                        None
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
                    Err(error) => {
                        log::warn!("Failed to read PAL4 GOB texture {path:?}: {error}");
                        None
                    }
                }
            })
            .with_context(|| format!("unresolved secondary texture {key:?}"))?;

        let binding = format!("pal4-gob-secondary:{}:{key}", folder.display());
        let replacement = Texture {
            name: binding.clone(),
            filter_mode: 2,
            address_mode_u: 1,
            address_mode_v: 1,
            ..Default::default()
        };
        for atomic in &clump.atomics {
            for material in &mut clump.geometries[atomic.geometry as usize].materials {
                material.texture = Some(replacement.clone());
            }
        }
        Ok(Some(Self {
            original,
            key,
            binding,
            bytes,
        }))
    }
}

#[cfg(feature = "pal4")]
impl TextureResolver for Pal4GobTexture<'_> {
    fn source_texture_name<'a>(&'a self, name: &'a str) -> &'a str {
        if name == self.binding {
            self.key
        } else {
            self.original.source_texture_name(name)
        }
    }

    fn sampler_override(&self, name: &str) -> Option<SamplerDef> {
        if name == self.binding {
            Some(super::PAL4_RESOURCE_TEXTURE_SAMPLER)
        } else {
            self.original.sampler_override(name)
        }
    }

    fn resolve_texture(&self, vfs: &MiniFs, model: &Path, name: &str) -> Option<Vec<u8>> {
        if name == self.binding {
            Some(self.bytes.clone())
        } else {
            self.original.resolve_texture(vfs, model, name)
        }
    }
}

#[cfg(feature = "pal4")]
pub(crate) fn create_pal4_weapon_from_dff_chunks(
    component_factory: &Rc<dyn ComponentFactory>,
    vfs: &MiniFs,
    path: &Path,
    name: String,
    config: &DffLoaderConfig,
    chunks: &mut [Clump],
    replacement: Option<&str>,
) -> ComRc<IEntity> {
    if let Some(replacement) = replacement {
        let resolver = config.texture_resolver;
        if decode_texture(vfs, path, replacement, resolver).is_some() {
            for clump in chunks.iter_mut() {
                let Some(texture) = pal4_reflection::clump_base_texture(clump) else {
                    continue;
                };
                let old_name = texture.name.clone();
                if decode_texture(vfs, path, &old_name, resolver).is_none() {
                    continue;
                }
                match pal4_reflection::clump_textures_match(clump, vfs, path, resolver, &old_name) {
                    Ok(true) => {
                        for atomic in &clump.atomics {
                            let geometry = &mut clump.geometries[atomic.geometry as usize];
                            for material in &mut geometry.materials {
                                let texture = material.texture.get_or_insert_with(Default::default);
                                texture.name = replacement.to_owned();
                                texture.mask_name.clear();
                            }
                        }
                    }
                    Ok(false) => {}
                    Err(error) => log::warn!(
                        "PAL4 weapon texture replacement skipped for {path:?}: {error:#}"
                    ),
                }
            }
        } else {
            log::warn!(
                "Missing PAL4 weapon texture {} for {path:?}",
                resolver.source_texture_name(replacement)
            );
        }
    }
    create_dff_entity(
        component_factory,
        vfs,
        path,
        name,
        true,
        config,
        chunks,
        DffHooks::Pal4Weapon,
        &[],
    )
}

#[derive(Clone, Copy)]
enum DffHooks<'a> {
    None,
    #[cfg_attr(not(feature = "swd5-runtime"), allow(dead_code))]
    SharedSkinPose(&'a ComRc<IArmatureComponent>),
    #[cfg(feature = "pal4")]
    Pal4,
    #[cfg(feature = "pal4")]
    Pal4FieldActor,
    #[cfg(feature = "pal4")]
    Pal4Weapon,
    #[cfg(feature = "pal4")]
    Pal4FieldWorldLayer,
    #[cfg(feature = "pal4")]
    Pal4WorldLayer,
    #[cfg(feature = "pal4")]
    Pal4Object,
    #[cfg(feature = "pal4")]
    Pal4Effect,
}

impl DffHooks<'_> {
    fn uses_pal4_dds_reader(self) -> bool {
        match self {
            #[cfg(all(feature = "pal4", vulkan))]
            Self::Pal4
            | Self::Pal4FieldActor
            | Self::Pal4Weapon
            | Self::Pal4FieldWorldLayer
            | Self::Pal4WorldLayer
            | Self::Pal4Object => true,
            _ => false,
        }
    }

    fn uses_pal4_ordinary_prop(self) -> bool {
        match self {
            #[cfg(all(feature = "pal4", any(vulkan, vita)))]
            Self::Pal4Object | Self::Pal4FieldWorldLayer => true,
            _ => false,
        }
    }

    fn uses_pal4_field_skin_lighting(self) -> bool {
        match self {
            #[cfg(all(feature = "pal4", any(vulkan, vita)))]
            Self::Pal4FieldActor => true,
            _ => false,
        }
    }

    fn uses_eft_bin_mesh(self) -> bool {
        match self {
            #[cfg(feature = "pal4")]
            Self::Pal4Effect => true,
            _ => false,
        }
    }

    fn captures_hef_hooks(self) -> bool {
        match self {
            #[cfg(feature = "pal4")]
            Self::Pal4 | Self::Pal4FieldActor | Self::Pal4Weapon | Self::Pal4Object => true,
            _ => false,
        }
    }
}

fn create_dff_entity(
    component_factory: &Rc<dyn ComponentFactory>,
    vfs: &MiniFs,
    path: &Path,
    name: String,
    visible: bool,
    config: &DffLoaderConfig,
    chunks: &[Clump],
    hooks: DffHooks<'_>,
    captures: &[AtomicMaterialCapture<'_>],
) -> ComRc<IEntity> {
    let entity = CoreEntity::create(name, visible);
    if hooks.captures_hef_hooks() {
        entity.add_tag(PAL4_EFT_HOOK_MODEL_TAG);
    }
    for (clump_index, chunk) in chunks.iter().enumerate() {
        load_clump(
            chunk,
            entity.clone(),
            component_factory,
            vfs,
            path,
            config,
            clump_index,
            hooks,
            chunks.len() == 1,
            if clump_index == 0 { captures } else { &[] },
        );
    }

    entity
}

struct HAnimBone {
    bone_root: ComRc<IEntity>,
    bones: Vec<ComRc<IEntity>>,
    // For each slot, the bone's HAnim `index` field — i.e. the position in
    // `SkinPlugin.matrix` that holds its inverse-bind matrix, and also the
    // value RW writes into per-vertex `SkinPlugin.bone_indices`.
    slot_to_hanim_index: Vec<u32>,
}

fn skin_slots_match(local_bones: &[ComRc<IEntity>], pose_bones: &[ComRc<IEntity>]) -> bool {
    fn bone_id(bone: &ComRc<IEntity>) -> Option<u32> {
        bone.get_component(IHAnimBoneComponent::uuid())?
            .query_interface::<IHAnimBoneComponent>()
            .map(|bone| bone.bone_id())
    }

    !local_bones.is_empty()
        && local_bones.len() == pose_bones.len()
        && local_bones
            .iter()
            .zip(pose_bones)
            .all(|(local, source)| bone_id(local).is_some_and(|id| bone_id(source) == Some(id)))
}

/// How a frame should be wired into the clump's entity hierarchy.
#[derive(Debug, PartialEq, Eq)]
enum FrameAttachment {
    /// Frame attaches directly to the caller-provided clump root
    /// (`parent == -1`).
    ClumpRoot,
    /// Frame whose `parent` field equals its own index. Some exporters use
    /// this as a sentinel for "no parent"; historically these frames were
    /// ignored as orphans. Preserved as a distinct case so callers can log
    /// without changing scene-graph behaviour.
    SelfParented,
    /// Frame attaches to another frame at the given index.
    Child(usize),
}

/// Classify how a frame should be wired given its `parent` field and its
/// own index in the clump's frame array.
fn frame_attachment(parent: i32, index: usize) -> FrameAttachment {
    if parent < 0 {
        FrameAttachment::ClumpRoot
    } else if parent == index as i32 {
        FrameAttachment::SelfParented
    } else {
        FrameAttachment::Child(parent as usize)
    }
}

fn deferred_atomic_ordinals(chunk: &Clump) -> Option<Vec<u32>> {
    let parents = &chunk.frames;
    if parents.first()?.parent >= 0 {
        return None;
    }
    let mut children = vec![Vec::new(); parents.len()];
    let mut objects = vec![Vec::new(); parents.len()];
    for (i, frame) in parents.iter().enumerate().skip(1) {
        let FrameAttachment::Child(parent) = frame_attachment(frame.parent, i) else {
            return None;
        };
        children.get_mut(parent)?.push(i);
    }
    for (i, atomic) in chunk.atomics.iter().enumerate() {
        objects.get_mut(atomic.frame as usize)?.push(i);
    }
    let mut ordinals = vec![0; chunk.atomics.len()];
    let mut stack = vec![0];
    let (mut frames_seen, mut next) = (0, 0);
    while let Some(frame) = stack.pop() {
        frames_seen += 1;
        for &atomic in objects[frame].iter().rev() {
            ordinals[atomic] = next;
            next += 1;
        }
        // The native frame loader prepends children. Pushing forward
        // stream order onto the stack visits the newest child first.
        stack.extend(children[frame].iter().copied());
    }
    (frames_seen == parents.len()).then_some(ordinals)
}

/// Identifies one loaded clump instance. The ordinal is only meaningful
/// within the source DFF; use `Rc::ptr_eq` for instance identity.
pub struct Pal5SkinClumpSource {
    pub clump_index: usize,
    /// Serialized order, including rigid and non-rendered members.
    pub atomics: Box<[Pal5ClumpAtomicInput]>,
    pub placement: Option<Pal5ClumpPlacementSource>,
}

/// Yaobow transform inputs for comparison, not a native packet matrix.
pub struct Pal5ClumpPlacementSource {
    pub container: std::rc::Weak<std::cell::RefCell<radiance::math::Transform>>,
    /// Present only when the streamed clump has an unambiguous root.
    pub root: Option<Pal5ClumpRootSource>,
    /// The skinned render children use the container or modelling root as
    /// their parent, not an intermediate HAnim frame.
    pub skin_in_modelling_space: bool,
}

impl Pal5ClumpPlacementSource {
    fn live_packet_point(&self, draw: &ComRc<IEntity>, translated_root: bool) -> Option<[f32; 3]> {
        if !self.skin_in_modelling_space {
            return None;
        }
        let root = self.root.as_ref()?;
        let identity = Mat44::new_identity();
        let authored = root.authored_local.floats();
        let has_root_offset = authored != identity.floats();
        if (has_root_offset
            && (!translated_root
                || authored[3] != identity[3]
                || (0..3).any(|axis| authored[axis][..3] != identity[axis][..3])))
            || root
                .current_local
                .upgrade()?
                .try_borrow()
                .ok()?
                .matrix()
                .floats()
                != authored
            || draw.transform().try_borrow().ok()?.matrix().floats() != identity.floats()
        {
            return None;
        }
        let container = self.container.upgrade()?;
        let container = container.try_borrow().ok()?;
        let modelling = container.matrix();
        let world = draw.world_transform();
        // The authored root offset is still in the draw matrix, but retail's
        // field-position setter writes the requested position to the packet.
        let expected = if has_root_offset {
            Mat44::multiplied(modelling, &root.authored_local)
        } else {
            *modelling
        };
        (world.matrix().floats() == expected.floats()
            && modelling[3] == identity[3]
            && world
                .matrix()
                .floats()
                .iter()
                .flatten()
                .all(|v| v.is_finite()))
        .then(|| std::array::from_fn(|i| modelling[i][3]))
    }
}

pub struct Pal5ClumpRootSource {
    pub frame_index: usize,
    pub authored_local: Mat44,
    pub current_local: std::rc::Weak<std::cell::RefCell<radiance::math::Transform>>,
}

pub struct Pal5ClumpAtomicInput {
    pub has_skin_geometry: bool,
    /// Flags from serialized User Data only, before native runtime changes.
    pub authored_flags: u32,
    pub authored_secondary_flags: u32,
    /// The native rebuild uses material zero, not a draw's material subset.
    pub first_material_matfx: Option<u32>,
}

/// Source provenance, not a claim about the retail packet lead or live matrix.
pub struct Pal5SkinAtomicSource {
    pub clump: Rc<Pal5SkinClumpSource>,
    pub atomic_index: usize,
    pub frame_index: u32,
    pub geometry_index: u32,
}

impl Pal5SkinAtomicSource {
    pub fn live_packet_point(draw: &ComRc<IEntity>) -> Option<[f32; 3]> {
        Self::packet_point(draw, false)
    }

    pub(crate) fn live_field_player_point(draw: &ComRc<IEntity>) -> Option<[f32; 3]> {
        Self::packet_point(draw, true)
    }

    fn packet_point(draw: &ComRc<IEntity>, translated_root: bool) -> Option<[f32; 3]> {
        draw.inner::<CoreEntity>()
            .user_data::<Self>()?
            .clump
            .placement
            .as_ref()?
            .live_packet_point(draw, translated_root)
    }
}

pub struct Pal5SkinSectionSource(pub u16);

/// Serialized identity of a rigid draw on a frame with one source atomic.
pub struct Pal5RigidAtomicSource {
    pub clump_index: usize,
    pub atomic_index: usize,
    pub frame_index: u32,
    pub geometry_index: u32,
    pub authored_flags: u32,
    pub authored_secondary_flags: u32,
}

pub(crate) struct SkinnedMeshInfo {
    pal5_source: Option<Rc<Pal5SkinAtomicSource>>,
    armature: ComRc<IArmatureComponent>,
    keep_atomic: bool,
    pal5_lighting: bool,
    #[cfg(all(feature = "pal4", any(vulkan, vita)))]
    pal4_lighting: Option<fileformats::rwbs::FormatFlag>,
    v_weights: Vec<[f32; 4]>,
    v_bone_indices: Vec<[u8; 4]>,
    /// Inverse bind matrices are geometry-local: PAL5 models such as JYF
    /// carry multiple SkinPlugins with different binds on the same armature.
    bond_poses: Vec<Mat44>,
}

pub(crate) const DFF_ATOMIC_TAG: &str = "rw_atomic:";
/// Marks a single-clump model whose atomics were all omitted by the PAL5 helper filter.
pub const PAL5_HIDDEN_HELPER_MODEL_TAG: &str = "pal5_hidden_helper_model";
#[cfg(feature = "pal4")]
pub(crate) const PAL4_COLLISION_FRAME_TAG: &str = "pal4_collision_frame:";
pub(crate) const PAL4_EFT_HOOK_MODEL_TAG: &str = "pal4_eft_hook_model";
pub(crate) const PAL4_EFT_HOOK_TAG: &str = "pal4_eft_hook:";

struct Pal4DffTextures<'a>(&'a dyn TextureResolver);

impl TextureResolver for Pal4DffTextures<'_> {
    fn uses_pal4_dds_reader(&self) -> bool {
        true
    }

    fn resolve_texture(&self, vfs: &MiniFs, path: &Path, name: &str) -> Option<Vec<u8>> {
        self.0.resolve_texture(vfs, path, name)
    }

    fn sampler_override(&self, name: &str) -> Option<SamplerDef> {
        self.0.sampler_override(name)
    }
}

fn load_clump(
    chunk: &Clump,
    parent: ComRc<IEntity>,
    component_factory: &Rc<dyn ComponentFactory>,
    vfs: &MiniFs,
    path: &Path,
    config: &DffLoaderConfig,
    clump_index: usize,
    hooks: DffHooks<'_>,
    single_clump: bool,
    captures: &[AtomicMaterialCapture<'_>],
) {
    let pal4_textures = Pal4DffTextures(config.texture_resolver);
    let mesh_textures = if hooks.uses_pal4_dds_reader() {
        &pal4_textures
    } else {
        config.texture_resolver
    };
    #[cfg(all(feature = "pal4", any(vulkan, vita)))]
    let reflection = if matches!(hooks, DffHooks::Pal4Object | DffHooks::Pal4Weapon) {
        pal4_reflection::load(chunk, vfs, path, config.texture_resolver).unwrap_or_else(|error| {
            log::warn!("PAL4 material reflection skipped for {path:?}: {error:#}");
            None
        })
    } else {
        None
    };
    #[cfg(not(all(feature = "pal4", any(vulkan, vita))))]
    let reflection = None;
    let atomic_ordinals = if hooks.uses_eft_bin_mesh() && single_clump {
        deferred_atomic_ordinals(chunk)
    } else {
        None
    };
    #[cfg(feature = "pal4")]
    let field_clump = if matches!(hooks, DffHooks::Pal4Object) && single_clump {
        let mut occupied = vec![false; chunk.frames.len()];
        let rigid_unique_frames = chunk.atomics.iter().all(|atomic| {
            let frame = atomic.frame as usize;
            occupied
                .get_mut(frame)
                .is_some_and(|seen| !std::mem::replace(seen, true))
                && chunk
                    .geometries
                    .get(atomic.geometry as usize)
                    .is_some_and(|geometry| geometry_skin(geometry).is_none())
                && !is_billboard_frame(frame_prt(&chunk.frames[frame]).as_deref())
        });
        if rigid_unique_frames {
            deferred_atomic_ordinals(chunk).map(|ordinals| {
                (
                    Rc::new(crate::openpal4::field_order::FieldClump::default()),
                    ordinals,
                )
            })
        } else {
            None
        }
    } else {
        None
    };
    let mut root_bone = None;
    let mut root_bone_frame_idx: Option<usize> = None;
    let mut bone_id_map: HashMap<u32, ComRc<IEntity>> = HashMap::new();
    let has_skinned_geometry = chunk.geometries.iter().any(|g| geometry_skin(g).is_some());
    static COMPACT_BONE_TICKS: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    static COMPACT_BONE_PUBLISH: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    let compact_ticks = has_skinned_geometry
        && config.pal5_material_rules
        && *COMPACT_BONE_TICKS.get_or_init(|| {
            std::env::var_os("RADIANCE_COMPACT_BONE_TICKS").is_none_or(|value| value == "1")
        });
    let mut native_bones = Vec::new();
    let entities: Vec<(ComRc<IEntity>, Option<ComRc<IEntity>>)> = chunk
        .frames
        .iter()
        .enumerate()
        .map(|(i, f)| {
            let entity =
                CoreEntity::create(f.name().unwrap_or(format!("{}_frame", parent.name())), true);
            if let Some(prt) = frame_prt(f) {
                entity.add_tag(&prt);
            }
            let mut m = frame_transform(f);
            #[cfg(feature = "pal4")]
            if matches!(hooks, DffHooks::Pal4Effect) && i == 0 {
                // The EFT model setters replace the streamed Clump root.
                // The containing entity supplies the live effect transform.
                m = Mat44::new_identity();
            }
            // For clump-root frames, optionally strip the translation
            // column. PAL4 game-object DFFs bake a small world-rest
            // pivot into the root frame that the original engine
            // ignores (geometry binds directly at the caller-supplied
            // world position). See `DffLoaderConfig::ignore_root_frame_translation`.
            if config.ignore_root_frame_translation
                && frame_attachment(f.parent, i) == FrameAttachment::ClumpRoot
            {
                m.floats_mut()[0][3] = 0.;
                m.floats_mut()[1][3] = 0.;
                m.floats_mut()[2][3] = 0.;
            }
            entity.transform().as_ref().borrow_mut().set_matrix(m);
            let bone = if let Some(hanim) = f.hanim_plugin() {
                let bone =
                    CoreEntity::create(format!("{}_bone", f.name().unwrap_or_default()), false);
                // Detached skin bones do not receive a scene-graph bind-pose
                // update. Preserve the authored frame transform so bones not
                // present in a partial animation track set retain rest pose.
                bone.transform().borrow_mut().set_matrix(m.clone());

                let component = HAnimBoneComponent::new(bone.clone(), hanim.header.id);
                let bone_component = if compact_ticks {
                    let tick = component.compact_tick();
                    let handle = tick.component().clone();
                    native_bones.push(tick);
                    handle
                } else {
                    ComRc::<IComponent>::from_object(component)
                };
                bone.add_component(IHAnimBoneComponent::uuid(), bone_component);
                bone_id_map.insert(hanim.header.id, bone.clone());

                if root_bone.is_none() {
                    root_bone = Some((bone.clone(), hanim.bones.clone()));
                    root_bone_frame_idx = Some(i);
                }

                Some(bone)
            } else {
                None
            };

            (entity, bone)
        })
        .collect();

    let hanim_bone = if let Some((root_bone, hanim_bones_list)) = &root_bone {
        let mut bones = vec![];
        let mut slot_to_hanim_index: Vec<u32> = vec![];
        for b in hanim_bones_list {
            let bone_entity = match bone_id_map.get(&b.id) {
                Some(e) => e.clone(),
                None => {
                    log::warn!(
                        "HAnim bone id {} referenced by hierarchy is missing an entity; skipping",
                        b.id
                    );
                    continue;
                }
            };
            bones.push(bone_entity);
            slot_to_hanim_index.push(b.index);
        }

        Some(HAnimBone {
            bone_root: root_bone.clone(),
            bones,
            slot_to_hanim_index,
        })
    } else {
        None
    };

    for i in 0..chunk.frames.len() {
        match frame_attachment(chunk.frames[i].parent, i) {
            FrameAttachment::ClumpRoot => {
                parent.attach(entities[i].0.clone());
            }
            FrameAttachment::SelfParented => {
                // Historical behaviour: treat frames whose parent equals
                // their own index as orphans and drop them. Re-routing them
                // to the clump root changes geometry placement, so we keep
                // them dropped and only warn.
                log::warn!("Ignored orphan frame");
            }
            FrameAttachment::Child(parent_id) => {
                entities[parent_id].0.attach(entities[i].0.clone());
                match (&entities[parent_id].1, &entities[i].1) {
                    (Some(parent_bone), Some(bone)) => {
                        parent_bone.attach(bone.clone());
                    }
                    _ => {}
                }
            }
        }
    }

    // A clump that carries an HAnim skeleton but *no* skinned geometry is
    // a rigid, frame-hierarchy-animated prop (PAL4 doors, levers, tip
    // markers, …). There is nothing to deform: the visible mesh hangs off
    // a bone frame and the `.anm` drives that frame's local transform.
    // We therefore animate the *frame* entities themselves — they carry
    // the static mesh and live in the scene graph, so the engine ticks
    // their `HAnimBoneComponent`s and propagates world placement — and
    // install a `frame_driven` armature that only owns the shared
    // timeline (loop reset / hold). Skinned actors keep the original
    // detached-skeleton path.
    let armature: Option<ComRc<IArmatureComponent>> = match (&hanim_bone, has_skinned_geometry) {
        (Some(hanim_bone), true) => {
            let armature = ArmatureComponent::new(
                parent.clone(),
                hanim_bone.bone_root.clone(),
                hanim_bone.bones.clone(),
            );
            armature.enable_compact_detached_ticks(
                &native_bones,
                compact_ticks
                    && *COMPACT_BONE_PUBLISH.get_or_init(|| {
                        std::env::var_os("RADIANCE_COMPACT_BONE_PUBLISH")
                            .is_none_or(|value| value == "1")
                    }),
            );
            let armature = ComRc::<IArmatureComponent>::from_object(armature);
            // Mirror animated detached bone local transforms back onto their
            // corresponding scene-graph frame entities so rigid unskinned
            // atomics hung off HAnim bone frames (e.g. held weapons) move with
            // the skeleton.
            let frame_mirrors: Vec<(ComRc<IEntity>, ComRc<IEntity>)> = entities
                .iter()
                .filter_map(|(frame_entity, bone_entity)| {
                    bone_entity
                        .as_ref()
                        .map(|bone| (bone.clone(), frame_entity.clone()))
                })
                .collect();
            armature.set_frame_mirrors(frame_mirrors);
            parent.add_component(
                IArmatureComponent::uuid(),
                armature.clone().query_interface::<IComponent>().unwrap(),
            );
            Some(armature)
        }
        (Some(_), false) => {
            // Rigid prop: attach a bone component to each animated frame
            // entity, in the same HAnim-hierarchy order the `.anm` tracks
            // are stored in, then build a frame-driven armature over them.
            let mut id_to_frame: HashMap<u32, ComRc<IEntity>> = HashMap::new();
            for (i, f) in chunk.frames.iter().enumerate() {
                if let Some(h) = f.hanim_plugin() {
                    id_to_frame.insert(h.header.id, entities[i].0.clone());
                }
            }

            let hanim_bones_list = &root_bone.as_ref().unwrap().1;
            let mut frame_bones = vec![];
            for b in hanim_bones_list {
                if let Some(frame_entity) = id_to_frame.get(&b.id) {
                    let bone_component = ComRc::<IComponent>::from_object(HAnimBoneComponent::new(
                        frame_entity.clone(),
                        b.id,
                    ));
                    frame_entity.add_component(IHAnimBoneComponent::uuid(), bone_component);
                    frame_bones.push(frame_entity.clone());
                }
            }

            if frame_bones.is_empty() {
                None
            } else {
                let armature = ComRc::<IArmatureComponent>::from_object(
                    ArmatureComponent::new_frame_driven(parent.clone(), frame_bones),
                );
                parent.add_component(
                    IArmatureComponent::uuid(),
                    armature.clone().query_interface::<IComponent>().unwrap(),
                );
                Some(armature)
            }
        }
        (None, _) => None,
    };
    let skin_armature = match (hooks, &hanim_bone) {
        (DffHooks::SharedSkinPose(source), Some(skeleton)) if has_skinned_geometry => {
            // Only swap the pose source: the part retains its own inverse binds and skin indices.
            if skin_slots_match(&skeleton.bones, &source.bones()) {
                Some(source.clone())
            } else {
                log::warn!("DFF {path:?} has incompatible skin slots; using its own armature");
                armature.clone()
            }
        }
        _ => armature.clone(),
    };
    let pal5_skin_lighting = config.pal5_material_rules
        && has_skinned_geometry
        && pal5_clump_uses_skin_lighting(
            chunk,
            hanim_bone
                .as_ref()
                .is_some_and(|skeleton| !skeleton.bones.is_empty()),
        );

    // `ArmatureComponent` evaluates `root_bone.update_world_transform(&Transform::new())`,
    // so skinned vertex output (`bone.world_transform * bond_pose * v`) is
    // already expressed in `root_bone`'s parent space (the clump root). Attach
    // skinned atomics there rather than under `entities[atomic.frame].0` so
    // non-root `atomic.frame` transforms are not applied a second time.
    let skin_root_frame =
        root_bone_frame_idx.and_then(
            |idx| match frame_attachment(chunk.frames[idx].parent, idx) {
                FrameAttachment::Child(parent_id) => Some(parent_id),
                _ => None,
            },
        );
    let skin_root_entity = skin_root_frame
        .map(|idx| entities[idx].0.clone())
        .unwrap_or_else(|| parent.clone());

    let pal5_skin_source =
        (config.pal5_material_rules && armature.is_some() && has_skinned_geometry).then(|| {
            let root = pal5_clump_root_source(&chunk.frames, &entities);
            let skin_in_modelling_space = root
                .as_ref()
                .is_some_and(|root| skin_root_frame.is_none_or(|frame| frame == root.frame_index));
            Rc::new(Pal5SkinClumpSource {
                clump_index,
                placement: Some(Pal5ClumpPlacementSource {
                    container: Rc::downgrade(&parent.transform()),
                    root,
                    skin_in_modelling_space,
                }),
                atomics: chunk
                    .atomics
                    .iter()
                    .map(|atomic| {
                        let frame = &chunk.frames[atomic.frame as usize];
                        let geometry = &chunk.geometries[atomic.geometry as usize];
                        let (authored_flags, authored_secondary_flags) =
                            pal5_authored_atomic_flags(frame, &geometry.materials);
                        Pal5ClumpAtomicInput {
                            has_skin_geometry: geometry_skin(geometry).is_some(),
                            authored_flags,
                            authored_secondary_flags,
                            first_material_matfx: geometry
                                .materials
                                .first()
                                .and_then(|m| m.matfx_type),
                        }
                    })
                    .collect(),
            })
        });
    static CAPTURE_RIGID_SOURCES: std::sync::LazyLock<bool> = std::sync::LazyLock::new(|| {
        std::env::var_os("YAOBOW_PAL5_RIGID_SOURCE_CAPTURE").is_some_and(|v| v == "1")
    });
    let rigid_source_frames = (config.pal5_material_rules && *CAPTURE_RIGID_SOURCES).then(|| {
        let mut counts = vec![0u8; chunk.frames.len()];
        for atomic in &chunk.atomics {
            let count = &mut counts[atomic.frame as usize];
            *count = count.saturating_add(1);
        }
        counts
    });
    let mut helper_only =
        single_clump && config.hide_pal5_percent_helpers && !chunk.atomics.is_empty();
    #[cfg(feature = "pal4")]
    let mut has_field_draw = false;
    for (atomic_index, atomic) in chunk.atomics.iter().enumerate() {
        #[cfg(feature = "pal4")]
        if matches!(hooks, DffHooks::Pal4FieldActor) {
            entities[atomic.frame as usize].0.add_tag(&format!(
                "{PAL4_COLLISION_FRAME_TAG}{clump_index}:{}",
                atomic.frame
            ));
        }
        if hooks.captures_hef_hooks()
            && let Some(geometry) = chunk.geometries.get(atomic.geometry as usize)
            && let Some((frame, _)) = entities.get(atomic.frame as usize)
        {
            let name = geometry
                .extensions
                .iter()
                .find_map(|extension| match extension {
                    Extension::UserDataPlugin(data) => match data.data().get("name")?.first()? {
                        UserData::String(name) => Some(name),
                        _ => None,
                    },
                    _ => None,
                });
            if let Some(name) = name.filter(|name| name.len() > 5 && name.starts_with("hook_")) {
                frame.add_tag(&format!(
                    "{PAL4_EFT_HOOK_TAG}{clump_index}:{atomic_index}:{name}"
                ));
                #[cfg(feature = "pal4")]
                if name.starts_with("hook_effect") {
                    use crate::openpal4::hef_geometry::{
                        HEF_BONE_TAG, HefHookGeometry, HefHookSkin, Pal4HefHookGeometry,
                    };

                    let source = if let [morph] = geometry.morph_targets.as_slice() {
                        morph.vertices.as_ref().map(|vertices| {
                            let skin = geometry.extensions.iter().find_map(|ext| match ext {
                                Extension::SkinPlugin(skin) => Some(skin),
                                _ => None,
                            });
                            let skin = skin.map(|skin| {
                                if let Some((_, hierarchy)) = &root_bone {
                                    for (bone_frame, (bone_entity, _)) in
                                        chunk.frames.iter().zip(&entities)
                                    {
                                        if let Some(hanim) = bone_frame.hanim_plugin()
                                            && let Some(bone) = hierarchy
                                                .iter()
                                                .find(|bone| bone.id == hanim.header.id)
                                        {
                                            bone_entity.add_tag(&format!(
                                                "{HEF_BONE_TAG}{clump_index}:{}",
                                                bone.index
                                            ));
                                        }
                                    }
                                }
                                HefHookSkin {
                                    clump: clump_index,
                                    binds: skin
                                        .matrix
                                        .iter()
                                        .map(create_mat44_from_matrix44f)
                                        .collect(),
                                    indices: skin.bone_indices.clone(),
                                    weights: skin.weights.clone(),
                                }
                            });
                            HefHookGeometry {
                                positions: vertices
                                    .iter()
                                    .map(|v| Vec3::new(v.x, v.y, v.z))
                                    .collect(),
                                skin,
                            }
                        })
                    } else {
                        None
                    };
                    Pal4HefHookGeometry::set(frame, source);
                }
            }
        }
        let frame = &chunk.frames[atomic.frame as usize];
        let geometry = &chunk.geometries[atomic.geometry as usize];
        let hidden_mount = config.hide_tagged_part_meshes
            && (frame_prt(frame).is_some_and(|tag| has_part_slot(&tag))
                || geometry
                    .materials
                    .iter()
                    .filter_map(|material| material.prt.as_deref())
                    .any(has_part_slot));
        let has_emitter = atomic.extensions.iter().any(|extension| matches!(
            extension,
            Extension::UnknownPlugin(plugin) if plugin.ty == fileformats::rwbs::ChunkType::PLUGIN_PARTICLE
        ));
        if hidden_mount || has_emitter {
            entities[atomic.frame as usize]
                .0
                .add_tag(&format!("{DFF_ATOMIC_TAG}{clump_index}:{atomic_index}"));
        }
        let hidden_hook = match hooks {
            #[cfg(feature = "pal4")]
            DffHooks::Pal4Object => geometry.extensions.iter().any(|extension| {
                matches!(extension, Extension::UserDataPlugin(data) if data.indexed_strings()
                    .iter()
                    .any(|value| value.len() > 5 && value.starts_with("hook_")))
            }),
            _ => is_untextured_hook_marker(frame, geometry),
        };
        let hidden_frame = frame_prt(frame).as_deref().is_some_and(|tag| {
            is_hidden_prt(tag) && (!config.pal5_material_rules || !tag.starts_with("[^"))
        });
        let hidden_helper = config.hide_pal5_percent_helpers
            && is_pal5_percent_helper_atomic(frame, &geometry.materials);
        helper_only &= hidden_helper;
        if hidden_frame
            || (config.pal5_material_rules && is_pal5_collision_atomic(frame, &geometry.materials))
            || hidden_helper
            || hidden_mount
            || hidden_hook
        {
            continue;
        }

        if frame.is_hanim_bone() {
            // Atomics targeting a frame whose matrix_flags mark it as an
            // HAnim bone are unusual (typical for weapon-mount style
            // attachments). Log for diagnostics; do not skip — the
            // geometry is still legitimate.
            log::trace!(
                "DFF atomic targets HAnim bone frame {} (matrix_flags=0x{:08x})",
                atomic.frame,
                frame.matrix_flags(),
            );
        }

        let is_skinned = geometry_skin(geometry).is_some();
        if !is_skinned
            && !atomic.contains_right_to_render()
            && ((geometry.texcoord_sets.is_empty() && is_prt_socket_box(frame, geometry))
                || is_untextured_bone_helper_box(frame, geometry))
        {
            continue;
        }
        let skinned_draw = is_skinned && hanim_bone.is_some();
        let entity = if skinned_draw {
            skin_root_entity.clone()
        } else {
            entities[atomic.frame as usize].0.clone()
        };

        let prt = frame_prt(frame);
        let billboard = is_billboard_frame(prt.as_deref());
        let foliage_shadow = config
            .billboard_lighting
            .filter(|_| billboard)
            .map(|lighting| lighting.shadow_alpha_ref);
        let attach_billboard = |placement_height_scale| {
            let crown = config.billboard_lighting.and_then(|lighting| {
                let parent_to_tree =
                    billboard_parent_to_tree(&chunk.frames, &entities, atomic.frame as usize)?;
                Some((parent_to_tree, lighting.crown_lift))
            });
            let component = super::foliage_billboard::create_pal5_foliage_billboard(
                entity.clone(),
                billboard_scale_pct(frame),
                crown,
                config
                    .billboard_lighting
                    .is_some_and(|lighting| lighting.static_lod),
                placement_height_scale,
            );
            entity.add_component(
                IBillboardComponent::uuid(),
                component.query_interface::<IComponent>().unwrap(),
            );
        };
        if billboard {
            // Retail expands wind tags even when the marker has its own texture.
            if let Some((card, placement_height_scale)) = config
                .foliage_resolver
                .zip(prt_texture_id(frame))
                .and_then(|(foliage, id)| {
                    foliage
                        .resolver
                        .resolve_card(id)
                        .map(|card| (card, foliage.placement_height_scale))
                })
            {
                create_foliage_geometry(
                    entity.clone(),
                    component_factory,
                    geometry,
                    &card,
                    vfs,
                    &path,
                    config.texture_resolver,
                    config.dynamic_lighting,
                    config.fog_exempt,
                    foliage_shadow.unwrap_or(0.0),
                );
                attach_billboard(Some(placement_height_scale));
                continue;
            }
            if !geometry_has_texture(geometry) {
                continue;
            }
        }

        // The atomic sphere must use the streamed attachment's world
        // transform, not a synthetic skin root or a camera-facing matrix.
        let ordinal = (!billboard
            && (!skinned_draw || skin_root_frame == Some(atomic.frame as usize)))
        .then(|| {
            atomic_ordinals
                .as_ref()
                .map(|ordinals| ordinals[atomic_index])
        })
        .flatten();
        #[cfg(feature = "pal4")]
        let field_entity = field_clump.as_ref().map(|_| entity.clone());
        let captures = || {
            captures
                .iter()
                .flatten()
                .filter(|(index, _)| *index == atomic_index)
        };
        let material_draw = Cell::new(None);
        create_geometry(
            entity.clone(),
            component_factory,
            geometry,
            atomic.matfx_enabled(),
            hooks.uses_eft_bin_mesh(),
            ordinal,
            hanim_bone.as_ref(),
            skin_armature.clone(),
            pal5_skin_lighting,
            pal5_skin_source
                .as_ref()
                .filter(|_| skinned_draw)
                .map(|clump| Pal5SkinAtomicSource {
                    clump: clump.clone(),
                    atomic_index,
                    frame_index: atomic.frame,
                    geometry_index: atomic.geometry,
                }),
            vfs,
            &path,
            mesh_textures,
            config.bsp_material_mode,
            prt.as_deref(),
            config.dynamic_lighting,
            config.normal_maps,
            config.fog_exempt,
            foliage_shadow,
            config.pal5_material_rules,
            config.pal5_clump_pipeline && !is_skinned && !pal5_skin_lighting && !billboard,
            reflection.as_ref().filter(|_| !is_skinned),
            hooks.uses_pal4_ordinary_prop() && !is_skinned && !atomic.matfx_enabled(),
            hooks.uses_pal4_field_skin_lighting() && is_skinned && !atomic.matfx_enabled(),
            captures()
                .next()
                .map(|(_, (material, _))| (*material, &material_draw)),
        );
        if !is_skinned
            && !billboard
            && rigid_source_frames
                .as_ref()
                .is_some_and(|counts| counts[atomic.frame as usize] == 1)
        {
            let (authored_flags, authored_secondary_flags) =
                pal5_authored_atomic_flags(frame, &geometry.materials);
            entity
                .inner::<CoreEntity>()
                .set_user_data(Some(Rc::new(Pal5RigidAtomicSource {
                    clump_index,
                    atomic_index,
                    frame_index: atomic.frame,
                    geometry_index: atomic.geometry,
                    authored_flags,
                    authored_secondary_flags,
                })));
        }
        if let Some(draw) = material_draw.into_inner() {
            for (_, (_, capture)) in captures() {
                capture.set(Some(draw.clone()));
            }
        }
        #[cfg(feature = "pal4")]
        if let Some((clump, ordinals)) = &field_clump
            && let Some(field_entity) = field_entity
            && field_entity
                .get_component(IStaticMeshComponent::uuid())
                .is_some()
        {
            clump.attach(field_entity.inner::<CoreEntity>(), ordinals[atomic_index]);
            has_field_draw = true;
        }

        if billboard {
            attach_billboard(None);
        }
    }
    if helper_only {
        parent.add_tag(PAL5_HIDDEN_HELPER_MODEL_TAG);
    }
    #[cfg(feature = "pal4")]
    if let Some((clump, _)) = field_clump
        && has_field_draw
    {
        parent.inner::<CoreEntity>().set_user_data(Some(clump));
    }
}

fn pal5_clump_root_source(
    frames: &[Frame],
    entities: &[(ComRc<IEntity>, Option<ComRc<IEntity>>)],
) -> Option<Pal5ClumpRootSource> {
    let mut roots = frames
        .iter()
        .enumerate()
        .filter(|(i, frame)| frame_attachment(frame.parent, *i) == FrameAttachment::ClumpRoot);
    let (frame_index, frame) = roots.next()?;
    if roots.next().is_some() {
        return None;
    }
    Some(Pal5ClumpRootSource {
        frame_index,
        authored_local: frame_transform(frame),
        current_local: Rc::downgrade(&entities.get(frame_index)?.0.transform()),
    })
}

fn billboard_parent_to_tree(
    frames: &[Frame],
    entities: &[(ComRc<IEntity>, Option<ComRc<IEntity>>)],
    mut index: usize,
) -> Option<Mat44> {
    let mut parent_to_tree = Mat44::new_identity();
    for _ in frames {
        match frame_attachment(frames.get(index)?.parent, index) {
            FrameAttachment::ClumpRoot => return Some(parent_to_tree),
            FrameAttachment::SelfParented => return None,
            FrameAttachment::Child(parent) => {
                let local = entities.get(parent)?.0.transform();
                parent_to_tree = Mat44::multiplied(local.borrow().matrix(), &parent_to_tree);
                index = parent;
            }
        }
    }
    None
}

/// Whether any of a geometry's materials reference a (named) texture.
/// Used to drop texture-less PAL5 billboard leaves that would otherwise
/// render as the magenta "missing" placeholder.
fn geometry_has_texture(geometry: &fileformats::rwbs::geometry::Geometry) -> bool {
    geometry.materials.iter().any(|m| {
        m.texture
            .as_ref()
            .map(|t| !t.name.is_empty())
            .unwrap_or(false)
    })
}

/// Decide whether an atomic's frame is a **non-renderable helper** that
/// must be skipped at load time.
///
/// PAL5 stamps a UserData tag on frames and materials. A leading
/// bracket token classifies the frame; the meanings observed across
/// PAL5 assets are:
///
/// | tag(s)                         | meaning                | render? |
/// |--------------------------------|------------------------|---------|
/// | `[W]` / `[w]`                  | wind-animated foliage  | **yes** |
/// | `[(]` / `[$(]` / `[($]`        | fixed cutout geometry   | **yes** |
/// | `[^]` / `[^~]`                 | collision / clip helper| no      |
/// | `[S]` / `[ST]`                 | shadow helper          | no      |
///
/// The original loader skipped *every* bracketed `prt` frame, which
/// silently dropped all wind foliage and bushes (e.g. `zw_gushu.dff`
/// rendered 1 of its 124 atomics — the bare trunk — because the 123
/// leaf clusters are tagged `[W]{t..}{s..}gushuye..`). We now skip only
/// the helper categories (`^`, `~`, `S`) and render everything else.
///
/// Read a frame's `prt` UserData string when present.
fn frame_prt(frame: &Frame) -> Option<String> {
    for e in frame.extensions() {
        if let Extension::UserDataPlugin(plugin) = e {
            if let Some(prt) = plugin.data().get("prt") {
                if let Some(s) = prt.get(0).and_then(|x| x.get_string()) {
                    if !s.is_empty() {
                        return Some(s);
                    }
                }
            }
        }
    }
    None
}

fn is_hidden_prt(tag: &str) -> bool {
    matches!(tag.as_bytes(), [b'[', b'^' | b'~' | b'S', ..])
}

fn is_pal5_collision_atomic(frame: &Frame, materials: &[Material]) -> bool {
    first_userdata_string(frame.extensions()).is_some_and(has_pal5_caret_tag)
        || materials
            .iter()
            .filter_map(|material| material.first_userdata_string.as_deref())
            .any(has_pal5_caret_tag)
}

fn is_pal5_percent_helper_atomic(frame: &Frame, materials: &[Material]) -> bool {
    let (flags, _) = pal5_authored_atomic_flags(frame, materials);
    // '%' rejects the ordinary list, while the alternate list requires 0x80000000.
    flags & 0xc000_0000 == 0x4000_0000
}

fn has_pal5_caret_tag(tag: &str) -> bool {
    let Some(tag) = tag.strip_prefix('[') else {
        return false;
    };
    let mut bytes = tag.bytes().take_while(|byte| !matches!(byte, b']' | 0));
    while let Some(byte) = bytes.next() {
        match byte {
            b'^' => return true,
            b'@' => {
                bytes.next();
            }
            _ => {}
        }
    }
    false
}

fn has_part_slot(tag: &str) -> bool {
    // The retail decoder reads one character after a leading `[@`.
    // Only 1-9 and lowercase a-z set a nonzero slot in the low six bits.
    matches!(tag.as_bytes(), [b'[', b'@', b'1'..=b'9' | b'a'..=b'z', ..])
}

fn is_untextured_hook_marker(
    frame: &Frame,
    geometry: &fileformats::rwbs::geometry::Geometry,
) -> bool {
    frame
        .name()
        .is_some_and(|name| name.to_ascii_lowercase().starts_with("hook_"))
        && geometry
            .materials
            .iter()
            .all(|material| material.texture.is_none())
}

fn is_untextured_bone_helper_box(
    frame: &Frame,
    geometry: &fileformats::rwbs::geometry::Geometry,
) -> bool {
    frame.is_hanim_bone()
        && geometry.vertices_count == 24
        && geometry.triangles.len() == 12
        && geometry
            .materials
            .iter()
            .all(|material| material.texture.is_none())
}

fn is_prt_socket_box(frame: &Frame, geometry: &fileformats::rwbs::geometry::Geometry) -> bool {
    // The fallback only infers that untextured box primitives are
    // helpers, not arbitrary geometry.
    geometry.vertices_count == 24
        && geometry.triangles.len() == 12
        && geometry.materials.iter().all(|m| m.texture.is_none())
        && frame_prt(frame).is_some_and(|tag| {
            tag.split_once(']')
                .is_some_and(|(flags, _)| flags.starts_with("[@"))
        })
}

// Preserve the lighting fallback until fixed-card lighting is traced in retail.
fn legacy_foliage_lighting(prt: Option<&str>) -> bool {
    prt.and_then(|tag| tag.strip_prefix('[')?.split_once(']'))
        .is_some_and(|(flags, _)| !flags.starts_with(['^', '~', 'S', '@']) && !flags.contains('*'))
}

/// Whether a frame marks a PAL5 wind-billboard leaf cluster (`[W]`/`[w]`).
fn is_billboard_frame(prt: Option<&str>) -> bool {
    prt.is_some_and(|p| p.starts_with("[W]") || p.starts_with("[w]"))
}

/// Parse the per-leaf scale percentage from a PAL5 wind `prt` tag of the
/// form `[W]{t<id>}{s<pct>}<name>` (e.g. `[W]{t6091}{s90}gushuye03` →
/// `90`). Returns `100` (no scaling) when the `{s..}` token is absent.
fn billboard_scale_pct(frame: &Frame) -> f32 {
    let Some(prt) = frame_prt(frame) else {
        return 100.0;
    };
    if let Some(rest) = prt.split("{s").nth(1) {
        if let Some(num) = rest.split('}').next() {
            if let Ok(v) = num.trim().parse::<f32>() {
                if v > 0.0 {
                    return v;
                }
            }
        }
    }
    100.0
}

/// Parse the leaf-card texture id from a PAL5 wind `prt` tag of the form
/// `[W]{t<id>}{s<pct>}<name>` (e.g. `[w]{t6140}{s60}leaf02` → `6140`). This is
/// the `Config/uvlist.tb` key (see [`FoliageResolver`]). Returns `None` when
/// the `{t..}` token is absent or unparseable.
fn prt_texture_id(frame: &Frame) -> Option<u32> {
    parse_prt_texture_id(&frame_prt(frame)?)
}

fn parse_prt_texture_id(prt: &str) -> Option<u32> {
    let rest = prt.split("{t").nth(1)?;
    let num = rest.split('}').next()?;
    num.trim().parse::<u32>().ok()
}

fn foliage_card_mesh(uv: [f32; 4]) -> ([Vec3f; 5], Vec<Vec3f>, [Triangle; 4], Vec<TexCoord>) {
    // The retail mesh spans 200 units at 100% scale. Map its XY fan to
    // the billboard component's XZ plane, centered on the frame anchor.
    let corners = [(-1., 1.), (-1., -1.), (1., 1.), (1., -1.), (0., 0.)];
    let vertices = corners.map(|(x, z)| Vec3f {
        x: 100. * x,
        y: 0.,
        z: 100. * z,
    });
    let normals = corners
        .into_iter()
        .map(|(x, z)| {
            let n = Vec3::normalized(&Vec3::new(x, if x == 0. { 1. } else { 0.2 }, z));
            Vec3f {
                x: n.x,
                y: n.y,
                z: n.z,
            }
        })
        .collect();
    let triangles =
        [[0, 1, 4], [1, 3, 4], [3, 2, 4], [0, 4, 2]].map(|index| Triangle { index, material: 0 });
    let [u0, u1, v0, v1] = uv;
    let texcoords = [
        (u0, v0),
        (u0, v1),
        (u1, v0),
        (u1, v1),
        ((u0 + u1) * 0.5, (v0 + v1) * 0.5),
    ]
    .into_iter()
    .map(|(u, v)| TexCoord { u, v })
    .collect();
    (vertices, normals, triangles, texcoords)
}

fn create_foliage_geometry(
    entity: ComRc<IEntity>,
    component_factory: &Rc<dyn ComponentFactory>,
    geometry: &fileformats::rwbs::geometry::Geometry,
    card: &super::FoliageCard,
    vfs: &MiniFs,
    path: &Path,
    texture_resolver: &dyn TextureResolver,
    dynamic_lighting: bool,
    fog_exempt: bool,
    shadow_alpha_ref: f32,
) {
    let mut material = geometry
        .materials
        .first()
        .cloned()
        .unwrap_or_else(|| Material {
            color: 0xffff_ffff,
            ..Default::default()
        });
    material.texture = Some(fileformats::rwbs::material::Texture {
        // Wrap addressing + linear filtering for the atlas sample.
        filter_mode: 2,
        address_mode_u: 1,
        address_mode_v: 1,
        name: card.atlas.clone(),
        mask_name: String::new(),
    });
    let (vertices, normals, triangles, texcoords) = foliage_card_mesh(card.uv);

    create_geometry_internal(
        entity,
        component_factory,
        &vertices,
        Some(&normals),
        None,
        &triangles,
        &[texcoords],
        &[material],
        None,
        vfs,
        path,
        texture_resolver,
        None,
        None,
        dynamic_lighting,
        false,
        fog_exempt,
        Some(shadow_alpha_ref),
        true,
        false,
        None,
        None,
        None,
        None,
        None,
    );
}

fn eft_strip_triangles(
    strips: &[fileformats::rwbs::extension::BinMesh],
    vertices: usize,
    materials: usize,
    static_triangle_count: Option<usize>,
) -> anyhow::Result<Vec<Triangle>> {
    fn unordered_vertices(triangle: &Triangle) -> [u16; 3] {
        let mut key = triangle.index;
        key.sort_unstable();
        key
    }

    let mut triangles = Vec::new();
    let mut seen = vec![false; materials];
    let sort_lists = static_triangle_count.is_some_and(|count| {
        strips
            .iter()
            .map(|strip| strip.indices.len())
            .sum::<usize>()
            > count.saturating_mul(3)
    });
    for strip in strips {
        let material = u16::try_from(strip.material)?;
        let seen = seen
            .get_mut(usize::from(material))
            .context("invalid BinMesh material")?;
        anyhow::ensure!(!*seen, "multiple BinMesh strips for a single material");
        *seen = true;
        anyhow::ensure!(
            strip.indices.iter().all(|&index| {
                u16::try_from(index).is_ok_and(|index| usize::from(index) < vertices)
            }),
            "invalid BinMesh vertex index"
        );
        let start = triangles.len();
        for (i, face) in strip.indices.windows(3).enumerate() {
            let [a, b, c] = [face[0] as u16, face[1] as u16, face[2] as u16];
            if a != b && b != c && c != a {
                // Degenerate connectors still advance strip winding.
                let index = if i % 2 == 0 { [a, b, c] } else { [c, b, a] };
                triangles.push(Triangle { index, material });
            }
        }
        if sort_lists {
            // The D3D instancer converts long strips to lists and sorts by vertex set.
            let mesh = &mut triangles[start..];
            mesh.sort_by_key(unordered_vertices);
            anyhow::ensure!(
                !mesh.windows(2).any(|pair| {
                    unordered_vertices(&pair[0]) == unordered_vertices(&pair[1])
                        && pair[0].index != pair[1].index
                }),
                "ambiguous BinMesh list sort ties"
            );
        }
    }
    Ok(triangles)
}

pub(crate) fn rw_bin_mesh_strip_triangles(
    geometry: &fileformats::rwbs::geometry::Geometry,
    vertices: usize,
) -> anyhow::Result<Option<Vec<Triangle>>> {
    let Some(strips) = geometry
        .extensions
        .iter()
        .find_map(|extension| match extension {
            Extension::BinMeshPlugin(mesh) => mesh.triangle_strips(),
            _ => None,
        })
    else {
        return Ok(None);
    };
    let skinned = geometry
        .extensions
        .iter()
        .any(|extension| matches!(extension, Extension::SkinPlugin(_)));
    let triangles = eft_strip_triangles(
        strips,
        vertices,
        geometry.materials.len(),
        (!skinned).then_some(geometry.triangles.len()),
    )?;
    anyhow::ensure!(
        !triangles.is_empty() || geometry.triangles.is_empty(),
        "BinMesh has no drawable faces"
    );
    Ok(Some(triangles))
}

fn geometry_skin(geometry: &Geometry) -> Option<&SkinPlugin> {
    geometry
        .extensions
        .iter()
        .find_map(|extension| match extension {
            Extension::SkinPlugin(skin) => Some(skin),
            _ => None,
        })
}

fn pal5_clump_uses_skin_lighting(chunk: &Clump, has_bound_hierarchy: bool) -> bool {
    // Both games bind the clump hierarchy to every atomic, even rigid
    // ones. The first atomic must be bound; any bound atomic can veto.
    has_bound_hierarchy
        && !chunk.atomics.is_empty()
        && !chunk.atomics.iter().any(|atomic| {
            chunk.geometries[atomic.geometry as usize]
                .materials
                .iter()
                .any(|material| dff_prt_flags(material).contains(['C', 'c']))
        })
}

fn create_geometry(
    entity: ComRc<IEntity>,
    component_factory: &Rc<dyn ComponentFactory>,
    geometry: &fileformats::rwbs::geometry::Geometry,
    atomic_matfx: bool,
    use_eft_bin_mesh: bool,
    atomic_ordinal: Option<u32>,
    hanim_bone: Option<&HAnimBone>,
    armature: Option<ComRc<IArmatureComponent>>,
    pal5_skin_lighting: bool,
    pal5_skin_source: Option<Pal5SkinAtomicSource>,
    vfs: &MiniFs,
    path: &Path,
    texture_resolver: &dyn TextureResolver,
    bsp_material_mode: Option<BspMaterialMode>,
    frame_prt: Option<&str>,
    dynamic_lighting: bool,
    normal_maps: bool,
    fog_exempt: bool,
    foliage_shadow: Option<f32>,
    pal5_material_rules: bool,
    pal5_clump_pipeline: bool,
    reflection: Option<&Pal4Reflection>,
    pal4_ordinary_prop: bool,
    _pal4_skin_lighting: bool,
    face_draw: Option<MaterialCapture<'_>>,
) {
    if geometry.morph_targets.len() == 0 {
        return;
    }

    if geometry.morph_targets[0].vertices.is_none() {
        return;
    }

    let vertices = geometry.morph_targets[0].vertices.as_ref().unwrap();
    let normals = geometry.morph_targets[0].normals.as_ref();
    let ordered_triangles = if use_eft_bin_mesh {
        match rw_bin_mesh_strip_triangles(geometry, vertices.len()) {
            Ok(triangles) => triangles,
            Err(error) => {
                log::warn!("PAL4 EFT BinMesh rejected for {path:?}: {error:#}");
                None
            }
        }
    } else {
        None
    };
    let triangles = ordered_triangles.as_deref().unwrap_or(&geometry.triangles);
    // Preserve *all* UV sets the DFF ships, not just UV0. PAL4 DFFs
    // are single-UV in practice, but a future format/game (or a fan
    // mod) could ship a 2-UV DFF and the lightmap path in
    // `create_geometry_internal` is already wired to consume a
    // secondary set when the caller passes a BSP material mode and
    // the material carries a `LightMapPlugin`. Dropping UV1 here used
    // to silently disable that path for DFFs.
    let texcoord_sets = if geometry.texcoord_sets.len() >= 1 {
        geometry.texcoord_sets.clone()
    } else {
        vec![vertices.iter().map(|_| TexCoord { u: 0., v: 0. }).collect()]
    };
    let materials = &geometry.materials;

    let skin_plugin = geometry_skin(geometry);
    let binding = hanim_bone.zip(armature);
    if skin_plugin.is_some() && binding.is_none() {
        log::warn!("DFF skin has no HAnim hierarchy; keeping the regular draw for {path:?}");
    }

    let skin_info = skin_plugin.zip(binding).map(|(skin, (hanim_bone, armature))| {
        let mut bond_poses = vec![Mat44::new_identity(); hanim_bone.bones.len()];

        // Bind-pose assignment.
        //
        // `SkinPlugin.matrix` is indexed by each bone's HAnim `index` field,
        // not by the bone's slot in the armature. Walk the slots and look up
        // the matrix via `slot_to_hanim_index`.
        for (slot, &hanim_index) in hanim_bone.slot_to_hanim_index.iter().enumerate() {
            let hi = hanim_index as usize;
            if hi >= skin.matrix.len() {
                log::warn!(
                    "SkinPlugin: HAnim index {} out of range (matrix len {}); skipping bone slot {}",
                    hi,
                    skin.matrix.len(),
                    slot
                );
                continue;
            }
            let bone = hanim_bone.bones[slot].clone();
            let bond_pose = create_mat44_from_matrix44f(&skin.matrix[hi]);
            let bone_component = bone
                .get_component(IHAnimBoneComponent::uuid())
                .unwrap()
                .query_interface::<IHAnimBoneComponent>()
                .unwrap();

            bone_component.set_bond_pose(bond_pose);
            bond_poses[slot] = bond_pose;
        }

        // Per-vertex bone-index remap.
        //
        // RW stores `SkinPlugin.bone_indices[v][k]` in HAnim *index* space —
        // i.e. it directly addresses the `SkinPlugin.matrix` array (and, by
        // construction, the bone whose HAnim `index` field equals that
        // value). Translate that into our armature slot space via
        // `slot_to_hanim_index`. The `used_bones` field is informational
        // metadata (active-bone subset for GPU matrix uploads) and is *not*
        // an indirection table for per-vertex weighting; treating it as one
        // (as a previous revision did) silently zeroed influences for PAL4
        // skins and froze the mesh in bind pose.
        const SLOT_MISSING: usize = usize::MAX;
        let max_hi = skin
            .matrix
            .len()
            .max(
                hanim_bone
                    .slot_to_hanim_index
                    .iter()
                    .map(|i| *i as usize + 1)
                    .max()
                    .unwrap_or(0),
            )
            .max(256);
        let mut hanim_index_to_slot = vec![SLOT_MISSING; max_hi];
        for (slot, &hi) in hanim_bone.slot_to_hanim_index.iter().enumerate() {
            let hi = hi as usize;
            if hi < hanim_index_to_slot.len() {
                hanim_index_to_slot[hi] = slot;
            }
        }

        let mut remapped_indices: Vec<[u8; 4]> = Vec::with_capacity(skin.bone_indices.len());
        let mut remapped_weights: Vec<[f32; 4]> = Vec::with_capacity(skin.weights.len());
        let mut warned_missing = false;
        for (v, idxs) in skin.bone_indices.iter().enumerate() {
            let mut new_idx = [0u8; 4];
            let mut new_w = skin.weights[v];
            for k in 0..4 {
                let raw = idxs[k] as usize;
                let slot = hanim_index_to_slot
                    .get(raw)
                    .copied()
                    .unwrap_or(SLOT_MISSING);

                if slot == SLOT_MISSING {
                    if !warned_missing {
                        log::warn!(
                            "SkinPlugin: dropping per-vertex bone influence with HAnim index {} (no armature slot)",
                            raw
                        );
                        warned_missing = true;
                    }
                    new_idx[k] = 0;
                    new_w[k] = 0.0;
                } else {
                    debug_assert!(slot < 256, "armature has more than 256 bones");
                    new_idx[k] = slot as u8;
                }
            }
            remapped_indices.push(new_idx);
            remapped_weights.push(new_w);
        }

        SkinnedMeshInfo {
            pal5_source: pal5_skin_source.map(Rc::new),
            armature,
            keep_atomic: use_eft_bin_mesh,
            pal5_lighting: pal5_skin_lighting,
            #[cfg(all(feature = "pal4", any(vulkan, vita)))]
            pal4_lighting: (_pal4_skin_lighting
                && !texcoord_sets.is_empty()
                && geometry.flags.contains(fileformats::rwbs::FormatFlag::LIGHT))
                // Field actor setup enables material modulation at 0x666dfb.
                .then_some(fileformats::rwbs::FormatFlag(geometry.flags.0 | 0x45)),
            v_weights: remapped_weights,
            v_bone_indices: remapped_indices,
            bond_poses,
        }
    });

    let light = geometry
        .flags
        .contains(fileformats::rwbs::FormatFlag::LIGHT);
    let pal4_prop_prelight = pal4_ordinary_prop
        && light
        && geometry
            .flags
            .contains(fileformats::rwbs::FormatFlag::PRELIT)
        && !texcoord_sets.is_empty();
    #[cfg(all(feature = "pal4", any(vulkan, vita)))]
    let pal4_skin_prelight = skin_info
        .as_ref()
        .and_then(|skin| skin.pal4_lighting)
        .is_some_and(|flags| flags.contains(fileformats::rwbs::FormatFlag::PRELIT));
    #[cfg(not(all(feature = "pal4", any(vulkan, vita))))]
    let pal4_skin_prelight = false;
    let regular_prelight = pal5_material_rules && skin_info.is_none();
    let gloss = (cfg!(not(vita))
        && pal5_clump_pipeline
        && regular_prelight
        && dynamic_lighting
        && normals.is_some_and(|normals| normals.len() == vertices.len()))
    .then(|| pal5_rigid_gloss(geometry, atomic_matfx))
    .flatten()
    .filter(|gloss| {
        *gloss != Pal5RigidGloss::Baked
            || geometry
                .prelit
                .as_ref()
                .is_some_and(|colors| colors.len() == vertices.len())
    });
    let children_before = entity.children().len();
    let is_rigid = skin_info.is_none();
    let replaces_atomic =
        use_eft_bin_mesh && entity.get_component(IStaticMeshComponent::uuid()).is_some();
    #[cfg(all(feature = "pal4", any(vulkan, vita)))]
    let reflection_tangents = reflection.and_then(|reflection| {
        let Pal4Reflection::Bump(reflection) = reflection else {
            return None;
        };
        match fileformats::pal4::eff::rigid_bump_tangents(geometry) {
            Ok(Some(tangents)) => Some((reflection, tangents)),
            Ok(None) => {
                log::warn!("PAL4 bump vertex streams are missing for {path:?}");
                None
            }
            Err(error) => {
                log::warn!("PAL4 bump tangent preparation failed for {path:?}: {error:#}");
                None
            }
        }
    });
    #[cfg(not(all(feature = "pal4", any(vulkan, vita))))]
    let reflection_tangents: Option<(&pal4_reflection::Pal4BumpReflection, Vec<Vec3f>)> = None;
    let geometry_reflection = reflection_tangents.as_ref().map(|(bump, tangents)| {
        GeometryReflection::Bump(
            bump,
            tangents,
            geometry
                .flags
                .contains(fileformats::rwbs::FormatFlag::MODULATE_MATERIAL_COLOR),
        )
    });
    #[cfg(all(feature = "pal4", any(vulkan, vita)))]
    let geometry_reflection = geometry_reflection.or_else(|| match reflection? {
        Pal4Reflection::Environment(environment) => {
            if !normals.is_some_and(|normals| normals.len() == vertices.len()) {
                log::warn!("PAL4 environment normals are missing for {path:?}");
                return None;
            }
            Some(GeometryReflection::Environment(environment, geometry.flags))
        }
        Pal4Reflection::Bump(_) => None,
    });
    #[cfg(all(feature = "pal4", any(vulkan, vita)))]
    let environment_prelight = matches!(geometry_reflection, Some(GeometryReflection::Environment(_, flags))
        if flags.contains(fileformats::rwbs::FormatFlag::PRELIT));
    #[cfg(not(all(feature = "pal4", any(vulkan, vita))))]
    let environment_prelight = false;
    create_geometry_internal(
        entity.clone(),
        component_factory,
        vertices,
        normals,
        geometry.prelit.as_deref().and_then(|colors| {
            let regular_matfx = regular_prelight
                && materials
                    .iter()
                    .any(|material| material.matfx_type == Some(5));
            let unlit_prelight = !light && (normal_maps || regular_prelight);
            (texture_resolver.uses_swd_material_rules()
                || pal4_prop_prelight
                || environment_prelight
                || pal4_skin_prelight
                || (gloss != Some(Pal5RigidGloss::Lit)
                    && (unlit_prelight || (light && regular_matfx))))
                .then_some((colors, geometry.flags))
        }),
        triangles,
        &texcoord_sets,
        materials,
        skin_info,
        vfs,
        path,
        texture_resolver,
        bsp_material_mode,
        frame_prt,
        dynamic_lighting,
        normal_maps,
        fog_exempt,
        foliage_shadow,
        false,
        pal5_material_rules,
        gloss,
        geometry_reflection,
        (pal4_ordinary_prop && light).then_some(geometry.flags),
        face_draw,
        None,
    );
    let target = &geometry.morph_targets[0];
    let sphere = radiance::math::BoundingSphere {
        center: [
            target.bounding_sphere_x,
            target.bounding_sphere_y,
            target.bounding_sphere_z,
        ],
        radius: target.radius,
    };
    if is_rigid && let Some(component) = entity.get_component(IStaticMeshComponent::uuid()) {
        let mesh = component.inner::<StaticMeshComponent>();
        mesh.set_model_sphere(sphere);
        if let Some(prelight) = geometry.prelit.as_deref() {
            mesh.set_collision_prelight(prelight);
        }
        if use_eft_bin_mesh {
            entity
                .inner::<CoreEntity>()
                .set_deferred_atomic_ordinal(atomic_ordinal.filter(|_| !replaces_atomic));
        }
    }
    for child in entity.children().into_iter().skip(children_before) {
        if let Some(component) = child.get_component(ISkinnedMeshComponent::uuid()) {
            component
                .inner::<SkinnedMeshComponent>()
                .set_model_sphere(sphere);
            if use_eft_bin_mesh {
                child
                    .inner::<CoreEntity>()
                    .set_deferred_atomic_ordinal(atomic_ordinal);
            }
        }
    }
}

fn prt_flags(prt: Option<&str>) -> &str {
    prt.and_then(|tag| tag.strip_prefix('['))
        .and_then(|tag| tag.split_once(']'))
        .map_or("", |(flags, _)| flags)
}

fn dff_prt_flags(material: &Material) -> &str {
    prt_flags(material.prt.as_deref())
}

pub(crate) fn pal5_authored_atomic_flags(frame: &Frame, materials: &[Material]) -> (u32, u32) {
    userdata_entry_first_strings(frame.extensions())
        .flatten()
        .chain(
            materials
                .iter()
                .filter_map(|m| m.first_userdata_string.as_deref()),
        )
        .fold((0, 0), |(primary, secondary), tag| {
            let (a, b) = pal5_authored_tag_flags(tag);
            (primary | a, secondary | b)
        })
}

fn pal5_authored_tag_flags(tag: &str) -> (u32, u32) {
    let Some(tag) = tag.strip_prefix('[') else {
        return (0, 0);
    };
    let mut flags = 0;
    let mut secondary = 0;
    let mut bytes = tag.bytes().take_while(|b| !matches!(b, 0 | b']'));
    while let Some(tag) = bytes.next() {
        secondary |= match tag {
            b'k' | b'K' => 1,
            b'u' | b'U' => 2,
            b'm' | b'M' => 4,
            b'o' | b'O' => 8,
            b'q' | b'Q' => 0x10,
            b'r' | b'R' => 0x20,
            b'v' | b'V' => 0x40,
            b'y' | b'Y' => 0x80,
            b'Z' => 0x100,
            b'h' | b'H' => 0x200,
            b'<' => 0x400,
            b'>' => 0x800,
            b'?' => 0x1000,
            b'+' => 0x2000,
            b'=' => 0x4000,
            _ => 0,
        };
        flags |= match tag {
            b'@' => match bytes.next() {
                Some(slot @ b'1'..=b'9') => u32::from(slot - b'0'),
                Some(slot @ b'a'..=b'z') => u32::from(slot - b'a' + 10),
                _ => 0,
            },
            b'#' => 0x1000_0000,
            b'$' => 0x2000_0000,
            b'%' => 0x4000_0000,
            b'^' => 0x8000_0000,
            b'&' => 0x0800_0000,
            b'*' => 0x0400_0000,
            b'(' => 0x0200_0000,
            b')' => 0x0100_0000,
            b'z' => 0x0040_0000,
            b'i' | b'I' => 0x0020_0000,
            b'l' | b'L' => 0x0010_0000,
            b'~' => 0x0008_0000,
            b'p' | b'P' => 0x0004_0000,
            b'x' | b'X' => 0x0002_0000,
            b'j' | b'J' => 0x0001_0000,
            b'w' | b'W' => 0x0000_8000,
            b'f' | b'F' => 0x0000_4000,
            b'a' | b'A' => 0x0000_2000,
            b'b' | b'B' => 0x0000_1000,
            b'c' | b'C' => 0x0000_0800,
            b'n' | b'N' => 0x0000_0400,
            b'd' | b'D' => 0x0000_0200,
            b'e' | b'E' => 0x0000_0100,
            b'g' | b'G' => 0x0000_0080,
            b'q' | b'Q' | b'h' | b'H' => 0x8000_0000,
            b's' | b'S' => 0xe000_0000,
            b't' | b'T' => 0xd000_0000,
            _ => 0,
        };
    }
    (flags, secondary)
}

fn pal5_rigid_gloss(
    geometry: &fileformats::rwbs::geometry::Geometry,
    atomic_matfx: bool,
) -> Option<Pal5RigidGloss> {
    let first = geometry.materials.first()?;
    if matches!(first.matfx_type, Some(1 | 3)) {
        return None;
    }
    let mut force_lit = false;
    let mut other_pipeline = false;
    for mut tags in geometry.materials.iter().map(|m| dff_prt_flags(m).bytes()) {
        while let Some(tag) = tags.next() {
            match tag.to_ascii_uppercase() {
                b'@' if matches!(tags.next(), Some(b'1'..=b'9' | b'a'..=b'z')) => return None,
                b'^' | b'%' | b'~' | b'P' | b'W' | b'Q' | b'H' | b'A' | b'B' | b'C' => return None,
                b'U' => force_lit = true,
                b'Y' | b'E' | b'D' => other_pipeline = true,
                _ => {}
            }
        }
    }
    if force_lit {
        return Some(Pal5RigidGloss::Lit);
    }
    if atomic_matfx || other_pipeline {
        return None;
    }
    Some(
        if geometry
            .flags
            .contains(fileformats::rwbs::FormatFlag::LIGHT)
        {
            Pal5RigidGloss::Lit
        } else {
            Pal5RigidGloss::Baked
        },
    )
}

#[derive(Default, Clone, Copy)]
struct Pal5AtomicState {
    two_sided: bool,
    split_plain_alpha: bool,
    alpha_test: bool,
    no_depth_write: bool,
    additive: bool,
    use_first_material_ambient: bool,
    no_fog: bool,
    bump_a: bool,
    bump_b: bool,
}

fn pal5_atomic_state(materials: &[Material]) -> Pal5AtomicState {
    let mut state = Pal5AtomicState::default();
    for flags in materials.iter().map(dff_prt_flags) {
        state.include_flags(flags);
    }
    state
}

impl Pal5AtomicState {
    fn include_flags(&mut self, flags: &str) {
        let mut flags = flags.bytes();
        while let Some(flag) = flags.next() {
            match flag.to_ascii_uppercase() {
                b'@' => {
                    flags.next();
                }
                b'$' => self.two_sided = true,
                b'X' => self.split_plain_alpha = true,
                b'(' => self.alpha_test = true,
                b'*' => self.no_depth_write = true,
                b')' => self.additive = true,
                b'M' => self.use_first_material_ambient = true,
                b'N' => self.no_fog = true,
                b'A' => self.bump_a = true,
                b'B' => self.bump_b = true,
                _ => {}
            }
        }
    }

    fn skin_bump_program(self) -> &'static radiance::rendering::ProgramDesc {
        use crate::programs::{
            PAL5_SKIN_NORMAL_LIT_A_PROGRAM, PAL5_SKIN_NORMAL_LIT_B_PROGRAM,
            PAL5_SKIN_NORMAL_LIT_PROGRAM,
        };
        if self.bump_a {
            &PAL5_SKIN_NORMAL_LIT_A_PROGRAM
        } else if self.bump_b {
            &PAL5_SKIN_NORMAL_LIT_B_PROGRAM
        } else {
            &PAL5_SKIN_NORMAL_LIT_PROGRAM
        }
    }

    fn material_ambient(self, materials: &[Material]) -> Option<[f32; 3]> {
        if !self.use_first_material_ambient {
            return None;
        }
        let [r, g, b, _] = materials.first()?.color.to_le_bytes();
        Some([r, g, b].map(|channel| channel as f32 / 255.0))
    }

    #[cfg(not(vita))]
    fn apply_plain_skin(self, material: MaterialDef) -> MaterialDef {
        let casts_shadow = matches!(material.blend(), BlendMode::Opaque | BlendMode::AlphaTest);
        let mut params = *material.params();
        // Plain skin uses white vertex RGB; the authored RGB can still feed ambient.
        params.tint[..3].fill(1.0);
        let material = self.apply_single_pass(material.with_params(params));
        if self.split_plain_alpha {
            let mut params = *material.params();
            // Both native plain callbacks use inclusive comparisons at 250.
            params.two_pass_alpha_split = Some(250);
            params.casts_shadow |= casts_shadow;
            return material
                .with_cull(CullMode::None)
                .with_blend(BlendMode::AlphaBlend)
                .with_depth(radiance::rendering::DepthMode::TestOnlyLessEqual)
                .with_params(params);
        }
        material
    }

    fn apply_single_pass(self, mut material: MaterialDef) -> MaterialDef {
        use radiance::rendering::DepthMode;

        if self.two_sided || self.split_plain_alpha {
            material = material.with_cull(CullMode::None);
        }
        if self.alpha_test || self.no_depth_write {
            let mut params = *material.params();
            params.casts_shadow |=
                matches!(material.blend(), BlendMode::Opaque | BlendMode::AlphaTest);
            // At full atomic opacity, the 8-bit alpha test accepts >= 200.
            params.alpha_ref = if self.alpha_test { 199.5 / 255.0 } else { 0.0 };
            let blend = if material.blend() == BlendMode::Additive {
                BlendMode::Additive
            } else {
                BlendMode::AlphaBlend
            };
            material = material
                .with_blend(blend)
                .with_depth(if self.no_depth_write {
                    DepthMode::TestOnlyLessEqual
                } else {
                    DepthMode::TestWriteLessEqual
                })
                .with_params(params);
        }
        material
    }
}

pub(crate) fn create_geometry_internal(
    entity: ComRc<IEntity>,
    component_factory: &Rc<dyn ComponentFactory>,
    vertices: &[Vec3f],
    normals: Option<&Vec<Vec3f>>,
    prelit: Option<(&[u32], fileformats::rwbs::FormatFlag)>,
    triangles: &[Triangle],
    texcoord_sets: &[Vec<TexCoord>],
    materials: &[Material],
    skin_info: Option<SkinnedMeshInfo>,
    vfs: &MiniFs,
    path: &Path,
    texture_resolver: &dyn TextureResolver,
    bsp_material_mode: Option<BspMaterialMode>,
    frame_prt: Option<&str>,
    dynamic_lighting: bool,
    normal_maps: bool,
    fog_exempt: bool,
    foliage_shadow: Option<f32>,
    generated_foliage: bool,
    pal5_material_rules: bool,
    gloss: Option<Pal5RigidGloss>,
    reflection: Option<GeometryReflection<'_>>,
    _pal4_lit_prop_flags: Option<fileformats::rwbs::FormatFlag>,
    face_draw: Option<MaterialCapture<'_>>,
    draw_packets: Option<Vec<(u16, Vec<u32>)>>,
) {
    let bump = match reflection.as_ref() {
        Some(GeometryReflection::Bump(bump, tangents, modulate)) => {
            Some((*bump, *tangents, *modulate))
        }
        _ => None,
    };
    #[cfg(all(feature = "pal4", any(vulkan, vita)))]
    let environment = match reflection.as_ref() {
        Some(GeometryReflection::Environment(environment, flags)) => Some((*environment, *flags)),
        _ => None,
    };
    #[cfg(all(feature = "pal4", any(vulkan, vita)))]
    let environment_normals = environment.and_then(|_| normals).map(|normals| {
        normals
            .iter()
            .map(|normal| Vec3::new(normal.x, normal.y, normal.z))
            .collect::<Vec<_>>()
    });
    #[cfg(not(all(feature = "pal4", any(vulkan, vita))))]
    let environment_normals: Option<Vec<Vec3>> = None;
    let mut r_vertices = vec![];
    let prelit = prelit.filter(|(colors, _)| colors.len() == vertices.len());
    let lit_prelight =
        prelit.is_some_and(|(_, flags)| flags.contains(fileformats::rwbs::FormatFlag::LIGHT));
    let pal5_skin = skin_info.as_ref().is_some_and(|skin| skin.pal5_lighting);
    let prelit_gloss = gloss == Some(Pal5RigidGloss::Baked);
    let has_normals =
        (prelit.is_none() || lit_prelight || pal5_skin || prelit_gloss || bump.is_some())
            && (dynamic_lighting || pal5_skin || bump.is_some())
            && normals.map_or(false, |n| n.len() == vertices.len());
    // Both retail skin dispatchers select the atomic's bump path from material zero.
    let pal5_skin_bump = pal5_skin && materials.first().is_some_and(|m| m.matfx_type == Some(1));
    let pal5_rigid_bump = cfg!(not(vita))
        && normal_maps
        && pal5_material_rules
        && skin_info.is_none()
        && materials.first().is_some_and(|m| m.matfx_type == Some(1));
    let mut r_normals: Vec<Vec3> = vec![];
    for i in 0..vertices.len() {
        r_vertices.push(Vec3::new(vertices[i].x, vertices[i].y, vertices[i].z));
        if has_normals {
            let n = &normals.unwrap()[i];
            r_normals.push(Vec3::new(n.x, n.y, n.z));
        }
    }
    let r_normals: Option<&[Vec3]> = if has_normals { Some(&r_normals) } else { None };

    let mut r_texcoords: Vec<Vec<radiance::components::mesh::TexCoord>> = texcoord_sets
        .iter()
        .map(|t| {
            t.iter()
                .map(|t| radiance::components::mesh::TexCoord::new(t.u, t.v))
                .collect()
        })
        .collect();
    if (bsp_material_mode.is_some() || environment_normals.is_some()) && r_texcoords.is_empty() {
        r_texcoords.push(vec![
            radiance::components::mesh::TexCoord::new(0.0, 0.0);
            vertices.len()
        ]);
    }

    let atomic_state = pal5_material_rules.then(|| pal5_atomic_state(materials));
    let normal_program = if cfg!(not(vita)) && pal5_skin_bump {
        atomic_state.unwrap_or_default().skin_bump_program()
    } else {
        &crate::programs::PAL5_NORMAL_LIT_PROGRAM
    };
    let mut frame_state = Pal5AtomicState::default();
    let rigid_state = atomic_state
        .filter(|_| skin_info.is_none())
        .map(|mut state| {
            // Retail combines the material and frame flags on the atomic.
            frame_state.include_flags(prt_flags(frame_prt));
            state.two_sided |= frame_state.two_sided;
            state.alpha_test |= frame_state.alpha_test;
            state.use_first_material_ambient |= frame_state.use_first_material_ambient;
            state.no_fog |= frame_state.no_fog;
            state
        });
    let foliage_lighting = generated_foliage || legacy_foliage_lighting(frame_prt);
    let legacy_two_sided = generated_foliage
        || is_billboard_frame(frame_prt)
        || (rigid_state.is_none() && foliage_lighting);
    let baked_vertex_alpha =
        prelit_gloss && prelit.is_some_and(|(colors, _)| colors.iter().any(|c| c >> 24 != 255));
    let swd_material_rules = texture_resolver.uses_swd_material_rules();
    let swd_blend = swd_material_rules
        .then(|| swd_atomic_blend(materials, prelit.map(|(colors, _)| colors)))
        .flatten();
    #[cfg(not(vita))]
    let skin_ambient = atomic_state
        .filter(|_| pal5_skin)
        .and_then(|state| state.material_ambient(materials));
    #[cfg(not(vita))]
    let rigid_ambient = rigid_state
        .filter(|_| pal5_rigid_bump)
        .and_then(|state| state.material_ambient(materials));

    struct MaterialGroupedIndices {
        material: MaterialDef,
        indices: Vec<u32>,
    }

    let draw_packets = draw_packets.unwrap_or_else(|| {
        let mut packets: Vec<(u16, Vec<u32>)> = Vec::new();
        for t in triangles {
            let index = packets
                .iter()
                .position(|(material, _)| *material == t.material)
                .unwrap_or_else(|| {
                    packets.push((t.material, Vec::new()));
                    packets.len() - 1
                });
            packets[index].1.extend(t.index.map(u32::from));
        }
        packets
    });
    let material_to_indices: Vec<_> = draw_packets
        .into_iter()
        .map(|(material_id, indices)| {
            let md = {
                let material = &materials[usize::from(material_id)];
                // RenderWare DFF carries blend info implicitly: the
                // material's RGBA `color` alpha byte signals translucency
                // and the texture's own alpha channel separates
                // alpha-cutout (binary) from alpha-blended (graded). See
                // `detect_blend` below.
                let special_material = bump
                    .and_then(|(reflection, _, modulate)| reflection.material(material, modulate));
                #[cfg(all(feature = "pal4", any(vulkan, vita)))]
                let special_material = special_material.or_else(|| {
                    let (environment, flags) = environment?;
                    Some(environment.material(
                        material,
                        flags,
                        prelit.is_some(),
                        !texcoord_sets.is_empty(),
                    ))
                });
                #[cfg(all(feature = "pal4", any(vulkan, vita)))]
                let special_material = special_material.or_else(|| {
                    if material.matfx_type.is_some() {
                        return None;
                    }
                    let skin_flags = skin_info.as_ref().and_then(|skin| skin.pal4_lighting);
                    let (flags, skin) = if let Some(flags) = skin_flags {
                        if flags.contains(fileformats::rwbs::FormatFlag::PRELIT) && prelit.is_none()
                        {
                            log::warn!("PAL4 field skin has invalid prelight for {path:?}");
                            return None;
                        }
                        (flags, true)
                    } else if let Some(flags) = _pal4_lit_prop_flags {
                        if !cfg!(vita) || flags.contains(fileformats::rwbs::FormatFlag::PRELIT) {
                            prelit?;
                        } else if texcoord_sets.is_empty() {
                            return None;
                        }
                        (flags, false)
                    } else {
                        return None;
                    };
                    load_pal4_ordinary_lit_material(
                        material,
                        flags,
                        skin,
                        vfs,
                        path,
                        texture_resolver,
                    )
                });
                let swd_texture = material.texture.as_ref().filter(|_| swd_blend.is_some());
                let md = if let Some(texture) = swd_texture {
                    let diffuse = radiance::rendering::TextureStore::get_or_update_straight(
                        &dff_diffuse_key(texture),
                        || decode_dff_diffuse(texture, vfs, path, texture_resolver),
                    );
                    let [r, g, b, a] = material.color.to_le_bytes();
                    let modulate = prelit.is_some_and(|(_, flags)| {
                        flags.contains(fileformats::rwbs::FormatFlag::MODULATE_MATERIAL_COLOR)
                    });
                    let mut params = radiance::rendering::MaterialParams {
                        tint: [1.0, 1.0, 1.0, f32::from(a) / 255.0],
                        ..Default::default()
                    };
                    if modulate {
                        params.tint[..3].copy_from_slice(&[r, g, b].map(|v| f32::from(v) / 255.0));
                    }
                    params.ambient[2] = 1.0;
                    MaterialDef::builder(&crate::programs::PAL4_EFFECT_PROGRAM)
                        .debug_name(texture.name.clone())
                        .textures_with_samplers(
                            vec![diffuse],
                            vec![resolved_dff_sampler(texture, texture_resolver)],
                        )
                        .params(params)
                        .build()
                } else if let Some(md) = special_material {
                    md
                } else if let Some(mode) = bsp_material_mode {
                    load_pal4_bsp_material(
                        material,
                        mode,
                        texcoord_sets.len(),
                        vfs,
                        path,
                        texture_resolver,
                    )
                } else if let Some(texture) = material.texture.as_ref() {
                    let bump = if !pal5_skin || pal5_skin_bump {
                        material.bump_map.as_ref()
                    } else {
                        None
                    };
                    load_material_texture(
                        texture,
                        bump,
                        vfs,
                        path,
                        texture_resolver,
                        has_normals,
                        normal_maps && !pal5_skin && !pal5_rigid_bump && gloss.is_none(),
                        normal_program,
                    )
                } else {
                    log::debug!("no texture info for material {:?}", path);
                    radiance::rendering::SimpleMaterialDef::create2("missing", None)
                        .with_stage_zero_addressing(
                            radiance::rendering::StageZeroAddressing::Unbound,
                        )
                };

                #[cfg(not(vita))]
                let md = material
                    .texture
                    .as_ref()
                    // Matched skin draws use PAL5's skin shaders even with
                    // PRELIT set and LIGHT clear; other meshes keep baked colors.
                    .filter(|_| {
                        !swd_material_rules
                            && bsp_material_mode.is_none()
                            && prelit.is_some()
                            && !(pal5_skin && has_normals)
                            && (!lit_prelight
                                || material.matfx_type == Some(5)
                                || (pal5_material_rules
                                    && !dynamic_lighting
                                    && skin_info.is_some()))
                    })
                    .map(|texture| {
                        use radiance::rendering::TextureStore;
                        let texture_def =
                            TextureStore::get_or_update_straight(&texture.name, || {
                                decode_texture(vfs, path, &texture.name, texture_resolver)
                            });
                        let program: radiance::rendering::ProgramSpec =
                            if prelit_gloss && has_normals {
                                (&crate::programs::PAL5_PRELIT_GLOSS_PROGRAM).into()
                            } else if lit_prelight && has_normals {
                                (&crate::programs::PAL5_PRELIT_LIT_PROGRAM).into()
                            } else {
                                (&crate::programs::PAL4_EFFECT_PROGRAM).into()
                            };
                        let mut params = radiance::rendering::MaterialParams::default();
                        if program.key() == &crate::programs::PAL5_PRELIT_LIT_PROGRAM {
                            params.tint = material
                                .color
                                .to_le_bytes()
                                .map(|value| f32::from(value) / 255.);
                            let modulate = prelit.is_some_and(|(_, flags)| {
                                flags.contains(
                                    fileformats::rwbs::FormatFlag::MODULATE_MATERIAL_COLOR,
                                )
                            });
                            params.ambient = [
                                material.ambient,
                                material.diffuse,
                                f32::from(u8::from(modulate)),
                                0.,
                            ];
                        }
                        if program.key() == &crate::programs::PAL5_PRELIT_GLOSS_PROGRAM {
                            params.tint = material
                                .color
                                .to_le_bytes()
                                .map(|value| f32::from(value) / 255.);
                        }
                        MaterialDef::builder(program)
                            .textures_with_samplers(
                                vec![texture_def],
                                vec![resolved_dff_sampler(texture, texture_resolver)],
                            )
                            .blend(BlendMode::AlphaBlend)
                            .params(params)
                            .cull(CullMode::Back)
                            .build()
                    })
                    .unwrap_or(md);
                #[cfg(not(vita))]
                let md = material
                    .dual_uv_texture
                    .as_ref()
                    .filter(|_| {
                        // This shader implements the ONE/ONE additive profile,
                        // not arbitrary RenderWare dual-pass blending.
                        const RW_BLEND_ONE: u32 = 2;
                        bsp_material_mode.is_none()
                            && material.dual_uv_blend == Some([RW_BLEND_ONE; 2])
                            && has_normals
                            && texcoord_sets.len() >= 2
                    })
                    .and_then(|secondary| {
                        material.texture.as_ref().map(|primary| {
                            load_dual_uv_material(
                                primary,
                                secondary,
                                material.color,
                                vfs,
                                path,
                                texture_resolver,
                            )
                        })
                    })
                    .unwrap_or(md);
                let mut blend = if generated_foliage {
                    BlendMode::AlphaBlend
                } else {
                    detect_blend(material, &md)
                };
                #[cfg(all(feature = "pal4", any(vulkan, vita)))]
                if md.program() == &crate::programs::PAL4_ACTOR_LIT_PROGRAM
                    && prelit.is_some_and(|(colors, _)| colors.iter().any(|rgba| rgba >> 24 < 255))
                {
                    blend = BlendMode::AlphaBlend;
                }
                #[cfg(not(vita))]
                if (bsp_material_mode.is_none()
                    && md.program() == &crate::programs::PAL4_EFFECT_PROGRAM)
                    || md.program() == &crate::programs::PAL5_PRELIT_LIT_PROGRAM
                {
                    blend = BlendMode::AlphaBlend;
                } else if md.program() == &crate::programs::PAL5_PRELIT_GLOSS_PROGRAM
                    && (baked_vertex_alpha
                        || atomic_state.is_some_and(|state| state.no_depth_write))
                {
                    blend = BlendMode::AlphaBlend;
                } else if md.program() == &radiance::rendering::TEXTURED_DUAL_UV_PROGRAM {
                    blend = BlendMode::Additive;
                }
                let mut md = if let Some(swd_blend) = swd_blend.filter(|_| swd_texture.is_some()) {
                    blend = swd_blend;
                    md.with_blend(blend)
                        .with_depth(radiance::rendering::DepthMode::TestOnlyLessEqual)
                } else {
                    md.with_blend(blend)
                };
                if blend == BlendMode::AlphaTest
                    && md.program() == &crate::programs::PAL4_LIGHTMAP_PROGRAM
                {
                    // Field Dual inherits the RenderWare startup GREATER/0 test.
                    let mut params = *md.params();
                    params.alpha_ref = 0.0;
                    md = md.with_params(params);
                }
                if generated_foliage {
                    let mut params = *md.params();
                    // The retail test rounds alpha to 8 bits, then accepts >= 200.
                    params.alpha_ref = 199.5 / 255.0;
                    md = md
                        .with_depth(radiance::rendering::DepthMode::TestWriteLessEqual)
                        .with_params(params);
                }
                let skin_bump_program = crate::programs::is_pal5_skin_normal_lit(md.program());
                if skin_bump_program || md.program() == &crate::programs::PAL5_NORMAL_LIT_PROGRAM {
                    let mut p = *md.params();
                    p.tint = [
                        (material.color & 0xff) as f32 / 255.0,
                        ((material.color >> 8) & 0xff) as f32 / 255.0,
                        ((material.color >> 16) & 0xff) as f32 / 255.0,
                        ((material.color >> 24) & 0xff) as f32 / 255.0,
                    ];
                    // Skin MatFX uses the authored ambient coefficient for the
                    // specular exponent, not as a multiplier on scene ambient.
                    let (spec_scale, shininess) = if pal5_skin {
                        (
                            material.specular * 10.0,
                            (1.0 - material.ambient.min(0.99)) * 100.0,
                        )
                    } else if material.specular > 0.0 {
                        ((material.specular * 2.0).clamp(0.15, 0.7), 32.0)
                    } else {
                        (0.7, 32.0)
                    };
                    p.ambient = [1.0, 1.0, spec_scale, shininess];
                    #[cfg(not(vita))]
                    if skin_bump_program {
                        p.ambient_override = skin_ambient;
                    } else if pal5_rigid_bump && material.bump_map.is_some() {
                        // Keep the existing shadowed response in z/w. The unshadowed
                        // MatFX callback uploads a different pair from the same material.
                        p.ambient[0] = (material.specular * 10.0).max(0.1);
                        p.ambient[1] = ((1.0 - material.ambient.min(0.99)) * 100.0).min(32.0);
                        p.ambient_override = rigid_ambient;
                        md = md.with_program(&crate::programs::PAL5_RIGID_NORMAL_LIT_PROGRAM);
                    }
                    md = md.with_params(p);
                }
                #[cfg(not(vita))]
                if md.program() == &radiance::rendering::TEXTURED_DYNAMIC_LIT_PROGRAM
                    && material.texture.is_some()
                    && material.dual_uv_texture.is_none()
                {
                    let program = if gloss == Some(Pal5RigidGloss::Lit) {
                        Some(&crate::programs::STATIC_VERTEX_GLOSS_PROGRAM)
                    } else if pal5_skin {
                        Some(&crate::programs::PAL5_SKIN_LIT_PROGRAM)
                    } else {
                        None
                    };
                    if let Some(program) = program {
                        let mut params = *md.params();
                        params.tint = std::array::from_fn(|i| {
                            ((material.color >> (i * 8)) & 0xff) as f32 / 255.0
                        });
                        if program.key() == &crate::programs::PAL5_SKIN_LIT_PROGRAM {
                            params.ambient_override = skin_ambient;
                        } else if blend == BlendMode::Opaque {
                            md = md.with_depth(radiance::rendering::DepthMode::TestWriteLessEqual);
                        }
                        md = md.with_program(program).with_params(params);
                    }
                }
                #[cfg(not(vita))]
                {
                    let blended_caster = !prelit_gloss
                        && blend == BlendMode::AlphaBlend
                        && (foliage_shadow.is_some() || dynamic_lighting);
                    // The skin caster samples raw diffuse alpha, not main-pass coverage.
                    let skin_shadow_alpha = skin_bump_program
                        || md.program() == &crate::programs::PAL5_SKIN_LIT_PROGRAM;
                    let shadow_alpha_ref = (if skin_shadow_alpha {
                        Some(0.4)
                    } else {
                        foliage_shadow
                    })
                    .filter(|_| matches!(blend, BlendMode::AlphaTest | BlendMode::AlphaBlend));
                    if blended_caster || shadow_alpha_ref.is_some() {
                        let mut p = *md.params();
                        p.casts_shadow = blended_caster;
                        if let Some(alpha_ref) = shadow_alpha_ref {
                            p.shadow_alpha_ref = alpha_ref;
                        }
                        md = md.with_params(p);
                    }
                }
                if matches!(blend, BlendMode::AlphaTest | BlendMode::AlphaBlend) {
                    if legacy_two_sided || rigid_state.is_some_and(|state| state.two_sided) {
                        md = md.with_cull(CullMode::None);
                    }
                    if foliage_lighting
                        && dynamic_lighting
                        && md.program() == &radiance::rendering::TEXTURED_DYNAMIC_LIT_PROGRAM
                    {
                        let mut p = *md.params();
                        p.ambient_floor = 1.0;
                        md = md.with_params(p);
                    }
                }
                if let Some(name) = material.userdata_name.as_deref() {
                    md = md.with_debug_name(name);
                }
                if skin_info.is_some() {
                    if let Some(state) = atomic_state {
                        #[cfg(not(vita))]
                        if !pal5_skin_bump
                            && md.program() == &crate::programs::PAL5_SKIN_LIT_PROGRAM
                        {
                            md = state.apply_plain_skin(md);
                        } else {
                            md = state.apply_single_pass(md);
                        }
                        #[cfg(vita)]
                        {
                            md = state.apply_single_pass(md);
                        }
                    }
                } else if let Some(state) =
                    rigid_state.filter(|_| prelit.is_some() || gloss.is_some())
                {
                    #[cfg(not(vita))]
                    let colored_effect = md.program() == &crate::programs::PAL4_EFFECT_PROGRAM
                        || md.program() == &crate::programs::PAL5_PRELIT_GLOSS_PROGRAM
                        || md.program() == &crate::programs::PAL5_PRELIT_LIT_PROGRAM;
                    #[cfg(vita)]
                    let colored_effect = false;
                    if colored_effect && state.additive {
                        md = md.with_blend(BlendMode::Additive);
                    }
                    if (colored_effect || gloss == Some(Pal5RigidGloss::Lit)) && state.two_sided {
                        md = md.with_cull(CullMode::None);
                    }
                    if (colored_effect || gloss == Some(Pal5RigidGloss::Lit))
                        && state.no_depth_write
                    {
                        md = md.with_depth(radiance::rendering::DepthMode::TestOnlyLessEqual);
                    }
                    // Retail blended rigid callbacks disable fog only when `prt` sets `n`/`N` (`0x400`).
                    if colored_effect && state.no_fog {
                        let mut p = *md.params();
                        p.fog_exempt = true;
                        md = md.with_params(p);
                    }
                    #[cfg(not(vita))]
                    if state.alpha_test {
                        use radiance::rendering::DepthMode;
                        if md.program() == &crate::programs::STATIC_VERTEX_GLOSS_PROGRAM
                            && !state.no_depth_write
                            && !frame_state.no_depth_write
                        {
                            let mut params = *md.params();
                            if params.shadow_alpha_ref == 0.0 {
                                params.shadow_alpha_ref = params.alpha_ref.max(0.33);
                            }
                            // AlphaTest already blends surviving fragments and
                            // keeps the cutout eligible for reflection.
                            let blend = if md.blend() == BlendMode::AlphaBlend {
                                BlendMode::AlphaBlend
                            } else {
                                BlendMode::AlphaTest
                            };
                            params.alpha_ref = 199.5 / 255.0;
                            md = md
                                .with_blend(blend)
                                .with_depth(DepthMode::TestWriteLessEqual)
                                .with_params(params);
                        } else if md.program() == &crate::programs::PAL5_PRELIT_GLOSS_PROGRAM {
                            let mut params = *md.params();
                            params.alpha_ref = 49.5 / 255.0;
                            md = md.with_params(params);
                        }
                    }
                }
                if let Some(name) = &material.uv_anim_name {
                    md = md.with_uv_animation_binding(name.clone());
                }

                // Stamp per-material fog exemption (skybox etc.). Preserves
                // every other param already set on the MaterialDef (lightmap
                // tint/intensity, blend-derived alpha_ref, …).
                if fog_exempt {
                    let mut p = *md.params();
                    p.fog_exempt = true;
                    // Fog-exempt models (skybox domes, menu previews, world
                    // effects) must never cast directional shadows onto the
                    // scene.
                    p.casts_shadow = false;
                    md = md.with_params(p);
                }

                #[cfg(all(feature = "pal4", any(vulkan, vita)))]
                if md.program() == &crate::programs::PAL4_ENVIRONMENT_PROGRAM {
                    md = pal4_reflection::Pal4Environment::finish_material(md);
                }
                #[cfg(all(feature = "pal4", vulkan))]
                if let Some(flags) = _pal4_lit_prop_flags
                    && material.matfx_type.is_none()
                    && material.texture.is_some()
                    && md.program() == &radiance::rendering::TEXTURED_NO_LIGHT_PROGRAM
                {
                    let mut params = *md.params();
                    if !flags.contains(fileformats::rwbs::FormatFlag::PRELIT)
                        && !texcoord_sets.is_empty()
                    {
                        params.ambient[0] = material.ambient;
                        if flags.contains(fileformats::rwbs::FormatFlag::MODULATE_MATERIAL_COLOR) {
                            let [red, green, blue, _] = material.color.to_le_bytes();
                            params.tint[..3].copy_from_slice(
                                &[red, green, blue].map(|value| f32::from(value) / 255.),
                            );
                        }
                        md = md.with_program(&crate::programs::PAL4_PROP_AMBIENT_PROGRAM);
                    }
                    params.shared_clip_depth_write = true;
                    md = md.with_params(params);
                }

                md
            };
            (
                material_id,
                MaterialGroupedIndices {
                    material: md,
                    indices,
                },
            )
        })
        .collect();

    let mut shared_tangents = None;
    let face_slot = face_draw.and_then(|(material, _)| {
        material_to_indices
            .iter()
            .position(|(index, batch)| *index == material && !batch.material.textures().is_empty())
    });
    let section_materials = skin_info
        .as_ref()
        .and_then(|skin| skin.pal5_source.as_ref())
        .filter(|_| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.eq_ignore_ascii_case("EXW_BTHM_chuan03.dff"))
                && std::env::var_os("YAOBOW_PAL5Q_HARBOR_HULL_IMMEDIATE_PROBE")
                    .is_some_and(|v| v == "1")
        })
        .map(|_| {
            material_to_indices
                .iter()
                .map(|&(material, _)| material)
                .collect::<Vec<_>>()
        });
    let r_geometries: Vec<_> = material_to_indices
        .into_iter()
        .map(|(_, v)| {
            // Per-material vertex layout: a material's shader expects a
            // specific subset of vertex components, and the buffer
            // stride is derived from the texcoord-set count passed to
            // `Geometry::new`. PAL4 BSP sectors carry both UV sets, so
            // the same `r_texcoords` would otherwise force a
            // 2-UV-set stride on every material — including those whose
            // shader (`TexturedNoLight`) only declares one UV input,
            // shifting every vertex attribute and rendering the mesh
            // as garbage. Slice down to the leading UV set for any
            // material whose shader doesn't declare `TEXCOORD2`, and
            // duplicate UV0 into UV1 in the reverse pathological case
            // (lightmap material on a sector that ships only one UV
            // set) so the GPU still reads a well-formed stride.
            let mut needs_second_uv =
                v.material.program() == &radiance::rendering::TEXTURED_LIGHTMAP_PROGRAM
                    || v.material.program() == &crate::programs::PAL4_LIGHTMAP_PROGRAM;
            #[cfg(not(vita))]
            {
                needs_second_uv |=
                    v.material.program() == &radiance::rendering::TEXTURED_DUAL_UV_PROGRAM;
            }
            let duplicated;
            let geom_texcoords: &[Vec<radiance::components::mesh::TexCoord>] = if needs_second_uv {
                if r_texcoords.len() >= 2 {
                    &r_texcoords[..2]
                } else {
                    log::warn!(
                        "[ltmap] lightmap material with only {} UV set(s) for {:?}; duplicating UV0 → UV1 (lightmap will sample diffuse atlas coords and likely look wrong)",
                        r_texcoords.len(),
                        path,
                    );
                    duplicated = [r_texcoords[0].clone(), r_texcoords[0].clone()];
                    &duplicated
                }
            } else {
                &r_texcoords[..r_texcoords.len().min(1)]
            };
            let pal4_bump = v.material.program() == &crate::programs::PAL4_BUMP_REFLECTION_PROGRAM;
            let normal_mapped = pal4_bump
                || v.material.program() == &crate::programs::PAL5_NORMAL_LIT_PROGRAM;
            #[cfg(not(vita))]
            let normal_mapped = normal_mapped
                || crate::programs::is_pal5_skin_normal_lit(v.material.program())
                || v.material.program() == &crate::programs::PAL5_RIGID_NORMAL_LIT_PROGRAM;
            let colored = v.material.program() == &crate::programs::PAL4_EFFECT_PROGRAM
                || v.material.program() == &crate::programs::PAL4_LIGHTMAP_PROGRAM;
            #[cfg(all(feature = "pal4", any(vulkan, vita)))]
            let colored = colored || v.material.program() == &crate::programs::PAL4_PROP_PRELIT_PROGRAM
                || v.material.program() == &crate::programs::PAL4_ACTOR_LIT_PROGRAM;
            #[cfg(all(feature = "pal4", any(vulkan, vita)))]
            let pal4_environment = v.material.program() == &crate::programs::PAL4_ENVIRONMENT_PROGRAM;
            #[cfg(not(all(feature = "pal4", any(vulkan, vita))))]
            let pal4_environment = false;
            #[cfg(not(vita))]
            let colored = colored
                || v.material.program() == &crate::programs::PAL5_PRELIT_LIT_PROGRAM
                || v.material.program() == &crate::programs::PAL5_PRELIT_GLOSS_PROGRAM;
            if colored || pal4_environment {
                let colors = prelit.map_or_else(
                    || vec![u32::MAX; r_vertices.len()],
                    |(colors, _)| {
                    colors.iter().map(|rgba| {
                        let [r, g, b, a] = rgba.to_le_bytes();
                        u32::from_be_bytes([a, r, g, b])
                    }).collect()
                    },
                );
                radiance::components::mesh::Geometry::new_with_colors(
                    &r_vertices,
                    if pal4_environment {
                        environment_normals.as_deref()
                    } else if lit_prelight || prelit_gloss {
                        r_normals
                    } else {
                        None
                    },
                    &colors,
                    geom_texcoords,
                    v.indices,
                    v.material,
                )
            } else if normal_mapped {
                let tangents = shared_tangents.get_or_insert_with(|| {
                    if let Some((_, tangents, _)) = bump {
                        tangents.iter().map(|v| Vec3::new(v.x, v.y, v.z)).collect()
                    } else {
                        generate_tangents(
                        &r_vertices,
                        r_normals.expect("normal-mapped DFF requires normals"),
                        &r_texcoords[0],
                        triangles,
                        )
                    }
                });
                radiance::components::mesh::Geometry::new_with_tangents(
                    &r_vertices,
                    r_normals,
                    Some(tangents),
                    geom_texcoords,
                    v.indices,
                    v.material,
                )
            } else {
                radiance::components::mesh::Geometry::new(
                    &r_vertices,
                    r_normals,
                    geom_texcoords,
                    v.indices,
                    v.material,
                )
            }
        })
        .collect();

    let bind_draw = |component: &ComRc<IComponent>, index, material: &MaterialDef, skinned| {
        if let Some((_, draw)) = face_draw {
            draw.set(Some(DffMaterialDraw {
                component: component.clone(),
                index,
                material: material.clone(),
                skinned,
            }));
        }
    };
    match skin_info {
        None => {
            let mesh_component =
                StaticMeshComponent::new(entity.clone(), r_geometries, component_factory.clone());
            let component = ComRc::<IComponent>::from_object(mesh_component);
            if let Some(index) = face_slot {
                let geometries = component.inner::<StaticMeshComponent>().get_geometries();
                bind_draw(&component, index, &geometries[index].material, false);
            }
            entity.add_component(IStaticMeshComponent::uuid(), component);
        }

        Some(skin_info) => {
            let bone_id: Vec<[usize; 4]> = skin_info
                .v_bone_indices
                .iter()
                .map(|id| {
                    [
                        id[0] as usize,
                        id[1] as usize,
                        id[2] as usize,
                        id[3] as usize,
                    ]
                })
                .collect();

            let attach_mesh =
                |mut geometries: Vec<_>, face_slot: Option<usize>, material: Option<u16>| {
                    let child = CoreEntity::create(format!("{}_geom", entity.name()), true);
                    if let Some(source) = &skin_info.pal5_source {
                        let core = child.inner::<CoreEntity>();
                        core.set_user_data(Some(source.clone()));
                        if let Some(material) = material {
                            core.set_user_data(Some(Rc::new(Pal5SkinSectionSource(material))));
                        }
                    }
                    let (indices, weights) = if skin_info.keep_atomic {
                        (bone_id.clone(), skin_info.v_weights.clone())
                    } else {
                        compact_skin_geometry(&mut geometries[0], &bone_id, &skin_info.v_weights)
                    };

                    let mesh_component = SkinnedMeshComponent::new_atomic(
                        child.clone(),
                        component_factory.clone(),
                        geometries,
                        skin_info.armature.clone(),
                        indices,
                        weights,
                        skin_info.bond_poses.clone(),
                    )
                    .with_first_joint_shadows(skin_info.pal5_lighting)
                    .with_draw_gated_skinning(skin_info.pal5_lighting);

                    let component = ComRc::<IComponent>::from_object(mesh_component);
                    if let Some(index) = face_slot {
                        let geometries = component.inner::<SkinnedMeshComponent>().get_geometries();
                        bind_draw(&component, index, &geometries[index].material, true);
                    }
                    child.add_component(ISkinnedMeshComponent::uuid(), component);

                    entity.attach(child);
                };
            if skin_info.keep_atomic {
                if !r_geometries.is_empty() {
                    attach_mesh(r_geometries, face_slot, None);
                }
            } else {
                for (index, geometry) in r_geometries.into_iter().enumerate() {
                    attach_mesh(
                        vec![geometry],
                        (face_slot == Some(index)).then_some(0),
                        section_materials.as_ref().map(|materials| materials[index]),
                    );
                }
            }
        }
    }
}

fn compact_skin_geometry(
    geometry: &mut radiance::components::mesh::Geometry,
    bone_ids: &[[usize; 4]],
    weights: &[[f32; 4]],
) -> (Vec<[usize; 4]>, Vec<[f32; 4]>) {
    let vertices = &geometry.vertices;
    let mut remap = vec![u32::MAX; vertices.count()];
    let mut referenced = Vec::new();
    for &source in &geometry.indices {
        let slot = &mut remap[source as usize];
        if *slot == u32::MAX {
            *slot = referenced.len() as u32;
            referenced.push(source as usize);
        }
    }
    if referenced.len() == vertices.count() {
        return (bone_ids.to_vec(), weights.to_vec());
    }

    // Each material previously skinned the whole atomic, including vertices
    // referenced only by other materials. Keep each vertex's complete layout.
    let stride = vertices.layout().size();
    let data = vertices.data();
    let mut compact = Vec::with_capacity(referenced.len() * stride);
    for &index in &referenced {
        compact.extend_from_slice(&data[index * stride..(index + 1) * stride]);
    }
    geometry.vertices =
        radiance::rendering::VertexBuffer::new_with_data_blob(vertices.components(), compact);
    for index in &mut geometry.indices {
        *index = remap[*index as usize];
    }
    (
        referenced.iter().map(|&index| bone_ids[index]).collect(),
        referenced.iter().map(|&index| weights[index]).collect(),
    )
}

fn generate_tangents(
    vertices: &[Vec3],
    normals: &[Vec3],
    texcoords: &[radiance::components::mesh::TexCoord],
    triangles: &[Triangle],
) -> Vec<Vec3> {
    let mut tangents = vec![Vec3::new(0.0, 0.0, 0.0); vertices.len()];
    for triangle in triangles {
        let i0 = triangle.index[0] as usize;
        let i1 = triangle.index[1] as usize;
        let i2 = triangle.index[2] as usize;
        let edge1 = Vec3::sub(&vertices[i1], &vertices[i0]);
        let edge2 = Vec3::sub(&vertices[i2], &vertices[i0]);
        let du1 = texcoords[i1].u - texcoords[i0].u;
        let dv1 = texcoords[i1].v - texcoords[i0].v;
        let du2 = texcoords[i2].u - texcoords[i0].u;
        let dv2 = texcoords[i2].v - texcoords[i0].v;
        let determinant = du1 * dv2 - du2 * dv1;
        if determinant.abs() <= 1.0e-10 {
            continue;
        }
        let tangent = Vec3::scalar_mul(
            1.0 / determinant,
            &Vec3::new(
                dv2 * edge1.x - dv1 * edge2.x,
                dv2 * edge1.y - dv1 * edge2.y,
                dv2 * edge1.z - dv1 * edge2.z,
            ),
        );
        for index in [i0, i1, i2] {
            tangents[index] = Vec3::add(&tangents[index], &tangent);
        }
    }

    tangents
        .into_iter()
        .zip(normals)
        .map(|(tangent, normal)| {
            let tangent = Vec3::sub(
                &tangent,
                &Vec3::scalar_mul(Vec3::dot(normal, &tangent), normal),
            );
            let length = Vec3::dot(&tangent, &tangent).sqrt();
            if length > 1.0e-6 {
                Vec3::scalar_mul(1.0 / length, &tangent)
            } else {
                let reference = if normal.y.abs() < 0.9 {
                    Vec3::new(0.0, 1.0, 0.0)
                } else {
                    Vec3::new(1.0, 0.0, 0.0)
                };
                let fallback = Vec3::sub(
                    &reference,
                    &Vec3::scalar_mul(Vec3::dot(normal, &reference), normal),
                );
                Vec3::scalar_mul(1.0 / Vec3::dot(&fallback, &fallback).sqrt(), &fallback)
            }
        })
        .collect()
}

pub fn frame_transform(frame: &Frame) -> Mat44 {
    let mut mat = Mat44::new_identity();
    mat.floats_mut()[0][0] = frame.right.x;
    mat.floats_mut()[1][0] = frame.right.y;
    mat.floats_mut()[2][0] = frame.right.z;
    mat.floats_mut()[0][1] = frame.up.x;
    mat.floats_mut()[1][1] = frame.up.y;
    mat.floats_mut()[2][1] = frame.up.z;
    mat.floats_mut()[0][2] = frame.at.x;
    mat.floats_mut()[1][2] = frame.at.y;
    mat.floats_mut()[2][2] = frame.at.z;
    mat.floats_mut()[0][3] = frame.pos.x;
    mat.floats_mut()[1][3] = frame.pos.y;
    mat.floats_mut()[2][3] = frame.pos.z;

    mat
}

/// Cached on the actor's model root, not on its individual render meshes.
#[cfg(feature = "pal5-runtime")]
pub struct Pal5ActorAdmissionSphere(pub radiance::math::BoundingSphere);

#[cfg(feature = "pal5-runtime")]
pub(crate) fn pal5_actor_admission_sphere(chunk: &Clump) -> Option<Pal5ActorAdmissionSphere> {
    let mut min = [65535.0_f32; 3];
    let mut max = [-65535.0_f32; 3];
    for atomic in &chunk.atomics {
        let geometry = chunk.geometries.get(atomic.geometry as usize)?;
        let vertices = geometry.morph_targets.first()?.vertices.as_deref()?;
        if vertices.len() > u16::MAX as usize {
            return None;
        }

        let mut frame_index = atomic.frame as usize;
        let mut ltm = Mat44::new_identity();
        for depth in 0.. {
            if depth == chunk.frames.len() {
                return None;
            }
            let frame = chunk.frames.get(frame_index)?;
            ltm = Mat44::multiplied(&frame_transform(frame), &ltm);
            match frame_attachment(frame.parent, frame_index) {
                FrameAttachment::ClumpRoot => break,
                FrameAttachment::Child(parent) => frame_index = parent,
                FrameAttachment::SelfParented => return None,
            }
        }

        // The retail clump callback starts at source vertex 1, before material splitting.
        for vertex in vertices.iter().skip(1) {
            for axis in 0..3 {
                let [x, y, z, offset] = ltm[axis];
                let value = x * vertex.x + y * vertex.y + z * vertex.z + offset;
                if !value.is_finite() {
                    return None;
                }
                min[axis] = min[axis].min(value);
                max[axis] = max[axis].max(value);
            }
        }
    }
    if (0..3).any(|axis| min[axis] > max[axis]) {
        return None;
    }
    let half = std::array::from_fn(|axis| (max[axis] - min[axis]) * 0.5);
    let center = std::array::from_fn(|axis| min[axis] + half[axis]);
    let radius = crate::openpal5::alpha_queue::rw_vector_length(half);
    (center.into_iter().all(f32::is_finite) && radius.is_finite()).then_some(
        Pal5ActorAdmissionSphere(radiance::math::BoundingSphere { center, radius }),
    )
}

/// Convert a RenderWare `RwMatrix` (as stored in `SkinPlugin.matrix`) into
/// an engine `Mat44`.
///
/// `RwMatrix` is a 4x4 block laid out as four rows of `right / up / at /
/// pos`, but only the first three floats of each row are meaningful: RW
/// reuses the 4th slot of the `right`, `up` and `at` rows as internal
/// scratch (matrix type/flags union) and never clears it. Shipped PAL4
/// actors bear this out — e.g. `PALActor/279` has half of those padding
/// slots filled with garbage as large as 35.0.
///
/// Our `Mat44` is column-vector/row-major, so those three padding floats
/// would land in the bottom row `[3][0..2]`. `Vec3::crossed_mat` derives
/// its perspective divisor from exactly that row, so leaking the padding
/// turns a rigid bind pose into a projective transform and blows the
/// skinned mesh apart. Always write an affine bottom row of `(0,0,0,1)`.
fn create_mat44_from_matrix44f(m: &Matrix44f) -> Mat44 {
    let mut mat = Mat44::new_identity();
    mat.floats_mut()[0][0] = m.0[0];
    mat.floats_mut()[1][0] = m.0[1];
    mat.floats_mut()[2][0] = m.0[2];
    mat.floats_mut()[0][1] = m.0[4];
    mat.floats_mut()[1][1] = m.0[5];
    mat.floats_mut()[2][1] = m.0[6];
    mat.floats_mut()[0][2] = m.0[8];
    mat.floats_mut()[1][2] = m.0[9];
    mat.floats_mut()[2][2] = m.0[10];
    mat.floats_mut()[0][3] = m.0[12];
    mat.floats_mut()[1][3] = m.0[13];
    mat.floats_mut()[2][3] = m.0[14];

    // Bottom row stays (0, 0, 0, 1) from `new_identity()` — see the doc
    // comment: `m.0[3]`, `m.0[7]`, `m.0[11]` and `m.0[15]` are RW padding,
    // not matrix coefficients.
    mat
}

/// Map a RenderWare DFF material to a `BlendMode`. RW stores translucency
/// in two places: the material's RGBA `color` (alpha byte = "global"
/// material transparency) and the texture's own alpha channel.
///
/// - `mat_alpha < 255` → translucent material → `AlphaBlend`.
/// - texture is `AlphaKind::Blend` (truly graded alpha across many
///   pixels) → `AlphaBlend`.
/// - texture is `AlphaKind::Cutout` (mostly binary alpha) → `AlphaTest`.
///   The `AlphaTest` pipeline keeps depth-write on (so cutout meshes
///   stay in the cutout bucket and continue to occlude later transparent
///   draws against them) but uses premultiplied alpha-blend factors plus
///   a near-zero discard threshold, so bilinear-filtered edges still
///   look soft. Routing these to `AlphaBlend` would silently move
///   mostly-opaque atlases into the depth-write-off bucket and cause the
///   "see through the table" symptom: alpha-0 atlas texels stop
///   discarding and instead leave the destination unchanged.
/// - everything else → `Opaque`.
fn detect_blend(material: &Material, md: &MaterialDef) -> BlendMode {
    let translucent = if md.program() == &crate::programs::PAL4_BUMP_REFLECTION_PROGRAM {
        md.params().tint[3] < 1.0
    } else {
        material.color >> 24 < 255
    };
    let textures = md.textures();
    let alpha_textures = if md.program() == &crate::programs::PAL4_LIGHTMAP_PROGRAM {
        textures
    } else {
        &textures[..textures.len().min(1)]
    };
    let has_alpha = |kind| {
        alpha_textures
            .iter()
            .any(|texture| texture.alpha_kind() == kind)
    };

    let blend = if translucent || has_alpha(AlphaKind::Blend) {
        BlendMode::AlphaBlend
    } else if has_alpha(AlphaKind::Cutout) {
        BlendMode::AlphaTest
    } else {
        BlendMode::Opaque
    };

    blend
}

/// Decode a DFF material's texture (and optional alpha mask) into a
/// `MaterialDef`.
///
/// RenderWare materials reference up to two textures: `name` (the diffuse
/// RGB) and an optional `mask_name`. The mask is rendered as the alpha
/// channel of the diffuse: where the mask is bright the pixel is opaque,
/// where it's dark the pixel is transparent. PAL4 (and other RW games)
/// ships many cutout / glass textures this way — the diffuse is plain
/// RGB with no alpha channel of its own, so without composing the mask
/// we'd classify the surface as `Opaque` and write its (often black)
/// transparent regions into the depth/color buffer, occluding everything
/// behind it.
///
/// Decode a DFF material's texture (and optional alpha mask) into a
/// `MaterialDef`.
///
/// RenderWare materials reference up to two textures: `name` (the diffuse
/// RGB) and an optional `mask_name`. The mask is rendered as the alpha
/// channel of the diffuse: where the mask is bright the pixel is opaque,
/// where it's dark the pixel is transparent. PAL4 (and other RW games)
/// ships many cutout / glass textures this way — the diffuse is plain
/// RGB with no alpha channel of its own, so without composing the mask
/// we'd classify the surface as `Opaque` and write its (often black)
/// transparent regions into the depth/color buffer, occluding everything
/// behind it.
///
/// Returns a material whose single texture is the composited RGBA image.
/// The composite is cached under `"<main>|<mask>"` so repeated materials
/// sharing the same pair don't re-decode. The texture's `filter_mode`
/// and `address_mode_u/v` (parsed in
/// `fileformats/src/rwbs/material.rs`) are mapped to a cross-backend
/// `SamplerDef` via [`rw_sampler_def`] and forwarded to the material,
/// so CLAMP / MIRROR / BORDER addressing and NEAREST filtering reach
/// the GPU sampler instead of being silently dropped.
enum NormalMapLookup {
    /// Already present in `TextureStore` — no VFS read or DDS decode needed.
    Cached,
    /// Newly resolved raw bytes from VFS; decode lazily on `TextureStore` miss.
    Bytes(Vec<u8>),
    /// Confirmed absent (or cached negative).
    Missing,
}

static MISSING_NORMAL_MAPS: std::sync::OnceLock<
    std::sync::RwLock<std::collections::HashSet<String>>,
> = std::sync::OnceLock::new();

fn try_resolve_normal_map(
    vfs: &MiniFs,
    model_path: &Path,
    normal_name: &str,
    texture_resolver: &dyn TextureResolver,
) -> NormalMapLookup {
    if radiance::rendering::TextureStore::contains_straight(normal_name) {
        return NormalMapLookup::Cached;
    }

    let neg_key = format!(
        "{}|{}",
        model_path.parent().and_then(|p| p.to_str()).unwrap_or(""),
        normal_name
    );
    let neg_cache = MISSING_NORMAL_MAPS.get_or_init(|| Default::default());
    if neg_cache.read().unwrap().contains(&neg_key) {
        return NormalMapLookup::Missing;
    }

    match texture_resolver.resolve_texture(vfs, model_path, normal_name) {
        Some(bytes) => NormalMapLookup::Bytes(bytes),
        None => {
            neg_cache.write().unwrap().insert(neg_key);
            NormalMapLookup::Missing
        }
    }
}

pub(crate) fn decode_texture_bytes(bytes: &[u8]) -> Option<image::RgbaImage> {
    image::load_from_memory(bytes)
        .or_else(|_| image::load_from_memory_with_format(bytes, image::ImageFormat::Tga))
        .ok()
        .map(|img| img.to_rgba8())
}

fn resolve_normal_map(
    diffuse: &fileformats::rwbs::material::Texture,
    explicit_bump: Option<&fileformats::rwbs::material::Texture>,
    allow_sidecar: bool,
    vfs: &MiniFs,
    model_path: &Path,
    texture_resolver: &dyn TextureResolver,
) -> Option<(String, NormalMapLookup, SamplerDef)> {
    if let Some(bump) = explicit_bump.filter(|t| !t.name.is_empty()) {
        match try_resolve_normal_map(vfs, model_path, &bump.name, texture_resolver) {
            NormalMapLookup::Missing => {}
            found => return Some((bump.name.clone(), found, rw_sampler_def(bump))),
        }
    }
    if !allow_sidecar {
        return None;
    }
    let fallback = format!("{}_N", diffuse.name);
    match try_resolve_normal_map(vfs, model_path, &fallback, texture_resolver) {
        NormalMapLookup::Missing => None,
        found => Some((fallback, found, rw_sampler_def(diffuse))),
    }
}

#[cfg(not(vita))]
fn load_dual_uv_material(
    primary: &fileformats::rwbs::material::Texture,
    secondary: &fileformats::rwbs::material::Texture,
    color: u32,
    vfs: &MiniFs,
    model_path: &Path,
    resolver: &dyn TextureResolver,
) -> MaterialDef {
    use radiance::rendering::{MaterialParams, TEXTURED_DUAL_UV_PROGRAM, TextureStore};
    let textures = [primary, secondary]
        .into_iter()
        .map(|texture| {
            TextureStore::get_or_update_straight(&texture.name, || {
                decode_texture(vfs, model_path, &texture.name, resolver)
            })
        })
        .collect();
    MaterialDef::builder(&TEXTURED_DUAL_UV_PROGRAM)
        .textures_with_samplers(
            textures,
            vec![
                resolved_dff_sampler(primary, resolver),
                rw_sampler_def(secondary),
            ],
        )
        .blend(BlendMode::Additive)
        .cull(CullMode::None)
        .params(MaterialParams {
            tint: std::array::from_fn(|i| ((color >> (i * 8)) & 0xff) as f32 / 255.0),
            ..Default::default()
        })
        .build()
}

fn swd_atomic_blend(materials: &[Material], colors: Option<&[u32]>) -> Option<BlendMode> {
    let mut tags = materials.iter().flat_map(|m| &m.userdata_strings);
    // Retail queues the atomic, not only the material containing the tag.
    if !tags.clone().any(|value| value.contains("#inv")) && tags.any(|value| value.contains("#add"))
    {
        Some(BlendMode::Additive)
    } else if colors.is_some_and(|colors| colors.iter().any(|rgba| rgba >> 24 != 255))
        || materials.iter().any(|material| material.color >> 24 != 255)
    {
        Some(BlendMode::AlphaBlend)
    } else {
        None
    }
}

fn dff_diffuse_key(texture: &fileformats::rwbs::material::Texture) -> String {
    if texture.mask_name.is_empty() {
        texture.name.clone()
    } else {
        format!("{}|{}", texture.name, texture.mask_name)
    }
}

fn decode_dff_diffuse(
    texture: &fileformats::rwbs::material::Texture,
    vfs: &MiniFs,
    path: &Path,
    resolver: &dyn TextureResolver,
) -> Option<image::RgbaImage> {
    let Some(mut image) = decode_texture(vfs, path, &texture.name, resolver) else {
        log::warn!(
            "Failed to resolve or decode texture {} for {path:?}",
            texture.name
        );
        return None;
    };
    if !texture.mask_name.is_empty() {
        if let Some(mask) = decode_texture(vfs, path, &texture.mask_name, resolver) {
            apply_mask_alpha(&mut image, &mask);
        } else {
            log::warn!(
                "Failed to resolve mask {} for {path:?}; using diffuse alpha as-is",
                texture.mask_name,
            );
        }
    }
    Some(image)
}

fn load_material_texture(
    texture: &fileformats::rwbs::material::Texture,
    explicit_bump: Option<&fileformats::rwbs::material::Texture>,
    vfs: &MiniFs,
    model_path: &Path,
    texture_resolver: &dyn TextureResolver,
    dynamic_lighting: bool,
    normal_maps: bool,
    normal_program: &'static radiance::rendering::ProgramDesc,
) -> MaterialDef {
    let sampler = resolved_dff_sampler(texture, texture_resolver);
    if texture_resolver.uses_pal4_dds_reader()
        && (!dynamic_lighting || (!normal_maps && explicit_bump.is_none()))
    {
        use radiance::rendering::{
            TEXTURED_DYNAMIC_LIT_PROGRAM, TEXTURED_NO_LIGHT_PROGRAM, TextureStore,
        };

        let request = format!(
            "pal4-dff:{}:{}|{}",
            model_path.display(),
            texture.name,
            texture.mask_name
        );
        let diffuse = load_pal4_texture(texture, request, vfs, model_path, texture_resolver, false)
            .unwrap_or_else(|| TextureStore::get_or_update("pal4-dff:missing", || None));
        let (program, name) = if dynamic_lighting {
            (&TEXTURED_DYNAMIC_LIT_PROGRAM, "lit_material")
        } else {
            (&TEXTURED_NO_LIGHT_PROGRAM, "simple_material")
        };
        return MaterialDef::builder(program)
            .debug_name(name)
            .textures_with_samplers(vec![diffuse], vec![sampler])
            .build();
    }
    if texture.mask_name.is_empty() {
        if dynamic_lighting {
            if let Some((normal_name, lookup, normal_sampler)) = resolve_normal_map(
                texture,
                explicit_bump,
                normal_maps,
                vfs,
                model_path,
                texture_resolver,
            ) {
                return match lookup {
                    NormalMapLookup::Cached => {
                        crate::programs::Pal5NormalLitMaterialDef::create_lazy_for_program(
                            normal_program,
                            &texture.name,
                            &normal_name,
                            || decode_texture(vfs, model_path, &texture.name, texture_resolver),
                            || decode_texture(vfs, model_path, &normal_name, texture_resolver),
                            [sampler, normal_sampler],
                        )
                    }
                    NormalMapLookup::Bytes(normal_bytes) => {
                        crate::programs::Pal5NormalLitMaterialDef::create_lazy_for_program(
                            normal_program,
                            &texture.name,
                            &normal_name,
                            || decode_texture(vfs, model_path, &texture.name, texture_resolver),
                            move || decode_texture_bytes(&normal_bytes),
                            [sampler, normal_sampler],
                        )
                    }
                    NormalMapLookup::Missing => unreachable!(),
                };
            }
        }
        let name = texture.name.clone();
        let load_image = || decode_dff_diffuse(texture, vfs, model_path, texture_resolver);
        return if dynamic_lighting {
            radiance::rendering::LitMaterialDef::create_lazy_with_sampler(
                &name, load_image, sampler,
            )
        } else {
            radiance::rendering::SimpleMaterialDef::create_lazy_with_sampler(
                &name, load_image, sampler,
            )
        };
    }

    let composite_name = dff_diffuse_key(texture);
    let build_composite = || decode_dff_diffuse(texture, vfs, model_path, texture_resolver);
    if dynamic_lighting {
        if let Some((normal_name, lookup, normal_sampler)) = resolve_normal_map(
            texture,
            explicit_bump,
            normal_maps,
            vfs,
            model_path,
            texture_resolver,
        ) {
            return match lookup {
                NormalMapLookup::Cached => {
                    crate::programs::Pal5NormalLitMaterialDef::create_lazy_for_program(
                        normal_program,
                        &composite_name,
                        &normal_name,
                        build_composite,
                        || decode_texture(vfs, model_path, &normal_name, texture_resolver),
                        [sampler, normal_sampler],
                    )
                }
                NormalMapLookup::Bytes(normal_bytes) => {
                    crate::programs::Pal5NormalLitMaterialDef::create_lazy_for_program(
                        normal_program,
                        &composite_name,
                        &normal_name,
                        build_composite,
                        move || decode_texture_bytes(&normal_bytes),
                        [sampler, normal_sampler],
                    )
                }
                NormalMapLookup::Missing => unreachable!(),
            };
        }
    }
    if dynamic_lighting {
        radiance::rendering::LitMaterialDef::create_lazy_with_sampler(
            &composite_name,
            build_composite,
            sampler,
        )
    } else {
        radiance::rendering::SimpleMaterialDef::create_lazy_with_sampler(
            &composite_name,
            build_composite,
            sampler,
        )
    }
}

/// Build a `TextureStore` cache key that is unique per BSP scene/block
/// for a PAL4 BSP-resident texture. PAL4 ships scene-local baked
/// atlases (lightmaps + diffuses) with intentionally generic names
/// (e.g. `Object01LightingMap`, `s01`); the process-wide
/// `TextureStore` LRU is keyed only on the bare name, so two scenes
/// that ship same-named atlases would silently share a single
/// `TextureDef`/GPU texture — UVs correct, atlas wrong. Namespacing
/// the key by the BSP's `model_path` (and a 2-letter slot tag so the
/// lightmap and diffuse can never alias one another) gives each scene
/// its own cache entry. Format:
///     pal4-bsp:<slot>:<model_path>:<bare_name>
/// The `<slot>` tag distinguishes the baked atlas from the diffuse.
fn pal4_bsp_texture_key(model_path: &Path, slot: &str, name: &str) -> String {
    format!("pal4-bsp:{}:{}:{}", slot, model_path.display(), name)
}

fn load_pal4_bsp_material(
    material: &Material,
    mode: BspMaterialMode,
    uv_sets: usize,
    vfs: &MiniFs,
    path: &Path,
    texture_resolver: &dyn TextureResolver,
) -> MaterialDef {
    if let BspMaterialMode::Lightmapped {
        saturation,
        brightness,
    } = mode
        && material.matfx_type == Some(4)
        && material.lightmap.is_some()
    {
        if uv_sets < 2 {
            log::warn!("PAL4 BSP lightmap material has no second UV set: {path:?}");
        } else if let Some(draw) = load_lightmap_material_pair(
            material,
            saturation,
            brightness,
            vfs,
            path,
            texture_resolver,
        ) {
            return draw;
        }
    }

    let texture = material.texture.as_ref();
    let sampler = texture.map_or_else(SamplerDef::default, rw_sampler_def);
    // The fixed-function fallback still supplies vertex diffuse with no texture bound.
    let diffuse = texture
        .and_then(|tex| load_pal4_bsp_texture(tex, "df", vfs, path, texture_resolver, true))
        .unwrap_or_else(|| {
            radiance::rendering::TextureStore::get_or_update("pal4-bsp:white", || {
                Some(image::RgbaImage::from_pixel(1, 1, image::Rgba([255; 4])))
            })
        });
    let program = &crate::programs::PAL4_EFFECT_PROGRAM;
    MaterialDef::builder(program)
        .debug_name("PAL4 BSP diffuse")
        .textures_with_samplers(vec![diffuse], vec![sampler])
        .build()
        .with_stage_zero_addressing(if texture.is_some() {
            radiance::rendering::StageZeroAddressing::Authored
        } else {
            radiance::rendering::StageZeroAddressing::Unbound
        })
}

fn load_pal4_bsp_texture(
    texture: &fileformats::rwbs::material::Texture,
    slot: &str,
    vfs: &MiniFs,
    path: &Path,
    resolver: &dyn TextureResolver,
    straight_alpha: bool,
) -> Option<std::sync::Arc<radiance::rendering::TextureDef>> {
    let names = if texture.mask_name.is_empty() {
        texture.name.clone()
    } else {
        format!("{}|{}", texture.name, texture.mask_name)
    };
    load_pal4_texture(
        texture,
        pal4_bsp_texture_key(path, slot, &names),
        vfs,
        path,
        resolver,
        straight_alpha,
    )
}

fn pal4_dds_has_only_base_level(bytes: &[u8]) -> bool {
    let Some(header) = bytes.get(..128) else {
        return false;
    };
    if &header[..4] != b"DDS " || header[4..8] != 124_u32.to_le_bytes() {
        return false;
    }
    let flags = u32::from_le_bytes(header[8..12].try_into().unwrap());
    let mip_count = u32::from_le_bytes(header[28..32].try_into().unwrap());
    flags & 0x20000 == 0 || mip_count == 1
}

fn load_pal4_texture(
    texture: &fileformats::rwbs::material::Texture,
    request: String,
    vfs: &MiniFs,
    path: &Path,
    resolver: &dyn TextureResolver,
    straight_alpha: bool,
) -> Option<std::sync::Arc<radiance::rendering::TextureDef>> {
    use radiance::rendering::{ResolvedTexture, TextureStore};
    let name = &texture.name;
    let mask_name = &texture.mask_name;
    TextureStore::get_or_try_resolve(&request, straight_alpha, || {
        let bytes = resolver
            .resolve_texture(vfs, path, name)
            .with_context(|| format!("resolving PAL4 texture {name} for {path:?}"))?;
        let mut image = decode_texture_bytes(&bytes)
            .with_context(|| format!("decoding PAL4 texture {name} for {path:?}"))?;
        if !mask_name.is_empty() {
            if let Some(mask) = decode_texture(vfs, path, mask_name, resolver) {
                apply_mask_alpha(&mut image, &mask);
            } else {
                log::warn!("Failed to resolve PAL4 mask {mask_name} for {path:?}");
            }
        }
        let name = if straight_alpha {
            request.clone()
        } else if mask_name.is_empty() {
            texture.name.clone()
        } else {
            format!("{}|{}", texture.name, mask_name)
        };
        Ok::<_, anyhow::Error>(if pal4_dds_has_only_base_level(&bytes) {
            ResolvedTexture::BaseLevel { name, image }
        } else {
            ResolvedTexture::Asset {
                name,
                image,
                cacheable: true,
            }
        })
    })
    .map_err(|error| log::warn!("{error:#}"))
    .ok()
}

#[cfg(feature = "pal4")]
pub(crate) fn load_pal4_actor_replacement_texture(
    vfs: &MiniFs,
    path: &Path,
    resolver: &dyn TextureResolver,
    name: &str,
    straight_alpha: bool,
) -> Option<Arc<TextureDef>> {
    let name = name.replace('\\', "/");
    if name.is_empty()
        || name.contains(':')
        || Path::new(&name)
            .components()
            .any(|component| !matches!(component, std::path::Component::Normal(_)))
    {
        log::debug!("PAL4 invalid actor replacement texture name {name:?} for {path:?}");
        return None;
    }
    let request = format!("pal4-actor-replacement:{}:{name}", path.display());
    let texture = fileformats::rwbs::material::Texture {
        name,
        ..Default::default()
    };
    load_pal4_texture(&texture, request, vfs, path, resolver, straight_alpha)
}

#[cfg(all(feature = "pal4", any(vulkan, vita)))]
fn load_pal4_ordinary_lit_material(
    material: &Material,
    flags: fileformats::rwbs::FormatFlag,
    skin: bool,
    vfs: &MiniFs,
    path: &Path,
    resolver: &dyn TextureResolver,
) -> Option<MaterialDef> {
    use crate::programs::{
        PAL4_ACTOR_LIT_PROGRAM, PAL4_PROP_AMBIENT_PROGRAM, PAL4_PROP_PRELIT_PROGRAM,
    };
    use fileformats::rwbs::FormatFlag;
    use radiance::rendering::{BlendAlphaPolicy, MaterialParams, TextureStore};
    let prelit = flags.contains(FormatFlag::PRELIT);
    let (program, mode) = if skin {
        (&PAL4_ACTOR_LIT_PROGRAM, if prelit { 2.0 } else { 1.0 })
    } else if prelit {
        (&PAL4_PROP_PRELIT_PROGRAM, 0.0)
    } else {
        (&PAL4_PROP_AMBIENT_PROGRAM, 0.0)
    };
    let straight = program.blend_alpha == BlendAlphaPolicy::StraightAlpha;
    let (name, diffuse, sampler) = match material.texture.as_ref() {
        Some(texture) => {
            let request = format!(
                "pal4-ordinary-lit:{}:{}|{}",
                path.display(),
                texture.name,
                texture.mask_name
            );
            (
                texture.name.as_str(),
                load_pal4_texture(texture, request, vfs, path, resolver, straight)?,
                resolved_dff_sampler(texture, resolver),
            )
        }
        None if skin => (
            "PAL4 untextured skin",
            TextureStore::get_or_update("pal4-bsp:white", || {
                Some(image::RgbaImage::from_pixel(1, 1, image::Rgba([255; 4])))
            }),
            SamplerDef::default(),
        ),
        None => return None,
    };
    let tint = if flags.contains(FormatFlag::MODULATE_MATERIAL_COLOR) {
        material
            .color
            .to_le_bytes()
            .map(|value| f32::from(value) / 255.0)
    } else {
        [1.0; 4]
    };
    let ambient = if flags.contains(FormatFlag::LIGHT) {
        material.ambient
    } else {
        0.0
    };
    Some(
        MaterialDef::builder(program)
            .debug_name(name)
            .textures_with_samplers(vec![diffuse], vec![sampler])
            .params(MaterialParams {
                tint,
                ambient: [ambient, mode, 0.0, 0.0],
                shared_clip_depth_write: !skin && flags.contains(FormatFlag::LIGHT),
                ..Default::default()
            })
            .build()
            .with_stage_zero_addressing(if material.texture.is_some() {
                radiance::rendering::StageZeroAddressing::Authored
            } else {
                radiance::rendering::StageZeroAddressing::Unbound
            }),
    )
}

/// Build a cross-backend `SamplerDef` from the raw RenderWare
/// `Texture::filter_mode / address_mode_u / address_mode_v` fields
/// parsed in `fileformats/src/rwbs/material.rs`.
///
/// Filter mode mapping (RW values; see RW SDK `RwTextureFilterMode`):
///   0 = NAFILTERMODE              -> Linear (today's default)
///   1 = NEAREST                   -> Nearest
///   2 = LINEAR                    -> Linear
///   3 = MIPNEAREST                -> Nearest (mip levels not generated)
///   4 = MIPLINEAR                 -> Linear  (mip levels not generated)
///   5 = LINEARMIPNEAREST          -> Linear
///   6 = LINEARMIPLINEAR           -> Linear
///
/// Address mode mapping (RW `RwTextureAddressMode`):
///   0 = NATEXTUREADDRESS          -> Repeat (today's default)
///   1 = WRAP                      -> Repeat
///   2 = MIRROR                    -> Mirror
///   3 = CLAMP                     -> Clamp
///   4 = BORDER                    -> Border
///
/// Retail selects the BSP shader for MatFX Dual materials with a bound
/// secondary texture. The secondary uses UV1; the diffuse uses UV0.
fn load_lightmap_material_pair(
    material: &fileformats::rwbs::material::Material,
    saturation: [f32; 3],
    brightness: f32,
    vfs: &MiniFs,
    model_path: &Path,
    texture_resolver: &dyn TextureResolver,
) -> Option<MaterialDef> {
    if material.matfx_type != Some(4) {
        return None;
    }
    let diffuse = material.texture.as_ref()?;
    let lightmap = material.lightmap.as_ref()?;

    let diffuse_sampler = rw_sampler_def(diffuse);
    let lightmap_sampler = rw_sampler_def(lightmap);
    let [r, g, b] = saturation;
    let params = radiance::rendering::MaterialParams {
        tint: [r, g, b, 1.0],
        intensity: brightness,
        ..Default::default()
    };

    let baked = load_pal4_bsp_texture(lightmap, "lm", vfs, model_path, texture_resolver, true)?;
    let diffuse = load_pal4_bsp_texture(diffuse, "df", vfs, model_path, texture_resolver, true)?;
    let program = &crate::programs::PAL4_LIGHTMAP_PROGRAM;
    Some(
        MaterialDef::builder(program)
            .debug_name("PAL4 BSP lightmap")
            .textures_with_samplers(
                vec![baked, diffuse],
                vec![lightmap_sampler, diffuse_sampler],
            )
            .params(params)
            .build(),
    )
}

fn resolved_dff_sampler(
    texture: &fileformats::rwbs::material::Texture,
    resolver: &dyn TextureResolver,
) -> SamplerDef {
    resolver
        .sampler_override(&texture.name)
        .unwrap_or_else(|| rw_sampler_def(texture))
}

pub(crate) fn rw_sampler_def(texture: &fileformats::rwbs::material::Texture) -> SamplerDef {
    SamplerDef::with_address_uv(
        rw_filter_mode(texture.filter_mode),
        rw_address_mode(texture.address_mode_u),
        rw_address_mode(texture.address_mode_v),
    )
}

fn rw_filter_mode(mode: u32) -> FilterMode {
    match mode {
        1 | 3 => FilterMode::Nearest,
        2 | 4 | 5 | 6 => FilterMode::Linear,
        _ => FilterMode::Linear,
    }
}

fn rw_address_mode(mode: u32) -> AddressMode {
    match mode {
        1 => AddressMode::Repeat,
        2 => AddressMode::Mirror,
        3 => AddressMode::Clamp,
        4 => AddressMode::Border,
        _ => AddressMode::Repeat,
    }
}

fn decode_texture(
    vfs: &MiniFs,
    model_path: &Path,
    name: &str,
    texture_resolver: &dyn TextureResolver,
) -> Option<image::RgbaImage> {
    texture_resolver.decode_texture(texture_resolver.resolve_texture(vfs, model_path, name)?)
}

/// Composite a RenderWare mask texture onto `main`'s alpha channel.
///
/// RW mask textures are conventionally grayscale (bright = opaque, dark =
/// transparent). We sample the mask's luminance — averaging RGB lets us
/// handle masks stored as either grayscale or color without picking a
/// channel arbitrarily — and overwrite `main`'s alpha with it. If the
/// mask resolution differs from the main texture, sample with a nearest
/// lookup; mismatched resolutions are rare and a coarse sample is good
/// enough for cutout / blend classification.
pub(crate) fn apply_mask_alpha(main: &mut image::RgbaImage, mask: &image::RgbaImage) {
    let (mw, mh) = (main.width(), main.height());
    let (kw, kh) = (mask.width(), mask.height());
    if kw == 0 || kh == 0 {
        return;
    }

    let same_size = mw == kw && mh == kh;
    for y in 0..mh {
        for x in 0..mw {
            let mp = if same_size {
                *mask.get_pixel(x, y)
            } else {
                let mx = (x as u64 * kw as u64 / mw.max(1) as u64) as u32;
                let my = (y as u64 * kh as u64 / mh.max(1) as u64) as u32;
                *mask.get_pixel(mx.min(kw - 1), my.min(kh - 1))
            };
            // Luminance approximation; cheap and channel-agnostic.
            let luma = ((mp.0[0] as u16 + mp.0[1] as u16 + mp.0[2] as u16) / 3) as u8;
            main.get_pixel_mut(x, y).0[3] = luma;
        }
    }
}

#[cfg(test)]
mod harbor_skin_tests {
    use super::*;
    use radiance::rendering::{DepthMode, TEXTURED_DYNAMIC_LIT_PROGRAM};

    #[test]
    fn pal5_skin_bump_variant_combines_atomic_tags_with_a_precedence() {
        use crate::programs::{
            PAL5_SKIN_NORMAL_LIT_A_PROGRAM, PAL5_SKIN_NORMAL_LIT_B_PROGRAM,
            PAL5_SKIN_NORMAL_LIT_PROGRAM,
        };
        let variant = |tags: &[&str]| {
            let materials: Vec<_> = tags
                .iter()
                .map(|&tag| Material {
                    prt: Some(tag.into()),
                    ..Default::default()
                })
                .collect();
            pal5_atomic_state(&materials).skin_bump_program().key()
        };
        assert_eq!(variant(&["[+b$(m]"]), PAL5_SKIN_NORMAL_LIT_B_PROGRAM.key());
        assert_eq!(
            variant(&["[B]", "[a]"]),
            PAL5_SKIN_NORMAL_LIT_A_PROGRAM.key()
        );
        assert_eq!(variant(&["[@b]"]), PAL5_SKIN_NORMAL_LIT_PROGRAM.key());
    }

    #[test]
    fn harbor_skin_reads_first_material_color_when_a_later_group_has_the_tag() {
        let mut materials = [
            Material {
                color: u32::from_le_bytes([150, 100, 50, 255]),
                ..Default::default()
            },
            Material {
                color: u32::MAX,
                prt: Some("[M*]".into()),
                ..Default::default()
            },
        ];
        let ambient = pal5_atomic_state(&materials)
            .material_ambient(&materials)
            .unwrap();
        for (actual, channel) in ambient.into_iter().zip([150.0, 100.0, 50.0]) {
            assert!((actual - channel / 255.0).abs() < 0.000001);
        }
        materials[1].prt = Some("name[M*]".into());
        assert_eq!(
            pal5_atomic_state(&materials).material_ambient(&materials),
            None
        );
        materials[1].prt = Some("[=]".into());
        assert_eq!(
            pal5_atomic_state(&materials).material_ambient(&materials),
            None
        );
    }

    #[test]
    #[cfg(not(vita))]
    fn plain_skin_does_not_reuse_ambient_rgb_as_diffuse_tint() {
        let rgb = [0.59, 0.4, 0.3];
        let base = MaterialDef::builder(&crate::programs::PAL5_SKIN_LIT_PROGRAM).build();
        let mut params = *base.params();
        params.tint = [rgb[0], rgb[1], rgb[2], 0.8];
        params.ambient_override = Some(rgb);
        let base = base.with_params(params);

        for tags in [None, Some("[mX]".into())] {
            let state = pal5_atomic_state(&[Material {
                prt: tags,
                ..Default::default()
            }]);
            let material = state.apply_plain_skin(base.clone());
            assert_eq!(material.params().tint, [1.0, 1.0, 1.0, 0.8]);
            assert_eq!(material.params().ambient_override, Some(rgb));
        }
    }

    #[test]
    fn harbor_skin_combines_render_flags_across_the_atomic() {
        let tag = |prt: &str| Material {
            prt: Some(prt.into()),
            ..Default::default()
        };
        let base = MaterialDef::builder(&TEXTURED_DYNAMIC_LIT_PROGRAM)
            .blend(BlendMode::Opaque)
            .cull(CullMode::Back)
            .build();
        let blended = pal5_atomic_state(&[tag("[m("), tag("[m(]"), tag("[m*X$]")])
            .apply_single_pass(base.clone());
        assert_eq!(blended.blend(), BlendMode::AlphaBlend);
        assert_eq!(blended.depth(), DepthMode::TestOnlyLessEqual);
        assert_eq!(blended.cull(), CullMode::None);
        assert!(blended.params().casts_shadow);
        assert!(199.0 / 255.0 < blended.params().alpha_ref);
        assert!(200.0 / 255.0 >= blended.params().alpha_ref);

        let cutout = pal5_atomic_state(&[tag("[m($]")]).apply_single_pass(base.clone());
        assert_eq!(cutout.blend(), BlendMode::AlphaBlend);
        assert_eq!(cutout.depth(), DepthMode::TestWriteLessEqual);
        assert_eq!(cutout.cull(), CullMode::None);
        assert_eq!(cutout.params().alpha_ref, blended.params().alpha_ref);

        let additive = pal5_atomic_state(&[tag("[m*x]")])
            .apply_single_pass(base.clone().with_blend(BlendMode::Additive));
        assert_eq!(additive.blend(), BlendMode::Additive);
        assert_eq!(additive.depth(), DepthMode::TestOnlyLessEqual);
        assert_eq!(additive.params().alpha_ref, 0.0);

        let untagged =
            pal5_atomic_state(&[tag("name[m(*x$]"), tag("[m(*x$")]).apply_single_pass(base.clone());
        assert_eq!(untagged.key(), base.key());

        assert!(pal5_atomic_state(&[tag("[n*]")]).no_fog);
        assert!(pal5_atomic_state(&[tag("[C$*N]wake")]).no_fog);
        assert!(!pal5_atomic_state(&[tag("[C$*]wake")]).no_fog);
    }

    #[cfg(not(vita))]
    #[test]
    fn pal5_plain_alpha_split_distinguishes_x_from_no_cull_and_bump_state() {
        let state = |prt: &str| {
            pal5_atomic_state(&[Material {
                prt: Some(prt.into()),
                ..Default::default()
            }])
        };
        let base = MaterialDef::builder(&crate::programs::PAL5_SKIN_LIT_PROGRAM)
            .blend(BlendMode::Opaque)
            .build();
        let dollar = state("[$(]").apply_plain_skin(base.clone());
        assert_eq!(dollar.cull(), CullMode::None);
        assert_eq!(dollar.params().two_pass_alpha_split, None);
        let tagged = state("[X(*]");
        let plain = tagged.apply_plain_skin(base.clone());
        assert_eq!(plain.params().two_pass_alpha_split, Some(250));
        assert_eq!(plain.params().alpha_ref, dollar.params().alpha_ref);
        assert_eq!(plain.depth(), DepthMode::TestOnlyLessEqual);
        let bump = tagged
            .apply_single_pass(base.with_program(&crate::programs::PAL5_SKIN_NORMAL_LIT_PROGRAM));
        assert_eq!(bump.params().two_pass_alpha_split, None);
        assert_eq!(bump.params().alpha_ref, dollar.params().alpha_ref);
    }
}

#[cfg(test)]
mod lightmap_cache_key_tests {
    //! PAL4 BSP texture-cache isolation: two scenes that ship same-named
    //! baked atlases (e.g. M01/1 and Q01/Q01 both bundle a
    //! `Object01LightingMap.dds`) must NOT alias one another in the
    //! process-wide `TextureStore` LRU. The atlases are different bakes
    //! and aliasing them produces the well-known "lightmap looks wrong
    //! on part of the mesh" artefact (correct UVs, wrong atlas).
    //!
    //! This is a pure-Rust unit test — no real PAL4 assets required —
    //! using a synthetic in-memory PNG resolver.
    use super::*;
    use fileformats::rwbs::material::{Material as RwMaterial, Texture as RwTexture};
    use std::path::PathBuf;

    /// 1x1 RGBA PNG, encoded once and shared across the synthetic
    /// resolver callbacks. The actual pixel value doesn't matter — only
    /// the cache key does.
    fn one_by_one_png() -> Vec<u8> {
        let img = image::RgbaImage::from_pixel(1, 1, image::Rgba([255, 255, 255, 255]));
        let dynamic = image::DynamicImage::ImageRgba8(img);
        let mut buf = std::io::Cursor::new(Vec::new());
        dynamic
            .write_to(&mut buf, image::ImageFormat::Png)
            .expect("encode synthetic png");
        buf.into_inner()
    }

    /// Resolver that always returns the same 1×1 PNG regardless of
    /// path or texture name. Sufficient for cache-key tests because
    /// `LightMapMaterialDef`/`SimpleMaterialDef` only call the
    /// resolver on cache misses; what we're verifying is the key
    /// shape, not the bytes.
    struct ConstResolver(Vec<u8>);
    impl TextureResolver for ConstResolver {
        fn resolve_texture(
            &self,
            _vfs: &MiniFs,
            _model_path: &Path,
            _name: &str,
        ) -> Option<Vec<u8>> {
            Some(self.0.clone())
        }
    }

    #[test]
    fn pal5_foliage_culling_and_shadow_cutoff_are_independent() {
        let factory: Rc<dyn ComponentFactory> = Rc::new(UnrenderedFactory);
        let resolver = ConstResolver(one_by_one_png());
        let vfs = MiniFs::new(false);
        let vertices = [
            Vec3f {
                x: 0.,
                y: 0.,
                z: 0.,
            },
            Vec3f {
                x: 1.,
                y: 0.,
                z: 0.,
            },
            Vec3f {
                x: 0.,
                y: 0.,
                z: 1.,
            },
        ];
        let material = RwMaterial {
            color: 0x80ff_ffff,
            texture: Some(RwTexture {
                name: "foliage-shadow-policy-test".into(),
                ..Default::default()
            }),
            ..Default::default()
        };
        let normals = vec![
            Vec3f {
                x: 0.,
                y: 1.,
                z: 0.
            };
            3
        ];
        let make_material =
            |frame_tag, material_tag: Option<&str>, foliage_shadow, generated, lit: bool| {
                let entity = CoreEntity::create("leaf".into(), true);
                let material = RwMaterial {
                    prt: material_tag.map(str::to_owned),
                    ..material.clone()
                };
                create_geometry_internal(
                    entity.clone(),
                    &factory,
                    &vertices,
                    lit.then_some(&normals),
                    None,
                    &[Triangle {
                        index: [0, 1, 2],
                        material: 0,
                    }],
                    &[vec![TexCoord { u: 0.0, v: 0.0 }; 3]],
                    std::slice::from_ref(&material),
                    None,
                    &vfs,
                    Path::new("leaf.dff"),
                    &resolver,
                    None,
                    frame_tag,
                    lit,
                    false,
                    false,
                    foliage_shadow,
                    generated,
                    !generated,
                    None,
                    None,
                    None,
                    None,
                    None,
                );
                let component = entity.get_component(IStaticMeshComponent::uuid()).unwrap();
                component.inner::<StaticMeshComponent>().get_geometries()[0]
                    .material
                    .clone()
            };
        let default = make_material(Some("[W]"), None, None, false, false);
        let retail = make_material(Some("[W]"), None, Some(0.8), false, false);
        assert_eq!(retail.blend(), BlendMode::AlphaBlend);
        assert_eq!(retail.blend(), default.blend());
        assert_eq!(
            retail.params().alpha_ref.to_bits(),
            default.params().alpha_ref.to_bits()
        );
        assert_eq!(retail.params().tint, default.params().tint);
        assert!(!default.params().casts_shadow);
        assert!(retail.params().casts_shadow);
        assert_eq!(retail.params().shadow_alpha_ref, 0.8);

        let generated = make_material(None, None, Some(0.8), true, false);
        assert_eq!(generated.blend(), BlendMode::AlphaBlend);
        assert_eq!(
            generated.depth(),
            radiance::rendering::DepthMode::TestWriteLessEqual
        );
        assert_eq!(generated.cull(), CullMode::None);
        assert_eq!(generated.params().alpha_ref * 255.0, 199.5);
        assert_eq!(generated.params().shadow_alpha_ref, 0.8);

        let plain = make_material(None, None, None, false, true);
        let fixed = make_material(Some("[(]plant"), None, None, false, true);
        assert_eq!(fixed.cull(), CullMode::Back);
        assert_eq!(fixed.params().ambient_floor, 1.0);
        for (frame, material, ambient) in [
            (Some("[$(]plant"), None, fixed.params().ambient_floor),
            (Some("[(]plant"), Some("[$]"), fixed.params().ambient_floor),
            (None, Some("[$]effect"), plain.params().ambient_floor),
        ] {
            let two_sided = make_material(frame, material, None, false, true);
            assert_eq!(two_sided.cull(), CullMode::None);
            assert_eq!(two_sided.params().alpha_ref, fixed.params().alpha_ref);
            assert_eq!(two_sided.params().ambient_floor, ambient);
        }
    }

    struct UnrenderedFactory;
    impl ComponentFactory for UnrenderedFactory {
        fn create_texture(
            &self,
            _: &radiance::rendering::TextureDef,
        ) -> Box<dyn radiance::rendering::Texture> {
            unreachable!()
        }
        fn create_imgui_texture(
            &self,
            _: &[u8],
            _: u32,
            _: u32,
            _: u32,
            _: Option<imgui::TextureId>,
        ) -> (Box<dyn radiance::rendering::Texture>, imgui::TextureId) {
            unreachable!()
        }
        fn remove_imgui_texture(&self, _: Option<imgui::TextureId>) {
            unreachable!()
        }
        fn create_render_object(
            &self,
            _: radiance::rendering::VertexBuffer,
            _: Vec<u32>,
            _: &MaterialDef,
            _: bool,
        ) -> radiance::rendering::RenderObjectHandle {
            unreachable!()
        }
        fn create_rendering_component(
            &self,
            _: Vec<radiance::rendering::RenderObjectHandle>,
        ) -> radiance::rendering::RenderingComponent {
            unreachable!()
        }
        fn create_video_player(&self) -> Box<radiance::rendering::VideoPlayer> {
            unreachable!()
        }
        fn create_render_target(
            &self,
            _: u32,
            _: u32,
        ) -> Box<dyn radiance::rendering::RenderTarget> {
            unreachable!()
        }
    }

    #[test]
    fn pal5_skin_selector_uses_the_bound_hierarchy_and_honors_the_clump_veto() {
        use fileformats::rwbs::{ChunkHeader, ChunkType, FormatFlag, atomic::Atomic};

        let header = |ty, length| ChunkHeader {
            ty,
            length,
            build_number: 0,
            version: 0,
        };
        let geometry = |skinned, tag: &str| Geometry {
            flags: FormatFlag(0),
            vertices_count: 0,
            prelit: None,
            texcoord_sets: vec![],
            triangles: vec![],
            materials: vec![
                Material::default(),
                Material {
                    prt: Some(tag.into()),
                    ..Default::default()
                },
            ],
            morph_targets: vec![],
            extensions: if skinned {
                vec![Extension::SkinPlugin(
                    SkinPlugin::read(&mut &[0; 4][..], header(ChunkType::PLUGIN_SKIN, 4), 0)
                        .unwrap(),
                )]
            } else {
                vec![]
            },
        };
        let atomic = |geometry| Atomic {
            frame: 0,
            geometry,
            unknown: 0,
            unknown2: 0,
            extensions: vec![],
        };
        let mut clump = Clump {
            header: header(ChunkType::CLUMP, 0),
            light_count: 0,
            camera_count: 0,
            camera_frames: vec![],
            frames: vec![],
            geometries: vec![
                geometry(true, "[G($]gull"),
                geometry(false, "rigid"),
                geometry(true, "[C]skin"),
                geometry(false, "[c]rigid"),
            ],
            atomics: vec![atomic(0), atomic(1)],
            extensions: vec![],
        };
        assert!(pal5_clump_uses_skin_lighting(&clump, true));
        assert!(!pal5_clump_uses_skin_lighting(&clump, false));
        clump.atomics.swap(0, 1);
        assert!(pal5_clump_uses_skin_lighting(&clump, true));
        clump.atomics.swap(0, 1);
        for veto in [2, 3] {
            clump.atomics[1].geometry = veto;
            assert!(!pal5_clump_uses_skin_lighting(&clump, true));
        }
    }

    #[test]
    fn pal5_dff_lighting_routes_role_enabled_rigid_geometry() {
        use fileformats::rwbs::{FormatFlag, geometry::GeometryMorphTarget};
        use radiance::rendering::{DepthMode, VertexComponents};
        let vfs = MiniFs::new(false);
        let factory: Rc<dyn ComponentFactory> = Rc::new(UnrenderedFactory);
        let resolver = ConstResolver(one_by_one_png());
        let source_colors = [0x00fffef6, 0x19c6c6c6, 0x98fffef6];
        let pal4_effect = crate::programs::PAL4_EFFECT_PROGRAM.key();
        let pal5_prelit_gloss = crate::programs::PAL5_PRELIT_GLOSS_PROGRAM.key();
        let pal5_prelit_lit = crate::programs::PAL5_PRELIT_LIT_PROGRAM.key();
        let pal5_rigid_normal_lit = crate::programs::PAL5_RIGID_NORMAL_LIT_PROGRAM.key();
        let static_vertex_gloss = crate::programs::STATIC_VERTEX_GLOSS_PROGRAM.key();
        let pal5_normal_lit = crate::programs::PAL5_NORMAL_LIT_PROGRAM.key();
        for (lit, role_enabled, tag, frame_tag, matfx, expected_program) in [
            (false, false, "", "", None, pal4_effect),
            (false, true, "", "", None, pal5_prelit_gloss),
            (false, true, "[*(]pine", "", None, pal5_prelit_gloss),
            (false, true, "", "[(]plant", None, pal5_prelit_gloss),
            (false, true, "", "[@(]socket", None, pal5_prelit_gloss),
            (false, true, "[G]", "", None, pal5_prelit_gloss),
            (false, true, "[Y]", "", None, pal4_effect),
            (false, true, "", "", Some(5), pal4_effect),
            (false, true, "[C$*]wake", "", Some(5), pal4_effect),
            (true, true, "[C$*]wake", "", Some(5), pal5_prelit_lit),
            (true, true, "", "", Some(1), pal5_rigid_normal_lit),
            (true, true, "[M]", "", Some(1), pal5_rigid_normal_lit),
            (true, true, "", "[M]rigid", Some(1), pal5_rigid_normal_lit),
            (true, true, "[M]", "", None, static_vertex_gloss),
            (false, true, "[M]", "", None, pal5_prelit_gloss),
            (true, true, "", "", None, static_vertex_gloss),
            (true, true, "[(]plant", "", None, static_vertex_gloss),
            (true, true, "", "[*(]effect", None, static_vertex_gloss),
            (true, true, "[c]", "", None, pal5_normal_lit),
            (false, true, "[U]", "", None, static_vertex_gloss),
            (false, true, "[@1]", "", None, pal4_effect),
        ] {
            let entity = CoreEntity::create("prelit regression".into(), true);
            let rigid_bump = expected_program == pal5_rigid_normal_lit;
            let baked_gloss = expected_program == pal5_prelit_gloss;
            let geometry = fileformats::rwbs::geometry::Geometry {
                flags: FormatFlag(0x1001f | if lit { FormatFlag::LIGHT.0 } else { 0 }),
                vertices_count: 3,
                prelit: Some(source_colors.to_vec()),
                texcoord_sets: vec![vec![
                    TexCoord { u: 0., v: 0. },
                    TexCoord { u: 1., v: 0. },
                    TexCoord { u: 0., v: 1. },
                ]],
                triangles: vec![Triangle {
                    index: [0, 1, 2],
                    material: 0,
                }],
                materials: vec![RwMaterial {
                    color: 0xff40_80ff,
                    texture: Some(RwTexture {
                        name: "prelit-regression-cloud".into(),
                        ..Default::default()
                    }),
                    userdata_name: Some("prelit-regression-uv".into()),
                    prt: Some(tag.into()),
                    matfx_type: matfx,
                    bump_map: rigid_bump.then(|| RwTexture {
                        name: "rigid-matfx-explicit-normal".into(),
                        ..Default::default()
                    }),
                    ambient: if rigid_bump { 0.8 } else { 0. },
                    specular: if rigid_bump { 0.005 } else { 0. },
                    ..Default::default()
                }],
                morph_targets: vec![GeometryMorphTarget {
                    bounding_sphere_x: 0.,
                    bounding_sphere_y: 0.,
                    bounding_sphere_z: 0.,
                    radius: 1.,
                    vertices: Some(vec![
                        Vec3f {
                            x: 0.,
                            y: 0.,
                            z: 0.,
                        },
                        Vec3f {
                            x: 1.,
                            y: 0.,
                            z: 0.,
                        },
                        Vec3f {
                            x: 0.,
                            y: 1.,
                            z: 0.,
                        },
                    ]),
                    normals: Some(vec![
                        Vec3f {
                            x: 0.,
                            y: 0.,
                            z: 1.
                        };
                        3
                    ]),
                }],
                extensions: vec![],
            };
            create_geometry(
                entity.clone(),
                &factory,
                &geometry,
                matfx.is_some(),
                false,
                None,
                None,
                None,
                false,
                None,
                &vfs,
                Path::new("/Model/load/jiemianyun.dff"),
                &resolver,
                None,
                Some(frame_tag),
                true,
                true,
                false,
                None,
                true,
                role_enabled,
                None,
                false,
                false,
                None,
            );
            let component = entity.get_component(IStaticMeshComponent::uuid()).unwrap();
            let mesh = component.inner::<StaticMeshComponent>();
            let meshes = mesh.get_geometries();
            assert_eq!(meshes.len(), 1);
            let mesh = &meshes[0];
            assert_eq!(mesh.material.program(), expected_program);
            if expected_program == static_vertex_gloss {
                assert_eq!(
                    mesh.material.params().tint,
                    [1., 128. / 255., 64. / 255., 1.]
                );
                if tag == "[(]plant" {
                    assert_eq!(mesh.material.blend(), BlendMode::AlphaTest);
                    assert_eq!(mesh.material.depth(), DepthMode::TestWriteLessEqual);
                    assert_eq!(mesh.material.cull(), CullMode::Back);
                    assert_eq!(mesh.material.params().alpha_ref, 199.5 / 255.);
                } else {
                    assert_eq!(mesh.material.params().alpha_ref, 0.);
                }
            }
            if rigid_bump {
                let [scale, power, shadow_scale, shadow_power] = mesh.material.params().ambient;
                assert_eq!(scale, 0.1);
                assert!((power - 20.).abs() < 0.001);
                assert_eq!([shadow_scale, shadow_power], [0.15, 32.]);
                if tag.contains('M') || frame_tag.starts_with("[M]") {
                    assert_eq!(
                        mesh.material.params().ambient_override,
                        Some([1., 128. / 255., 64. / 255.])
                    );
                } else {
                    assert_eq!(mesh.material.params().ambient_override, None);
                }
            } else {
                assert_eq!(mesh.material.params().ambient_override, None);
            }
            if expected_program == pal4_effect
                || expected_program == pal5_prelit_lit
                || expected_program == pal5_prelit_gloss
            {
                assert_eq!(mesh.material.blend(), BlendMode::AlphaBlend);
                if tag.contains('*') {
                    assert_eq!(mesh.material.depth(), DepthMode::TestOnlyLessEqual);
                }
                assert_eq!(
                    mesh.material.cull(),
                    if tag.contains('$') {
                        CullMode::None
                    } else {
                        CullMode::Back
                    }
                );
                assert!(mesh.material.debug_name().contains("prelit-regression-uv"));
                assert_eq!(mesh.vertices.normal(0).is_some(), lit || baked_gloss);
                if baked_gloss {
                    let alpha_ref = if tag.contains('(') || frame_tag.starts_with("[(]") {
                        49.5 / 255.
                    } else {
                        0.
                    };
                    assert_eq!(mesh.material.params().alpha_ref, alpha_ref);
                }
                let offset = mesh
                    .vertices
                    .layout()
                    .get_offset(VertexComponents::DIFFUSE_ARGB)
                    .unwrap();
                for (i, expected) in [0x00f6feff_u32, 0x19c6c6c6, 0x98f6feff]
                    .into_iter()
                    .enumerate()
                {
                    let start = i * mesh.vertices.layout().size() + offset;
                    assert_eq!(
                        u32::from_ne_bytes(
                            mesh.vertices.data()[start..start + 4].try_into().unwrap()
                        ),
                        expected
                    );
                }
            }
        }
    }

    #[cfg(all(feature = "pal4", vulkan))]
    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn pal4_field_hook_draw_admission_follows_geometry_userdata() {
        use crate::loaders::Pal4TextureResolver;
        use radiance::rendering::StageZeroAddressing;

        let vfs = packfs::init_virtual_fs(std::env::var("PAL4_ASSET_ROOT").unwrap(), None);
        let factory: Rc<dyn ComponentFactory> = Rc::new(UnrenderedFactory);
        let path = Path::new("/gamedata/PALObject/OJ22/OJ22.dff");
        let config = DffLoaderConfig::new(&Pal4TextureResolver);
        let mut chunks = read_dff_model(&vfs, path).unwrap();
        let draw_counts = |chunks: &[Clump]| {
            let mut entities = vec![create_pal4_object_entity_from_dff_chunks(
                &factory,
                &vfs,
                path,
                "OJ22".into(),
                &config,
                chunks,
            )];
            let mut counts = (0, 0);
            while let Some(entity) = entities.pop() {
                entities.extend(entity.children());
                if let Some(mesh) = entity.get_component(IStaticMeshComponent::uuid()) {
                    for geometry in mesh.inner::<StaticMeshComponent>().get_geometries().iter() {
                        if geometry.material.stage_zero_addressing() == StageZeroAddressing::Unbound
                        {
                            counts.0 += 1;
                        } else {
                            counts.1 += 1;
                        }
                    }
                }
            }
            counts
        };
        assert_eq!(draw_counts(&chunks), (0, 2));
        let clump = &mut chunks[0];
        let hook = clump
            .atomics
            .iter()
            .find(|atomic| {
                clump.frames[atomic.frame as usize].name().as_deref() == Some("hook_hand")
            })
            .unwrap();
        let hook_geometry = hook.geometry as usize;
        let texture_geometry = clump
            .geometries
            .iter()
            .position(|geometry| geometry.materials.iter().any(|mat| mat.texture.is_some()))
            .unwrap();
        let extensions = &mut clump.geometries[hook_geometry].extensions;
        let userdata = extensions
            .iter()
            .position(|ext| matches!(ext, Extension::UserDataPlugin(_)))
            .unwrap();
        let hook_userdata = extensions.remove(userdata);
        clump.geometries[texture_geometry]
            .extensions
            .retain(|ext| !matches!(ext, Extension::UserDataPlugin(_)));
        clump.geometries[texture_geometry]
            .extensions
            .push(hook_userdata);
        assert_eq!(draw_counts(&chunks), (1, 1));
    }

    #[cfg(all(feature = "pal4", vulkan))]
    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn pal4_stock_props_keep_authored_prelight_in_ordinary_field_draws() {
        use crate::{loaders::Pal4TextureResolver, programs::PAL4_PROP_PRELIT_PROGRAM};
        use radiance::rendering::VertexComponents;

        let vfs = packfs::init_virtual_fs(std::env::var("PAL4_ASSET_ROOT").unwrap(), None);
        let factory: Rc<dyn ComponentFactory> = Rc::new(UnrenderedFactory);
        let config = DffLoaderConfig::new(&Pal4TextureResolver);
        for (model, expected, has_nonwhite_prelight) in [
            ("OJ31", &PAL4_PROP_PRELIT_PROGRAM, true),
            ("DFD", &PAL4_PROP_PRELIT_PROGRAM, true),
            ("JQF", &PAL4_PROP_PRELIT_PROGRAM, false),
            ("CKI", &crate::programs::PAL4_BUMP_REFLECTION_PROGRAM, false),
            (
                "OQ20",
                &crate::programs::PAL4_BUMP_REFLECTION_PROGRAM,
                false,
            ),
            ("OJ13", &crate::programs::PAL4_PROP_AMBIENT_PROGRAM, false),
            ("OJ19", &crate::programs::PAL4_PROP_AMBIENT_PROGRAM, false),
        ] {
            let path = format!("/gamedata/PALObject/{model}/{model}.dff");
            let path = Path::new(&path);
            let chunks = read_dff_model(&vfs, path).unwrap();
            let prop = create_pal4_object_entity_from_dff_chunks(
                &factory,
                &vfs,
                path,
                model.into(),
                &config,
                &chunks,
            );
            let mut entities = vec![prop];
            let mesh = loop {
                let entity = entities
                    .pop()
                    .expect("expected an ordinary field prop draw");
                if let Some(component) = entity.get_component(IStaticMeshComponent::uuid()) {
                    break component;
                }
                entities.extend(entity.children());
            };
            let geometries = mesh.inner::<StaticMeshComponent>().get_geometries();
            let geometry = &geometries[0];
            assert_eq!(geometry.material.program(), expected, "{model}");
            if matches!(model, "JQF" | "CKI" | "OQ20" | "OJ13" | "OJ19") {
                assert!(
                    geometry.material.params().shared_clip_depth_write,
                    "{model}"
                );
            }
            if matches!(model, "OJ13" | "OJ19") {
                assert_eq!(geometry.material.params().ambient[0], 1., "{model}");
                assert!(
                    geometry
                        .vertices
                        .layout()
                        .get_offset(VertexComponents::DIFFUSE_ARGB)
                        .is_none(),
                    "{model}: non-prelit prop must not acquire vertex colors"
                );
            }
            match model {
                "CKI" | "OJ13" => assert_eq!(geometry.material.blend(), BlendMode::Opaque),
                "OJ19" => assert_eq!(geometry.material.blend(), BlendMode::AlphaTest),
                _ => {}
            }
            if expected != &PAL4_PROP_PRELIT_PROGRAM {
                continue;
            }
            let vertices = &geometry.vertices;
            let offset = vertices
                .layout()
                .get_offset(VertexComponents::DIFFUSE_ARGB)
                .unwrap();
            assert_eq!(
                vertices
                    .data()
                    .chunks_exact(vertices.layout().size())
                    .any(|v| v[offset..offset + 4] != [255; 4]),
                has_nonwhite_prelight,
                "{model}: unexpected authored vertex colors"
            );
        }
    }

    #[cfg(all(feature = "pal4", any(vulkan, vita)))]
    #[test]
    fn pal4_reflection_companions_select_mesh_layout_and_passes() {
        use crate::programs::{PAL4_BUMP_REFLECTION_PROGRAM, PAL4_ENVIRONMENT_PROGRAM};
        use fileformats::rwbs::{
            ChunkHeader, ChunkType, FormatFlag, geometry::GeometryMorphTarget,
        };
        use mini_fs::RamFs;
        use radiance::rendering::{DepthMode, VertexComponents};

        let png = one_by_one_png();
        let resolver = ConstResolver(png.clone());
        let factory: Rc<dyn ComponentFactory> = Rc::new(UnrenderedFactory);
        let point = |x, y, z| Vec3f { x, y, z };
        let mut clump = Clump {
            header: ChunkHeader {
                ty: ChunkType::CLUMP,
                length: 0,
                build_number: 0,
                version: 0,
            },
            light_count: 0,
            camera_count: 0,
            camera_frames: vec![],
            frames: vec![Frame {
                right: point(1., 0., 0.),
                up: point(0., 1., 0.),
                at: point(0., 0., 1.),
                pos: point(0., 0., 0.),
                parent: -1,
                matrix_flags: 0,
                extensions: vec![],
            }],
            geometries: vec![fileformats::rwbs::geometry::Geometry {
                flags: FormatFlag(
                    FormatFlag::LIGHT.0
                        | FormatFlag::PRELIT.0
                        | FormatFlag::MODULATE_MATERIAL_COLOR.0,
                ),
                vertices_count: 3,
                prelit: Some(vec![u32::from_le_bytes([20, 40, 60, 255]); 3]),
                texcoord_sets: vec![vec![
                    TexCoord { u: 0., v: 0. },
                    TexCoord { u: 1., v: 0. },
                    TexCoord { u: 0., v: 1. },
                ]],
                triangles: vec![Triangle {
                    index: [0, 1, 2],
                    material: 0,
                }],
                materials: vec![RwMaterial {
                    ambient: 0.25,
                    diffuse: 0.75,
                    texture: Some(RwTexture {
                        name: "diffuse".into(),
                        ..Default::default()
                    }),
                    ..Default::default()
                }],
                morph_targets: vec![GeometryMorphTarget {
                    bounding_sphere_x: 0.,
                    bounding_sphere_y: 0.,
                    bounding_sphere_z: 0.,
                    radius: 1.,
                    vertices: Some(vec![
                        point(0., 0., 0.),
                        point(1., 0., 0.),
                        point(0., 1., 0.),
                    ]),
                    normals: Some(vec![point(0., 0., 1.); 3]),
                }],
                extensions: vec![],
            }],
            atomics: vec![fileformats::rwbs::atomic::Atomic {
                frame: 0,
                geometry: 0,
                unknown: 0,
                unknown2: 0,
                extensions: vec![],
            }],
            extensions: vec![],
        };
        let path = Path::new("/pal4-reflection-fixture.dff");
        for (bump, alpha) in [(false, 255), (false, 128), (true, 255)] {
            clump.geometries[0].materials[0].color = u32::from_le_bytes([255, 255, 255, alpha]);
            let mut effect: Vec<_> = [
                0u32,
                0,
                u32::from(bump),
                0,
                u32::from(!bump),
                0.25_f32.to_bits(),
                0.5_f32.to_bits(),
                1,
            ]
            .into_iter()
            .flat_map(u32::to_le_bytes)
            .collect();
            for name in [
                if bump {
                    &b"fixture-normal.png\0"[..]
                } else {
                    &[]
                },
                &b"fixture-reflection.png\0"[..],
                &[],
            ] {
                effect.extend((name.len() as u32).to_le_bytes());
                effect.extend_from_slice(name);
            }
            let mut files = RamFs::new();
            files.touch(
                Path::new("pal4-reflection-fixture_diffuse.eff"),
                effect.as_slice(),
            );
            files.touch(Path::new("fixture-reflection.png"), png.as_slice());
            let vfs = MiniFs::new(false).mount("/", files);
            let root = create_pal4_object_entity_from_dff_chunks(
                &factory,
                &vfs,
                path,
                "reflection".into(),
                &DffLoaderConfig::new(&resolver),
                std::slice::from_ref(&clump),
            );
            let mut entities = vec![root];
            let mesh = loop {
                let entity = entities.pop().expect("reflection should produce a mesh");
                if let Some(component) = entity.get_component(IStaticMeshComponent::uuid()) {
                    break component;
                }
                entities.extend(entity.children());
            };
            let meshes = mesh.inner::<StaticMeshComponent>().get_geometries();
            let [mesh] = &*meshes else {
                panic!("expected a single reflective mesh")
            };
            let material = &mesh.material;
            if bump {
                assert_eq!(material.program(), &PAL4_BUMP_REFLECTION_PROGRAM);
                assert!(mesh.vertices.tangent(0).unwrap().norm2() > 0.5);
                assert_eq!(material.textures().len(), 3);
                assert!(material.textures()[1].name().contains(":derived-normal:"));
                assert!(
                    material.textures()[2]
                        .name()
                        .ends_with("fixture-reflection.png")
                );
                assert!(material.follow_up().is_none());
            } else {
                assert_eq!(material.program(), &PAL4_ENVIRONMENT_PROGRAM);
                assert!(
                    mesh.vertices
                        .components()
                        .contains(VertexComponents::DIFFUSE_ARGB)
                );
                assert!(mesh.vertices.normal(0).is_some());
                assert!(
                    material.textures()[1]
                        .name()
                        .ends_with("fixture-reflection.png")
                );
                let overlay = material.follow_up().unwrap();
                assert_eq!(overlay.blend(), BlendMode::Additive);
                assert_eq!(overlay.depth(), DepthMode::TestOnlyLessEqual);
                assert_eq!(material.follow_up_requires_translucency(), alpha == 255);
                assert_eq!(material.params().ambient[1], f32::from(alpha == 255));
            }
        }
    }

    #[cfg(all(feature = "pal4", vulkan))]
    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn pal4_stock_environment_selects_opaque_and_ordered_alpha_paths() {
        use crate::{loaders::Pal4TextureResolver, programs::PAL4_ENVIRONMENT_PROGRAM};
        use radiance::rendering::DepthMode;

        let vfs = packfs::init_virtual_fs(std::env::var("PAL4_ASSET_ROOT").unwrap(), None);
        let factory: Rc<dyn ComponentFactory> = Rc::new(UnrenderedFactory);
        let config = DffLoaderConfig::new(&Pal4TextureResolver);
        for (model, two_pass) in [("CSD", false), ("DH08", true), ("OJ04", false)] {
            let path = format!("/gamedata/PALObject/{model}/{model}.dff");
            let path = Path::new(&path);
            let chunks = read_dff_model(&vfs, path).unwrap();
            let prop = create_pal4_object_entity_from_dff_chunks(
                &factory,
                &vfs,
                path,
                model.into(),
                &config,
                &chunks,
            );
            let mut entities = vec![prop];
            let mut admitted = false;
            while let Some(entity) = entities.pop() {
                entities.extend(entity.children());
                let Some(component) = entity.get_component(IStaticMeshComponent::uuid()) else {
                    continue;
                };
                for geometry in component
                    .inner::<StaticMeshComponent>()
                    .get_geometries()
                    .iter()
                {
                    let base = &geometry.material;
                    if base.program() != &PAL4_ENVIRONMENT_PROGRAM
                        || base.textures()[0].name() == "pal4-environment:white"
                    {
                        continue;
                    }
                    admitted = true;
                    assert_eq!(
                        geometry.vertices.components(),
                        PAL4_ENVIRONMENT_PROGRAM.vertex_components
                    );
                    let overlay = base.follow_up().unwrap();
                    assert!(base.params().shared_clip_depth_write, "{model}");
                    assert!(!overlay.params().shared_clip_depth_write, "{model}");
                    assert_eq!(base.follow_up_requires_translucency(), !two_pass, "{model}");
                    assert_eq!(overlay.blend(), BlendMode::Additive);
                    assert_eq!(overlay.depth(), DepthMode::TestOnlyLessEqual);
                    if !two_pass {
                        assert_eq!(base.depth(), DepthMode::TestWriteLessEqual, "{model}");
                        assert_eq!(base.textures()[0].alpha_kind(), AlphaKind::Opaque);
                        if model == "CSD" {
                            assert!(
                                base.textures()[1]
                                    .name()
                                    .to_ascii_lowercase()
                                    .ends_with("/office.png")
                            );
                        }
                        let gain = if model == "OJ04" { 26. } else { 51. };
                        assert_eq!(base.params().ambient[2], gain / 255.0);
                    }
                }
            }
            assert!(admitted, "{model}: environment companion not admitted");
        }
    }

    #[cfg(all(feature = "pal4", vulkan))]
    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn pal4_stock_actor_preserves_dds_without_changing_skin_program_selection() {
        use crate::{loaders::Pal4TextureResolver, programs::PAL4_ACTOR_LIT_PROGRAM};

        let vfs = packfs::init_virtual_fs(std::env::var("PAL4_ASSET_ROOT").unwrap(), None);
        let factory: Rc<dyn ComponentFactory> = Rc::new(UnrenderedFactory);
        let config = DffLoaderConfig::new(&Pal4TextureResolver);
        for (model, expected, base_level_only) in [("101", 1.0, false), ("413", 2.0, true)] {
            let path = format!("/gamedata/PALActor/{model}/{model}.dff");
            let path = Path::new(&path);
            let chunks = read_dff_model(&vfs, path).unwrap();
            for field in [true, false] {
                let (entity, _) = create_pal4_actor_entity_from_dff_chunks(
                    &factory,
                    &vfs,
                    path,
                    model.into(),
                    &config,
                    &chunks,
                    field,
                );
                let mut entities = vec![entity];
                let mut found = false;
                let mut found_base_level = false;
                while let Some(entity) = entities.pop() {
                    if let Some(component) = entity.get_component(ISkinnedMeshComponent::uuid()) {
                        let geometries = component.inner::<SkinnedMeshComponent>().get_geometries();
                        for geometry in geometries.iter() {
                            found |= geometry.material.program() == &PAL4_ACTOR_LIT_PROGRAM
                                && geometry.material.params().ambient[1] == expected;
                            found_base_level |= geometry
                                .material
                                .textures()
                                .iter()
                                .any(|texture| texture.base_level_only());
                        }
                    }
                    entities.extend(entity.children());
                }
                assert_eq!(found, field, "{model}, field: {field}");
                assert_eq!(found_base_level, base_level_only, "{model}, field: {field}");
            }
        }
    }

    #[cfg(all(feature = "pal4", vulkan))]
    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn pal4_stock_untextured_skins_modulate_without_changing_draw_selection() {
        use crate::{loaders::Pal4TextureResolver, programs::PAL4_ACTOR_LIT_PROGRAM};

        let vfs = packfs::init_virtual_fs(std::env::var("PAL4_ASSET_ROOT").unwrap(), None);
        let factory: Rc<dyn ComponentFactory> = Rc::new(UnrenderedFactory);
        let config = DffLoaderConfig::new(&Pal4TextureResolver);
        for (model, expected) in [
            ("494", &[1, 4][..]),
            ("495", &[10][..]),
            ("496", &[5][..]),
            ("497", &[12][..]),
        ] {
            let path = format!("/gamedata/PALActor/{model}/{model}.dff");
            let path = Path::new(&path);
            let chunks = read_dff_model(&vfs, path).unwrap();
            let mut draw_counts = Vec::new();
            for field in [false, true] {
                let (entity, _) = create_pal4_actor_entity_from_dff_chunks(
                    &factory,
                    &vfs,
                    path,
                    model.into(),
                    &config,
                    &chunks,
                    field,
                );
                let mut entities = vec![entity];
                let mut untextured = Vec::new();
                let mut draws = 0;
                while let Some(entity) = entities.pop() {
                    if let Some(component) = entity.get_component(ISkinnedMeshComponent::uuid()) {
                        for geometry in component.inner::<SkinnedMeshComponent>().get_geometries() {
                            draws += geometry.indices.len();
                            if !geometry
                                .material
                                .textures()
                                .first()
                                .is_some_and(|texture| texture.name() == "pal4-bsp:white")
                            {
                                continue;
                            }
                            untextured.push(geometry.indices.len() / 3);
                            assert_eq!(geometry.material.program(), &PAL4_ACTOR_LIT_PROGRAM);
                            assert_eq!(geometry.material.blend(), BlendMode::Opaque);
                            assert_eq!(
                                geometry.material.depth(),
                                radiance::rendering::DepthMode::TestWrite
                            );
                            assert_eq!(geometry.material.cull(), CullMode::Back);
                            assert_eq!(
                                geometry.material.params().tint,
                                [150.0 / 255.0, 150.0 / 255.0, 150.0 / 255.0, 1.0]
                            );
                            assert!(geometry.vertices.tex_coord(0).is_some());
                        }
                    }
                    entities.extend(entity.children());
                }
                untextured.sort_unstable();
                assert_eq!(
                    untextured,
                    if field { expected } else { &[] },
                    "{model} field={field}"
                );
                draw_counts.push(draws);
            }
            assert!(
                draw_counts.iter().all(|&count| count == draw_counts[0]),
                "{model}"
            );
        }
    }

    #[cfg(all(feature = "pal4", vulkan))]
    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn pal4_stock_toe_box_keeps_its_rigid_frame_and_depth_state() {
        use crate::loaders::Pal4TextureResolver;
        use radiance::{
            math::Transform,
            rendering::{DepthMode, HeadlessSceneRenderer},
            scene::{CoreScene, ISceneExt},
        };

        let vfs = packfs::init_virtual_fs(std::env::var("PAL4_ASSET_ROOT").unwrap(), None);
        let mut renderer = HeadlessSceneRenderer::try_new(128, 128).unwrap();
        let factory = renderer.factory();
        let path = Path::new("/gamedata/PALActor/429/429.dff");
        let chunks = read_dff_model(&vfs, path).unwrap();
        let (actor, _) = create_pal4_actor_entity_from_dff_chunks(
            &factory,
            &vfs,
            path,
            "429".into(),
            &DffLoaderConfig::new(&Pal4TextureResolver),
            &chunks,
            true,
        );
        actor.update_world_transform(&Transform::new());
        let mut pending = vec![actor.clone()];
        let mut toe = None;
        while let Some(entity) = pending.pop() {
            pending.extend(entity.children());
            if entity.name() != "Bip01 L Toe0" {
                continue;
            }
            let component = entity.get_component(IStaticMeshComponent::uuid()).unwrap();
            let geometries = component.inner::<StaticMeshComponent>().get_geometries();
            let [geometry] = &*geometries else {
                panic!("expected one rigid toe draw");
            };
            assert_eq!(geometry.vertices.count(), 24);
            assert_eq!(geometry.indices.len(), 36);
            assert_eq!(geometry.material.blend(), BlendMode::Opaque);
            assert_eq!(geometry.material.depth(), DepthMode::TestWrite);
            assert_eq!(geometry.material.cull(), CullMode::Back);
            let transform = entity.world_transform();
            let mut min = [f32::INFINITY; 3];
            let mut max = [f32::NEG_INFINITY; 3];
            for i in 0..geometry.vertices.count() {
                let p =
                    Vec3::crossed_mat(geometry.vertices.position(i).unwrap(), transform.matrix());
                for (axis, pos) in [p.x, p.y, p.z].into_iter().enumerate() {
                    min[axis] = min[axis].min(pos);
                    max[axis] = max[axis].max(pos);
                }
            }
            let spans = std::array::from_fn::<_, 3, _>(|axis| max[axis] - min[axis]);
            assert!(
                spans
                    .into_iter()
                    .zip([0.37, 0.50, 0.50])
                    .all(|(actual, wanted)| { (actual - wanted).abs() < 0.025 }),
                "{min:?}..{max:?} spans {spans:?}"
            );
            let center = Vec3::new(
                (min[0] + max[0]) * 0.5,
                (min[1] + max[1]) * 0.5,
                (min[2] + max[2]) * 0.5,
            );
            drop(geometries);
            assert!(toe.replace((entity, center)).is_none());
            println!("429 rigid toe box model bounds: {min:?}..{max:?}");
        }
        let (toe, center) = toe.expect("stock 429 toe box must remain a separate rigid draw");
        let scene = CoreScene::create();
        scene.add_entity(actor);
        scene.load();
        scene.update(0.0);
        let clear = [1.0, 0.0, 1.0, 1.0];
        for span in [2.0, 150.0] {
            let mut coverage = Vec::new();
            for angle in 0..8 {
                let angle = angle as f32 * std::f32::consts::FRAC_PI_4;
                let eye = Vec3::add(
                    &center,
                    &Vec3::new(100.0 * angle.sin(), 0.0, 100.0 * angle.cos()),
                );
                {
                    let mut camera = scene.camera_mut();
                    camera.set_aspect(1.0);
                    camera.set_orthographic(span);
                    camera.set_clip_planes(1.0, 500.0);
                    camera.transform_mut().set_position(&eye).look_at(&center);
                }
                toe.set_visible(true);
                let with_toe = renderer.render_scene_rgba(&scene, clear);
                toe.set_visible(false);
                let without_toe = renderer.render_scene_rgba(&scene, clear);
                coverage.push(
                    with_toe
                        .chunks_exact(4)
                        .zip(without_toe.chunks_exact(4))
                        .filter(|(a, b)| a != b)
                        .count(),
                );
            }
            if span == 2.0 {
                assert!(coverage.iter().any(|&count| count > 0), "{coverage:?}");
            }
            println!("429 orthographic span {span}: {coverage:?} toe pixels");
        }
    }

    fn make_material(diffuse_name: &str, lightmap_name: &str) -> RwMaterial {
        RwMaterial {
            texture: Some(RwTexture {
                name: diffuse_name.to_string(),
                ..RwTexture::default()
            }),
            lightmap: Some(RwTexture {
                name: lightmap_name.to_string(),
                ..RwTexture::default()
            }),
            matfx_type: Some(4),
            ..RwMaterial::default()
        }
    }

    #[test]
    fn texture_key_is_unique_per_model_path_and_slot() {
        // Same bare atlas name, different model_path → different keys.
        let a = pal4_bsp_texture_key(
            Path::new("/gamedata/PALWorld/Q01/Q01/Q01.bsp"),
            "lm",
            "Object01LightingMap",
        );
        let b = pal4_bsp_texture_key(
            Path::new("/gamedata/PALWorld/M01/1/1.bsp"),
            "lm",
            "Object01LightingMap",
        );
        assert_ne!(
            a, b,
            "same atlas name across two scenes must hash distinctly"
        );

        // Different slot → different key even at the same model_path.
        let lm = pal4_bsp_texture_key(Path::new("/foo/bar.bsp"), "lm", "s01");
        let df = pal4_bsp_texture_key(Path::new("/foo/bar.bsp"), "df", "s01");
        assert_ne!(lm, df, "slot tag must disambiguate lightmap vs diffuse");

        // Bare name participates verbatim — useful for grep/debug.
        assert!(a.contains("Object01LightingMap"));
        assert!(a.contains("Q01"));
    }

    #[test]
    fn pal5_normal_map_sidecar_selects_normal_material() {
        let vfs = MiniFs::new(false);
        let resolver = ConstResolver(one_by_one_png());
        let texture = RwTexture {
            name: "parity_actor".to_string(),
            ..RwTexture::default()
        };

        let material = load_material_texture(
            &texture,
            None,
            &vfs,
            Path::new("/Model/NpcP5/parity/parity.dff"),
            &resolver,
            true,
            true,
            &crate::programs::PAL5_NORMAL_LIT_PROGRAM,
        );

        assert_eq!(
            material.program(),
            &crate::programs::PAL5_NORMAL_LIT_PROGRAM
        );
        assert_eq!(material.textures().len(), 2);
        assert_eq!(material.textures()[1].name(), "parity_actor_N");

        let sampler = rw_sampler_def(&texture);
        assert_eq!(material.samplers(), &[sampler.clone(), sampler]);
    }

    #[test]
    fn authored_matfx_normal_map_uses_its_sampler_without_sidecar_opt_in() {
        let vfs = MiniFs::new(false);
        let resolver = ConstResolver(one_by_one_png());
        let normal = RwTexture {
            name: "CTJp5_n".into(),
            address_mode_u: 3,
            address_mode_v: 2,
            filter_mode: 1,
            ..Default::default()
        };
        for mask_name in ["", "matfx-regression-mask"] {
            let diffuse = RwTexture {
                name: "CTJp5_d".into(),
                mask_name: mask_name.into(),
                ..Default::default()
            };
            let material = load_material_texture(
                &diffuse,
                Some(&normal),
                &vfs,
                Path::new("/Model/ArmsP5/JYF/CTJ.dff"),
                &resolver,
                true,
                false,
                &crate::programs::PAL5_NORMAL_LIT_PROGRAM,
            );
            assert_eq!(
                material.program(),
                &crate::programs::PAL5_NORMAL_LIT_PROGRAM
            );
            assert_eq!(material.textures()[1].name(), "CTJp5_n");
            assert_eq!(
                material.samplers(),
                &[rw_sampler_def(&diffuse), rw_sampler_def(&normal)]
            );
        }
    }

    #[test]
    #[cfg(not(vita))]
    fn authored_dual_uv_material_does_not_depend_on_normal_map_sidecars() {
        use radiance::rendering::TEXTURED_DUAL_UV_PROGRAM;

        let vfs = MiniFs::new(false);
        let resolver = ConstResolver(one_by_one_png());
        let factory: Rc<dyn ComponentFactory> = Rc::new(UnrenderedFactory);
        let vertices = vec![
            Vec3f {
                x: 0.,
                y: 0.,
                z: 1.
            };
            3
        ];
        let triangles = [Triangle {
            index: [0, 1, 2],
            material: 0,
        }];
        let uvs = vec![
            vec![TexCoord { u: 0., v: 0. }; 3],
            vec![TexCoord { u: 1., v: 1. }; 3],
        ];
        let mut materials = [RwMaterial {
            color: u32::MAX,
            texture: Some(RwTexture {
                name: "dual-uv-mask".into(),
                ..Default::default()
            }),
            dual_uv_texture: Some(RwTexture {
                name: "dual-uv-color".into(),
                ..Default::default()
            }),
            dual_uv_blend: Some([2, 2]),
            ..Default::default()
        }];

        for (texcoords, blend, dual) in [
            (&uvs[..], [2, 2], true),
            (&uvs[..1], [2, 2], false),
            (&uvs[..], [5, 6], false),
        ] {
            materials[0].dual_uv_blend = Some(blend);
            let entity = CoreEntity::create("dual UV".into(), true);
            create_geometry_internal(
                entity.clone(),
                &factory,
                &vertices,
                Some(&vertices),
                None,
                &triangles,
                texcoords,
                &materials,
                None,
                &vfs,
                Path::new("dual.dff"),
                &resolver,
                None,
                None,
                true,
                false,
                false,
                None,
                false,
                false,
                None,
                None,
                None,
                None,
                None,
            );
            let component = entity.get_component(IStaticMeshComponent::uuid()).unwrap();
            let meshes = component.inner::<StaticMeshComponent>().get_geometries();
            let material = &meshes[0].material;
            assert_eq!(material.program() == &TEXTURED_DUAL_UV_PROGRAM, dual);
            if dual {
                assert_eq!(material.blend(), BlendMode::Additive);
                assert_eq!(material.textures()[1].name(), "dual-uv-color");
            }
        }
    }

    #[test]
    fn pal5_live_packet_point_uses_each_instances_modelling_placement() {
        let make_instance = |position: Vec3| {
            let container = CoreEntity::create("model".into(), true);
            let root = CoreEntity::create("modelling root".into(), true);
            let draw = CoreEntity::create("draw".into(), true);
            root.attach(draw.clone());
            container.attach(root.clone());
            container.transform().borrow_mut().set_position(&position);
            container.update_world_transform(&radiance::math::Transform::new());
            let placement = Pal5ClumpPlacementSource {
                container: Rc::downgrade(&container.transform()),
                root: Some(Pal5ClumpRootSource {
                    frame_index: 3,
                    authored_local: Mat44::new_identity(),
                    current_local: Rc::downgrade(&root.transform()),
                }),
                skin_in_modelling_space: true,
            };
            (container, root, draw, placement)
        };
        let (model, root, draw, mut placement) = make_instance(Vec3::new(1., 2., 3.));
        let (other_model, _, other_draw, other) = make_instance(Vec3::new(7., 8., 9.));
        assert_eq!(
            placement.live_packet_point(&draw, false),
            Some([1., 2., 3.])
        );
        assert_eq!(Pal5SkinAtomicSource::live_packet_point(&other_draw), None);
        other_draw
            .inner::<CoreEntity>()
            .set_user_data(Some(Rc::new(Pal5SkinAtomicSource {
                clump: Rc::new(Pal5SkinClumpSource {
                    clump_index: 0,
                    atomics: Box::new([]),
                    placement: Some(other),
                }),
                atomic_index: 0,
                frame_index: 3,
                geometry_index: 0,
            })));
        assert_eq!(
            Pal5SkinAtomicSource::live_packet_point(&other_draw),
            Some([7., 8., 9.])
        );
        assert_eq!(placement.live_packet_point(&other_draw, false), None);

        model
            .transform()
            .borrow_mut()
            .set_position(&Vec3::new(4., 5., 6.));
        model.update_world_transform(&radiance::math::Transform::new());
        assert_eq!(
            placement.live_packet_point(&draw, false),
            Some([4., 5., 6.])
        );

        placement.skin_in_modelling_space = false;
        assert_eq!(placement.live_packet_point(&draw, false), None);
        placement.skin_in_modelling_space = true;
        root.transform()
            .borrow_mut()
            .set_position(&Vec3::new(0., 1., 0.));
        model.update_world_transform(&radiance::math::Transform::new());
        assert_eq!(placement.live_packet_point(&draw, false), None);

        placement.root.as_mut().unwrap().authored_local = *root.transform().borrow().matrix();
        assert_eq!(placement.live_packet_point(&draw, false), None);
        assert_eq!(placement.live_packet_point(&draw, true), Some([4., 5., 6.]));
        assert_eq!(placement.live_packet_point(&other_draw, true), None);
        root.transform()
            .borrow_mut()
            .set_position(&Vec3::new(0., 2., 0.));
        model.update_world_transform(&radiance::math::Transform::new());
        assert_eq!(placement.live_packet_point(&draw, true), None);

        let mut ancestor = radiance::math::Transform::new();
        ancestor.set_position(&Vec3::new(0., 1., 0.));
        other_model.update_world_transform(&ancestor);
        assert_eq!(Pal5SkinAtomicSource::live_packet_point(&other_draw), None);
    }

    #[test]
    fn eft_skin_keeps_material_subsets_on_one_atomic_entity() {
        let factory: Rc<dyn ComponentFactory> = Rc::new(UnrenderedFactory);
        let resolver = ConstResolver(one_by_one_png());
        let vertices = vec![
            Vec3f {
                x: 0.,
                y: 0.,
                z: 0.
            };
            3
        ];
        let texcoords = vec![vec![TexCoord { u: 0., v: 0. }; 3]];
        let triangles = [
            Triangle {
                index: [0, 1, 2],
                material: 1,
            },
            Triangle {
                index: [2, 1, 0],
                material: 0,
            },
        ];
        let materials = [RwMaterial::default(), RwMaterial::default()];
        for (keep_atomic, expected_children) in [(true, 1), (false, 2)] {
            let entity = CoreEntity::create("skin parent".into(), true);
            let clump = Rc::new(Pal5SkinClumpSource {
                clump_index: 1,
                placement: None,
                atomics: Box::new([]),
            });
            let atomic = Rc::new(Pal5SkinAtomicSource {
                clump: clump.clone(),
                atomic_index: 3,
                frame_index: 2,
                geometry_index: 4,
            });
            let skin = SkinnedMeshInfo {
                pal5_source: Some(atomic.clone()),
                armature: ComRc::from_object(ArmatureComponent::new(
                    entity.clone(),
                    CoreEntity::create("skin root".into(), false),
                    vec![],
                )),
                keep_atomic,
                pal5_lighting: false,
                #[cfg(all(feature = "pal4", any(vulkan, vita)))]
                pal4_lighting: None,
                v_weights: vec![],
                v_bone_indices: vec![],
                bond_poses: vec![],
            };
            create_geometry_internal(
                entity.clone(),
                &factory,
                &vertices,
                None,
                None,
                &triangles,
                &texcoords,
                &materials,
                Some(skin),
                &MiniFs::new(false),
                Path::new("skin.dff"),
                &resolver,
                None,
                None,
                false,
                false,
                false,
                None,
                false,
                false,
                None,
                None,
                None,
                None,
                None,
            );
            let children = entity.children();
            assert_eq!(children.len(), expected_children);
            for child in children {
                assert!(child.get_component(ISkinnedMeshComponent::uuid()).is_some());
                let source = child
                    .inner::<CoreEntity>()
                    .user_data::<Pal5SkinAtomicSource>()
                    .unwrap();
                assert!(Rc::ptr_eq(&source, &atomic));
                assert!(Rc::ptr_eq(&source.clump, &clump));
                assert_eq!(
                    (
                        source.clump.clump_index,
                        source.atomic_index,
                        source.frame_index,
                        source.geometry_index
                    ),
                    (1, 3, 2, 4)
                );
            }
        }
    }

    #[test]
    fn uv_anim_material_uses_plugin_binding_and_is_automatically_unique() {
        let factory: Rc<dyn ComponentFactory> = Rc::new(UnrenderedFactory);
        let resolver = ConstResolver(one_by_one_png());
        let vfs = MiniFs::new(false);
        let vertices = vec![
            Vec3f {
                x: 0.,
                y: 0.,
                z: 0.,
            };
            3
        ];
        let texcoords = vec![vec![TexCoord { u: 0., v: 0. }; 3]];
        let triangles = [Triangle {
            index: [0, 1, 2],
            material: 0,
        }];
        let build = |has_uv_anim: bool| {
            let entity = CoreEntity::create("uv".into(), true);
            let material = RwMaterial {
                texture: Some(RwTexture {
                    name: "water".into(),
                    ..Default::default()
                }),
                userdata_name: Some("editor name".into()),
                uv_anim_name: has_uv_anim.then(|| "water".into()),
                ..Default::default()
            };
            create_geometry_internal(
                entity.clone(),
                &factory,
                &vertices,
                None,
                None,
                &triangles,
                &texcoords,
                std::slice::from_ref(&material),
                None,
                &vfs,
                Path::new("water.dff"),
                &resolver,
                None,
                None,
                false,
                false,
                false,
                None,
                false,
                false,
                None,
                None,
                None,
                None,
                None,
            );
            let component = entity.get_component(IStaticMeshComponent::uuid()).unwrap();
            component.inner::<StaticMeshComponent>().get_geometries()[0]
                .material
                .clone()
        };

        let static_a = build(false);
        let static_b = build(false);
        assert_eq!(static_a.uv_animation_binding(), None);
        assert_eq!(static_a.unique_nonce(), None);
        assert_eq!(static_b.unique_nonce(), None);

        let anim_a = build(true);
        let anim_b = build(true);
        assert_eq!(anim_a.debug_name(), "editor name");
        assert_eq!(anim_a.uv_animation_binding(), Some("water"));
        assert!(anim_a.unique_nonce().is_some());
        assert!(anim_b.unique_nonce().is_some());
        assert_ne!(anim_a.unique_nonce(), anim_b.unique_nonce());
    }

    #[test]
    fn non_pal5_dynamic_material_ignores_normal_sidecar() {
        let vfs = MiniFs::new(false);
        let resolver = ConstResolver(one_by_one_png());
        let texture = RwTexture {
            name: "ordinary_actor".to_string(),
            ..RwTexture::default()
        };

        let material = load_material_texture(
            &texture,
            None,
            &vfs,
            Path::new("/ordinary.dff"),
            &resolver,
            true,
            false,
            &crate::programs::PAL5_NORMAL_LIT_PROGRAM,
        );

        assert_eq!(
            material.program(),
            &radiance::rendering::TEXTURED_DYNAMIC_LIT_PROGRAM
        );
        assert_eq!(material.textures().len(), 1);
    }

    #[test]
    fn pal5_tangents_follow_u_direction_in_bind_pose() {
        use radiance::components::mesh::TexCoord;
        let vertices = [
            Vec3::new(0.0, 0.0, 0.0),
            Vec3::new(1.0, 0.0, 0.0),
            Vec3::new(0.0, 1.0, 0.0),
        ];
        let normals = [Vec3::new(0.0, 0.0, 1.0); 3];
        let texcoords = [
            TexCoord::new(0.0, 0.0),
            TexCoord::new(1.0, 0.0),
            TexCoord::new(0.0, 1.0),
        ];
        let triangle = Triangle {
            index: [0, 1, 2],
            material: 0,
        };

        let tangents = generate_tangents(&vertices, &normals, &texcoords, &[triangle]);
        assert!(tangents.iter().all(|tangent| (tangent.x - 1.0).abs() < 1e-5
            && tangent.y.abs() < 1e-5
            && tangent.z.abs() < 1e-5));
    }

    #[test]
    #[cfg(feature = "pal4")]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn pal4_stock_ordinary_prop_preserves_single_level_dds() {
        use crate::loaders::Pal4TextureResolver;

        let vfs = packfs::init_virtual_fs(std::env::var("PAL4_ASSET_ROOT").unwrap(), None);
        let path = Path::new("/gamedata/PALObject/OT03/OT03.dff");
        let factory: Rc<dyn ComponentFactory> = Rc::new(UnrenderedFactory);
        let chunks = read_dff_model(&vfs, path).unwrap();
        let mut entities = vec![create_pal4_object_entity_from_dff_chunks(
            &factory,
            &vfs,
            path,
            "OT03".into(),
            &DffLoaderConfig::new(&Pal4TextureResolver),
            &chunks,
        )];
        let mut found = false;
        while let Some(entity) = entities.pop() {
            entities.extend(entity.children());
            if let Some(component) = entity.get_component(IStaticMeshComponent::uuid()) {
                for geometry in component
                    .inner::<StaticMeshComponent>()
                    .get_geometries()
                    .iter()
                {
                    if geometry.material.textures()[0]
                        .name()
                        .eq_ignore_ascii_case("OT03")
                    {
                        assert_eq!(
                            geometry.material.program(),
                            &radiance::rendering::TEXTURED_NO_LIGHT_PROGRAM
                        );
                        assert!(geometry.material.textures()[0].base_level_only());
                        found = true;
                    }
                }
            }
        }
        assert!(found, "OT03 did not bind its stock DDS");
    }

    #[test]
    #[cfg(feature = "pal4")]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn pal4_stock_bsp_keeps_single_level_dds_for_diffuse_and_baked_draws() {
        use crate::loaders::Pal4TextureResolver;

        let vfs = packfs::init_virtual_fs(std::env::var("PAL4_ASSET_ROOT").unwrap(), None);
        let path = Path::new("/gamedata/PALWorld/M01/1/1.bsp");
        let mut bytes = Vec::new();
        vfs.open(path).unwrap().read_to_end(&mut bytes).unwrap();
        let worlds = fileformats::rwbs::read_bsp(&bytes).unwrap();
        let material = worlds
            .iter()
            .flat_map(|world| &world.materials)
            .find(|material| {
                material.matfx_type == Some(4)
                    && material
                        .texture
                        .as_ref()
                        .is_some_and(|texture| texture.name.eq_ignore_ascii_case("dimian_ma"))
            })
            .unwrap();
        let plain = load_pal4_bsp_material(
            material,
            BspMaterialMode::Diffuse,
            2,
            &vfs,
            path,
            &Pal4TextureResolver,
        );
        let dual =
            load_lightmap_material_pair(material, [1.0; 3], 0.0, &vfs, path, &Pal4TextureResolver)
                .unwrap();
        assert_eq!(plain.textures().len(), 1);
        assert_eq!(dual.textures().len(), 2);
        assert!(std::sync::Arc::ptr_eq(
            &plain.textures()[0],
            &dual.textures()[1]
        ));
        assert!(
            dual.textures()
                .iter()
                .all(|texture| texture.base_level_only())
        );
    }

    #[test]
    #[cfg(all(feature = "pal4", vulkan))]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn pal4_stock_bsp_lightmap_cutouts_use_zero_alpha_reference() {
        use crate::loaders::{Pal4TextureResolver, bsp::create_entity_from_bsp_model};

        let vfs = packfs::init_virtual_fs(std::env::var("PAL4_ASSET_ROOT").unwrap(), None);
        let factory: Rc<dyn ComponentFactory> = Rc::new(UnrenderedFactory);
        let config = DffLoaderConfig {
            bsp_material_mode: Some(BspMaterialMode::Lightmapped {
                saturation: [1.0; 3],
                brightness: 0.76,
            }),
            ..DffLoaderConfig::new(&Pal4TextureResolver)
        };
        let entity = create_entity_from_bsp_model(
            &factory,
            &vfs,
            "/gamedata/PALWorld/Q01/Q01/Q01.bsp",
            "Q01".into(),
            &config,
        )
        .unwrap();
        let mut count = 0;
        for child in entity.children() {
            let Some(component) = child.get_component(IStaticMeshComponent::uuid()) else {
                continue;
            };
            let meshes = component.inner::<StaticMeshComponent>().get_geometries();
            for mesh in meshes.iter().filter(|mesh| {
                mesh.material.program() == &crate::programs::PAL4_LIGHTMAP_PROGRAM
                    && mesh.material.textures()[1].name().ends_with(":wujian-1")
            }) {
                assert_eq!(mesh.material.blend(), BlendMode::AlphaTest);
                assert_eq!(mesh.material.params().alpha_ref, 0.0);
                count += 1;
            }
        }
        assert!(
            count > 0,
            "Q01 did not bind the stock wujian-1 Dual material"
        );
    }

    #[test]
    fn lightmap_pair_uses_per_scene_keys_for_collision() {
        // Two scenes that ship same-named atlases. The MaterialDefs
        // they produce must reference DISTINCT `TextureDef`s (distinct
        // `Arc<TextureDef>` and distinct cache-key strings) so the
        // global `TextureStore` LRU keeps them separate.
        let vfs = MiniFs::new(false);
        let resolver = ConstResolver(one_by_one_png());
        let material = make_material("s01b", "Object01LightingMap");
        let saturation = [0.73, 0.8, 1.0];

        let path_q01 = PathBuf::from("/gamedata/PALWorld/Q01/Q01/Q01.bsp");
        let path_m01 = PathBuf::from("/gamedata/PALWorld/M01/1/1.bsp");

        let md_q01 =
            load_lightmap_material_pair(&material, saturation, 0.0, &vfs, &path_q01, &resolver)
                .expect("lightmap pair for Q01");
        let md_m01 =
            load_lightmap_material_pair(&material, saturation, 0.0, &vfs, &path_m01, &resolver)
                .expect("lightmap pair for M01");

        assert_eq!(md_m01.params().intensity, 0.0);
        assert_eq!(md_m01.params().tint, [0.73, 0.8, 1.0, 1.0]);
        assert_eq!(md_q01.textures().len(), 2);
        assert_eq!(md_m01.textures().len(), 2);
        assert!(
            md_m01
                .textures()
                .iter()
                .all(|texture| !texture.base_level_only())
        );

        let lm_q01 = md_q01.textures()[0].name();
        let lm_m01 = md_m01.textures()[0].name();
        assert_ne!(
            lm_q01, lm_m01,
            "Q01 and M01 lightmap atlases must have distinct TextureStore keys"
        );
        assert!(
            lm_q01.contains("Q01"),
            "Q01 key should encode its scene path: {}",
            lm_q01
        );
        assert!(
            lm_m01.contains("M01"),
            "M01 key should encode its scene path: {}",
            lm_m01
        );
        assert!(
            lm_q01.contains("Object01LightingMap"),
            "scoped key should still surface the bare atlas name: {}",
            lm_q01,
        );

        // And the diffuse slot is similarly scene-scoped (so `s01b`
        // doesn't collide either).
        let df_q01 = md_q01.textures()[1].name();
        let df_m01 = md_m01.textures()[1].name();
        assert_ne!(df_q01, df_m01, "diffuse keys must also be scene-scoped");

        // Different Arc identity → genuinely separate TextureDef
        // entries in the global store.
        assert!(
            !std::sync::Arc::ptr_eq(&md_q01.textures()[0], &md_m01.textures()[0]),
            "Q01 and M01 lightmap atlases must NOT share an Arc<TextureDef>"
        );
    }

    #[test]
    fn lightmap_pair_requires_dual_type_and_bound_secondary_texture() {
        let path = Path::new("world.bsp");
        let vfs = MiniFs::new(false);
        let resolver = ConstResolver(one_by_one_png());
        let mut material = make_material("surface", "atlas");
        assert!(
            load_lightmap_material_pair(&material, [1.0; 3], 0.0, &vfs, path, &resolver).is_some()
        );

        material.matfx_type = Some(2);
        assert!(
            load_lightmap_material_pair(&material, [1.0; 3], 0.0, &vfs, path, &resolver).is_none()
        );
        material.matfx_type = Some(4);
        material.lightmap = None;
        assert!(
            load_lightmap_material_pair(&material, [1.0; 3], 0.0, &vfs, path, &resolver).is_none()
        );
    }

    #[cfg(all(feature = "pal4", any(vulkan, vita)))]
    #[test]
    fn pal4_ordinary_lighting_preserves_material_and_texture_alpha() {
        use crate::programs::{
            PAL4_ACTOR_LIT_PROGRAM, PAL4_PROP_AMBIENT_PROGRAM, PAL4_PROP_PRELIT_PROGRAM,
        };
        use fileformats::rwbs::FormatFlag;
        use radiance::rendering::{BlendAlphaPolicy, StageZeroAddressing};

        let rgba = [120, 180, 240, 128];
        let mut encoded = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(1, 1, image::Rgba(rgba)))
            .write_to(&mut encoded, image::ImageFormat::Png)
            .unwrap();
        let resolver = ConstResolver(encoded.into_inner());
        let vfs = MiniFs::new(false);
        let path = Path::new("pal4-ordinary-lighting.dff");
        let material = RwMaterial {
            color: u32::from_le_bytes([64, 128, 192, 224]),
            ambient: 0.625,
            texture: Some(fileformats::rwbs::material::Texture {
                name: "fixture".into(),
                ..Default::default()
            }),
            ..Default::default()
        };
        for (skin, prelit, program, mode) in [
            (false, false, &PAL4_PROP_AMBIENT_PROGRAM, 0.0),
            (false, true, &PAL4_PROP_PRELIT_PROGRAM, 0.0),
            (true, false, &PAL4_ACTOR_LIT_PROGRAM, 1.0),
            (true, true, &PAL4_ACTOR_LIT_PROGRAM, 2.0),
        ] {
            let prelit_flag = if prelit { FormatFlag::PRELIT.0 } else { 0 };
            let flags = FormatFlag(
                FormatFlag::LIGHT.0 | FormatFlag::MODULATE_MATERIAL_COLOR.0 | prelit_flag,
            );
            let draw =
                load_pal4_ordinary_lit_material(&material, flags, skin, &vfs, path, &resolver)
                    .unwrap();
            assert_eq!(draw.program(), program);
            assert_eq!(draw.params().ambient, [0.625, mode, 0., 0.]);
            assert_eq!(
                draw.params().tint,
                material
                    .color
                    .to_le_bytes()
                    .map(|value| f32::from(value) / 255.)
            );
            assert_eq!(draw.stage_zero_addressing(), StageZeroAddressing::Authored);
            if program.blend_alpha == BlendAlphaPolicy::StraightAlpha {
                draw.textures()[0].with_image(|image| {
                    assert_eq!(image.unwrap().get_pixel(0, 0).0, rgba);
                });
            }
        }
        let replacement =
            load_pal4_actor_replacement_texture(&vfs, path, &resolver, "expression", true).unwrap();
        replacement.with_image(|image| assert_eq!(image.unwrap().get_pixel(0, 0).0, rgba));
    }

    #[test]
    fn pal4_bsp_fallback_keeps_diffuse_and_prelight_without_an_atlas() {
        struct DiffuseTextures {
            opaque: Vec<u8>,
            cutout: Vec<u8>,
        }
        impl TextureResolver for DiffuseTextures {
            fn resolve_texture(&self, _: &MiniFs, _: &Path, name: &str) -> Option<Vec<u8>> {
                match name {
                    "surface" => Some(self.opaque.clone()),
                    "cutout" => Some(self.cutout.clone()),
                    _ => None,
                }
            }
        }

        let vfs = MiniFs::new(false);
        let cutout =
            image::RgbaImage::from_raw(2, 1, vec![120, 180, 240, 0, 120, 180, 240, 255]).unwrap();
        let mut encoded = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(cutout)
            .write_to(&mut encoded, image::ImageFormat::Png)
            .unwrap();
        let resolver = DiffuseTextures {
            opaque: one_by_one_png(),
            cutout: encoded.into_inner(),
        };
        let factory: Rc<dyn ComponentFactory> = Rc::new(UnrenderedFactory);
        let vertices = vec![
            Vec3f {
                x: 0.,
                y: 0.,
                z: 0.
            };
            3
        ];
        let uvs = vec![vec![TexCoord { u: 0., v: 0. }; 3]; 2];
        let colors = [u32::from_le_bytes([25, 50, 75, 199]); 3];
        let triangles = [Triangle {
            index: [0, 1, 2],
            material: 0,
        }];
        let texture_pair = RwMaterial {
            color: u32::MAX,
            ..make_material("surface", "missing-atlas")
        };
        let lightmapped = BspMaterialMode::Lightmapped {
            saturation: [1.0; 3],
            brightness: 0.0,
        };
        for (material, mode, diffuse, blend) in [
            (
                texture_pair.clone(),
                lightmapped,
                Some("surface"),
                BlendMode::Opaque,
            ),
            (
                texture_pair,
                BspMaterialMode::Diffuse,
                Some("surface"),
                BlendMode::Opaque,
            ),
            (
                RwMaterial {
                    color: u32::MAX,
                    ..make_material("cutout", "missing-atlas")
                },
                lightmapped,
                Some("cutout"),
                BlendMode::AlphaTest,
            ),
            (
                RwMaterial {
                    color: u32::MAX,
                    ..Default::default()
                },
                lightmapped,
                None,
                BlendMode::Opaque,
            ),
        ] {
            let entity = CoreEntity::create("BSP prelight fallback".into(), true);
            create_geometry_internal(
                entity.clone(),
                &factory,
                &vertices,
                None,
                Some((&colors, fileformats::rwbs::FormatFlag::PRELIT)),
                &triangles,
                if diffuse.is_some() { &uvs } else { &[] },
                &[material],
                None,
                &vfs,
                Path::new("bsp-prelight-fallback.bsp"),
                &resolver,
                Some(mode),
                None,
                false,
                false,
                false,
                None,
                false,
                false,
                None,
                None,
                None,
                None,
                None,
            );
            let component = entity.get_component(IStaticMeshComponent::uuid()).unwrap();
            let meshes = component.inner::<StaticMeshComponent>().get_geometries();
            let mesh = &meshes[0];
            assert!(mesh.vertices.tex_coord(0).is_some());
            let program = &crate::programs::PAL4_EFFECT_PROGRAM;
            assert_eq!(mesh.material.program(), program);
            assert_eq!(mesh.material.blend(), blend);
            let [texture] = mesh.material.textures() else {
                panic!("expected a single diffuse binding");
            };
            assert!(texture.name().ends_with(diffuse.unwrap_or("white")));
            if blend == BlendMode::AlphaTest {
                assert_eq!(
                    mesh.material.depth(),
                    radiance::rendering::DepthMode::TestWrite
                );
                assert_eq!(mesh.material.params().alpha_ref, 0.5);
                texture.with_image(|image| {
                    assert_eq!(image.unwrap().get_pixel(0, 0).0, [120, 180, 240, 0]);
                });
            }
            let offset = mesh
                .vertices
                .layout()
                .get_offset(radiance::rendering::VertexComponents::DIFFUSE_ARGB)
                .unwrap();
            assert_eq!(
                mesh.vertices.data()[offset..offset + 4],
                0xc719_324b_u32.to_ne_bytes()
            );
        }
    }

    #[cfg(all(feature = "pal4", vulkan))]
    #[test]
    #[ignore = "requires original Q01 BSP; set PAL4_ASSET_ROOT"]
    fn stock_q01_bsp_meshes_keep_draw_packet_order() {
        use crate::loaders::bsp::BspDrawSectorBounds;

        let vfs = packfs::init_virtual_fs(std::env::var("PAL4_ASSET_ROOT").unwrap(), None);
        let factory: Rc<dyn ComponentFactory> = Rc::new(UnrenderedFactory);
        let config = DffLoaderConfig {
            bsp_material_mode: Some(BspMaterialMode::Diffuse),
            ..DffLoaderConfig::new(&crate::loaders::Pal4TextureResolver)
        };
        let world = super::super::bsp::create_entity_from_bsp_model(
            &factory,
            &vfs,
            "/gamedata/Q01/q01/Q01/Q01.bsp",
            "Q01".into(),
            &config,
        )
        .unwrap();
        let leaves = world.children();
        assert_eq!(leaves.len(), 84);
        for (ordinal, owner) in leaves.iter().enumerate() {
            assert_eq!(
                owner
                    .inner::<CoreEntity>()
                    .user_data::<BspDrawSectorBounds>()
                    .unwrap()
                    .ordinal,
                ordinal
            );
        }
        let leaf = leaves[56]
            .get_component(IStaticMeshComponent::uuid())
            .unwrap();
        let packets = leaf.inner::<StaticMeshComponent>().get_geometries();
        assert_eq!(packets.len(), 16);
        assert_eq!(packets[0].indices.len(), 9);
        assert_eq!(packets[1].indices.len(), 24);
    }

    #[cfg(all(feature = "pal4", vulkan))]
    #[test]
    #[ignore = "requires original PAL4 GOB assets; set PAL4_ASSET_ROOT"]
    fn pal4_gob_secondary_preserves_default_and_selects_pickup_companion() {
        use crate::loaders::{PAL4_RESOURCE_TEXTURE_SAMPLER, Pal4TextureResolver};
        use common::store_ext::StoreExt2;

        let vfs = packfs::init_virtual_fs(std::env::var("PAL4_ASSET_ROOT").unwrap(), None);
        let factory: Rc<dyn ComponentFactory> = Rc::new(UnrenderedFactory);
        let q01 = "/gamedata/Q01/q01/Q01/A.dff";
        let pickup = "/gamedata/PALObject/CKA/CKA.dff";
        for (model, key, file, original, program, expected_draws) in [
            (q01, "t03", "t03.dds", "t03", None, 3),
            (
                pickup,
                "CKA1",
                "CKA1.png",
                "CKA1",
                Some(&crate::programs::PAL4_ENVIRONMENT_PROGRAM),
                1,
            ),
            (
                pickup,
                "missing-secondary",
                "CKA1.png",
                "CKA1",
                Some(&crate::programs::PAL4_ENVIRONMENT_PROGRAM),
                1,
            ),
            (
                pickup,
                "CKA10",
                "CKA10.png",
                "CKA1",
                Some(&crate::programs::PAL4_BUMP_REFLECTION_PROGRAM),
                1,
            ),
        ] {
            let path = Path::new(model);
            let mut chunks = read_dff_model(&vfs, path).unwrap();
            let expected =
                decode_texture_bytes(&vfs.read_to_end(path.with_file_name(file)).unwrap()).unwrap();
            let primary = pal4_reflection::clump_base_texture(&chunks[0]).unwrap();
            assert_eq!(primary.name, original);
            if key == "CKA10" {
                assert_ne!(
                    decode_texture(&vfs, path, original, &Pal4TextureResolver).unwrap(),
                    expected
                );
            }
            let authored_sampler = rw_sampler_def(primary);
            let result = Pal4GobTexture::bind(&vfs, path, &Pal4TextureResolver, &mut chunks, key);
            assert_eq!(result.is_err(), key == "missing-secondary");
            let binding = result.ok().flatten();
            assert_eq!(binding.is_some(), key == "CKA10");
            let (resolver, sampler): (&dyn TextureResolver, _) = if let Some(binding) = &binding {
                (binding, PAL4_RESOURCE_TEXTURE_SAMPLER)
            } else {
                (&Pal4TextureResolver, authored_sampler)
            };
            let entity = create_pal4_object_entity_from_dff_chunks(
                &factory,
                &vfs,
                path,
                key.into(),
                &DffLoaderConfig::new(resolver),
                &chunks,
            );
            let mut entities = vec![entity];
            let mut draws = 0;
            while let Some(entity) = entities.pop() {
                entities.extend(entity.children());
                if let Some(mesh) = entity.get_component(IStaticMeshComponent::uuid()) {
                    for geometry in mesh.inner::<StaticMeshComponent>().get_geometries().iter() {
                        assert_eq!(geometry.material.samplers()[0], sampler);
                        if let Some(program) = program {
                            assert_eq!(geometry.material.program(), program);
                        }
                        if key == "CKA10" {
                            assert_eq!(geometry.material.params().ambient[2..], [0.44, 1.0]);
                        }
                        geometry.material.textures()[0].with_image(|image| {
                            let image = image.unwrap();
                            assert_eq!(image.dimensions(), expected.dimensions());
                            // The ordinary material path can premultiply translucent pixels.
                            assert!(image.pixels().zip(expected.pixels()).all(|(got, want)| {
                                got[3] == want[3] && (want[3] < 255 || got == want)
                            }));
                        });
                        draws += 1;
                    }
                }
            }
            assert_eq!(draws, expected_draws);
        }
    }

    #[cfg(all(feature = "pal4", vulkan))]
    #[test]
    #[ignore = "requires original Q01 A.dff; set PAL4_ASSET_ROOT"]
    fn pal4_gob_secondary_checks_native_first_texture_and_leaves_auxiliaries() {
        use crate::loaders::Pal4TextureResolver;
        use common::store_ext::StoreExt2;

        let vfs = packfs::init_virtual_fs(std::env::var("PAL4_ASSET_ROOT").unwrap(), None);
        let path = Path::new("/gamedata/Q01/q01/Q01/A.dff");
        let mut chunks = read_dff_model(&vfs, path).unwrap();
        let first = chunks[0].atomics.last().unwrap().geometry as usize;
        let later = chunks[0].atomics[0].geometry as usize;
        assert_ne!(first, later);
        let primary = chunks[0].geometries[first].materials[0]
            .texture
            .take()
            .unwrap();
        let bind = |chunks: &mut [Clump], key| {
            Pal4GobTexture::bind(&vfs, path, &Pal4TextureResolver, chunks, key)
        };
        assert!(bind(&mut chunks, "T03").unwrap().is_none());
        assert!(chunks[0].geometries[first].materials[0].texture.is_none());
        chunks[0].geometries[first].materials[0].texture = Some(primary.clone());
        chunks[0].geometries[later].materials[0]
            .texture
            .as_mut()
            .unwrap()
            .name = "T03".into();
        assert!(decode_texture(&vfs, path, "T03", &Pal4TextureResolver).is_some());
        assert!(bind(&mut chunks, "T03").unwrap().is_none());
        assert_eq!(
            chunks[0].geometries[later].materials[0]
                .texture
                .as_ref()
                .unwrap()
                .name,
            "T03"
        );
        chunks[0].geometries[later].materials[0].texture = None;
        chunks[0].geometries[later].materials[0].dual_uv_texture = Some(primary.clone());
        assert!(bind(&mut chunks, "not-a-stock-texture").is_err());
        assert!(chunks[0].geometries[later].materials[0].texture.is_none());
        let binding = bind(&mut chunks, "T03").unwrap().unwrap();
        assert_eq!(
            binding.bytes,
            vfs.read_to_end(path.with_file_name("t03.dds")).unwrap()
        );
        let material = &chunks[0].geometries[later].materials[0];
        assert_eq!(material.texture.as_ref().unwrap().name, binding.binding);
        let secondary = material.dual_uv_texture.as_ref().unwrap();
        assert_eq!(secondary.name, primary.name);
        assert_eq!(
            resolved_dff_sampler(secondary, &binding),
            rw_sampler_def(&primary)
        );
    }

    #[cfg(all(feature = "pal4", vulkan))]
    #[test]
    #[ignore = "requires original Q01 A.dff; set PAL4_ASSET_ROOT"]
    fn stock_q01_gob_frames_preserve_native_callback_history() {
        use crate::{
            compat::rw::deferred::{RwDeferredEntityExt, RwDeferredSceneExt},
            openpal4::field_order::FieldClump,
        };
        use radiance::scene::CoreScene;

        let vfs = packfs::init_virtual_fs(std::env::var("PAL4_ASSET_ROOT").unwrap(), None);
        let factory: Rc<dyn ComponentFactory> = Rc::new(UnrenderedFactory);
        let config = DffLoaderConfig::new(&crate::loaders::Pal4TextureResolver);
        let path = Path::new("/gamedata/Q01/q01/Q01/A.dff");
        let chunks = read_dff_model(&vfs, path).unwrap();
        let [first, second] = ["1", "2"].map(|name| {
            create_pal4_object_entity_from_dff_chunks(
                &factory,
                &vfs,
                path,
                name.into(),
                &config,
                &chunks,
            )
        });
        let first_core = first.inner::<CoreEntity>();
        let second_core = second.inner::<CoreEntity>();
        let scene = CoreScene::create();
        let scene = scene.inner::<CoreScene>();
        let clump = first_core.user_data::<FieldClump>().unwrap();
        let atomics = first.children()[0].children()[0].children();
        assert_eq!(atomics.len(), 3);
        let key = |i: usize| {
            let core = atomics[i].inner::<CoreEntity>();
            assert!(Rc::ptr_eq(&core.user_data::<FieldClump>().unwrap(), &clump));
            let registered_after = clump.registered_after.get()?;
            core.deferred_atomic_sync_key()
                .filter(|&(serial, _, _)| serial > registered_after)
        };
        FieldClump::set_registered(scene, &first, true);
        FieldClump::set_registered(scene, &second, true);
        assert_eq!(key(0), None);
        scene.sync_deferred_frames();
        assert_eq!(
            [key(0), key(1), key(2)],
            [Some((2, 0, 2)), Some((2, 0, 1)), Some((2, 0, 0))]
        );
        assert_eq!(second_core.deferred_frame_sync_serial(), Some(1));

        // Remove/re-add an already dirty root before BeginUpdate. The old
        // ties disappear, but the newer mark on the other root drains first.
        first_core.mark_deferred_frame();
        FieldClump::set_registered(scene, &first, false);
        assert_eq!(key(0), None);
        second_core.mark_deferred_frame();
        FieldClump::set_registered(scene, &first, true);
        assert_eq!(key(0), None);
        scene.sync_deferred_frames();
        assert_eq!(second_core.deferred_frame_sync_serial(), Some(3));
        assert_eq!(key(0), Some((4, 0, 2)));
    }
}

#[cfg(test)]
mod eft_bin_mesh_tests {
    use super::*;
    use fileformats::rwbs::extension::BinMesh;

    #[test]
    fn eft_bin_mesh_preserves_strip_parity_and_sorts_only_converted_lists() {
        let mut strip = BinMesh {
            material: 1,
            indices: vec![5, 4, 3, 3, 3, 0, 1, 2],
        };
        let faces = |strip: &BinMesh| {
            eft_strip_triangles(std::slice::from_ref(strip), 6, 2, Some(3))
                .unwrap()
                .into_iter()
                .map(|triangle| (triangle.material, triangle.index))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            faces(&strip),
            [(1, [5, 4, 3]), (1, [3, 0, 1]), (1, [2, 1, 0])]
        );
        strip.indices.extend([2, 2]);
        assert_eq!(
            faces(&strip),
            [(1, [2, 1, 0]), (1, [3, 0, 1]), (1, [5, 4, 3])]
        );
    }

    #[test]
    fn eft_bin_mesh_rejects_an_invalid_index_even_in_a_degenerate_connector() {
        let strip = BinMesh {
            material: 0,
            indices: vec![0, 1, 2, 2, 3, 3],
        };
        assert!(eft_strip_triangles(&[strip], 3, 1, Some(1)).is_err());
    }

    #[test]
    #[ignore = "requires original HY/hudie/hudie.dff; set PAL4_ASSET_ROOT"]
    fn eft_bin_mesh_preserves_long_skinned_butterfly_strip() {
        let path = std::path::PathBuf::from(std::env::var_os("PAL4_ASSET_ROOT").unwrap())
            .join("gamedata/effect/Effect/clump/HY/hudie/hudie.dff");
        let clumps = read_dff(&std::fs::read(path).unwrap()).unwrap();
        let geometry = &clumps[0].geometries[7];
        let faces = rw_bin_mesh_strip_triangles(geometry, geometry.vertices_count as usize)
            .unwrap()
            .unwrap();
        assert_eq!(faces.len(), 80);
        assert_eq!(
            faces[..4].iter().map(|face| face.index).collect::<Vec<_>>(),
            [[21, 17, 18], [17, 18, 12], [18, 12, 13], [19, 13, 18]]
        );
    }
}

#[cfg(test)]
mod hierarchy_tests {
    use super::*;
    use fileformats::rwbs::frame::FRAME_MATRIX_FLAG_HANIM_BONE;

    fn make_test_frame(parent: i32, matrix_flags: u32) -> Frame {
        Frame {
            right: Vec3f {
                x: 1.0,
                y: 0.0,
                z: 0.0,
            },
            up: Vec3f {
                x: 0.0,
                y: 1.0,
                z: 0.0,
            },
            at: Vec3f {
                x: 0.0,
                y: 0.0,
                z: 1.0,
            },
            pos: Vec3f {
                x: 0.0,
                y: 0.0,
                z: 0.0,
            },
            parent,
            matrix_flags,
            extensions: vec![],
        }
    }

    #[cfg(feature = "pal5-runtime")]
    #[test]
    fn pal5_actor_sphere_uses_all_atomic_frames_and_skips_source_vertex_zero() {
        use fileformats::rwbs::{
            ChunkHeader, ChunkType, FormatFlag, geometry::GeometryMorphTarget,
        };

        let point = |x, y| Vec3f { x, y, z: 0. };
        let mut root = make_test_frame(-1, 0);
        root.pos.x = 50.;
        root.right.x = 2.;
        let mut child = make_test_frame(0, 0);
        child.pos.x = 4.;
        let mut clump = Clump {
            header: ChunkHeader {
                ty: ChunkType::CLUMP,
                length: 0,
                build_number: 0,
                version: 0,
            },
            light_count: 0,
            camera_count: 0,
            camera_frames: vec![],
            frames: vec![root, child],
            geometries: vec![fileformats::rwbs::geometry::Geometry {
                flags: FormatFlag(0),
                vertices_count: 3,
                prelit: None,
                texcoord_sets: vec![],
                triangles: vec![],
                materials: vec![],
                morph_targets: vec![GeometryMorphTarget {
                    bounding_sphere_x: 0.,
                    bounding_sphere_y: 0.,
                    bounding_sphere_z: 0.,
                    radius: 1.,
                    vertices: Some(vec![point(900., 900.), point(0., 0.), point(2., 16.)]),
                    normals: None,
                }],
                extensions: vec![],
            }],
            atomics: (0..2)
                .map(|frame| fileformats::rwbs::atomic::Atomic {
                    frame,
                    geometry: 0,
                    unknown: 0,
                    unknown2: 0,
                    extensions: vec![],
                })
                .collect(),
            extensions: vec![],
        };
        let sphere = pal5_actor_admission_sphere(&clump).unwrap().0;
        assert_eq!(sphere.center, [56., 8., 0.]);
        assert_eq!(sphere.radius, 10.);

        clump.frames[0].parent = 1;
        assert!(pal5_actor_admission_sphere(&clump).is_none());
    }

    #[test]
    fn billboard_crown_reaches_through_nested_frames_to_the_model_origin() {
        let mut frames = [
            make_test_frame(-1, 0),
            make_test_frame(0, 0),
            make_test_frame(1, 0),
        ];
        frames[0].pos.x = 50.0;
        frames[0].right.x = 2.0;
        frames[1].pos.x = 4.0;
        frames[1].pos.y = 12.0;
        frames[2].pos.x = 100.0;
        let entities: Vec<_> = frames
            .iter()
            .map(|frame| {
                let entity = CoreEntity::create("canopy frame".into(), true);
                entity
                    .transform()
                    .borrow_mut()
                    .set_matrix(frame_transform(frame));
                (entity, None)
            })
            .collect();
        let parent_to_tree = billboard_parent_to_tree(&frames, &entities, 2).unwrap();
        let parent_origin = Vec3::crossed_mat(&Vec3::new(0.0, 0.0, 0.0), &parent_to_tree);
        assert_eq!((parent_origin.x, parent_origin.y), (58.0, 12.0));

        frames[0].parent = 1;
        assert!(billboard_parent_to_tree(&frames, &entities, 2).is_none());
    }

    #[test]
    fn frame_attachment_negative_parent_is_clump_root() {
        assert_eq!(frame_attachment(-1, 0), FrameAttachment::ClumpRoot);
        assert_eq!(frame_attachment(-1, 3), FrameAttachment::ClumpRoot);
    }

    #[test]
    fn frame_attachment_self_parent_is_self_parented() {
        assert_eq!(frame_attachment(0, 0), FrameAttachment::SelfParented);
        assert_eq!(frame_attachment(7, 7), FrameAttachment::SelfParented);
    }

    #[test]
    fn frame_attachment_other_parent_is_child() {
        assert_eq!(frame_attachment(2, 5), FrameAttachment::Child(2));
        assert_eq!(frame_attachment(42, 1), FrameAttachment::Child(42));
    }

    #[test]
    fn frame_matrix_flags_bone_bit_round_trips() {
        let bone_frame = make_test_frame(0, FRAME_MATRIX_FLAG_HANIM_BONE);
        let plain_frame = make_test_frame(0, 0);
        assert!(bone_frame.is_hanim_bone());
        assert!(!plain_frame.is_hanim_bone());
    }
}

#[cfg(test)]
mod bond_pose_tests {
    use super::*;

    #[test]
    fn skinned_material_keeps_only_indexed_vertices_and_their_bone_weights() {
        use radiance::components::mesh::{Geometry, TexCoord};
        use radiance::rendering::SimpleMaterialDef;

        let positions = [0., 1., 2., 3., 4.].map(|x| Vec3::new(x, 0., 0.));
        let normals = [Vec3::UP; 5];
        let tangents = [Vec3::new(1., 0., 0.); 5];
        let uvs = vec![
            (0..5).map(|i| TexCoord::new(i as f32, 0.)).collect(),
            (0..5).map(|i| TexCoord::new(0., i as f32)).collect(),
        ];
        let original = Geometry::new_with_tangents(
            &positions,
            Some(&normals),
            Some(&tangents),
            &uvs,
            vec![3, 0, 4, 4, 0, 3],
            SimpleMaterialDef::create2("skin-compaction-test", None),
        );
        let mut compact = original.clone();
        let bones = std::array::from_fn::<_, 5, _>(|i| [i, 7, 0, 0]);
        let weights =
            std::array::from_fn::<_, 5, _>(|i| [i as f32 / 4., 1. - i as f32 / 4., 0., 0.]);
        let (compact_bones, compact_weights) =
            compact_skin_geometry(&mut compact, &bones, &weights);
        assert_eq!(compact.vertices.count(), 3);
        let stride = original.vertices.layout().size();
        for (&old, &new) in original.indices.iter().zip(&compact.indices) {
            let (old, new) = (old as usize, new as usize);
            assert_eq!(compact_bones[new], bones[old]);
            assert_eq!(compact_weights[new], weights[old]);
            assert_eq!(
                &compact.vertices.data()[new * stride..(new + 1) * stride],
                &original.vertices.data()[old * stride..(old + 1) * stride],
            );
        }
    }

    /// A rigid RW bind matrix whose `right`/`up`/`at` rows carry non-zero
    /// padding in their 4th slot — the shape shipped by `PALActor/279`.
    fn matrix_with_padding() -> Matrix44f {
        Matrix44f([
            1.0, 0.0, 0.0, 35.0, // right + padding
            0.0, 1.0, 0.0, -12.5, // up + padding
            0.0, 0.0, 1.0, 7.25, // at + padding
            3.0, 4.0, 5.0, 0.0, // pos + padding
        ])
    }

    #[test]
    fn bond_pose_ignores_rw_matrix_padding() {
        let mat = create_mat44_from_matrix44f(&matrix_with_padding());
        let f = mat.floats();

        // Bottom row must stay affine, not pick up the RW scratch floats.
        assert_eq!([f[3][0], f[3][1], f[3][2], f[3][3]], [0., 0., 0., 1.]);

        // Rotation / translation still land where they should.
        assert_eq!([f[0][0], f[1][1], f[2][2]], [1., 1., 1.]);
        assert_eq!([f[0][3], f[1][3], f[2][3]], [3., 4., 5.]);
    }

    #[test]
    fn bond_pose_with_padding_transforms_points_rigidly() {
        let mat = create_mat44_from_matrix44f(&matrix_with_padding());
        let v = Vec3::crossed_mat(&Vec3::new(1., 2., 3.), &mat);

        // Without the fix the perspective divisor would be
        // 1 + 35.0 - 12.5 + 7.25, shrinking the point by ~30x.
        assert!((v.x - 4.).abs() < 1e-5, "x = {}", v.x);
        assert!((v.y - 6.).abs() < 1e-5, "y = {}", v.y);
        assert!((v.z - 8.).abs() < 1e-5, "z = {}", v.z);
    }
}

#[cfg(test)]
mod foliage_tag_tests {
    use super::parse_prt_texture_id;
    use fileformats::rwbs::{ChunkHeader, ChunkType, extension::UserDataPlugin, frame::Frame};
    use std::io::Cursor;

    #[test]
    fn pal5_foliage_is_a_centered_square_fan_with_atlas_uvs() {
        let (vertices, _, triangles, uv) = super::foliage_card_mesh([0.25, 0.75, 0.125, 0.375]);
        assert_eq!(
            vertices.map(|v| [v.x, v.y, v.z]),
            [
                [-100., 0., 100.],
                [-100., 0., -100.],
                [100., 0., 100.],
                [100., 0., -100.],
                [0., 0., 0.],
            ]
        );
        assert_eq!(
            triangles.map(|t| t.index),
            [[0, 1, 4], [1, 3, 4], [3, 2, 4], [0, 4, 2]]
        );
        assert_eq!(
            uv.iter().map(|t| [t.u, t.v]).collect::<Vec<_>>(),
            [
                [0.25, 0.125],
                [0.25, 0.375],
                [0.75, 0.125],
                [0.75, 0.375],
                [0.5, 0.25]
            ]
        );
    }

    fn tag_extension(key: &str, tag: &str) -> super::Extension {
        tag_extensions(&[(key, tag)])
    }

    fn tag_extensions(tags: &[(&str, &str)]) -> super::Extension {
        let mut data = (tags.len() as u32).to_le_bytes().to_vec();
        for (key, tag) in tags {
            data.extend_from_slice(&(key.len() as u32).to_le_bytes());
            data.extend_from_slice(key.as_bytes());
            data.extend_from_slice(&3u32.to_le_bytes());
            data.extend_from_slice(&1u32.to_le_bytes());
            data.extend_from_slice(&(tag.len() as u32).to_le_bytes());
            data.extend_from_slice(tag.as_bytes());
        }
        let header = ChunkHeader {
            ty: ChunkType::PLUGIN_USERDATA,
            length: data.len() as u32,
            build_number: 0,
            version: 0,
        };
        super::Extension::UserDataPlugin(
            UserDataPlugin::read(&mut Cursor::new(data), header).unwrap(),
        )
    }

    fn frame_with_prt(tag: &str) -> Frame {
        let mut frame = Frame::read(&mut Cursor::new([0u8; 56])).unwrap();
        frame.extensions.push(tag_extension("prt", tag));
        frame
    }

    #[test]
    fn pal5_packet_authored_flags_include_frame_arrays_and_material_zero() {
        let mut frame = Frame::read(&mut Cursor::new([0u8; 56])).unwrap();
        frame.extensions.push(tag_extensions(&[
            ("other", "not a tag"),
            ("prt", "[cx]ignored[*]"),
            ("prt", "[@z~]"),
        ]));
        let materials = [super::Material {
            prt: Some("[^]not User Data array zero".into()),
            first_userdata_string: Some("[*#]".into()),
            ..Default::default()
        }];
        assert_eq!(
            super::pal5_authored_atomic_flags(&frame, &materials),
            (0x140a_0823, 0),
        );
        assert_eq!(super::pal5_authored_tag_flags("[@X(m]"), (0x0200_0000, 4));
        assert_eq!(
            super::pal5_authored_tag_flags("[stqh]"),
            (0xf000_0000, 0x210)
        );
        assert_eq!(super::pal5_authored_tag_flags("[m(*x$]"), (0x2602_0000, 4));
        assert_eq!(super::pal5_authored_tag_flags("[@4m]"), (4, 4));
        assert_eq!(super::pal5_authored_tag_flags("[+]"), (0, 0x2000));
        assert_eq!(super::pal5_authored_tag_flags("[A]"), (0x2000, 0));
        assert_eq!(
            super::pal5_authored_atomic_flags(&frame_with_prt("[*XOG]"), &[]),
            (0x0402_0080, 8),
        );
    }

    #[test]
    fn pal5_collision_tags_use_the_first_frame_or_material_userdata_string() {
        let mut frame = Frame::read(&mut Cursor::new([0u8; 56])).unwrap();
        frame.extensions.push(tag_extensions(&[
            ("arbitrary", "ship"),
            ("prt", "[^]not the first array"),
        ]));
        for (key, tag, hidden) in [
            ("name", "[^~{3}]24 - Default", true),
            ("prt", "[^{3}]24 - Default", true),
            ("anything", "[~^]helper", true),
            ("name", "[$OG]hull", false),
            ("prt", "[($]sail^suffix", false),
            ("prt", "[@^]not a collision tag", false),
        ] {
            let extensions = [tag_extension(key, tag)];
            let material = super::Material {
                first_userdata_string: super::first_userdata_string(&extensions).map(str::to_owned),
                ..Default::default()
            };
            assert_eq!(
                super::is_pal5_collision_atomic(&frame, &[material]),
                hidden,
                "{tag}",
            );
        }
        frame.extensions[0] = tag_extension("arbitrary", "[^]frame");
        assert!(super::is_pal5_collision_atomic(&frame, &[]));
    }

    #[test]
    fn pal5_percent_helpers_use_native_frame_and_material_flags() {
        let flags = |tag: &str| super::Material {
            first_userdata_string: Some(tag.into()),
            ..Default::default()
        };
        assert!(super::is_pal5_percent_helper_atomic(
            &frame_with_prt("[%]box"),
            &[],
        ));
        let socket = frame_with_prt("[@1]box01");
        assert!(super::is_pal5_percent_helper_atomic(
            &socket,
            &[flags("[%]")]
        ));
        assert!(!super::is_pal5_percent_helper_atomic(&socket, &[]));
        assert!(!super::is_pal5_percent_helper_atomic(
            &frame_with_prt("[%]box"),
            &[flags("[h]")],
        ));
        assert!(!super::is_pal5_percent_helper_atomic(
            &frame_with_prt("[@%]not a percent flag"),
            &[],
        ));
    }

    #[test]
    fn effects_and_sockets_do_not_enable_legacy_foliage_lighting() {
        for (tag, foliage) in [
            ("[*]Cylinder05", false),
            ("[*(]Plane08", false),
            ("[(*]Plane04", false),
            ("[@1]Bip01 Prop1", false),
            ("[W]{t42}leaf", true),
            ("[(]plant", true),
            ("[$(]plant", true),
            ("[^]collision", false),
        ] {
            assert_eq!(super::legacy_foliage_lighting(Some(tag)), foliage, "{tag}");
        }
    }

    #[test]
    fn hides_socket_boxes_without_hiding_authored_geometry() {
        use fileformats::rwbs::{FormatFlag, Triangle, geometry::Geometry, material::Material};

        let mut geometry = Geometry {
            flags: FormatFlag::POSITIONS,
            vertices_count: 24,
            prelit: None,
            texcoord_sets: vec![],
            triangles: (0..12)
                .map(|_| Triangle {
                    index: [0, 1, 2],
                    material: 0,
                })
                .collect(),
            materials: vec![Material::default()],
            morph_targets: vec![],
            extensions: vec![],
        };
        let socket = frame_with_prt("[@1]Bip01 Prop1");
        assert!(super::is_prt_socket_box(&socket, &geometry));
        assert!(!super::is_prt_socket_box(
            &frame_with_prt("[W]{t42}leaf"),
            &geometry
        ));
        geometry.vertices_count = 649;
        assert!(!super::is_prt_socket_box(&socket, &geometry));
        geometry.vertices_count = 24;
        geometry.materials[0].texture = Some(fileformats::rwbs::material::Texture {
            filter_mode: 0,
            address_mode_u: 0,
            address_mode_v: 0,
            name: "TJp5_d".into(),
            mask_name: String::new(),
        });
        assert!(!super::is_prt_socket_box(&socket, &geometry));
    }

    #[test]
    fn part_slots_use_the_native_single_lowercase_or_digit_selector() {
        for tag in ["[@1]Bip01 Prop1", "[@2]Bip01 Prop2", "[@z]helper"] {
            assert!(super::has_part_slot(tag), "{tag}");
        }
        for tag in ["[@0]body", "[@Z]body", "[@]body", "body[@1]", "[W]leaf"] {
            assert!(!super::has_part_slot(tag), "{tag}");
        }
    }

    #[test]
    fn parses_wind_leaf_texture_id() {
        assert_eq!(parse_prt_texture_id("[w]{t6140}{s60}leaf02"), Some(6140));
        assert_eq!(parse_prt_texture_id("[W]{t6091}{s90}gushuye03"), Some(6091));
        // `{t..}` without a following `{s..}` still parses.
        assert_eq!(parse_prt_texture_id("[w]{t42}leaf"), Some(42));
    }

    #[test]
    fn rejects_non_texture_tags() {
        assert_eq!(parse_prt_texture_id("[($]Plane12"), None);
        assert_eq!(parse_prt_texture_id("objdefault"), None);
        assert_eq!(parse_prt_texture_id("[w]{snan}"), None);
        assert_eq!(parse_prt_texture_id("[w]{t}"), None);
    }
}
