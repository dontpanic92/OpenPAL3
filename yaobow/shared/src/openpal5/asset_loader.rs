use std::{cell::RefCell, collections::HashMap, io::Cursor, path::Path, rc::Rc};

use common::store_ext::StoreExt2;
use crosscom::ComRc;
use encoding::{DecoderTrap, Encoding};
use fileformats::{
    binrw::BinRead,
    nod::NodFile,
    role_bin::{AssetItem, RoleBinFile},
    rwbs::{clump::Clump, read_dff, uva::UvAnimDict},
};
use mini_fs::{MiniFs, StoreExt};
use radiance::{
    audio::Codec,
    comdef::{IComponent, IEntity, IEntityExt, ISkyboxComponent, IStaticMeshComponent},
    components::{mesh::StaticMeshComponent, skybox::SkyboxComponent},
    math::Vec3,
    rendering::{ComponentFactory, DepthMode},
    utils::SeekRead,
};

use crate::loaders::{
    FoliageCard, FoliageResolver, Pal5RoleTextureResolver, Pal5TextureResolver, TextureResolver,
    dff::{BillboardLighting, DffLoaderConfig, create_entity_from_dff_chunks_ref},
};

/// PAL5 leaf/sprite-card resolver backed by `Config/uvlist.tb`. Maps a model's
/// `[W]/[w]{t<id>}` foliage-quad tag to its atlas texture + UV rect so the DFF
/// loader can render the otherwise texture-less leaf cards. The `{t<id>}` tag
/// indexes the table with a **-1 offset** (`entries[id - 1]`); see
/// [`Pal5FoliageResolver::resolve_card`] for the reverse-engineering evidence.
/// See `fileformats::pal5::uvlist` and `generated/pal5_leaf_re.md`.
struct Pal5FoliageResolver {
    uvlist: fileformats::pal5::uvlist::UvListFile,
}

impl FoliageResolver for Pal5FoliageResolver {
    fn resolve_card(&self, id: u32) -> Option<FoliageCard> {
        // The model's `[w]{t<id>}` tag indexes `uvlist.tb` with a **-1
        // offset**: the engine binds `uvlist.entries[id - 1]`, not
        // `entries[id]`. Reverse-engineered clean-room by capturing the
        // original `Pal5.exe` D3D9 stream (DXVK→apitrace→d3dretrace) in
        // kuangfengzhai and reading the bound leaf textures back per draw:
        //
        // | model              | tag     | original binds          | uvlist[id]      | uvlist[id-1]    |
        // | zw_shulin_07/008A  | {t6140} | tree_shulin003 (green)  | tree_yinxingqiu | tree_shulin003  |
        // | zw_gushu/zw_rongshu| {t6089/90/91} | zw_gushu_A (all)  | 6091=zw_tree_rs04| all=zw_gushu_A  |
        //
        // The gushu case rules out offset 0 (no `zw_tree_rs04` is ever bound
        // even though a quad tags `{t6091}`); the shulin case pins the offset
        // to exactly -1 (`tree_shulin003` is `uvlist[6139]`, not `[6140]`).
        // Without this, `{t6140}` resolved to the autumn-yellow
        // `tree_yinxingqiu` ginkgo atlas and the kuangfengzhai gate trees —
        // which are green in the original — rendered bright yellow.
        //
        // Fall back to the natural `id` when `id - 1` is absent so a malformed
        // or out-of-range tag still resolves to *something* rather than
        // dropping the quad.
        let entry = id
            .checked_sub(1)
            .and_then(|k| self.uvlist.entries.get(&k))
            .or_else(|| self.uvlist.entries.get(&id))?;
        // Use the first frame; multi-frame entries are UV/texture animations
        // (a refinement) — the first frame is the representative still.
        let frame = entry.frames.first()?;
        Some(FoliageCard {
            atlas: frame.atlas.clone(),
            uv: [frame.u0, frame.u1, frame.v0, frame.v1],
        })
    }
}

/// One decoded terrain block: its grid coordinate, heightfield + patch
/// texture ids (`mp`), and optional per-texel splat weights (`alp`).
pub struct MapBlock {
    pub row: u32,
    pub col: u32,
    pub mp: fileformats::pal5::mp::MpFile,
    pub alp: Option<fileformats::pal5::alp::AlpFile>,
}

/// One encounter row from `/Config/Data/mstteam.xml`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BattleTeam {
    pub id: u32,
    pub start_script: Option<u32>,
    pub end_script: Option<u32>,
    pub fail_script: Option<u32>,
    pub monsters: Vec<u32>,
    pub name: String,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ModelUsage {
    General,
    StoryActor,
    SocketEffect,
    TitleEffect,
}

pub struct AssetLoader {
    vfs: Rc<MiniFs>,
    pub(super) game: crate::GameType,
    component_factory: Rc<dyn ComponentFactory>,
    pub index: HashMap<u32, AssetItem>,
    clump_pipeline_by_path: HashMap<String, Option<bool>>,
    npc_models: HashMap<i32, (i32, Vec3)>,
    npc_names: HashMap<i32, String>,
    map_names: HashMap<i32, String>,
    map_scripts: HashMap<i32, u32>,
    battle_teams: HashMap<u32, BattleTeam>,
    weapon_models: HashMap<i32, [u32; 2]>,
    weapon_mounts: HashMap<usize, WeaponMount>,
    strings: HashMap<i32, String>,
    music_paths: HashMap<i32, String>,
    sound_paths: HashMap<i32, String>,
    animation_paths: AnimationPaths,
    texture_resolver: Pal5TextureResolver,
    retail_pal5_scene: bool,
    video_options: VideoOptions,
    light_scatter: bool,
    foliage_resolver: Option<Pal5FoliageResolver>,
    /// Parsed `.dff` clump cache keyed by normalised VFS path. PAL5 `.nod`
    /// scenes instantiate the same trees/rocks/props dozens to hundreds of
    /// times; caching the parsed RWBS clumps eliminates redundant `Model.pkg`
    /// reads and `read_dff` parses.
    dff_cache: RefCell<HashMap<String, Rc<Vec<Clump>>>>,
    /// Parsed sibling `.uva` UV-animation dictionaries keyed by normalised
    /// `.dff` VFS path (`None` cached on miss so static props only probe once).
    uva_cache: RefCell<HashMap<String, Option<Rc<UvAnimDict>>>>,
}

impl AssetLoader {
    pub fn new(
        component_factory: Rc<dyn ComponentFactory>,
        vfs: Rc<MiniFs>,
        game: crate::GameType,
    ) -> Rc<Self> {
        let retail_pal5_scene = game == crate::GameType::PAL5;
        let (index, animation_paths) = load_role_tables(&vfs);
        let mut clump_pipeline_by_path = HashMap::new();
        for asset in index.values() {
            let enabled = Some(asset.uses_pal5_clump_pipeline());
            clump_pipeline_by_path
                .entry(model_path_key(&asset.file_path.to_string()))
                .and_modify(|previous| {
                    if *previous != enabled {
                        *previous = None;
                    }
                })
                .or_insert(enabled);
        }
        let foliage_resolver = load_foliage_resolver(&vfs);
        let prequel = game == crate::GameType::PAL5Q;
        let options = if retail_pal5_scene || prequel {
            vfs.read_to_end("/Config/option.ini").ok()
        } else {
            None
        };
        let options = options.as_deref().map(String::from_utf8_lossy);
        let light_scatter = prequel
            && options
                .as_ref()
                .is_some_and(|text| read_light_scatter_option(text));
        let video_options = match options.as_ref().map(|text| VideoOptions::read(text)) {
            Some(options) if retail_pal5_scene => options,
            Some(options) => options.for_prequel(),
            None => VideoOptions::default(),
        };
        let npc_models = load_npc_models(&vfs);
        let npc_names = load_npc_names(&vfs);
        let (map_names, map_scripts) = load_map_info(&vfs);
        let battle_teams = load_battle_teams(&vfs);
        let weapon_models = vfs
            .read_to_end("/Config/Data/weapon.xml")
            .ok()
            .map(|raw| parse_weapon_models(&decode_gbk(raw)))
            .unwrap_or_default();
        let weapon_mounts = vfs
            .read_to_end("/Config/Data/ref.ini")
            .or_else(|_| vfs.read_to_end("/Config/ref.ini"))
            .ok()
            .map(|raw| parse_weapon_mounts(&decode_gbk(raw)))
            .unwrap_or_default();
        let strings = load_strings(&vfs);
        let music_paths = load_path_list(&vfs, "/Config/Data/music.lst");
        let sound_paths = load_path_list(&vfs, "/Config/Data/sound.lst");
        Rc::new(Self {
            component_factory,
            vfs,
            game,
            index,
            clump_pipeline_by_path,
            npc_models,
            npc_names,
            map_names,
            map_scripts,
            battle_teams,
            weapon_models,
            weapon_mounts,
            strings,
            music_paths,
            sound_paths,
            animation_paths,
            texture_resolver: Pal5TextureResolver {},
            retail_pal5_scene,
            video_options,
            light_scatter,
            foliage_resolver,
            dff_cache: RefCell::new(HashMap::new()),
            uva_cache: RefCell::new(HashMap::new()),
        })
    }

    pub fn component_factory(&self) -> Rc<dyn ComponentFactory> {
        self.component_factory.clone()
    }

    pub(super) fn grass_static_without_shadows(&self) -> bool {
        self.retail_pal5_scene && matches!(self.video_options.terrain_quality, 1 | 2)
    }

    pub(super) fn sun_effects_enabled(&self) -> bool {
        self.video_options.sun_effects_enabled()
    }

    pub(super) fn light_scatter_enabled(&self) -> bool {
        self.light_scatter
    }

    pub(super) fn harbor_glow_enabled(&self) -> bool {
        self.video_options.glow
    }

    pub(super) fn sun_shadows_enabled(&self, map: &str) -> bool {
        let options = if self.uses_projected_sun_shadows(map) {
            self.video_options
        } else {
            VideoOptions::default()
        };
        options.sun_shadows_enabled(std::env::var("PAL5_NO_SHADOWS").ok().as_deref())
    }

    fn uses_projected_sun_shadows(&self, map: &str) -> bool {
        self.retail_pal5_scene
            || (self.game == crate::GameType::PAL5Q && map.eq_ignore_ascii_case("jiemian"))
    }

    pub(super) fn projected_sun_shadows(
        &self,
        map: &str,
    ) -> Option<radiance::scene::ProjectedSunShadows> {
        self.uses_projected_sun_shadows(map)
            .then(|| self.video_options.projected_sun_shadows())
    }

    pub(super) fn retail_grass_settings(&self) -> Option<(u32, u32)> {
        self.retail_pal5_scene.then_some((
            self.video_options.grass_dist,
            self.video_options.visible_range,
        ))
    }

    pub fn vfs(&self) -> &MiniFs {
        &self.vfs
    }

    pub fn vfs_rc(&self) -> Rc<MiniFs> {
        self.vfs.clone()
    }

    pub fn load_map_nod(&self, map_name: &str) -> anyhow::Result<NodFile> {
        // Maps ship objects as a grid of blocks (`<map>_<r>_<c>.nod`).
        // Block patch/object coordinates are absolute world space (verified
        // clean-room: block `_r_c` terrain origins are `r*5120`,`c*5120`),
        // so the per-block node lists concatenate directly.
        let blocks = self.map_blocks(map_name, "nod");
        let mut merged: Option<NodFile> = None;
        for (r, c) in &blocks {
            let path = format!("/Map/{}/{}_{}_{}.nod", map_name, map_name, r, c);
            let nod = match self.vfs.read_to_end(&path) {
                Ok(bytes) => NodFile::read(&mut Cursor::new(bytes))?,
                Err(err) => {
                    log::warn!("Pal5 nod block {} unreadable: {}", path, err);
                    continue;
                }
            };
            match &mut merged {
                Some(acc) => acc.nodes.extend(nod.nodes),
                None => merged = Some(nod),
            }
        }
        merged.ok_or_else(|| anyhow::anyhow!("no .nod blocks found for map '{}'", map_name))
    }

    /// Enumerate the `(row, col)` block coordinates present for `map_name`
    /// with the given extension (e.g. `"mp"`, `"nod"`). Blocks form a
    /// contiguous grid from the origin, so we stop probing a row at its
    /// first gap and stop probing rows once a row's first column is absent.
    /// Single-block maps return just `(0, 0)`.
    fn map_blocks(&self, map_name: &str, ext: &str) -> Vec<(u32, u32)> {
        const MAX_BLOCK: u32 = 16;
        let exists = |r: u32, c: u32| {
            let path = format!("/Map/{}/{}_{}_{}.{}", map_name, map_name, r, c, ext);
            self.vfs.exists(&path)
        };
        let mut blocks = Vec::new();
        for r in 0..MAX_BLOCK {
            if !exists(r, 0) {
                break;
            }
            blocks.push((r, 0));
            for c in 1..MAX_BLOCK {
                if !exists(r, c) {
                    break;
                }
                blocks.push((r, c));
            }
        }
        if blocks.is_empty() {
            // Fall back to the canonical first block so callers can still
            // surface a precise read error for it.
            blocks.push((0, 0));
        }
        blocks
    }

    /// Decode and merge the per-map terrain heightfield across all blocks
    /// (`<map>_<r>_<c>.mp`). Block patch origins are absolute world
    /// coordinates, so the decoded patches concatenate into one seamless
    /// heightfield.
    pub fn load_map_terrain(
        &self,
        map_name: &str,
    ) -> anyhow::Result<fileformats::pal5::mp::MpFile> {
        use fileformats::pal5::mp::MpFile;

        let blocks = self.map_blocks(map_name, "mp");
        let mut merged: Option<MpFile> = None;
        let mut last_err: Option<anyhow::Error> = None;
        for (r, c) in &blocks {
            let path = format!("/Map/{}/{}_{}_{}.mp", map_name, map_name, r, c);
            let raw = match self.vfs.read_to_end(&path) {
                Ok(raw) => raw,
                Err(err) => {
                    last_err = Some(err.into());
                    continue;
                }
            };
            match MpFile::read(&raw) {
                Ok(mp) => match &mut merged {
                    Some(acc) => acc.patches.extend(mp.patches),
                    None => merged = Some(mp),
                },
                Err(err) => {
                    log::warn!("Pal5 terrain block {} decode failed: {}", path, err);
                    last_err = Some(err.into());
                }
            }
        }
        merged.ok_or_else(|| {
            last_err.unwrap_or_else(|| anyhow::anyhow!("no .mp blocks for map '{}'", map_name))
        })
    }

    /// Load every map block paired with its alphamap, keeping per-block
    /// boundaries (each block carries its own patch palettes + weight
    /// rasters). Blocks with an unreadable/undecodable `.mp` are skipped;
    /// a missing `.alp` yields `alp = None` (that block renders base-only).
    pub fn load_map_blocks(&self, map_name: &str) -> Vec<MapBlock> {
        use fileformats::pal5::alp::AlpFile;
        use fileformats::pal5::mp::MpFile;

        let mut out = Vec::new();
        for (r, c) in self.map_blocks(map_name, "mp") {
            let mp_path = format!("/Map/{}/{}_{}_{}.mp", map_name, map_name, r, c);
            let mp = match self
                .vfs
                .read_to_end(&mp_path)
                .map_err(anyhow::Error::from)
                .and_then(|raw| MpFile::read(&raw).map_err(anyhow::Error::from))
            {
                Ok(mp) => mp,
                Err(err) => {
                    log::warn!("Pal5 terrain block {} failed: {}", mp_path, err);
                    continue;
                }
            };
            let alp_path = format!("/Map/{}/alphamap_{}_{}.alp", map_name, r, c);
            let alp = match self
                .vfs
                .read_to_end(&alp_path)
                .map_err(anyhow::Error::from)
                .and_then(|raw| AlpFile::read(&raw).map_err(anyhow::Error::from))
            {
                Ok(alp) => Some(alp),
                Err(err) => {
                    log::warn!("Pal5 alphamap {} failed: {}", alp_path, err);
                    None
                }
            };
            out.push(MapBlock {
                row: r,
                col: c,
                mp,
                alp,
            });
        }
        out
    }

    /// Read a raw asset file (e.g. a terrain `.dds`) from the vfs.
    pub fn read_file(&self, path: &str) -> anyhow::Result<Vec<u8>> {
        Ok(self.vfs.read_to_end(path)?)
    }

    pub(super) fn sprite_uvlist(&self) -> Option<&fileformats::pal5::uvlist::UvListFile> {
        Some(&self.foliage_resolver.as_ref()?.uvlist)
    }

    pub fn npc_model(&self, npc_id: i32) -> Option<(i32, Vec3)> {
        self.npc_models.get(&npc_id).copied()
    }

    pub fn npc_name(&self, npc_id: i32) -> Option<&str> {
        self.npc_names.get(&npc_id).map(String::as_str)
    }

    pub fn map_name(&self, map_id: i32) -> Option<&str> {
        self.map_names.get(&map_id).map(String::as_str)
    }

    pub fn map_script_id(&self, map_id: i32) -> Option<u32> {
        self.map_scripts.get(&map_id).copied()
    }

    pub fn battle_team(&self, team_id: u32) -> Option<&BattleTeam> {
        self.battle_teams.get(&team_id)
    }

    pub fn string(&self, string_id: i32) -> Option<&str> {
        self.strings.get(&string_id).map(String::as_str)
    }

    pub fn animation_path(&self, model_id: i32, animation_id: i32) -> Option<&str> {
        self.animation_paths
            .get(&(model_id as u32, animation_id))
            .map(String::as_str)
    }

    pub fn load_movie(&self, movie_id: i32) -> anyhow::Result<Box<dyn SeekRead>> {
        Ok(Box::new(std::io::BufReader::new(
            self.vfs.open(format!("/Movie/{movie_id}.bik"))?,
        )))
    }

    pub fn load_music(&self, music_id: i32) -> anyhow::Result<Vec<u8>> {
        let path = self
            .music_paths
            .get(&music_id)
            .ok_or_else(|| anyhow::anyhow!("PAL5 music id {music_id} is unknown"))?;
        Ok(self.vfs.read_to_end(format!("/Music/{path}"))?)
    }

    pub fn load_sound(&self, sound_id: i32) -> anyhow::Result<Option<(Vec<u8>, Codec)>> {
        let Some(path) = self.sound_paths.get(&sound_id) else {
            return Ok(None);
        };
        let codec = match Path::new(path).extension().and_then(|ext| ext.to_str()) {
            Some(ext) if ext.eq_ignore_ascii_case("wav") => Codec::Wav,
            Some(ext) if ext.eq_ignore_ascii_case("mp3") => Codec::Mp3,
            _ => anyhow::bail!("unsupported PAL5 sound format: {path} (id {sound_id})"),
        };
        Ok(Some((
            self.vfs.read_to_end(format!("/Sound/{path}"))?,
            codec,
        )))
    }

    pub fn load_ui_image(&self, name: &str) -> anyhow::Result<image::RgbaImage> {
        let path = format!("/Texture/UI/UIP5/{name}.dds");
        Ok(image::load_from_memory_with_format(
            &self.vfs.read_to_end(path)?,
            image::ImageFormat::Dds,
        )?
        .to_rgba8())
    }

    /// Decode the map's per-map atmosphere (`Map/<map>/envinfo.env`):
    /// ambient + sun light color and direction. Returns `None` if the file
    /// is absent or undecodable (the caller falls back to flat lighting).
    pub fn load_map_env(&self, map_name: &str) -> Option<fileformats::pal5::env::EnvFile> {
        use fileformats::pal5::env::EnvFile;
        let path = format!("/Map/{}/envinfo.env", map_name);
        match self
            .vfs
            .read_to_end(&path)
            .map_err(anyhow::Error::from)
            .and_then(|raw| EnvFile::read(&raw))
        {
            Ok(env) => Some(env),
            Err(err) => {
                log::warn!("Pal5 envinfo {} failed: {}", path, err);
                None
            }
        }
    }

    /// Read the optional sun direction and lighting coefficients from `MapInfo.ini`.
    /// Maps without an explicit position use the angles from `envinfo.env`.
    pub fn load_map_lighting(&self, map_name: &str) -> Option<fileformats::pal5::mapinfo::MapSun> {
        use fileformats::pal5::mapinfo::MapInfoFile;
        let raw = self.vfs.read_to_end("/Config/Data/MapInfo.ini").ok()?;
        let text = String::from_utf8_lossy(&raw);
        MapInfoFile::parse(&text).sun(map_name).cloned()
    }

    pub fn load_model(&self, model_path: &str) -> anyhow::Result<ComRc<IEntity>> {
        self.load_model_ex(
            model_path,
            None,
            false,
            ModelUsage::General,
            1.0,
            &self.texture_resolver,
        )
        .map(|(model, _)| model)
    }

    pub fn load_story_actor(&self, model_path: &str) -> anyhow::Result<ComRc<IEntity>> {
        self.load_story_actor_with_resolver(model_path, None, &self.texture_resolver)
    }

    pub fn load_story_actor_role(&self, model_id: u32) -> anyhow::Result<ComRc<IEntity>> {
        let (asset, path) = self.role_model_asset(model_id)?;
        self.load_story_actor_with_resolver(&path, Some(asset), &self.texture_resolver)
    }

    fn load_story_actor_with_resolver(
        &self,
        model_path: &str,
        asset: Option<&AssetItem>,
        texture_resolver: &dyn TextureResolver,
    ) -> anyhow::Result<ComRc<IEntity>> {
        self.load_model_ex(
            model_path,
            asset,
            false,
            ModelUsage::StoryActor,
            1.0,
            texture_resolver,
        )
        .map(|(model, _)| model)
    }

    pub(super) fn prequel_title_skin_ambient_mix(&self) -> f32 {
        self.video_options.prequel_title_skin_ambient_mix()
    }

    pub fn load_harbor_pedestrian(&self, model_id: u32) -> anyhow::Result<ComRc<IEntity>> {
        let asset = self
            .index
            .get(&model_id)
            .ok_or_else(|| anyhow::anyhow!("unknown harbor pedestrian model {model_id}"))?;
        let folder = asset.folder_folder.to_string();
        self.load_story_actor_with_resolver(
            &asset.file_path.to_string(),
            Some(asset),
            &Pal5RoleTextureResolver(&folder),
        )
    }

    pub fn weapon_models(&self, item_id: i32) -> Option<[u32; 2]> {
        self.weapon_models.get(&item_id).copied()
    }

    pub fn field_weapon_mounts(&self, role_id: i32) -> [Option<WeaponMount>; 2] {
        // Field presets, in weapon.xml model-column order. Retail uses
        // different reference IDs when switching to combat stance.
        let refs = match role_id {
            1 => [3, 4],
            2 => [5, 0],
            4 => [6, 0],
            8 => [7, 0],
            _ => return [None; 2],
        };
        refs.map(|id| self.weapon_mounts.get(&id).copied())
    }

    pub fn load_role_model(&self, model_id: u32) -> anyhow::Result<ComRc<IEntity>> {
        let (asset, path) = self.role_model_asset(model_id)?;
        self.load_model_ex(
            &path,
            Some(asset),
            false,
            ModelUsage::General,
            1.0,
            &self.texture_resolver,
        )
        .map(|(model, _)| model)
    }

    pub fn load_attachment_model(&self, model_id: u32) -> anyhow::Result<ComRc<IEntity>> {
        let entity = self.load_role_model(model_id)?;
        // Ordinary attachments replace the clump root, not its child frames.
        for root in entity.children() {
            root.transform()
                .borrow_mut()
                .set_matrix(radiance::math::Mat44::new_identity());
        }
        Ok(entity)
    }

    pub fn load_socket_effect_model(
        &self,
        model_id: u32,
        fog_exempt: bool,
    ) -> anyhow::Result<ComRc<IEntity>> {
        self.load_role_effect_model(model_id, fog_exempt, ModelUsage::SocketEffect)
    }

    pub fn load_unlit_title_effect_model(&self, model_id: u32) -> anyhow::Result<ComRc<IEntity>> {
        self.load_role_effect_model(model_id, false, ModelUsage::TitleEffect)
    }

    fn load_role_effect_model(
        &self,
        model_id: u32,
        fog_exempt: bool,
        usage: ModelUsage,
    ) -> anyhow::Result<ComRc<IEntity>> {
        let (asset, path) = self.role_model_asset(model_id)?;
        let folder = asset.folder_folder.to_string();
        let resolver = Pal5RoleTextureResolver(&folder);
        self.load_model_ex(&path, Some(asset), fog_exempt, usage, 1.0, &resolver)
            .map(|(model, _)| model)
    }

    pub fn role_model_asset(&self, model_id: u32) -> anyhow::Result<(&AssetItem, String)> {
        let asset = self
            .index
            .get(&model_id)
            .ok_or_else(|| anyhow::anyhow!("unknown role model {model_id}"))?;
        let path = asset.file_path.to_string();
        anyhow::ensure!(
            path.to_ascii_lowercase().ends_with(".dff"),
            "role model {model_id} is not a DFF: {path}"
        );
        Ok((asset, path))
    }

    pub(super) fn load_static_prop(
        &self,
        asset: &AssetItem,
        placement_height_scale: f32,
    ) -> anyhow::Result<(ComRc<IEntity>, Rc<Vec<Clump>>)> {
        self.load_model_ex(
            &asset.file_path.to_string(),
            Some(asset),
            false,
            ModelUsage::General,
            placement_height_scale,
            &self.texture_resolver,
        )
    }

    /// Like [`load_model`](Self::load_model), but opts the model's materials out of scene fog.
    pub fn load_model_fog_exempt(&self, model_path: &str) -> anyhow::Result<ComRc<IEntity>> {
        self.load_model_ex(
            model_path,
            None,
            true,
            ModelUsage::General,
            1.0,
            &self.texture_resolver,
        )
        .map(|(model, _)| model)
    }

    pub(super) fn load_sun_model(&self, asset_id: u32) -> Option<ComRc<IEntity>> {
        let path = self.index.get(&asset_id)?.file_path.to_string();
        match self.load_model_fog_exempt(&path) {
            Ok(entity) => {
                // Retail replaces the clump root matrix, not its children's authored frames.
                for root in entity.children() {
                    root.transform()
                        .borrow_mut()
                        .set_matrix(radiance::math::Mat44::new_identity());
                }
                set_sun_material(&entity);
                log::info!("PAL5 sun model loaded: asset {asset_id} -> '{path}'");
                Some(entity)
            }
            Err(error) => {
                log::warn!("PAL5 sun model '{path}' (asset {asset_id}) failed to load: {error}");
                None
            }
        }
    }

    pub(super) fn load_particle_texture(&self, model_path: &str, name: &str) -> Option<Vec<u8>> {
        self.texture_resolver
            .resolve_texture(&self.vfs, Path::new(model_path), name)
    }

    fn load_dff_clumps(&self, model_path: &str) -> anyhow::Result<Rc<Vec<Clump>>> {
        if let Some(cached) = self.dff_cache.borrow().get(model_path) {
            return Ok(cached.clone());
        }
        let data = self
            .vfs
            .read_to_end(model_path)
            .map_err(|e| anyhow::anyhow!("opening/reading DFF {model_path}: {e}"))?;
        let chunks =
            read_dff(&data).map_err(|e| anyhow::anyhow!("parsing DFF {model_path}: {e}"))?;
        let rc = Rc::new(chunks);
        let mut cache = self.dff_cache.borrow_mut();
        // Bound cache size across long multi-chapter play sessions.
        if cache.len() >= 512 {
            cache.clear();
        }
        cache.insert(model_path.to_string(), rc.clone());
        Ok(rc)
    }

    fn load_sibling_uva(&self, model_path: &str) -> Option<Rc<UvAnimDict>> {
        if let Some(cached) = self.uva_cache.borrow().get(model_path) {
            return cached.clone();
        }
        let uva_path = model_path
            .strip_suffix(".dff")
            .or_else(|| model_path.strip_suffix(".DFF"))
            .map(|stem| format!("{stem}.uva"));
        let parsed = uva_path.and_then(|path| {
            let bytes = self.vfs.read_to_end(&path).ok()?;
            match UvAnimDict::read_from_bytes(&bytes) {
                Ok(dict) if !dict.animations.is_empty() => Some(Rc::new(dict)),
                Ok(_) => None,
                Err(err) => {
                    log::warn!("PAL5: failed to parse sibling UVA '{path}': {err}");
                    None
                }
            }
        });
        let mut cache = self.uva_cache.borrow_mut();
        if cache.len() >= 512 {
            cache.clear();
        }
        cache.insert(model_path.to_string(), parsed.clone());
        parsed
    }

    fn load_model_ex(
        &self,
        model_path: &str,
        asset: Option<&AssetItem>,
        fog_exempt: bool,
        usage: ModelUsage,
        placement_height_scale: f32,
        texture_resolver: &dyn TextureResolver,
    ) -> anyhow::Result<(ComRc<IEntity>, Rc<Vec<Clump>>)> {
        // PAL5's `role_*.bin` stores Windows backslash separators in
        // `file_path`; normalise to forward slashes so downstream log
        // lines (and `Pal5TextureResolver`'s path math) see a uniform
        // POSIX path. `packfs::pkg::pkg_archive::open` re-normalises
        // `/` → `\` internally, so the pkg lookup for the `.dff`
        // itself keeps working unchanged.
        let use_clump_pipeline = asset.map_or_else(
            || match self.clump_pipeline_by_path.get(&model_path_key(model_path)) {
                Some(Some(enabled)) => *enabled,
                Some(None) => {
                    log::warn!("Conflicting PAL5 role pipeline flags for {model_path}");
                    false
                }
                None => false,
            },
            AssetItem::uses_pal5_clump_pipeline,
        );
        let model_path = format!("/Model/{}", model_path.replace('\\', "/"));
        let chunks = self.load_dff_clumps(&model_path)?;
        let uva = self.load_sibling_uva(&model_path);
        let entity = create_entity_from_dff_chunks_ref(
            &self.component_factory,
            &self.vfs,
            Path::new(&model_path),
            model_path.clone(),
            true,
            &DffLoaderConfig {
                texture_resolver,
                keep_right_to_render_only: false,
                hide_tagged_part_meshes: self.retail_pal5_scene || usage == ModelUsage::StoryActor,
                pal5_material_rules: true,
                force_unique_materials: uva.is_some(),
                ignore_root_frame_translation: false,

                bsp_lightmap_tint: None,
                dynamic_lighting: usage != ModelUsage::TitleEffect
                    && (!fog_exempt || usage == ModelUsage::SocketEffect),
                normal_maps: !fog_exempt && usage != ModelUsage::TitleEffect,
                pal5_clump_pipeline: use_clump_pipeline,
                billboard_lighting: (!fog_exempt
                    && matches!(self.game, crate::GameType::PAL5 | crate::GameType::PAL5Q))
                .then_some(
                    BillboardLighting {
                        crown_lift: 20.0,
                        shadow_alpha_ref: 0.8,
                        static_lod: self.video_options.terrain_quality < 3,
                    },
                ),
                fog_exempt,
                foliage_resolver: self.foliage_resolver.as_ref().map(|resolver| {
                    crate::loaders::dff::FoliageCards {
                        resolver,
                        placement_height_scale,
                    }
                }),
            },
            &chunks,
        );
        if let Some(dict) = uva {
            crate::loaders::uv_anim::attach_uv_anim(&entity, &dict);
        }
        Ok((entity, chunks))
    }

    /// Load the scene's skybox model by its `role_*.bin` asset id (the
    /// `SkyBoxID` carried in `envinfo.env`) and tag it with a
    /// [`SkyboxComponent`] so it stays centred on the camera every frame.
    ///
    /// Returns `None` when the id is absent from the role index, points at
    /// a non-`.dff` asset, or the model fails to load — all non-fatal: a
    /// scene without a skybox still renders its terrain and objects.
    pub fn load_skybox(&self, asset_id: u32, height: Option<i32>) -> Option<ComRc<IEntity>> {
        let asset = self.index.get(&asset_id)?;
        let file_path = asset.file_path.to_string();
        if !file_path.to_ascii_lowercase().ends_with(".dff") {
            log::warn!(
                "Pal5 skybox asset {} has non-model path '{}'; skipping",
                asset_id,
                file_path,
            );
            return None;
        }

        let entity = match self.load_model_fog_exempt(&file_path) {
            Ok(entity) => entity,
            Err(err) => {
                log::warn!(
                    "Pal5 skybox model '{}' (asset {}) failed to load: {}",
                    file_path,
                    asset_id,
                    err,
                );
                return None;
            }
        };

        if self.game == crate::GameType::PAL5Q
            && let Some(height) = height
        {
            // Retail moves the clump root, leaving its children's authored frames intact.
            for root in entity.children() {
                root.transform()
                    .borrow_mut()
                    .set_position(&Vec3::new(0., height as f32, 0.));
            }
        }
        set_skybox_depth(&entity);
        let component = SkyboxComponent::create(entity.clone());
        entity.add_component(
            ISkyboxComponent::uuid(),
            component.query_interface::<IComponent>().unwrap(),
        );
        log::info!("Pal5 skybox loaded: asset {} -> '{}'", asset_id, file_path);
        Some(entity)
    }
}

fn set_skybox_depth(entity: &ComRc<IEntity>) {
    if let Some(component) = entity.get_component(IStaticMeshComponent::uuid()) {
        let mesh = component.inner::<StaticMeshComponent>();
        for i in 0..mesh.geometry_count() {
            let material = mesh.get_geometries()[i].material.clone();
            mesh.replace_material(i, material.with_depth(DepthMode::Skybox));
        }
    }
    for child in entity.children() {
        set_skybox_depth(&child);
    }
}

fn set_sun_material(entity: &ComRc<IEntity>) {
    if let Some(component) = entity.get_component(IStaticMeshComponent::uuid()) {
        let mesh = component.inner::<StaticMeshComponent>();
        for i in 0..mesh.geometry_count() {
            let material = mesh.get_geometries()[i].material.clone();
            let mut params = *material.params();
            params.visibility_background = true;
            // The sun pass uses SRCALPHA / INVSRCALPHA with fog disabled.
            mesh.replace_material(
                i,
                material
                    .with_blend(radiance::rendering::BlendMode::AlphaBlend)
                    .with_cull(radiance::rendering::CullMode::None)
                    .with_params(params),
            );
        }
    }
    for child in entity.children() {
        set_sun_material(&child);
    }
}

fn decode_gbk(raw: Vec<u8>) -> String {
    encoding::all::GBK
        .decode(&raw, DecoderTrap::Replace)
        .unwrap_or_else(|_| String::from_utf8_lossy(&raw).into_owned())
}

fn xml_attr(row: &str, name: &str) -> Option<String> {
    let marker = format!("{name}=\"");
    let rest = row.split_once(&marker)?.1;
    Some(rest.split_once('"')?.0.to_string())
}

fn load_npc_models(vfs: &MiniFs) -> HashMap<i32, (i32, Vec3)> {
    let Ok(raw) = vfs.read_to_end("/Config/Data/npcdata.xml") else {
        return HashMap::new();
    };
    decode_gbk(raw)
        .lines()
        .filter_map(parse_npc_model)
        .collect()
}

fn parse_npc_model(row: &str) -> Option<(i32, (i32, Vec3))> {
    let id = xml_attr(row, "编号")?.parse().ok()?;
    let model_id = xml_attr(row, "模型id")?.parse().ok()?;
    let scale = |attr| {
        xml_attr(row, attr)
            .and_then(|value| value.parse::<f32>().ok())
            .filter(|value| value.is_finite())
            .unwrap_or(100.0)
            / 100.0
    };
    Some((
        id,
        (
            model_id,
            Vec3::new(scale("x缩放"), scale("y缩放"), scale("z缩放")),
        ),
    ))
}

fn load_npc_names(vfs: &MiniFs) -> HashMap<i32, String> {
    let Ok(raw) = vfs.read_to_end("/Config/Data/npcdata.xml") else {
        return HashMap::new();
    };
    decode_gbk(raw)
        .lines()
        .filter_map(|line| {
            let row = line.trim();
            let id = xml_attr(row, "编号")?.parse().ok()?;
            let name = xml_attr(row, "名称")?;
            Some((id, name))
        })
        .collect()
}

fn load_map_info(vfs: &MiniFs) -> (HashMap<i32, String>, HashMap<i32, u32>) {
    let Ok(raw) = vfs.read_to_end("/Config/Data/MapInfo.ini") else {
        return (HashMap::new(), HashMap::new());
    };
    parse_map_info(&decode_gbk(raw))
}

fn parse_map_info(text: &str) -> (HashMap<i32, String>, HashMap<i32, u32>) {
    let mut maps = HashMap::new();
    let mut scripts = HashMap::new();
    let mut id = None;
    let mut name = None;
    let mut script_id = None;
    let mut flush =
        |id: &mut Option<i32>, name: &mut Option<String>, script_id: &mut Option<u32>| {
            if let Some(map_id) = id.take() {
                if let Some(map_name) = name.take() {
                    maps.insert(map_id, map_name);
                }
                if let Some(sid) = script_id.take() {
                    scripts.insert(map_id, sid);
                }
            } else {
                *name = None;
                *script_id = None;
            }
        };
    for line in text.lines().map(str::trim) {
        if line.starts_with('[') && line.ends_with(']') {
            flush(&mut id, &mut name, &mut script_id);
        } else if let Some((key, value)) = line.split_once('=') {
            match key.trim() {
                "ID" => id = value.trim().parse().ok(),
                "Name" => name = Some(value.trim().to_string()),
                "scriptID" => script_id = value.trim().parse().ok(),
                _ => {}
            }
        }
    }
    flush(&mut id, &mut name, &mut script_id);
    (maps, scripts)
}

fn load_battle_teams(vfs: &MiniFs) -> HashMap<u32, BattleTeam> {
    let Ok(raw) = vfs.read_to_end("/Config/Data/mstteam.xml") else {
        return HashMap::new();
    };
    parse_mstteam_xml(&decode_gbk(raw))
}

#[derive(Clone, Copy, Debug)]
pub struct WeaponMount {
    pub socket: u8,
    pub rotation: [f32; 3],
    pub translation: [f32; 3],
}

fn parse_weapon_models(text: &str) -> HashMap<i32, [u32; 2]> {
    text.lines()
        .filter_map(|row| {
            let id = xml_attr(row, "编号")?.parse().ok()?;
            let model = |key| xml_attr(row, key).and_then(|v| v.parse().ok()).unwrap_or(0);
            Some((id, [model("模型id"), model("模型id2")]))
        })
        .collect()
}

fn parse_weapon_mounts(text: &str) -> HashMap<usize, WeaponMount> {
    text.lines()
        .filter_map(|row| {
            let (key, values) = row.trim().split_once('=')?;
            let id = key.trim().strip_prefix("ref_")?.parse().ok()?;
            let mut values = values.split(',').map(str::trim);
            let socket = values.next()?.parse::<u8>().ok()?;
            if socket == 0 {
                return None;
            }
            let mut next = || values.next()?.parse::<f32>().ok().filter(|v| v.is_finite());
            Some((
                id,
                WeaponMount {
                    socket: b'0'.checked_add(socket)?,
                    rotation: [next()?, next()?, next()?],
                    translation: [next()?, next()?, next()?],
                },
            ))
        })
        .collect()
}

#[test]
fn pal5_weapon_tables_keep_model_columns_and_disable_empty_mounts() {
    let models = parse_weapon_models(
        r#"<row 编号="2046" 模型id="6046" 模型id2="" />
           <row 编号="2003" 模型id="6003" 模型id2="6026" />"#,
    );
    assert_eq!(models[&2046], [6046, 0]);
    assert_eq!(models[&2003], [6003, 6026]);
    let mounts = parse_weapon_mounts(
        "[WEAPONREF]\nref_0=0,0,0,0,0,0,0\nref_6=8,10,180,-55,8,-4,3\nref_9=8,NaN,0,0,0,0,0",
    );
    assert_eq!(mounts.len(), 1);
    assert_eq!(mounts[&6].socket, b'8');
    assert_eq!(mounts[&6].rotation, [10., 180., -55.]);
    assert_eq!(mounts[&6].translation, [8., -4., 3.]);
}

fn parse_mstteam_xml(text: &str) -> HashMap<u32, BattleTeam> {
    let mut teams = HashMap::new();
    for line in text.lines() {
        let Some(id) = xml_attr(line, "编号").and_then(|v| v.parse::<u32>().ok()) else {
            continue;
        };
        let parse_opt_u32 = |attr: &str| {
            xml_attr(line, attr)
                .filter(|v| !v.is_empty())
                .and_then(|v| v.parse::<u32>().ok())
                .filter(|&v| v > 0)
        };
        let mut monsters = Vec::new();
        for key in ["怪物1", "怪物2", "怪物3", "怪物4", "怪物5"] {
            if let Some(m) = parse_opt_u32(key) {
                monsters.push(m);
            }
        }
        let name = xml_attr(line, "组成").unwrap_or_default();
        teams.insert(
            id,
            BattleTeam {
                id,
                start_script: parse_opt_u32("开始脚本"),
                end_script: parse_opt_u32("结束脚本"),
                fail_script: parse_opt_u32("失败脚本"),
                monsters,
                name,
            },
        );
    }
    teams
}

fn load_strings(vfs: &MiniFs) -> HashMap<i32, String> {
    let Ok(raw) = vfs.read_to_end("/Config/Data/str.xml") else {
        return HashMap::new();
    };
    decode_gbk(raw)
        .lines()
        .filter_map(|line| {
            let id = xml_attr(line, "id")?.parse().ok()?;
            let text = xml_attr(line, "str")?;
            Some((id, text))
        })
        .collect()
}

fn load_path_list(vfs: &MiniFs, path: &str) -> HashMap<i32, String> {
    let Ok(raw) = vfs.read_to_end(path) else {
        return HashMap::new();
    };
    decode_gbk(raw)
        .lines()
        .filter_map(|line| {
            let (id, path) = line.trim().split_once(',')?;
            Some((id.parse().ok()?, path.trim().replace('\\', "/")))
        })
        .collect()
}

fn read_light_scatter_option(options: &str) -> bool {
    let mut system = false;
    for line in options.lines().map(str::trim) {
        if line.starts_with('[') {
            system = line.eq_ignore_ascii_case("[system]");
        } else if system
            && let Some((key, value)) = line.split_once('=')
            && key.trim().eq_ignore_ascii_case("LightScatter")
        {
            return value.trim().parse::<i32>().is_ok_and(|value| value != 0);
        }
    }
    false
}

#[derive(Clone, Copy)]
struct VideoOptions {
    terrain_quality: u32,
    grass_dist: u32,
    visible_range: u32,
    glow: bool,
    shadow_quality: Option<u32>,
    particle_effect: u32,
    prelight_percent: u32,
}

impl Default for VideoOptions {
    fn default() -> Self {
        Self {
            terrain_quality: 3,
            grass_dist: 10,
            visible_range: 100,
            glow: true,
            shadow_quality: None,
            particle_effect: 3,
            prelight_percent: 0,
        }
    }
}

impl VideoOptions {
    fn for_prequel(self) -> Self {
        Self {
            terrain_quality: self.terrain_quality,
            glow: self.glow,
            shadow_quality: self.shadow_quality,
            prelight_percent: self.prelight_percent,
            ..Self::default()
        }
    }

    fn read(options: &str) -> Self {
        let mut result = Self::default();
        let mut video = false;
        for line in options.lines().map(str::trim) {
            if line.starts_with('[') {
                video = line.eq_ignore_ascii_case("[video]");
            } else if video
                && let Some((key, value)) = line.split_once('=')
                && let Ok(value) = value.trim().parse()
            {
                let key = key.trim();
                if key.eq_ignore_ascii_case("TerrainQuality") {
                    result.terrain_quality = value;
                } else if key.eq_ignore_ascii_case("GrassDist") {
                    result.grass_dist = value;
                } else if key.eq_ignore_ascii_case("VisibleRange") {
                    result.visible_range = value;
                } else if key.eq_ignore_ascii_case("Glow") {
                    result.glow = value == 1;
                } else if key.eq_ignore_ascii_case("ShadowQuality") && value <= 3 {
                    result.shadow_quality = Some(value);
                } else if key.eq_ignore_ascii_case("ParticleEffect") {
                    result.particle_effect = value;
                } else if key.eq_ignore_ascii_case("PreLit") {
                    result.prelight_percent = value;
                }
            }
        }
        result
    }

    fn sun_effects_enabled(&self) -> bool {
        self.particle_effect >= 3
    }

    fn prequel_title_skin_ambient_mix(&self) -> f32 {
        // The native Prequel title initializer (0x85569f) replaces map PreLit
        // with 7 before multiplying by the video option (0x8556f0–0x85570a).
        7.0 * (self.prelight_percent as f32 * 0.01)
    }

    fn sun_shadows_enabled(&self, override_no_shadows: Option<&str>) -> bool {
        match override_no_shadows.map(str::trim) {
            Some(value) if value == "1" || value.eq_ignore_ascii_case("true") => false,
            Some(value) if value == "0" || value.eq_ignore_ascii_case("false") => true,
            // Retail quality 0 frees the directional maps. Keep the existing
            // Yaobow default for installs without a recognised video setting.
            _ => self.shadow_quality != Some(0),
        }
    }

    fn projected_sun_shadows(&self) -> radiance::scene::ProjectedSunShadows {
        let (fit_depths, tile_size) = match self.shadow_quality {
            Some(1) => ([400., 1200., 0.], 512),
            Some(3) => ([400., 1000., 2000.], 2048),
            _ => ([400., 1000., 2000.], 1024),
        };
        radiance::scene::ProjectedSunShadows {
            fit_depths,
            tile_size,
        }
    }
}

fn load_foliage_resolver(vfs: &MiniFs) -> Option<Pal5FoliageResolver> {
    use fileformats::pal5::uvlist::UvListFile;
    let path = "/Config/uvlist.tb";
    let raw = match vfs.read_to_end(path) {
        Ok(raw) => raw,
        Err(err) => {
            log::warn!("Pal5: {} unreadable ({}); leaf cards disabled", path, err);
            return None;
        }
    };
    match UvListFile::read(&raw) {
        Ok(uvlist) => {
            log::info!(
                "Pal5: loaded uvlist.tb ({} sprite/leaf entries)",
                uvlist.entries.len()
            );
            Some(Pal5FoliageResolver { uvlist })
        }
        Err(err) => {
            log::warn!(
                "Pal5: uvlist.tb decode failed ({}); leaf cards disabled",
                err
            );
            None
        }
    }
}

type AnimationPaths = HashMap<(u32, i32), String>;

fn model_path_key(path: &str) -> String {
    path.replace('\\', "/").to_ascii_lowercase()
}

fn load_role_tables(vfs: &MiniFs) -> (HashMap<u32, AssetItem>, AnimationPaths) {
    let index_files = [
        "/Config/role_00.bin",
        "/Config/role_01.bin",
        "/Config/role_02.bin",
        "/Config/role_03.bin",
        "/Config/role_04.bin",
        "/Config/role_05.bin",
    ];

    let mut index = HashMap::new();
    let mut animation_paths = HashMap::new();

    for path in index_files.iter() {
        match load_role_table(vfs, path, &mut index, &mut animation_paths) {
            Ok(_) => {}
            Err(e) => {
                log::warn!("Failed to load index file {}: {}", path, e);
            }
        }
    }

    log::info!(
        "Pal5: loaded {} scripted animation bindings",
        animation_paths.len()
    );
    (index, animation_paths)
}

fn load_role_table(
    vfs: &MiniFs,
    path: &str,
    index: &mut HashMap<u32, AssetItem>,
    animation_paths: &mut AnimationPaths,
) -> anyhow::Result<()> {
    let bytes = vfs.read_to_end(path)?;
    let role_bin = RoleBinFile::read(&bytes)?;
    let groups = role_bin.read_animation_groups(&bytes);
    for item in role_bin.items {
        index.entry(item.id).or_insert(item);
    }
    for (model_id, clips) in groups? {
        for clip in clips {
            animation_paths
                .entry((model_id, clip.id))
                .or_insert_with(|| decode_gbk(clip.path.0).replace('\\', "/"));
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prequel_glow_uses_the_video_option() {
        assert!(VideoOptions::read("[system]\nGlow=0").glow);
        assert!(!VideoOptions::read("[video]\nGlow=0").glow);
        assert!(VideoOptions::read("[video]\nGlow=1").glow);
    }

    #[test]
    fn prequel_light_scatter_is_a_system_setting_independent_of_hdr() {
        assert!(read_light_scatter_option(
            "[system]\nHDR=0\nlightscatter=1\n[video]\nLightScatter=0"
        ));
        assert!(!read_light_scatter_option(
            "[system]\nHDR=1\nLightScatter=0\n[video]\nLightScatter=1"
        ));
        assert!(!read_light_scatter_option("[video]\nLightScatter=1"));
    }
    use fileformats::pal5::env::EnvFile;
    use fileformats::pal5::uvlist::{UvFrame, UvListEntry, UvListFile};

    #[cfg(windows)]
    #[test]
    #[ignore = "requires PAL5Q_ASSET_PATH, Vulkan and OpenAL"]
    fn installed_opening_actors_exclude_slots_from_default_body() {
        use crate::loaders::dff::DFF_ATOMIC_TAG;
        use radiance::rendering::{CullMode, ShaderProgram};

        let root = std::env::var("PAL5Q_ASSET_PATH").unwrap();
        let game = crate::GameType::PAL5Q;
        let vfs = Rc::new(packfs::init_virtual_fs(&root, game.pkg_key()));
        let mut platform = radiance::application::Platform::new();
        let engine = radiance::radiance::create_radiance_engine(&mut platform, Default::default())
            .expect("hidden opening rendering engine");
        let loader = AssetLoader::new(engine.rendering_component_factory(), vfs, game);

        for (role, hidden_atomics, expected_draws) in
            [(1, [6, 9].as_slice(), 6), (1616, [2].as_slice(), 3)]
        {
            let path = loader.index[&role].file_path.to_string();
            let actor = loader.load_story_actor(&path).unwrap();
            actor.load();
            let tags: Vec<_> = hidden_atomics
                .iter()
                .map(|atomic| format!("{DFF_ATOMIC_TAG}0:{atomic}"))
                .collect();
            let mut entities = vec![actor.clone()];
            let mut found_slots = 0;
            let mut draws = 0;
            let mut body_draws = 0;
            let mut head_draws = 0;
            let mut plain_skin_draws = 0;
            let mut normal_skin_draws = 0;
            let mut normal_skin_depth_writes = 0;
            while let Some(entity) = entities.pop() {
                entities.extend(entity.children());
                for tag in &tags {
                    if entity.has_tag(tag) {
                        found_slots += 1;
                        assert!(entity.get_component(IStaticMeshComponent::uuid()).is_none());
                    }
                }
                if let Some(component) = entity.get_rendering_component() {
                    for object in component.render_objects() {
                        draws += 1;
                        let material = object.as_vulkan().unwrap().material();
                        match material.key().program {
                            ShaderProgram::Pal5SkinLit => {
                                plain_skin_draws += 1;
                                if role == 1 {
                                    assert_eq!(material.params().pal5_skin_alpha_split, Some(250));
                                }
                            }
                            ShaderProgram::Pal5SkinNormalLit => {
                                normal_skin_draws += 1;
                                if role == 1 {
                                    assert_eq!(material.params().pal5_skin_alpha_split, None);
                                    match material.key().depth {
                                        DepthMode::TestWriteLessEqual => {
                                            normal_skin_depth_writes += 1
                                        }
                                        DepthMode::TestOnlyLessEqual => {}
                                        depth => panic!("unexpected normal skin depth: {depth:?}"),
                                    }
                                    let alpha_ref = material.params().alpha_ref;
                                    assert!(199.0 / 255.0 < alpha_ref);
                                    assert!(200.0 / 255.0 >= alpha_ref);
                                }
                            }
                            _ => {}
                        }
                        match material.texture_names().first().map(String::as_str) {
                            Some("NPC_103_body_D") => {
                                body_draws += 1;
                                assert_eq!(material.key().cull, CullMode::None);
                            }
                            Some("NPC_103_head_D") => {
                                head_draws += 1;
                                assert_eq!(material.key().cull, CullMode::None);
                            }
                            _ => {}
                        }
                    }
                }
            }
            actor.unload();
            assert_eq!(found_slots, tags.len(), "role {role}: lost a slot frame");
            assert_eq!(draws, expected_draws, "role {role}");
            if role == 1 {
                assert_eq!((body_draws, head_draws), (5, 1));
                assert_eq!((plain_skin_draws, normal_skin_draws), (2, 4));
                assert_eq!(normal_skin_depth_writes, 3);
            }
        }
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "requires PAL5_ASSET_PATH, Vulkan and OpenAL"]
    fn installed_pal5_story_skin_honors_authored_culling() {
        use radiance::rendering::{CullMode, ShaderProgram};

        let root = std::env::var("PAL5_ASSET_PATH").unwrap();
        let game = crate::GameType::PAL5;
        let vfs = Rc::new(packfs::init_virtual_fs(&root, game.pkg_key()));
        let mut platform = radiance::application::Platform::new();
        let engine = radiance::radiance::create_radiance_engine(&mut platform, Default::default())
            .expect("hidden opening rendering engine");
        let loader = AssetLoader::new(engine.rendering_component_factory(), vfs, game);
        let clumps = loader.load_dff_clumps("/Model/NpcP5/JYF/JYF.dff").unwrap();
        let materials: Vec<_> = clumps
            .iter()
            .flat_map(|clump| &clump.geometries)
            .filter(|geometry| {
                geometry
                    .materials
                    .first()
                    .is_some_and(|material| material.matfx_type == Some(1))
            })
            .flat_map(|geometry| &geometry.materials)
            .filter(|material| material.texture.as_ref().is_some_and(|t| t.name == "JYF"))
            .collect();
        let actor = loader.load_story_actor(r"NpcP5\JYF\JYF.dff").unwrap();
        actor.load();
        let mut entities = vec![actor.clone()];
        let mut tagged = Vec::new();
        let mut untagged = Vec::new();
        let mut plain_skin = false;
        let mut normal_skin = false;
        while let Some(entity) = entities.pop() {
            entities.extend(entity.children());
            if let Some(component) = entity.get_rendering_component() {
                for object in component.render_objects() {
                    let object = object.as_vulkan().unwrap();
                    let material = object.material();
                    if material.texture_names().first().map(String::as_str) == Some("JYF") {
                        plain_skin |= material.key().program == ShaderProgram::Pal5SkinLit;
                        if material.key().program == ShaderProgram::Pal5SkinNormalLit {
                            normal_skin = true;
                            let [_, _, gain, power] = material.params().ambient;
                            assert!(
                                materials.iter().any(|source| {
                                    source.bump_map.as_ref().is_some_and(|bump| {
                                        material.texture_names().get(1) == Some(&bump.name)
                                    }) && (gain - source.specular * 10.0).abs() < 0.00001
                                        && (power - (1.0 - source.ambient.min(0.99)) * 100.0)
                                            .abs()
                                            < 0.00001
                                }),
                                "unexpected JYF bump texture or specular parameters: {gain}, {power}"
                            );
                        }
                        match object.vertices().count() {
                            1132 => tagged.push(material.key().cull),
                            52 => untagged.push(material.key().cull),
                            _ => {}
                        }
                    }
                }
            }
        }
        actor.unload();
        assert_eq!(tagged, [CullMode::None]); // [+x*(m$]
        assert_eq!(untagged, [CullMode::Back]); // [+ma]
        assert!(plain_skin && normal_skin, "JYF should use both skin paths");
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "requires PAL5_ASSET_PATH, PAL5Q_ASSET_PATH, Vulkan and OpenAL"]
    fn installed_lhuiling_gulls_use_two_sided_blend_without_depth_writes() {
        use radiance::rendering::{BlendMode, CullMode, DepthMode, ShaderProgram};

        let mut platform = radiance::application::Platform::new();
        let engine = radiance::radiance::create_radiance_engine(&mut platform, Default::default())
            .expect("hidden rendering engine");
        for (game, path_var) in [
            (crate::GameType::PAL5, "PAL5_ASSET_PATH"),
            (crate::GameType::PAL5Q, "PAL5Q_ASSET_PATH"),
        ] {
            let root = std::env::var(path_var).unwrap();
            let vfs = Rc::new(packfs::init_virtual_fs(&root, game.pkg_key()));
            let loader = AssetLoader::new(engine.rendering_component_factory(), vfs, game);
            for name in ["EX_haiou1", "EX_haiou2"] {
                let path = format!("Effect/LHuiling/{name}.dff");
                let bird = loader.load_model(&path).unwrap();
                bird.load();
                let mut entities = vec![bird.clone()];
                let mut draws = 0;
                while let Some(entity) = entities.pop() {
                    entities.extend(entity.children());
                    if let Some(component) = entity.get_rendering_component() {
                        for object in component.render_objects() {
                            let material = object.as_vulkan().unwrap().material();
                            assert!(!matches!(
                                material.key().program,
                                ShaderProgram::Pal5SkinLit | ShaderProgram::Pal5SkinNormalLit
                            ));
                            assert_eq!(material.key().cull, CullMode::None, "{path_var}: {path}");
                            assert_eq!(material.key().blend, BlendMode::AlphaBlend);
                            assert_eq!(material.key().depth, DepthMode::TestOnlyLessEqual);
                            assert_eq!(material.params().alpha_ref, 0.0);
                            assert_eq!(material.params().pal5_skin_alpha_split, None);
                            draws += 1;
                        }
                    }
                }
                assert!(draws > 0, "{path_var}: {path} has no render objects");
                bird.unload();
            }
        }
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "requires PAL5_ASSET_PATH, PAL5Q_ASSET_PATH, Vulkan and OpenAL"]
    fn installed_pal5_family_shared_effect_keeps_unlit_prelight() {
        use radiance::rendering::{ShaderProgram, VertexComponents};

        let mut platform = radiance::application::Platform::new();
        let engine = radiance::radiance::create_radiance_engine(&mut platform, Default::default())
            .expect("hidden rendering engine");
        for (game, path_var) in [
            (crate::GameType::PAL5, "PAL5_ASSET_PATH"),
            (crate::GameType::PAL5Q, "PAL5Q_ASSET_PATH"),
        ] {
            let root = std::env::var(path_var).unwrap();
            let vfs = Rc::new(packfs::init_virtual_fs(&root, game.pkg_key()));
            let loader = AssetLoader::new(engine.rendering_component_factory(), vfs, game);
            let effect = loader.load_model("Effect/chongjiboA.dff").unwrap();
            let mut entities = vec![effect];
            let mut colored_draws = 0;
            while let Some(entity) = entities.pop() {
                entities.extend(entity.children());
                if let Some(component) = entity.get_component(IStaticMeshComponent::uuid()) {
                    let mesh = component.inner::<StaticMeshComponent>();
                    for geometry in mesh.get_geometries().iter() {
                        if geometry.material.program() == ShaderProgram::Pal4Effect {
                            assert!(!geometry.material.params().after_water);
                            assert!(
                                geometry
                                    .vertices
                                    .components()
                                    .contains(VertexComponents::DIFFUSE_ARGB)
                            );
                            assert!(geometry.vertices.normal(0).is_none());
                            colored_draws += 1;
                        }
                    }
                }
            }
            assert!(colored_draws > 0, "{path_var}: no unlit prelit draw");
        }
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "requires PAL5Q_ASSET_PATH, Vulkan and OpenAL"]
    fn installed_harbor_prelit_pedestrians_use_plain_skin_lighting() {
        use radiance::rendering::ShaderProgram;

        let root = std::env::var("PAL5Q_ASSET_PATH").unwrap();
        let game = crate::GameType::PAL5Q;
        let vfs = Rc::new(packfs::init_virtual_fs(&root, game.pkg_key()));
        let mut platform = radiance::application::Platform::new();
        let engine = radiance::radiance::create_radiance_engine(&mut platform, Default::default())
            .expect("hidden title rendering engine");
        let loader = AssetLoader::new(engine.rendering_component_factory(), vfs, game);
        for (id, diffuse) in [
            (516, "NPC_237_D"),
            (524, "NPC_231_D"),
            (532, "NPC_219_D"),
            (112, "NPC_OuyangQian_1_d"),
        ] {
            let path = loader.index[&id].file_path.to_string().replace('\\', "/");
            let clumps = loader.load_dff_clumps(&format!("/Model/{path}")).unwrap();
            let authored_rgb: Vec<_> = clumps
                .iter()
                .flat_map(|clump| &clump.geometries)
                .filter(|geometry| {
                    geometry.materials.iter().any(|material| {
                        material
                            .texture
                            .as_ref()
                            .is_some_and(|texture| texture.name.eq_ignore_ascii_case(diffuse))
                    })
                })
                .filter_map(|geometry| geometry.materials.first())
                .map(|material| {
                    let [r, g, b, _] = material.color.to_le_bytes();
                    [r, g, b].map(|channel| channel as f32 / 255.0)
                })
                .collect();
            let actor = loader.load_harbor_pedestrian(id).unwrap();
            actor.load();
            let mut entities = vec![actor.clone()];
            let mut matched = 0;
            while let Some(entity) = entities.pop() {
                entities.extend(entity.children());
                if let Some(component) = entity.get_rendering_component() {
                    for object in component.render_objects() {
                        let material = object.as_vulkan().unwrap().material();
                        assert_ne!(
                            material.key().program,
                            ShaderProgram::Pal4Effect,
                            "model {id}"
                        );
                        if material
                            .texture_names()
                            .first()
                            .is_some_and(|name| name.eq_ignore_ascii_case(diffuse))
                        {
                            assert_eq!(
                                material.key().program,
                                ShaderProgram::Pal5SkinLit,
                                "model {id}, {diffuse}"
                            );
                            if id != 112 {
                                let gray = 150.0 / 255.0;
                                assert_eq!(material.params().tint, [gray, gray, gray, 1.0]);
                            }
                            let ambient = material.params().pal5_skin_ambient.unwrap();
                            assert!(authored_rgb.contains(&ambient), "model {id}: {ambient:?}");
                            matched += 1;
                        }
                    }
                }
            }
            actor.unload();
            assert!(
                matched > 0,
                "missing plain skin surface {diffuse} on model {id}"
            );
        }
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "requires PAL5Q_ASSET_PATH, Vulkan and OpenAL"]
    fn installed_harbor_normal_maps_use_retail_specular_parameters() {
        use radiance::rendering::ShaderProgram;

        let root = std::env::var("PAL5Q_ASSET_PATH").unwrap();
        let game = crate::GameType::PAL5Q;
        let vfs = Rc::new(packfs::init_virtual_fs(&root, game.pkg_key()));
        let mut platform = radiance::application::Platform::new();
        let engine = radiance::radiance::create_radiance_engine(&mut platform, Default::default())
            .expect("hidden title rendering engine");
        let loader = AssetLoader::new(engine.rendering_component_factory(), vfs, game);
        for (id, diffuse, exponent) in [
            (8, "NPC_102_body_D", 10.0),
            (104, "NPC_143_body_D", 10.0),
            (105, "NPC_ouyangying", 20.0),
            (110, "NPC_Ouyangfuren", 10.0),
            (112, "NPC_OuyangQian_2_d", 10.0),
        ] {
            let actor = loader.load_harbor_pedestrian(id).unwrap();
            actor.load();
            let mut entities = vec![actor.clone()];
            let mut matched = 0;
            while let Some(entity) = entities.pop() {
                entities.extend(entity.children());
                if let Some(component) = entity.get_rendering_component() {
                    for object in component.render_objects() {
                        let material = object.as_vulkan().unwrap().material();
                        if material.key().program != ShaderProgram::Pal5SkinNormalLit
                            || !material
                                .texture_names()
                                .first()
                                .is_some_and(|name| name.eq_ignore_ascii_case(diffuse))
                        {
                            continue;
                        }
                        let [_, _, gain, power] = material.params().ambient;
                        assert_eq!(material.params().pal5_skin_ambient, None);
                        assert!((gain - 0.5).abs() < 0.00001, "model {id}: gain {gain}");
                        assert!((power - exponent).abs() < 0.00001, "model {id}: exponent {power}");
                        matched += 1;
                    }
                }
            }
            actor.unload();
            assert!(
                matched > 0,
                "missing retail normal-mapped surface for model {id}"
            );
        }
    }

    #[test]
    #[ignore = "requires PAL5_ASSET_PATH with a local PAL5 installation"]
    fn installed_opening_sun_resolves_model_and_material_textures() {
        let root = std::env::var("PAL5_ASSET_PATH").unwrap();
        let vfs = packfs::init_virtual_fs(&root, crate::GameType::PAL5.pkg_key());
        let env =
            EnvFile::read(&vfs.read_to_end("/Map/kuangfengzhai/envinfo.env").unwrap()).unwrap();
        assert_eq!(env.sun_elevation_deg, 22.0);
        assert_eq!(env.shadow_elevation_deg, Some(76));
        let (index, _) = load_role_tables(&vfs);
        let asset = &index[&env.sun.unwrap().asset_id];
        let path = format!("/Model/{}", asset.file_path.to_string().replace('\\', "/"));
        let clumps = read_dff(&vfs.read_to_end(&path).unwrap()).unwrap();
        let mut textured = 0;
        for texture in clumps
            .iter()
            .flat_map(|clump| &clump.geometries)
            .flat_map(|geometry| &geometry.materials)
            .filter_map(|material| material.texture.as_ref())
        {
            let bytes = Pal5TextureResolver
                .resolve_texture(&vfs, Path::new(&path), &texture.name)
                .unwrap_or_else(|| panic!("missing sun texture {}", texture.name));
            let rgba = image::load_from_memory(&bytes)
                .unwrap_or_else(|e| panic!("undecodable sun texture {}: {e}", texture.name))
                .to_rgba8();
            assert!(rgba.pixels().any(|pixel| pixel[3] > 0));
            textured += 1;
        }
        assert!(textured > 0);
    }

    #[test]
    #[ignore = "requires PAL5Q_ASSET_PATH with a local PAL5Q installation"]
    fn installed_harbor_effects_resolve_their_role_textures() {
        let root = std::env::var("PAL5Q_ASSET_PATH").unwrap();
        let vfs = packfs::init_virtual_fs(&root, crate::GameType::PAL5Q.pkg_key());
        let (index, _) = load_role_tables(&vfs);
        for id in [13570, 13580].into_iter().chain(13588..=13596) {
            let asset = &index[&id];
            let path = format!("/Model/{}", asset.file_path.to_string().replace('\\', "/"));
            let clumps = read_dff(&vfs.read_to_end(&path).unwrap()).unwrap();
            let folder = asset.folder_folder.to_string();
            let resolver = Pal5RoleTextureResolver(&folder);
            let mut textured = 0;
            for texture in clumps
                .iter()
                .flat_map(|clump| &clump.geometries)
                .flat_map(|geometry| &geometry.materials)
                .filter_map(|material| material.texture.as_ref())
            {
                let bytes = resolver
                    .resolve_texture(&vfs, Path::new(&path), &texture.name)
                    .unwrap_or_else(|| panic!("model {id}: missing texture {}", texture.name));
                assert!(
                    image::load_from_memory(&bytes).is_ok(),
                    "model {id}: undecodable texture {}",
                    texture.name
                );
                textured += 1;
            }
            assert!(textured > 0, "model {id}: no textured materials");
        }
    }

    #[test]
    fn npc_model_parses_axis_percentages_with_independent_defaults() {
        let (_, (model, scale)) =
            parse_npc_model(r#"<row 编号="3565" 模型id="6506" x缩放="30" z缩放="75" y缩放="" />"#)
                .unwrap();
        assert_eq!(model, 6506);
        assert_eq!([scale.x, scale.y, scale.z], [0.3, 1.0, 0.75]);
    }

    #[test]
    fn reads_pal5_grass_options_only_from_video_section() {
        let authored = VideoOptions::read(
            "[system]\nGrassDist=1\n[video]\nTerrainQuality=2\nGrassDist=6\nVisibleRange=75\nModelLOD=0",
        );
        assert_eq!(authored.terrain_quality, 2);
        assert_eq!(authored.grass_dist, 6);
        assert_eq!(authored.visible_range, 75);
        let defaults = VideoOptions::read(
            "[system]\nTerrainQuality=1\nVisibleRange=50\n[video]\nTerrainQuality=?\nModelLOD=1",
        );
        assert_eq!(defaults.terrain_quality, 3);
        assert_eq!(defaults.grass_dist, 10);
        assert_eq!(defaults.visible_range, 100);
    }

    #[test]
    fn prequel_retains_terrain_quality_without_importing_pal5_grass_options() {
        let authored = VideoOptions::read("[video]\nTerrainQuality=2\nGrassDist=6\nVisibleRange=75");
        let prequel = authored.for_prequel();
        assert_eq!(prequel.terrain_quality, 2);
        assert_eq!(prequel.grass_dist, VideoOptions::default().grass_dist);
        assert_eq!(prequel.visible_range, VideoOptions::default().visible_range);
    }

    #[test]
    fn pal5_shadow_quality_zero_disables_directional_maps() {
        let off = VideoOptions::read("[VIDEO]\nshadowquality=0\nShadowMapLevel=2");
        assert!(!off.sun_shadows_enabled(None));
        assert!(!off.sun_shadows_enabled(Some("unknown")));
        assert!(off.sun_shadows_enabled(Some("0")));

        for (quality, fit_depths, tile_size) in [
            (1, [400., 1200., 0.], 512),
            (2, [400., 1000., 2000.], 1024),
            (3, [400., 1000., 2000.], 2048),
        ] {
            let on = VideoOptions::read(&format!("[video]\nShadowQuality={quality}"));
            assert!(on.sun_shadows_enabled(None));
            assert!(!on.sun_shadows_enabled(Some("true")));
            let profile = on.projected_sun_shadows();
            assert_eq!(profile.fit_depths, fit_depths);
            assert_eq!(profile.tile_size, tile_size);
        }

        let absent = VideoOptions::read("[system]\nShadowQuality=0\n[video]\nShadowQuality=9");
        assert!(absent.sun_shadows_enabled(None));
    }

    #[test]
    fn pal5_particle_quality_gates_sun_effects_in_video_section() {
        let low = VideoOptions::read("[video]\nParticleEffect=2\n[system]\nParticleEffect=3");
        assert!(!low.sun_effects_enabled());
        let high = VideoOptions::read("[video]\nParticleEffect=3\n[system]\nParticleEffect=1");
        assert!(high.sun_effects_enabled());
        assert!(VideoOptions::read("[video]\nParticleEffect=?").sun_effects_enabled());
    }

    fn card(atlas: &str) -> UvListEntry {
        UvListEntry {
            frames: vec![UvFrame {
                u0: 0.0,
                u1: 1.0,
                v0: 0.0,
                v1: 1.0,
                atlas: atlas.to_string(),
            }],
        }
    }

    fn resolver(entries: &[(u32, &str)]) -> Pal5FoliageResolver {
        let mut uvlist = UvListFile::default();
        for (id, atlas) in entries {
            uvlist.entries.insert(*id, card(atlas));
        }
        Pal5FoliageResolver { uvlist }
    }

    #[test]
    fn resolves_with_minus_one_offset() {
        // Model tag `{t6140}` must bind uvlist[6139] (green tree_shulin003),
        // not uvlist[6140] (autumn-yellow tree_yinxingqiu).
        let r = resolver(&[(6139, "tree_shulin003"), (6140, "tree_yinxingqiu")]);
        assert_eq!(r.resolve_card(6140).unwrap().atlas, "tree_shulin003");
    }

    #[test]
    fn falls_back_to_natural_id_when_offset_missing() {
        let r = resolver(&[(6140, "tree_yinxingqiu")]);
        assert_eq!(r.resolve_card(6140).unwrap().atlas, "tree_yinxingqiu");
    }

    #[test]
    fn zero_id_uses_fallback_without_underflow() {
        let r = resolver(&[(0, "leaf0")]);
        assert_eq!(r.resolve_card(0).unwrap().atlas, "leaf0");
    }

    #[test]
    fn missing_entry_returns_none() {
        let r = resolver(&[]);
        assert!(r.resolve_card(6140).is_none());
    }

    #[test]
    fn parse_map_info_keys_by_id_not_section_header() {
        let ini = "\
[12]
ID=14
Name=kuangfengshanlu
scriptID=1112

[20]
ID=24
Name=kuangfengzhai
scriptID=1118
";
        let (maps, scripts) = parse_map_info(ini);
        assert_eq!(maps.get(&14).map(String::as_str), Some("kuangfengshanlu"));
        assert_eq!(scripts.get(&14), Some(&1112));
        assert_eq!(maps.get(&24).map(String::as_str), Some("kuangfengzhai"));
        assert_eq!(scripts.get(&24), Some(&1118));
        assert!(!maps.contains_key(&12));
    }

    #[test]
    fn parse_mstteam_xml_extracts_story_scripts_and_monsters() {
        let xml = r#"<data>
<row 编号="501" 开始脚本="16501" 结束脚本="7003" 失败脚本="7003" 怪物1="6101" 怪物2="6121" 怪物3="" 组成="猴子剧情" />
</data>"#;
        let teams = parse_mstteam_xml(xml);
        let team = teams.get(&501).expect("team 501");
        assert_eq!(team.start_script, Some(16501));
        assert_eq!(team.end_script, Some(7003));
        assert_eq!(team.fail_script, Some(7003));
        assert_eq!(team.monsters, vec![6101, 6121]);
        assert_eq!(team.name, "猴子剧情");
    }

    #[test]
    fn prequel_title_skin_ambient_uses_video_prelight_percentage() {
        let options = VideoOptions::read("[video]\nPreLit=5\n[audio]\nPreLit=700");
        assert!((options.prequel_title_skin_ambient_mix() - 0.35).abs() < 0.000001);
        let options = VideoOptions::read("[video]\nPreLit=700");
        assert_eq!(options.prequel_title_skin_ambient_mix(), 49.0);
    }
}
