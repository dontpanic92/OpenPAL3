use std::{
    cell::RefCell,
    collections::HashMap,
    io::{BufReader, Cursor, Read},
    path::{Path, PathBuf},
    rc::Rc,
    sync::Arc,
};

use anyhow::Context;
use common::{read_ext::ReadExt, store_ext::StoreExt2};
use crosscom::ComRc;
use fileformats::{
    binrw::BinRead,
    c00::C00,
    rwbs::{clump::Clump, extension::Extension, frame::Frame, read_dff, uva::UvAnimDict},
    swd5::{
        atp::{AtpEntry, AtpEntryData4, AtpFile},
        fld::{Fld, FldStaticModel, FldTrap},
        flf::FieldFog,
        gll::GllFile,
        gui::GuiLayout,
        map::{Map, MapModel},
        mapsdat::{MapData, MapMusic, MapsData},
        msk::MskFile,
        nav::NavGraph,
    },
};
use mini_fs::{EntryKind, MiniFs, StoreExt};
use radiance::{
    comdef::{IArmatureComponent, IEntity, IEntityExt, IScene},
    components::mesh::skinned_mesh::AnimKeyFrame,
    math::{Mat44, Quaternion, Transform, Vec3},
    rendering::{ComponentFactory, ResolvedTexture, Sprite, TextureDef, TextureStore},
    scene::{CoreScene, Fog},
    utils::SeekRead,
};

use crate::{
    GameType,
    loaders::{
        Swd5TextureResolver, TextureResolver,
        anm::load_anm,
        dff::{
            DffLoaderConfig, DffMaterialDraw, create_entity_from_dff_chunks,
            create_entity_with_material_draw, create_entity_with_shared_skin_pose, frame_transform,
        },
        uv_anim::attach_swd_uv_anim,
    },
};

#[derive(Clone)]
pub struct AtpMotion {
    pub keyframes: Vec<Vec<AnimKeyFrame>>,
    pub looping: bool,
    pub repeat_count: u32,
}

#[derive(Clone, Copy)]
pub(super) struct Swd5BodySphere {
    pub(super) radius: f32,
    pub(super) center_height: f32,
}

pub(super) struct RoleModel {
    pub(super) entity: ComRc<IEntity>,
    pub(super) face_material: Option<DffMaterialDraw>,
    pub(super) body_sphere: Option<Swd5BodySphere>,
}

#[derive(Default)]
pub(super) struct FieldCollision {
    pub(super) msk: Option<MskFile>,
    pub(super) dff_mask: Option<MskFile>,
}

impl FieldCollision {
    pub(super) fn primary(&self) -> Option<&MskFile> {
        self.msk.as_ref().or(self.dff_mask.as_ref())
    }

    pub(super) fn meshes(&self) -> impl Iterator<Item = &MskFile> {
        self.msk.iter().chain(&self.dff_mask)
    }
}

pub struct AssetLoader {
    game: GameType,
    vfs: Rc<MiniFs>,
    component_factory: Rc<dyn ComponentFactory>,
    index: HashMap<i32, AtpEntry>,
    hair_index: Vec<Option<AtpEntry>>,
    face_index: Vec<Option<AtpEntry>>,
    maps: Vec<MapData>,
    map_music: HashMap<u16, MapMusic>,
    missions: Option<GllFile>,
    music_banks: Option<anyhow::Result<Vec<(PathBuf, usize)>>>,
    texture_resolver: Swd5TextureResolver,
    motion_cache: RefCell<HashMap<String, Vec<Vec<AnimKeyFrame>>>>,
    trap_definitions: RefCell<HashMap<i32, Option<FldTrap>>>,
}

impl AssetLoader {
    pub fn new(
        component_factory: Rc<dyn ComponentFactory>,
        vfs: Rc<MiniFs>,
        game: GameType,
    ) -> Rc<Self> {
        let index = Self::load_index(&vfs).unwrap();
        let hair_index = Self::load_atp_file(&vfs, 18);
        let face_index = Self::load_atp_file(&vfs, 19);
        let MapsData {
            maps,
            music: map_music,
        } = Self::load_map_data(&vfs, game).unwrap();
        let missions = Self::load_missions(&vfs);
        let music_banks = (game == GameType::SWDCF).then(|| numbered_music_banks(&vfs));

        Rc::new(Self {
            game,
            vfs,
            component_factory,
            index,
            hair_index,
            face_index,
            maps,
            map_music,
            missions,
            music_banks,
            texture_resolver: Swd5TextureResolver {},
            motion_cache: RefCell::new(HashMap::new()),
            trap_definitions: RefCell::new(HashMap::new()),
        })
    }

    pub fn component_factory(&self) -> Rc<dyn ComponentFactory> {
        self.component_factory.clone()
    }

    pub fn vfs(&self) -> &MiniFs {
        &self.vfs
    }

    pub fn vfs_rc(&self) -> Rc<MiniFs> {
        self.vfs.clone()
    }

    pub fn map_music(&self, map: u16) -> Option<MapMusic> {
        self.map_music.get(&map).copied()
    }

    pub fn load_main_script(&self) -> anyhow::Result<Vec<u8>> {
        let path = self.main_script_path();
        let content = self
            .vfs
            .read_to_end(path)
            .with_context(|| format!("opening SWD main script {path}"))?;
        let mut reader = Cursor::new(content);
        let c00 = C00::read(&mut reader)?;

        let lzo: minilzo_rs::LZO = minilzo_rs::LZO::init()?;
        let out = lzo.decompress(&c00.data, c00.header.original_size as usize)?;

        Ok(out)
    }

    pub fn load_sound(&self, sound_id: i32) -> anyhow::Result<Vec<u8>> {
        let path = format!("/Sound/SoundDB/{}.mp3", sound_id);
        let content = self.vfs.read_to_end(path)?;

        Ok(content)
    }

    pub fn load_music(&self, music_id: i32) -> anyhow::Result<Vec<u8>> {
        let index = usize::try_from(music_id).context("negative SWD music cue")?;
        let path = match &self.music_banks {
            None => Path::new("/Music/Music").join(format!("{index}.mp3")),
            Some(Ok(banks)) => music_bank_member(banks, index)
                .with_context(|| format!("SWD music cue {music_id} is outside the bank indexes"))?,
            Some(Err(error)) => {
                anyhow::bail!("Cannot index SWDCF music banks: {error:#}");
            }
        };
        self.vfs
            .read_to_end(&path)
            .with_context(|| format!("reading SWD music cue {music_id} from {}", path.display()))
    }

    fn read_unfiltered_dff(&self, path: &str) -> anyhow::Result<Vec<Clump>> {
        let mut data = vec![];
        self.vfs
            .open(path)
            .with_context(|| format!("opening DFF {path}"))?
            .read_to_end(&mut data)
            .with_context(|| format!("reading DFF {path}"))?;
        read_dff(&data).with_context(|| format!("parsing DFF {path}"))
    }

    fn read_swd_dff(&self, path: &str) -> anyhow::Result<Vec<Clump>> {
        let mut chunks = self.read_unfiltered_dff(path)?;
        filter_swd_helper_atomics(&mut chunks);
        Ok(chunks)
    }

    fn load_swd_dff(&self, path: &str, name: String) -> anyhow::Result<ComRc<IEntity>> {
        let entity = create_entity_from_dff_chunks(
            &self.component_factory,
            &self.vfs,
            Path::new(path),
            name,
            true,
            &DffLoaderConfig::new(&self.texture_resolver),
            self.read_swd_dff(path)?,
        );
        self.attach_sibling_uva(&entity, Path::new(path));
        Ok(entity)
    }

    fn attach_sibling_uva(&self, entity: &ComRc<IEntity>, dff_path: &Path) {
        let uva = dff_path.with_extension("uva");
        let bytes = self.vfs.read_to_end(&uva).or_else(|error| {
            if error.kind() == std::io::ErrorKind::NotFound
                && let Some(name) = uva.file_name().and_then(|name| name.to_str())
                && name.bytes().any(|byte| byte.is_ascii_uppercase())
            {
                self.vfs
                    .read_to_end(uva.with_file_name(name.to_ascii_lowercase()))
            } else {
                Err(error)
            }
        });
        match bytes {
            Ok(bytes) => match UvAnimDict::read_from_bytes(&bytes) {
                Ok(dict) => attach_swd_uv_anim(entity, &dict),
                Err(error) => log::warn!("Failed to parse {}: {error:#}", uva.display()),
            },
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => (),
            Err(error) => log::warn!("Failed to read {}: {error:#}", uva.display()),
        }
    }

    pub(super) fn load_map_scene(
        &self,
        map: &Map,
        walkmesh: Option<MskFile>,
    ) -> (ComRc<IScene>, FieldCollision) {
        let scene = CoreScene::create();
        let collect_dff_masks =
            walkmesh.is_none() || matches!(self.game, GameType::SWDHC | GameType::SWDCF);
        let mut collision_triangles = Vec::new();
        for model in &map.models {
            let name = model.model_file.to_string();
            let path = format!("/Map/{name}");
            log::debug!("Loading map model: {path}");
            let mut chunks = match self.read_unfiltered_dff(&path) {
                Ok(chunks) => chunks,
                Err(error) => {
                    log::warn!("Failed to load map model {path}: {error:#}");
                    continue;
                }
            };
            let placement = *map_model_transform(model).matrix();
            if collect_dff_masks {
                for chunk in &chunks {
                    if let Err(error) =
                        append_dff_masks(chunk, &placement, &mut collision_triangles)
                    {
                        log::warn!("Failed to load collision mask from {path}: {error:#}");
                    }
                }
            }
            filter_swd_helper_atomics(&mut chunks);
            let dff = create_entity_from_dff_chunks(
                &self.component_factory,
                &self.vfs,
                Path::new(&path),
                name,
                true,
                &DffLoaderConfig::new(&self.texture_resolver),
                chunks,
            );
            dff.transform().borrow_mut().set_matrix(placement);
            self.attach_sibling_uva(&dff, Path::new(&path));
            scene.add_entity(dff);
        }
        (
            scene,
            FieldCollision {
                msk: walkmesh,
                dff_mask: MskFile::from_triangles(collision_triangles),
            },
        )
    }

    fn atp_entry(&self, id: i32) -> Option<&AtpEntry> {
        self.index.get(&id)
    }

    pub(super) fn add_static_field_models(&self, scene: &ComRc<IScene>, models: &[FldStaticModel]) {
        for (i, model) in models.iter().enumerate() {
            let id = model.resource_id;
            let Some(entry) = self.atp_entry(id) else {
                log::warn!("Missing ATP resource {id} for static field model");
                continue;
            };
            if !matches!(entry.data4, Some(AtpEntryData4::Data1(_))) {
                continue;
            }
            let name = format!("field_model_{i}_{id}");
            match self.load_atp_dff(entry, name) {
                Ok(entity) => {
                    entity
                        .transform()
                        .borrow_mut()
                        .set_matrix(static_field_model_transform(model).matrix().clone());
                    scene.add_entity(entity);
                }
                Err(error) => log::warn!("Failed to load static field model {id}: {error:#}"),
            }
        }
    }

    pub fn load_role_name(&self, role_id: i32) -> Option<String> {
        let entry = self.atp_entry(role_id)?;
        let name = entry.data2.as_ref()?.name.as_ref()?;
        Some(name.to_string())
    }

    pub fn load_mission_text(&self, mission_id: i32) -> Option<String> {
        let index = u16::try_from(mission_id).ok()?.checked_sub(1)?;
        let raw = self.missions.as_ref()?.record(usize::from(index))?;
        if raw.is_empty() {
            return None;
        }
        Some(decode_gll_string(raw))
    }

    fn atp_dff_path(&self, entry: &AtpEntry, name: &str) -> anyhow::Result<String> {
        let d41 = match entry.data4.as_ref() {
            Some(AtpEntryData4::Data1(d41)) => d41,
            _ => anyhow::bail!("{name} does not have a Data1 model payload"),
        };
        let raw_path = d41
            .file
            .as_ref()
            .and_then(|f| f.path.as_ref())
            .ok_or_else(|| anyhow::anyhow!("{name} has no model path"))?
            .to_string();

        self.resolve_model_path(&raw_path)
    }

    fn load_atp_dff(&self, entry: &AtpEntry, name: String) -> anyhow::Result<ComRc<IEntity>> {
        let path = self.atp_dff_path(entry, &name)?;
        self.load_swd_dff(&path, name)
    }

    pub(super) fn load_weapon_dff(&self, id: i32) -> anyhow::Result<ComRc<IEntity>> {
        let entry = self
            .atp_entry(id)
            .with_context(|| format!("No ATP entry for weapon {id}"))?;
        self.load_atp_dff(entry, format!("weapon_{id}"))
    }

    pub(super) fn load_trap_dff(
        &self,
        instance_id: i32,
        resource_id: i32,
    ) -> Option<ComRc<IEntity>> {
        let Some(entry) = self.atp_entry(resource_id) else {
            log::warn!("Missing ATP resource {resource_id} for trap {instance_id}");
            return None;
        };
        if !matches!(entry.data4, Some(AtpEntryData4::Data1(_))) {
            return None;
        }
        match self.load_atp_dff(entry, format!("field_trap_{instance_id}")) {
            Ok(entity) => Some(entity),
            Err(error) => {
                log::warn!("Failed to load trap {instance_id} model {resource_id}: {error:#}");
                None
            }
        }
    }

    pub(super) fn find_transferred_trap(&self, id: i32) -> Option<FldTrap> {
        if matches!(
            self.atp_entry(id).and_then(|entry| entry.data4.as_ref()),
            Some(AtpEntryData4::Data1(_))
        ) {
            return None;
        }
        self.trap_definitions
            .borrow_mut()
            .entry(id)
            .or_insert_with(|| {
                self.maps
                    .iter()
                    .find_map(|map| match self.load_fld(i32::from(map.id)) {
                        Ok(fld) => fld
                            .contents
                            .traps
                            .into_iter()
                            .find(|trap| trap.instance_id == id),
                        Err(error) => {
                            log::debug!(
                                "Skipping field {} while locating trap {id}: {error:#}",
                                map.id
                            );
                            None
                        }
                    })
            })
            .clone()
    }

    pub(super) fn load_role_dff(&self, role_id: i32) -> anyhow::Result<RoleModel> {
        let entry = self
            .atp_entry(role_id)
            .ok_or_else(|| anyhow::anyhow!("No ATP entry for role {role_id}"))?;
        let name = format!("role_{role_id}");
        let path = self.atp_dff_path(entry, &name)?;
        if self.game != GameType::SWD5 {
            return Ok(RoleModel {
                entity: self.load_swd_dff(&path, name)?,
                face_material: None,
                body_sphere: None,
            });
        }
        let chunks = self.read_swd_dff(&path)?;
        let model_path = Path::new(&path);
        let face_slot = model_path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .and_then(|stem| swd5_face_slot(chunks.first()?, stem));
        let body_sphere = match chunks
            .first()
            .context("role DFF has no body clump")
            .and_then(|chunk| swd5_body_sphere(chunk, role_id))
        {
            Ok(sphere) => Some(sphere),
            Err(error) => {
                log::warn!("Role {role_id} ({path}) has no usable collision sphere: {error:#}");
                None
            }
        };
        let (entity, face_material) = create_entity_with_material_draw(
            &self.component_factory,
            &self.vfs,
            model_path,
            name,
            &DffLoaderConfig::new(&self.texture_resolver),
            &chunks,
            face_slot,
        );
        self.attach_sibling_uva(&entity, model_path);
        Ok(RoleModel {
            entity,
            face_material,
            body_sphere,
        })
    }

    pub(super) fn load_role_face_texture(&self, face_id: i32) -> anyhow::Result<Arc<TextureDef>> {
        let Some(AtpEntryData4::Data5(face)) = self
            .atp_entry(face_id)
            .and_then(|entry| entry.data4.as_ref())
        else {
            anyhow::bail!("No ATP texture record for face {face_id}");
        };
        let Some([frame]) = face.unknown3.as_deref() else {
            anyhow::bail!("Face {face_id} is not a single texture frame");
        };
        anyhow::ensure!(
            frame.dword[1..] == [0, 0] && frame.float == [1., 1.],
            "Face {face_id} does not cover its full texture"
        );
        let path = face
            .unknown9
            .as_ref()
            .and_then(|paths| paths.get(frame.dword[0] as usize))
            .with_context(|| format!("Face {face_id} has no texture path"))?
            .path
            .to_string();
        let name = extract_file_name(&path)
            .and_then(|name| Path::new(name).file_stem())
            .and_then(|name| name.to_str())
            .with_context(|| format!("Invalid face texture path {path}"))?
            .to_ascii_lowercase();

        TextureStore::get_or_try_resolve(&format!("swd5-face/{name}"), false, || {
            let image = self
                .texture_resolver
                .resolve_texture(&self.vfs, Path::new(""), &name)
                .and_then(|bytes| self.texture_resolver.decode_texture(bytes))
                .with_context(|| format!("Loading face {face_id} texture {name}"))?;
            Ok(ResolvedTexture::Asset {
                name,
                image,
                cacheable: true,
            })
        })
    }

    pub(super) fn load_role_hair_dff(
        &self,
        role_id: i32,
        body_armature: Option<&ComRc<IArmatureComponent>>,
    ) -> Option<ComRc<IEntity>> {
        if role_id <= 0 {
            return None;
        }
        let entry = self.hair_index.get((role_id - 1) as usize)?.as_ref()?;
        let name = format!("role_{role_id}_hair");
        let load = || -> anyhow::Result<_> {
            let path = self.atp_dff_path(entry, &name)?;
            let Some(body_armature) = body_armature else {
                return self.load_swd_dff(&path, name);
            };
            let entity = create_entity_with_shared_skin_pose(
                &self.component_factory,
                &self.vfs,
                Path::new(&path),
                name,
                &DffLoaderConfig::new(&self.texture_resolver),
                &self.read_swd_dff(&path)?,
                body_armature,
            );
            self.attach_sibling_uva(&entity, Path::new(&path));
            Ok(entity)
        };
        match load() {
            Ok(e) => Some(e),
            Err(err) => {
                log::debug!("No hair DFF for role {role_id}: {err}");
                None
            }
        }
    }

    pub fn load_role_face_dff(&self, role_id: i32) -> Option<ComRc<IEntity>> {
        if role_id <= 0 {
            return None;
        }
        let entry = self.face_index.get((role_id - 1) as usize)?.as_ref()?;
        match self.load_atp_dff(entry, format!("role_{role_id}_face")) {
            Ok(e) => Some(e),
            Err(err) => {
                log::debug!("No face DFF for role {role_id}: {err}");
                None
            }
        }
    }

    fn load_atp_motion(
        &self,
        entry: &AtpEntry,
        motion_id: i32,
        label: &str,
    ) -> anyhow::Result<AtpMotion> {
        let d41 = match entry.data4.as_ref() {
            Some(AtpEntryData4::Data1(d41)) => d41,
            _ => anyhow::bail!("{label} does not have a Data1 payload"),
        };
        let sub_file = d41
            .sub_files
            .as_ref()
            .and_then(|subs| subs.iter().find(|sf| sf.unknown3 == Some(motion_id as u32)))
            .ok_or_else(|| anyhow::anyhow!("Motion {motion_id} not found for {label}"))?;
        let raw_path = sub_file
            .path
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("Motion {motion_id} for {label} has no path"))?
            .to_string();
        let file_name = extract_file_name(&raw_path).ok_or_else(|| {
            anyhow::anyhow!("Invalid motion path for {label}/{motion_id}: {raw_path}")
        })?;

        let vfs_path = self.resolve_fmb_path("/Motion/Model", file_name)?;
        let keyframes = if let Some(cached) = self.motion_cache.borrow().get(&vfs_path) {
            cached.clone()
        } else {
            let loaded = load_anm(&self.vfs, &vfs_path)?;
            self.motion_cache
                .borrow_mut()
                .insert(vfs_path, loaded.clone());
            loaded
        };
        let looping = sub_file
            .unknown5
            .map_or(true, |count| count == u32::MAX || count == 0);
        let repeat_count = if looping {
            1
        } else {
            sub_file.unknown5.unwrap_or(1).max(1)
        };
        Ok(AtpMotion {
            keyframes,
            looping,
            repeat_count,
        })
    }

    /// Load a role's motion keyframes and playback metadata
    /// (`unknown5 == u32::MAX` or `0` in the ATP sub-file record means looping).
    pub fn load_role_motion(&self, role_id: i32, motion_id: i32) -> anyhow::Result<AtpMotion> {
        let entry = self
            .atp_entry(role_id)
            .ok_or_else(|| anyhow::anyhow!("No ATP entry for role {role_id}"))?;
        self.load_atp_motion(entry, motion_id, &format!("role {role_id}"))
    }

    pub(super) fn load_trap_motion(
        &self,
        resource_id: i32,
        motion_id: i32,
    ) -> anyhow::Result<AtpMotion> {
        let entry = self
            .atp_entry(resource_id)
            .ok_or_else(|| anyhow::anyhow!("No ATP entry for trap resource {resource_id}"))?;
        self.load_atp_motion(entry, motion_id, &format!("trap resource {resource_id}"))
    }

    pub fn load_role_hair_motion(&self, role_id: i32, motion_id: i32) -> Option<AtpMotion> {
        if role_id <= 0 {
            return None;
        }
        let entry = self.hair_index.get((role_id - 1) as usize)?.as_ref()?;
        self.load_atp_motion(entry, motion_id, &format!("role {role_id} hair"))
            .ok()
    }

    pub fn load_role_face_motion(&self, role_id: i32, motion_id: i32) -> anyhow::Result<AtpMotion> {
        if role_id <= 0 {
            anyhow::bail!("Invalid role_id {role_id} for face motion");
        }
        let entry = self
            .face_index
            .get((role_id - 1) as usize)
            .and_then(|e| e.as_ref())
            .ok_or_else(|| anyhow::anyhow!("No face ATP entry for role {role_id}"))?;
        self.load_atp_motion(entry, motion_id, &format!("role {role_id} face"))
    }

    fn resolve_model_path(&self, raw_path: &str) -> anyhow::Result<String> {
        let normalized = raw_path
            .trim()
            .replace('\\', "/")
            .trim_start_matches("./")
            .trim_start_matches('/')
            .to_string();
        if !normalized.is_empty() {
            let loose = format!("/Model/{normalized}");
            if self.vfs.open(&loose).is_ok() {
                return Ok(loose);
            }
            let loose_lower = format!("/Model/{}", normalized.to_ascii_lowercase());
            if self.vfs.open(&loose_lower).is_ok() {
                return Ok(loose_lower);
            }
        }
        let file_name = extract_file_name(raw_path)
            .ok_or_else(|| anyhow::anyhow!("Invalid model path: {raw_path}"))?;
        self.resolve_fmb_path("/Model/Model", file_name)
    }

    fn resolve_fmb_path(&self, mount: &str, file_name: &str) -> anyhow::Result<String> {
        let exact = format!("{mount}/{file_name}");
        if self.vfs.open(&exact).is_ok() {
            return Ok(exact);
        }
        let lower = format!("{mount}/{}", file_name.to_ascii_lowercase());
        if self.vfs.open(&lower).is_ok() {
            return Ok(lower);
        }
        anyhow::bail!("FMB asset not found: {exact}")
    }

    pub fn load_story_pic(&self, pic_id: i32) -> anyhow::Result<Sprite> {
        let atp_entry = self
            .atp_entry(pic_id)
            .ok_or_else(|| anyhow::anyhow!("No such pic {pic_id}"))?;

        let data4 = atp_entry
            .data4
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("Pic {pic_id} has no data4 payload"))?;
        match data4 {
            AtpEntryData4::Data1(_) => {
                anyhow::bail!("Unsupported data41 type in load_story_pic: {:?}", pic_id);
            }
            AtpEntryData4::Data5(d45) => {
                let frame = d45.unknown3.as_ref().and_then(|v| v.first());
                let tex_idx = frame.map(|f| f.dword[0] as usize).unwrap_or(0);
                let paths = d45
                    .unknown9
                    .as_ref()
                    .ok_or_else(|| anyhow::anyhow!("Pic {pic_id} has no texture path"))?;
                let path = paths
                    .get(tex_idx)
                    .or_else(|| paths.first())
                    .ok_or_else(|| anyhow::anyhow!("Pic {pic_id} has empty texture list"))?
                    .path
                    .clone();
                let (cow, had_errors) = encoding_rs::BIG5.decode_without_bom_handling(&path.data);
                let path = if had_errors {
                    cow.replace('\u{FFFD}', "")
                } else {
                    cow.into_owned()
                };
                let path = PathBuf::from("/Texture/Texture").join(
                    PathBuf::from(PathBuf::from(path).file_stem().unwrap()).with_extension("png"),
                );

                let data = self.vfs.read_to_end(path)?;
                let width = (&data[0..4]).read_u32_le().unwrap();
                let height = (&data[4..8]).read_u32_le().unwrap();
                let data = &data[8..];
                let mut image = image::RgbaImage::from_raw(width, height, data.to_vec())
                    .map(|img| image::DynamicImage::ImageRgba8(img))
                    .ok_or(anyhow::anyhow!("Cannot create image"))?
                    .to_rgba8();

                if let Some(frame) = frame {
                    let u0 = f32::from_bits(frame.dword[1]);
                    let v0 = f32::from_bits(frame.dword[2]);
                    let u1 = frame.float[0];
                    let v1 = frame.float[1];
                    if u0.is_finite()
                        && v0.is_finite()
                        && u1.is_finite()
                        && v1.is_finite()
                        && (0.0..1.0).contains(&u0)
                        && (0.0..1.0).contains(&v0)
                        && u1 > u0
                        && u1 <= 1.0
                        && v1 > v0
                        && v1 <= 1.0
                    {
                        let x0 = (u0 * width as f32).round().clamp(0.0, width as f32) as u32;
                        let y0 = (v0 * height as f32).round().clamp(0.0, height as f32) as u32;
                        let x1 = (u1 * width as f32).round().clamp(0.0, width as f32) as u32;
                        let y1 = (v1 * height as f32).round().clamp(0.0, height as f32) as u32;
                        let crop_w = x1.saturating_sub(x0);
                        let crop_h = y1.saturating_sub(y0);
                        if crop_w > 0
                            && crop_h > 0
                            && (x0 > 0 || y0 > 0 || crop_w < width || crop_h < height)
                        {
                            image = image::imageops::crop_imm(&image, x0, y0, crop_w, crop_h)
                                .to_image();
                        }
                    }
                }

                Ok(Sprite::load_from_image(
                    image,
                    self.component_factory.as_ref(),
                ))
            }
            _ => anyhow::bail!("Unsupported data4 type"),
        }
    }

    pub fn load_gui_layout(&self, file_name: &str) -> anyhow::Result<GuiLayout> {
        let path = format!("/GUI/{file_name}");
        let raw = self.vfs.read_to_end(&path)?;
        let (cow, had_errors) = encoding_rs::BIG5.decode_without_bom_handling(&raw);
        let text = if had_errors {
            cow.replace('\u{FFFD}', "")
        } else {
            cow.into_owned()
        };
        Ok(GuiLayout::parse(&text))
    }

    pub fn map_name(&self, map_id: i32) -> Option<&str> {
        self.maps
            .iter()
            .find(|m| m.id as i32 == map_id)
            .map(|m| m.map_name.as_str())
    }

    pub fn game(&self) -> GameType {
        self.game
    }

    pub fn load_movie_data(&self, movie_id: u32) -> anyhow::Result<Box<dyn SeekRead>> {
        let path = format!("/movie/movie{:0>2}.bik", movie_id);

        log::debug!("Loading movie: {}", path);
        let content = self.vfs.open(path)?;

        Ok(Box::new(BufReader::new(content)))
    }

    pub fn load_fld(&self, map_id: i32) -> anyhow::Result<Fld> {
        let map = self
            .maps
            .iter()
            .find(|map| map.id as i32 == map_id)
            .ok_or(anyhow::anyhow!("No such map"))?;
        let path = format!("/Map/{}", map.file_name);
        log::debug!("loading flg: {}", path);

        let content = self.vfs.read_to_end(&path)?;
        let fld = Fld::read(&mut Cursor::new(content))?;

        Ok(fld)
    }

    pub fn load_map(&self, map_file: String) -> anyhow::Result<Map> {
        let path = format!("/Map/{}", map_file);
        log::debug!("loading map: {}", path);

        let content = self.vfs.read_to_end(&path)?;
        let map = Map::read(&mut Cursor::new(content))?;
        Ok(map)
    }

    pub fn load_field_fog(&self, map_id: i32, camera_far: f32) -> Option<Fog> {
        let map = self.maps.iter().find(|map| map.id as i32 == map_id)?;
        if !map.fog_enabled() {
            return None;
        }
        let name = Path::new(&map.file_name).with_extension("flf");
        let path = format!("/Map/{}", name.display());
        let fog = self
            .vfs
            .read_to_end(&path)
            .map_err(anyhow::Error::from)
            .and_then(|bytes| FieldFog::read(&mut Cursor::new(bytes)))
            .and_then(|fog| field_fog_at_far_plane(fog, camera_far));
        match fog {
            Ok(fog) => Some(fog),
            Err(error) => {
                log::warn!("Failed to load field fog {path}: {error:#}");
                None
            }
        }
    }

    pub fn load_msk(&self, map_id: i32) -> Option<MskFile> {
        let map = self.maps.iter().find(|m| m.id as i32 == map_id)?;
        let msk_name = Path::new(&map.file_name).with_extension("msk");
        let path = format!("/Map/{}", msk_name.to_string_lossy());
        let content = self.vfs.read_to_end(&path).ok()?;
        match MskFile::read(&content) {
            Ok(msk) => Some(msk),
            Err(e) => {
                log::warn!("Failed to parse walkmesh {}: {}", path, e);
                None
            }
        }
    }

    pub(super) fn load_swd5_nav(&self, map_id: i32) -> Option<NavGraph> {
        if self.game != GameType::SWD5 {
            return None;
        }
        let map = self.maps.iter().find(|m| m.id as i32 == map_id)?;
        let name = Path::new(&map.file_name).with_extension("nav");
        let path = format!("/Map/{}", name.display());
        let bytes = self.vfs.read_to_end(&path).ok()?;
        match NavGraph::read(&bytes) {
            Ok(nav) => Some(nav),
            Err(error) => {
                log::warn!("Failed to parse field navigation {path}: {error:#}");
                None
            }
        }
    }

    fn main_script_path(&self) -> &'static str {
        match self.game {
            GameType::SWD5 => "/Script/0000.C01",
            GameType::SWDHC => "/Text/main/0000.C01",
            GameType::SWDCF => "/Text/Off_Line/mainA/0000.C01",
            _ => panic!("Unsupported game type"),
        }
    }

    fn load_index(vfs: &MiniFs) -> anyhow::Result<HashMap<i32, AtpEntry>> {
        let mut entries = HashMap::new();
        for i in 1..99 {
            let path = format!("/ACT/{:0>8}.atp", i);
            if vfs.open(&path).is_err() {
                continue;
            }

            let content = vfs.read_to_end(&path)?;
            let atp = AtpFile::read(&content).with_context(|| format!("parsing {path}"))?;
            let first = atp
                .header
                .first_resource_id()
                .with_context(|| format!("missing starting ATP resource ID in {path}"))?;
            for (offset, entry) in atp.files.into_iter().enumerate() {
                if let Some(entry) = entry {
                    let id = first
                        .checked_add(i32::try_from(offset)?)
                        .with_context(|| format!("ATP resource ID overflow in {path}"))?;
                    anyhow::ensure!(
                        entries.insert(id, entry).is_none(),
                        "duplicate ATP resource ID {id} in {path}"
                    );
                }
            }
        }

        Ok(entries)
    }

    fn load_atp_file(vfs: &MiniFs, file_num: u32) -> Vec<Option<AtpEntry>> {
        let path = format!("/ACT/{:0>8}.atp", file_num);
        let Ok(content) = vfs.read_to_end(&path) else {
            return vec![];
        };
        match AtpFile::read(&content) {
            Ok(atp) => atp.files,
            Err(e) => {
                log::warn!("Failed to parse {}: {}", path, e);
                vec![]
            }
        }
    }

    fn load_missions(vfs: &MiniFs) -> Option<GllFile> {
        let content = vfs.read_to_end("/Script/Mission.GLL").ok()?;
        match GllFile::read(&content) {
            Ok(gll) => Some(gll),
            Err(e) => {
                log::warn!("Failed to parse /Script/Mission.GLL: {}", e);
                None
            }
        }
    }

    fn load_map_data(vfs: &MiniFs, game: GameType) -> anyhow::Result<MapsData> {
        let path = match game {
            GameType::SWD5 => "/Script/MAPS.DAT",
            GameType::SWDHC => "/Script/Maps.dat",
            GameType::SWDCF => "/Script/Maps.dat",
            _ => panic!("Unsupported game type"),
        };

        let content = vfs.read_to_end(path)?;
        let mut reader = Cursor::new(content);
        MapsData::read(&mut reader)
    }
}

fn numbered_music_banks(vfs: &MiniFs) -> anyhow::Result<Vec<(PathBuf, usize)>> {
    let root = Path::new("/Music");
    let mut names = Vec::new();
    for entry in vfs.entries(root)? {
        let entry = entry?;
        if entry.kind != EntryKind::Dir {
            continue;
        }
        let Some(name) = Path::new(&entry.name)
            .file_name()
            .and_then(|name| name.to_str())
        else {
            continue;
        };
        let name = name.to_ascii_lowercase();
        if let Some(suffix) = name.strip_prefix("music")
            && (suffix.is_empty()
                || (suffix.len() == 3 && suffix.bytes().all(|byte| byte.is_ascii_digit())))
        {
            names.push(name);
        }
    }
    names.sort_unstable();
    let mut banks = Vec::with_capacity(names.len());
    for name in names {
        let mount = root.join(name);
        let mut count = 0;
        for entry in vfs.entries(&mount)? {
            let entry = entry?;
            let path = Path::new(&entry.name);
            if entry.kind == EntryKind::File
                && path
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("mp3"))
                && path
                    .file_stem()
                    .and_then(|stem| stem.to_str())
                    .is_some_and(|stem| stem.parse::<usize>().is_ok())
            {
                count += 1;
            }
        }
        banks.push((mount, count));
    }
    Ok(banks)
}

fn music_bank_member(banks: &[(PathBuf, usize)], mut index: usize) -> Option<PathBuf> {
    for (mount, count) in banks {
        if index < *count {
            return Some(mount.join(format!("{index}.mp3")));
        }
        index -= count;
    }
    None
}

fn swd5_face_slot(clump: &Clump, stem: &str) -> Option<(usize, u16)> {
    let default_face = format!("{stem}f001");
    clump.atomics.iter().enumerate().find_map(|(atomic, draw)| {
        let material = clump
            .geometries
            .get(draw.geometry as usize)?
            .materials
            .iter()
            .position(|material| {
                material
                    .texture
                    .as_ref()
                    .is_some_and(|texture| texture.name.eq_ignore_ascii_case(&default_face))
            })?;
        Some((atomic, material.try_into().ok()?))
    })
}

/// Strip non-renderable SWD5/SWDHC helper atomics from parsed RenderWare clumps.
///
/// Matches `SwdHC.exe` (`0x57c542` for object clumps, `0x59247c` for scene
/// clumps): inspects every string `UserDataPlugin` entry on each atomic's frame
/// regardless of key name (`name`, `test`, …) and drops helper/collision/portal
/// atomics tagged with `~<float>`, `#ref`, `#mask`, `#_mask`, `#mask_only`,
/// `#portal`, or secondary-group `!<n>` (`n - 1 > 0`).
fn filter_swd_helper_atomics(chunks: &mut [Clump]) {
    for chunk in chunks {
        let frames = &chunk.frames;
        chunk.atomics.retain(|atomic| {
            frames
                .get(atomic.frame as usize)
                .map_or(true, |frame| !is_swd_non_renderable_frame(frame))
        });
    }
}

fn is_swd_non_renderable_frame(frame: &Frame) -> bool {
    frame_has_swd_tag(frame, is_swd_non_renderable_tag)
}

fn frame_has_swd_tag(frame: &Frame, matches: impl Fn(&str) -> bool) -> bool {
    for ext in frame.extensions() {
        let Extension::UserDataPlugin(plugin) = ext else {
            continue;
        };
        for values in plugin.data().values() {
            let Some(tag) = values.first().and_then(|v| v.get_string()) else {
                continue;
            };
            if matches(&tag) {
                return true;
            }
        }
    }
    false
}

fn append_dff_masks(
    chunk: &Clump,
    placement: &Mat44,
    triangles: &mut Vec<[[f32; 3]; 3]>,
) -> anyhow::Result<()> {
    let has_tag = |frame: u32, tag: &str| {
        chunk
            .frames
            .get(frame as usize)
            .is_some_and(|frame| frame_has_swd_tag(frame, |value| value.contains(tag)))
    };
    // The last #mask_only atomic overrides the other collision candidates.
    let exclusive = chunk
        .atomics
        .iter()
        .rposition(|a| has_tag(a.frame, "#mask_only"));
    for (i, atomic) in chunk.atomics.iter().enumerate() {
        let selected = match exclusive {
            Some(index) => i == index,
            None => has_tag(atomic.frame, "#mask") || has_tag(atomic.frame, "#_mask"),
        };
        if !selected {
            continue;
        }
        let geometry = chunk
            .geometries
            .get(atomic.geometry as usize)
            .context("invalid mask geometry index")?;
        let vertices = geometry
            .morph_targets
            .first()
            .and_then(|target| target.vertices.as_ref())
            .context("mask geometry has no vertices")?;
        let world = dff_frame_world_transform(&chunk.frames, atomic.frame as usize, placement)?;
        let vertices: Vec<[f32; 3]> = vertices
            .iter()
            .map(|v| {
                std::array::from_fn(|axis| {
                    let [x, y, z, offset] = world[axis];
                    x * v.x + y * v.y + z * v.z + offset
                })
            })
            .collect();
        let start = triangles.len();
        for tri in &geometry.triangles {
            let [a, b, c] = tri.index.map(|index| vertices.get(index as usize));
            let (Some(a), Some(b), Some(c)) = (a, b, c) else {
                triangles.truncate(start);
                anyhow::bail!("invalid mask triangle index");
            };
            triangles.push([*a, *b, *c]);
        }
    }
    Ok(())
}

fn swd5_body_sphere(chunk: &Clump, role_id: i32) -> anyhow::Result<Swd5BodySphere> {
    let mut center = [0.0f32; 3];
    let mut radius = 0.0f32;
    let mut min_y = f32::INFINITY;
    let mut max_y = f32::NEG_INFINITY;
    let identity = Mat44::new_identity();
    for atomic in chunk.atomics.iter().rev() {
        let target = chunk
            .geometries
            .get(atomic.geometry as usize)
            .and_then(|geometry| geometry.morph_targets.first())
            .context("role atomic has no morph target")?;
        let frame = dff_frame_world_transform(&chunk.frames, atomic.frame as usize, &identity)?;
        let origin = Vec3::new(
            target.bounding_sphere_x,
            target.bounding_sphere_y,
            target.bounding_sphere_z,
        );
        let origin = Vec3::crossed_mat(&origin, &frame);
        let origin = [origin.x, origin.y, origin.z];
        let scale = (0..3)
            .map(|column| (0..3).map(|row| frame[row][column].powi(2)).sum::<f32>())
            .fold(0.0f32, f32::max)
            .sqrt();
        let atomic_radius = target.radius * scale;
        anyhow::ensure!(
            atomic_radius.is_finite()
                && atomic_radius >= 0.0
                && origin.iter().all(|v| v.is_finite()),
            "invalid role atomic sphere"
        );
        if radius <= 0.0 {
            (center, radius) = (origin, atomic_radius);
        } else {
            let offset: [f32; 3] = std::array::from_fn(|i| origin[i] - center[i]);
            let distance = offset.iter().map(|v| v * v).sum::<f32>().sqrt();
            if distance + atomic_radius > radius {
                let combined = (distance + radius + atomic_radius) * 0.5;
                if distance != 0.0 {
                    for i in 0..3 {
                        center[i] += offset[i] * ((combined - radius) / distance);
                    }
                }
                radius = combined;
            }
        }
        for v in target.vertices.iter().flatten() {
            let [x, y, z, offset] = frame[1];
            let height = x * v.x + y * v.y + z * v.z + offset;
            min_y = min_y.min(height);
            max_y = max_y.max(height);
        }
    }

    let radius = match role_id {
        0x1bf | 0x1c0 => 6.0,
        0x1be | 0x1c1 => 4.5,
        _ => radius - 2.5,
    };
    let center_height = ((max_y - min_y) as i32 / 2) as f32;
    anyhow::ensure!(
        radius.is_finite() && radius > 0.0 && min_y.is_finite() && max_y.is_finite(),
        "invalid role body bounds"
    );
    Ok(Swd5BodySphere {
        radius,
        center_height,
    })
}

fn dff_frame_world_transform(
    frames: &[Frame],
    mut index: usize,
    placement: &Mat44,
) -> anyhow::Result<Mat44> {
    let mut matrix = Mat44::new_identity();
    for _ in frames {
        let frame = frames.get(index).context("invalid DFF frame index")?;
        matrix = Mat44::multiplied(&frame_transform(frame), &matrix);
        if frame.parent < 0 {
            return Ok(Mat44::multiplied(placement, &matrix));
        }
        index = frame.parent as usize;
    }
    anyhow::bail!("cyclic DFF frame hierarchy")
}

fn is_swd_non_renderable_tag(tag: &str) -> bool {
    if tag.contains("#ref")
        || tag.contains("#mask_only")
        || tag.contains("#mask")
        || tag.contains("#_mask")
    {
        return true;
    }

    let mut tokens = tag.split('_');
    let Some(first) = tokens.next() else {
        return false;
    };
    if first.starts_with('~') {
        return true;
    }

    let mut cur = Some(first);
    if cur == Some("*") {
        cur = tokens.next();
    }
    if let Some(tok) = cur {
        if let Some(rest) = tok.strip_prefix('!') {
            if rest.parse::<i32>().ok().is_some_and(|n| n - 1 > 0) {
                return true;
            }
            cur = tokens.next();
        }
    }
    cur == Some("#portal")
}

fn extract_file_name(path: &str) -> Option<&str> {
    path.rsplit(['\\', '/']).next().filter(|s| !s.is_empty())
}

fn static_field_model_transform(model: &FldStaticModel) -> Transform {
    let [x, y, z] = model.position;
    let [sx, sy, sz] = model.scale_percent.map(|percent| percent * 0.01);
    let mut transform = Transform::new();
    // RenderWare rebuilds the X/Y basis, then restores scale and translation.
    transform
        .rotate_axis_angle(&Vec3::new(1., 0., 0.), model.pitch_deg.to_radians())
        .rotate_axis_angle(&Vec3::UP, model.yaw_deg.to_radians())
        .scale_local(&Vec3::new(sx, sy, sz))
        .set_position(&Vec3::new(x, y, z));
    transform
}

fn field_fog_at_far_plane(fog: FieldFog, camera_far: f32) -> anyhow::Result<Fog> {
    let start = fog.start.min(camera_far * 0.5);
    let end = fog.end.min(camera_far);
    anyhow::ensure!(start < end, "invalid field fog range {start}..{end}");
    Ok(Fog::new(fog.rgb.map(|c| f32::from(c) / 255.), start, end))
}

fn map_model_transform(model: &MapModel) -> Transform {
    let mut transform = Transform::new();
    let [x, y, z, w] = model.rotation;
    // The retail matrix stores the transposed quaternion basis in RW right/up/at.
    transform
        .scale(&Vec3::new(model.scale, model.scale, model.scale))
        .rotate_quaternion(&Quaternion::new(-x, -y, -z, w));
    let [x, y, z] = model.translation;
    transform.set_position(&Vec3::new(x, y, z));
    transform
}

fn decode_gll_string(raw: &[u8]) -> String {
    // SWDHC GLL string records end with `%Q\xff\xff` (4-byte control trailer).
    let trimmed = raw
        .strip_suffix(&[b'%', b'Q', 0xFF, 0xFF])
        .or_else(|| raw.strip_suffix(&[0xFF, 0xFF]))
        .unwrap_or(raw);
    let (cow, had_errors) = encoding_rs::BIG5.decode_without_bom_handling(trimmed);
    if had_errors {
        cow.replace('\u{FFFD}', "")
    } else {
        cow.into_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn swd_music_banks_use_cumulative_members_across_suffix_gaps() {
        let mut base = mini_fs::RamFs::new();
        base.touch("0.mp3", &b"base"[..]);
        base.touch("cover.png", &b"art"[..]);
        let mut first = mini_fs::RamFs::new();
        first.touch("0.mp3", &b"first"[..]);
        first.touch("1.mp3", &b"second"[..]);
        let mut last = mini_fs::RamFs::new();
        last.touch("0.mp3", &b"last"[..]);
        let vfs = MiniFs::new(false)
            .mount("/Music/Music010", last)
            .mount("/Music/Music002", first)
            .mount("/Music/Music", base);
        let banks = numbered_music_banks(&vfs).unwrap();
        for (index, expected) in [b"base".as_slice(), b"first", b"second", b"last"]
            .into_iter()
            .enumerate()
        {
            let member = music_bank_member(&banks, index).unwrap();
            assert_eq!(vfs.read_to_end(&member).unwrap(), expected);
        }
        assert!(music_bank_member(&banks, 4).is_none());
    }

    #[test]
    #[ignore = "requires retail SWDCF assets; set SWDCF_ASSET_ROOT"]
    fn swd_music_banks_resolve_stock_swdcf_opening_payloads() {
        let root = std::env::var("SWDCF_ASSET_ROOT").unwrap();
        let vfs = packfs::init_virtual_fs(root, None);
        let banks = numbered_music_banks(&vfs).unwrap();
        for (cue, member) in [(157, "17.mp3"), (178, "38.mp3")] {
            let path = music_bank_member(&banks, cue).unwrap();
            let expected = Path::new("/Music/music001").join(member);
            assert_eq!(path, expected);
            let data = vfs.read_to_end(&path).unwrap();
            let duration = radiance::audio::mp3_decoded_duration(data).unwrap();
            assert!(!duration.is_zero());
        }
    }

    #[test]
    #[ignore = "requires retail assets; set SWD5_ASSET_ROOT, SWDHC_ASSET_ROOT and SWDCF_ASSET_ROOT"]
    fn swd_music_reads_stock_map_records() {
        for (key, game, map, expected) in [
            ("SWD5_ASSET_ROOT", GameType::SWD5, 14036, 46),
            ("SWDHC_ASSET_ROOT", GameType::SWDHC, 10, 53),
            ("SWDCF_ASSET_ROOT", GameType::SWDCF, 309, 118),
        ] {
            let vfs = packfs::init_virtual_fs(std::env::var(key).unwrap(), None);
            let data = AssetLoader::load_map_data(&vfs, game).unwrap();
            assert_eq!(
                data.music.get(&map),
                Some(&MapMusic {
                    first: expected,
                    second: expected,
                    mode: 1
                })
            );
        }
    }

    #[test]
    fn static_field_model_uses_local_percent_scale_and_pitch_before_yaw() {
        let model = FldStaticModel {
            resource_id: 15001,
            position: [80., -20., 103.],
            scale_percent: [125., 50., 75.],
            pitch_deg: 90.,
            yaw_deg: 90.,
        };
        let transform = static_field_model_transform(&model);
        let matrix = transform.matrix();
        let expected = [
            [0., 0.5, 0., 80.],
            [0., 0., -0.75, -20.],
            [-1.25, 0., 0., 103.],
        ];
        for (row, entries) in expected.iter().enumerate() {
            for (col, value) in entries.iter().enumerate() {
                assert!((matrix[row][col] - value).abs() < 1e-5);
            }
        }
    }

    #[cfg(not(target_os = "vita"))]
    #[test]
    #[ignore = "requires retail SWD5 assets and Vulkan; set SWD5_ASSET_ROOT"]
    fn stock_swd5_uv_binding_ignores_matching_editor_name_without_plugin() {
        use radiance::rendering::HeadlessSceneRenderer;

        let root = std::env::var("SWD5_ASSET_ROOT").unwrap();
        let renderer = HeadlessSceneRenderer::try_new(320, 240).unwrap();
        let loader = AssetLoader::new(
            renderer.factory(),
            Rc::new(packfs::init_virtual_fs(root, None)),
            GameType::SWD5,
        );
        let entity = loader
            .load_swd_dff("/Map/S5_29/S5_29.dff", "S5_29".into())
            .unwrap();
        let scene = CoreScene::create();
        scene.add_entity(entity.clone());
        scene.load();
        scene.update(1.);

        fn count_static_matches(entity: &ComRc<IEntity>) -> usize {
            let mut count = 0;
            if let Some(component) = entity.get_rendering_component() {
                for object in component.vulkan_render_objects() {
                    let material = object.material();
                    if material.debug_name() == "S5_02-7_sk0001" {
                        assert_eq!(material.uv_animation_binding(), None);
                        assert_eq!(material.params().uv_offset, [0., 0.]);
                        count += 1;
                    }
                }
            }
            count
                + entity
                    .children()
                    .iter()
                    .map(count_static_matches)
                    .sum::<usize>()
        }
        assert!(count_static_matches(&entity) > 0);
    }

    #[cfg(not(target_os = "vita"))]
    #[test]
    #[ignore = "requires retail SWDCF assets and Vulkan; set SWDCF_ASSET_ROOT"]
    fn stock_swdcf_dream_ground_preserves_authored_uv_and_transparency() {
        use radiance::{
            comdef::ISceneExt,
            rendering::{
                BlendAlphaPolicy, BlendMode, DepthMode, HeadlessSceneRenderer, MaterialParams,
                VertexComponents,
            },
        };

        const TRACKS: [&str; 2] = ["S5aa_01_ea_001t1", "S5aa_01_ea_001t2"];
        const GLOWS: [&str; 2] = ["#add_01_ef_001", "#add_01_ef_002"];
        fn ground_params(
            entity: &ComRc<IEntity>,
            output: &mut [Vec<MaterialParams>; 2],
            glows: &mut [bool; 2],
        ) {
            if let Some(component) = entity.get_rendering_component() {
                for object in component.vulkan_render_objects() {
                    let mat = object.material();
                    let binding = mat.uv_animation_binding();
                    if let Some(index) = TRACKS.iter().position(|name| binding == Some(*name)) {
                        if index == 0 {
                            assert_eq!(mat.key().blend, BlendMode::Opaque);
                        } else {
                            assert_eq!(mat.key().blend, BlendMode::AlphaBlend);
                            assert_eq!(mat.key().depth, DepthMode::TestOnlyLessEqual);
                            let vertices = object.vertices();
                            let layout = vertices.layout();
                            let offset = layout.get_offset(VertexComponents::DIFFUSE_ARGB).unwrap();
                            let mut alpha_classes = [false; 3];
                            for vertex in vertices.data().chunks_exact(layout.size()) {
                                let argb = u32::from_ne_bytes(
                                    vertex[offset..offset + 4].try_into().unwrap(),
                                );
                                let class = match argb >> 24 {
                                    0 => 0,
                                    255 => 2,
                                    _ => 1,
                                };
                                alpha_classes[class] = true;
                            }
                            assert_eq!(alpha_classes, [true; 3]);
                        }
                        output[index].push(mat.params());
                    } else if let Some(index) = GLOWS.iter().position(|name| binding == Some(*name))
                    {
                        assert_eq!(mat.key().blend, BlendMode::Additive);
                        assert_eq!(mat.key().depth, DepthMode::TestOnlyLessEqual);
                        assert_eq!(
                            mat.program_spec().blend_alpha_policy(),
                            BlendAlphaPolicy::StraightAlpha
                        );
                        glows[index] = true;
                    }
                }
            }
            for child in entity.children() {
                ground_params(&child, output, glows);
            }
        }

        let renderer = HeadlessSceneRenderer::try_new(320, 240).unwrap();
        let loader = AssetLoader::new(
            renderer.factory(),
            Rc::new(packfs::init_virtual_fs(
                std::env::var("SWDCF_ASSET_ROOT").unwrap(),
                None,
            )),
            GameType::SWDCF,
        );
        let map = loader
            .load_map(loader.load_fld(10).unwrap().map_file.to_string())
            .unwrap();
        let (scene, _) = loader.load_map_scene(&map, loader.load_msk(10));
        scene.load();

        let quarter = 33.333336;
        let q = std::f32::consts::FRAC_1_SQRT_2;
        for (delta, cos, sin) in [
            (0., 1., 0.),
            (quarter, 0., 1.),
            (quarter * 0.5, -q, q),
            (quarter * 2.5, 1., 0.),
        ] {
            scene.update(delta);
            let mut params = [Vec::new(), Vec::new()];
            let mut glows = [false; 2];
            for entity in scene.root_entities() {
                ground_params(&entity, &mut params, &mut glows);
            }
            assert_eq!(glows, [true; 2]);
            for (i, materials) in params.into_iter().enumerate() {
                assert!(!materials.is_empty(), "missing {}", TRACKS[i]);
                let sin = if i == 0 { sin } else { -sin };
                for p in materials {
                    let actual = [p.uv_scale, p.uv_cross, p.uv_offset];
                    let expected = [
                        [cos, cos],
                        [-sin, sin],
                        [(1. - cos + sin) * 0.5, (1. - cos - sin) * 0.5],
                    ];
                    for (actual, expected) in actual
                        .into_iter()
                        .flatten()
                        .zip(expected.into_iter().flatten())
                    {
                        assert!(
                            (actual - expected).abs() < 1e-5,
                            "{}: {actual} vs {expected}",
                            TRACKS[i]
                        );
                    }
                }
            }
        }
    }

    #[cfg(not(target_os = "vita"))]
    #[test]
    #[ignore = "requires retail assets and Vulkan; set SWD5_ASSET_ROOT, SWDHC_ASSET_ROOT and SWDCF_ASSET_ROOT"]
    fn stock_swd_field_props_and_traps_animate_sibling_uva_materials() {
        use radiance::{comdef::ISceneExt, rendering::HeadlessSceneRenderer};

        fn uv_transforms(entity: &ComRc<IEntity>, result: &mut Vec<([f32; 2], [f32; 2])>) {
            if let Some(component) = entity.get_rendering_component() {
                for object in component.vulkan_render_objects() {
                    let params = object.material().params();
                    result.push((params.uv_scale, params.uv_offset));
                }
            }
            for child in entity.children() {
                uv_transforms(&child, result);
            }
        }

        let renderer = HeadlessSceneRenderer::try_new(320, 240).unwrap();
        for (game, root_var, props) in [
            (
                GameType::SWD5,
                "SWD5_ASSET_ROOT",
                [(14036, 10041, false), (14036, 7102, true)],
            ),
            (
                GameType::SWDHC,
                "SWDHC_ASSET_ROOT",
                [(81, 10063, false), (20, 7249, true)],
            ),
            (
                GameType::SWDCF,
                "SWDCF_ASSET_ROOT",
                [(31, 16092, false), (10, 7346, true)],
            ),
        ] {
            let root = std::env::var(root_var).unwrap();
            let loader = AssetLoader::new(
                renderer.factory(),
                Rc::new(packfs::init_virtual_fs(root, None)),
                game,
            );
            for (map_id, id, trap) in props {
                let field = super::super::scene::Swd5Scene::load(&loader, map_id).unwrap();
                let name = if trap {
                    format!("field_trap_{id}")
                } else {
                    let fld = loader.load_fld(map_id).unwrap();
                    let index = fld
                        .contents
                        .static_models
                        .iter()
                        .position(|model| model.resource_id == id)
                        .unwrap();
                    format!("field_model_{index}_{id}")
                };
                field.scene.load();
                field.scene.update(0.);
                let entity = field
                    .scene
                    .root_entities()
                    .into_iter()
                    .find(|entity| entity.name() == name)
                    .unwrap_or_else(|| panic!("{game:?}: missing {name}"));
                let mut initial = Vec::new();
                uv_transforms(&entity, &mut initial);
                assert!(!initial.is_empty(), "{game:?}: no render objects in {name}");
                field.scene.update(0.125);
                let mut updated = Vec::new();
                uv_transforms(&entity, &mut updated);
                assert_ne!(initial, updated, "{game:?}: no UV animation on {name}");
            }
        }
    }

    #[cfg(not(target_os = "vita"))]
    #[test]
    #[ignore = "requires original SWDHC/SWDCF assets and Vulkan; set SWDHC_ASSET_ROOT and SWDCF_ASSET_ROOT"]
    fn stock_swd_expansions_use_authored_field_data() {
        use radiance::{comdef::ISceneExt, rendering::HeadlessSceneRenderer};

        let renderer = HeadlessSceneRenderer::try_new(320, 240).unwrap();
        for (game, root_var, map_id, trap_id, prop, rgb, placed_map, translation, mask_map) in [
            (
                GameType::SWDHC,
                "SWDHC_ASSET_ROOT",
                20,
                7235,
                "field_model_10_22008",
                [225u8, 211, 132],
                400,
                [1165.2463, 0.000061035156, 799.16266],
                151,
            ),
            (
                GameType::SWDCF,
                "SWDCF_ASSET_ROOT",
                300,
                7602,
                "field_model_1_22008",
                [231, 243, 248],
                10,
                [400., 0., 400.],
                31,
            ),
        ] {
            let root = std::env::var(root_var).unwrap();
            let loader = AssetLoader::new(
                renderer.factory(),
                Rc::new(packfs::init_virtual_fs(root, None)),
                game,
            );
            let mut field = super::super::scene::Swd5Scene::load(&loader, map_id).unwrap();
            let roots = field.scene.root_entities();
            let trap_name = format!("field_trap_{trap_id}");
            let trap = roots.iter().find(|e| e.name() == trap_name).unwrap();
            assert!(!trap.children().is_empty());
            assert!(trap.visible());
            field.set_trap_visible(trap_id, false);
            assert!(!trap.visible());
            assert!(
                roots
                    .iter()
                    .any(|e| e.name() == prop && !e.children().is_empty())
            );
            assert_eq!(
                field.scene.lighting().fog.unwrap().color,
                rgb.map(|c| f32::from(c) / 255.),
            );
            let p = field.get_trap_pos(trap_id);
            let msk = loader.load_msk(map_id).unwrap();
            let ground = msk.sample_ground_y(p.x, p.z, None, 6., 10.).unwrap();
            assert_eq!(field.ground_y(p.x, p.z, None), Some(ground));

            let fld = loader.load_fld(placed_map).unwrap();
            let map = loader.load_map(fld.map_file.to_string()).unwrap();
            let (scene, _) = loader.load_map_scene(&map, loader.load_msk(placed_map));
            let model = &scene.root_entities()[0];
            let p = model.transform().borrow().position();
            assert_eq!([p.x, p.y, p.z], translation);

            assert!(loader.load_msk(mask_map).is_none());
            let fld = loader.load_fld(mask_map).unwrap();
            let map = loader.load_map(fld.map_file.to_string()).unwrap();
            let (_, collision) = loader.load_map_scene(&map, None);
            assert!(
                collision.dff_mask.is_some(),
                "missing DFF collision in {game:?}"
            );
            let (_, collision) = loader.load_map_scene(&map, Some(msk));
            assert_eq!(collision.meshes().count(), 2);
        }
    }

    #[cfg(not(target_os = "vita"))]
    #[test]
    #[ignore = "requires original SWD5 assets and Vulkan; set SWD5_ASSET_ROOT"]
    fn stock_swd5_opening_traps_follow_script_instance_state() {
        use radiance::{comdef::ISceneExt, rendering::HeadlessSceneRenderer};

        let root = std::env::var("SWD5_ASSET_ROOT").unwrap();
        let renderer = HeadlessSceneRenderer::try_new(320, 240).unwrap();
        let loader = AssetLoader::new(
            renderer.factory(),
            Rc::new(packfs::init_virtual_fs(root, None)),
            GameType::SWD5,
        );
        let mut scene = super::super::scene::Swd5Scene::load(&loader, 14036).unwrap();
        let roots = scene.scene.root_entities();
        let gateway = |id| {
            roots
                .iter()
                .find(|e| e.name() == format!("field_trap_{id}"))
                .unwrap()
        };
        let first = gateway(7109);
        let second = gateway(7110);
        let authored_pos = scene.get_trap_pos(7109);
        assert_eq!(
            [authored_pos.x, authored_pos.y, authored_pos.z],
            [49.895405, 82.8591, 384.45474]
        );
        assert!(first.visible() && second.visible());
        assert!((first.transform().borrow().matrix()[2][0] - 1.).abs() < 1e-5);
        scene.set_trap_visible(7109, false);
        scene.set_trap_pos(7109, Vec3::new(1., 2., 3.));
        scene.set_trap_dir(7109, 0.);
        assert!(!first.visible() && second.visible());
        let transform = first.transform();
        let transform = transform.borrow();
        let moved = transform.position();
        assert_eq!([moved.x, moved.y, moved.z], [1., 2., 3.]);
        assert_eq!(transform.matrix()[2][0], 0.);
    }

    #[cfg(not(target_os = "vita"))]
    #[test]
    #[ignore = "requires original SWD5 assets and Vulkan; set SWD5_ASSET_ROOT"]
    fn stock_swd5_opening_uses_authored_uv_and_collision() {
        use radiance::{comdef::ISceneExt, rendering::HeadlessSceneRenderer};

        fn leaf_offset(entity: &ComRc<IEntity>) -> Option<f32> {
            if let Some(component) = entity.get_rendering_component() {
                for object in component.vulkan_render_objects() {
                    if object.material().debug_name() == "Leaf" {
                        return Some(object.material().params().uv_offset[1]);
                    }
                }
            }
            entity.children().iter().find_map(leaf_offset)
        }

        let root = std::env::var("SWD5_ASSET_ROOT").unwrap();
        let renderer = HeadlessSceneRenderer::try_new(320, 240).unwrap();
        let loader = AssetLoader::new(
            renderer.factory(),
            Rc::new(packfs::init_virtual_fs(root, None)),
            GameType::SWD5,
        );
        let scene = super::super::scene::Swd5Scene::load(&loader, 14036).unwrap();
        let y = scene.ground_y(307.17, 172.09, None).unwrap();
        assert!((y - 49.9144).abs() < 0.001);
        assert_eq!(scene.ground_y(1000., 1000., None), None);

        let roots = scene.scene.root_entities();
        scene.scene.load();
        scene.scene.update(0.);
        assert_eq!(roots.iter().find_map(leaf_offset), Some(0.));
        scene.scene.update(5. / 3.);
        assert!((roots.iter().find_map(leaf_offset).unwrap() + 0.006).abs() < 0.00001);
    }

    #[cfg(not(target_os = "vita"))]
    #[test]
    #[ignore = "requires original SWD5 assets and Vulkan; set SWD5_ASSET_ROOT"]
    fn stock_swd5_opening_places_static_field_models() {
        use radiance::{comdef::ISceneExt, rendering::HeadlessSceneRenderer};

        let root = std::env::var("SWD5_ASSET_ROOT").unwrap();
        let mut renderer = HeadlessSceneRenderer::try_new(320, 240).unwrap();
        let loader = AssetLoader::new(
            renderer.factory(),
            Rc::new(packfs::init_virtual_fs(root, None)),
            GameType::SWD5,
        );
        let gateway = loader
            .atp_dff_path(loader.atp_entry(22008).unwrap(), "gateway")
            .unwrap();
        assert!(gateway.to_ascii_lowercase().ends_with("/s5_gateway_01.dff"));

        let scene = super::super::scene::Swd5Scene::load(&loader, 14036).unwrap();
        let roots = scene.scene.root_entities();
        assert_eq!(
            roots
                .iter()
                .filter(|e| e.name().starts_with("field_model_"))
                .count(),
            5
        );
        let starstone = roots
            .iter()
            .find(|e| e.name() == "field_model_0_10327")
            .unwrap();
        assert!(!starstone.children().is_empty());
        let transform = starstone.transform();
        let transform = transform.borrow();
        let p = transform.position();
        assert_eq!([p.x, p.y, p.z], [307.17377, -86.20774, 172.09425]);
        assert_eq!(transform.matrix()[0][0], 0.25);
        drop(transform);

        scene
            .scene
            .camera_mut()
            .transform_mut()
            .set_position(&Vec3::new(72.705475, 79.743515, 35.52578))
            .look_at(&Vec3::new(213.5, -17.1, -2.2));
        scene.scene.load();
        scene.scene.update(0.);
        let clear = [0., 0., 0., 1.];
        let with_props = renderer.render_scene_rgba(&scene.scene, clear);
        for root in &roots {
            if root.name().starts_with("field_model_") {
                root.set_visible(false);
            }
        }
        let without_props = renderer.render_scene_rgba(&scene.scene, clear);
        let changed_pixels = with_props
            .chunks_exact(4)
            .zip(without_props.chunks_exact(4))
            .filter(|(with, without)| with != without)
            .count();
        assert!(
            changed_pixels > 0,
            "static scenery should draw at the opening camera pose"
        );
    }

    #[test]
    fn field_fog_clamps_start_and_end_independently() {
        use radiance::scene::FogFalloff::Linear;

        let at_far = |camera_far| {
            field_fog_at_far_plane(
                FieldFog {
                    rgb: [255, 0, 51],
                    start: 700.,
                    end: 1500.,
                },
                camera_far,
            )
            .unwrap()
        };
        assert_eq!(at_far(1000.).color, [1., 0., 0.2]);
        assert_eq!(
            at_far(1000.).falloff,
            Linear {
                start: 500.,
                end: 1000.,
            }
        );
        assert_eq!(
            at_far(2000.).falloff,
            Linear {
                start: 700.,
                end: 1500.,
            }
        );
    }

    #[test]
    fn swd_map_placement_scales_and_rotates_before_translating() {
        let half = std::f32::consts::FRAC_1_SQRT_2;
        let model = MapModel {
            translation: [40., 5., -20.],
            rotation: [0., half, 0., half],
            scale: 2.,
            unknown3: 0,
            unknown4: [0.; 6],
            unknown5: 0,
            model_file: fileformats::swd5::Sized32Big5String {
                len: 0,
                data: vec![],
            },
        };
        let transform = map_model_transform(&model);
        let p = transform.position();
        assert_eq!([p.x, p.y, p.z], model.translation);
        let m = transform.matrix();
        assert!(m[0][0].abs() < 1e-5);
        assert!((m[2][0] - 2.).abs() < 1e-5);
        assert!((m[0][2] + 2.).abs() < 1e-5);
    }

    #[test]
    #[ignore = "requires original SWD5 assets; set SWD5_ASSET_ROOT"]
    fn stock_swd5_opening_face_uses_the_second_body_material() {
        let root = std::env::var("SWD5_ASSET_ROOT").unwrap();
        let vfs = packfs::init_virtual_fs(root, None);
        let bytes = vfs.read_to_end("/Model/Model/ch0001.dff").unwrap();
        let chunks = read_dff(&bytes).unwrap();
        assert_eq!(swd5_face_slot(&chunks[0], "CH0001"), Some((0, 1)));
    }

    #[test]
    fn swd_non_renderable_tag_matches_original_engine_rules() {
        for hidden in [
            "~15.0",
            "~5.0",
            "#ref_f0_9001",
            "#mask_only",
            "#mask_wall",
            "#_mask",
            "#portal_01",
            "*_#portal_02",
            "!2_lod",
            "*_!3_group",
        ] {
            assert!(
                is_swd_non_renderable_tag(hidden),
                "expected {hidden:?} to be filtered"
            );
        }

        for visible in [
            "",
            "tent_wall",
            "#nf_03_sky",
            "#ns_floor",
            "#alpha_only_cloth",
            "#outdoor_yard",
            "*_unlit_lamp",
            "!1_primary",
        ] {
            assert!(
                !is_swd_non_renderable_tag(visible),
                "expected {visible:?} to render"
            );
        }
    }

    #[test]
    fn decode_gll_string_strips_trailer_but_preserves_markup() {
        let (cow, _, had_errors) = encoding_rs::BIG5.encode("~[CF00]橫艾~[R]");
        assert!(!had_errors);
        let mut raw = cow.into_owned();
        raw.extend_from_slice(&[b'%', b'Q', 0xFF, 0xFF]);
        assert_eq!(decode_gll_string(&raw), "~[CF00]橫艾~[R]");
    }
}
