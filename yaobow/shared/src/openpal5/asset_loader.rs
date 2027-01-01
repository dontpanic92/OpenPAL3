use std::{
    cell::RefCell,
    collections::{BTreeMap, HashMap},
    io::{Cursor, ErrorKind, Read},
    path::Path,
    rc::Rc,
};

use anyhow::Context;
use common::store_ext::StoreExt2;
use crosscom::ComRc;
use fileformats::{
    binrw::BinRead,
    nod::NodFile,
    pal5::{pth::PathFile, server_map::ServerMapFile},
    role_bin::{AssetItem, RoleBinFile},
    rwbs::{clump::Clump, read_dff, uva::UvAnimDict},
};
use mini_fs::{LocalFs, MiniFs, StoreExt};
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
    dff::{
        BillboardLighting, DffLoaderConfig, create_entity_from_dff_chunks_ref,
        pal5_actor_admission_sphere,
    },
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
    MapProp,
    StoryActor,
    SocketEffect,
    UnlitEffect,
}

pub struct TitleDefinition {
    pub name: String,
    pub role_mask: i32,
}

pub struct AssetLoader {
    vfs: Rc<MiniFs>,
    loose_files: LocalFs,
    pub(super) game: crate::GameType,
    component_factory: Rc<dyn ComponentFactory>,
    pub index: HashMap<u32, AssetItem>,
    clump_pipeline_by_path: HashMap<String, Option<bool>>,
    npc_models: HashMap<i32, NpcModel>,
    npc_template_queries: HashMap<i32, NpcTemplateQueries>,
    npc_names: HashMap<i32, String>,
    map_names: HashMap<i32, String>,
    map_scripts: HashMap<i32, u32>,
    map_indoor_flags: HashMap<i32, i32>,
    terrain_textures: Option<HashMap<i32, String>>,
    battle_teams: HashMap<u32, BattleTeam>,
    weapon_models: HashMap<i32, [u32; 2]>,
    weapon_mounts: HashMap<usize, WeaponMount>,
    titles: BTreeMap<i32, TitleDefinition>,
    strings: HashMap<i32, String>,
    item_names: HashMap<i32, Vec<u8>>,
    music_paths: HashMap<i32, String>,
    sound_paths: HashMap<i32, String>,
    animations: RoleAnimations,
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
        asset_root: &str,
    ) -> Rc<Self> {
        let retail_pal5_scene = game == crate::GameType::PAL5;
        let (index, animations) = load_role_tables(&vfs);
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
        let light_scatter = options
            .as_ref()
            .is_some_and(|text| read_light_scatter_option(text));
        let video_options = match options.as_ref().map(|text| VideoOptions::read(text)) {
            Some(options) if retail_pal5_scene => options,
            Some(options) => options.for_prequel(),
            None => VideoOptions::default(),
        };
        let npc_models = load_npc_models(&vfs);
        let npc_template_queries = load_npc_template_queries(&vfs);
        let npc_names = load_npc_names(&vfs);
        let (map_names, map_scripts, map_indoor_flags) = load_map_info(&vfs);
        let terrain_textures = load_terrain_textures(&vfs);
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
        let item_names = load_item_names(&vfs);
        let titles = if prequel {
            match vfs.read_to_end("/Config/Data/title.xml") {
                Ok(raw) => parse_title_definitions(&decode_gbk(raw)),
                Err(error) => {
                    log::warn!("PAL5Q: could not load title definitions: {error}");
                    BTreeMap::new()
                }
            }
        } else {
            BTreeMap::new()
        };
        let music_paths = load_path_list(&vfs, "/Config/Data/music.lst");
        let sound_paths = load_path_list(&vfs, "/Config/Data/sound.lst");
        Rc::new(Self {
            component_factory,
            vfs,
            loose_files: LocalFs::new(asset_root),
            game,
            index,
            clump_pipeline_by_path,
            npc_models,
            npc_template_queries,
            npc_names,
            map_names,
            map_scripts,
            map_indoor_flags,
            terrain_textures,
            battle_teams,
            weapon_models,
            weapon_mounts,
            titles,
            strings,
            item_names,
            music_paths,
            sound_paths,
            animations,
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

    pub(super) fn terrain_texture_name(&self, id: i32) -> Option<&str> {
        match &self.terrain_textures {
            Some(textures) => textures.get(&id).map(String::as_str),
            None => fileformats::pal5::alp::terrain_texture_name(u8::try_from(id).ok()?),
        }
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

    pub(super) fn glow_enabled(&self) -> bool {
        self.video_options.glow
    }

    pub(super) fn sun_shadows_enabled(&self) -> bool {
        self.video_options
            .sun_shadows_enabled(std::env::var("PAL5_NO_SHADOWS").ok().as_deref())
    }

    pub(super) fn projected_sun_shadows(&self) -> radiance::scene::ProjectedSunShadows {
        self.video_options.projected_sun_shadows()
    }

    pub(super) fn prequel_full_water_pass(
        &self,
        force_full: bool,
    ) -> Option<super::water::FullWaterPass> {
        (self.game == crate::GameType::PAL5Q)
            .then(|| self.video_options.full_water_pass(force_full))
    }

    pub(super) fn original_planar_reflection(
        &self,
    ) -> Option<(f32, radiance::scene::WaterReflectionScope)> {
        (self.game == crate::GameType::PAL5
            && std::env::var_os("YAOBOW_PAL5_REFLECTION_SCOPE").is_some_and(|v| v == "1"))
        .then(|| reflection_quality_scope(self.video_options.reflection_quality))
    }

    pub(super) fn original_low_water_enabled(&self) -> bool {
        self.original_planar_reflection().is_some()
            && self.video_options.reflection_quality <= 1
            && std::env::var_os("YAOBOW_PAL5_REFRACTION_SNAPSHOT").is_some_and(|v| v == "1")
            && std::env::var_os("YAOBOW_PAL5_WATER_LOW").is_some_and(|v| v == "1")
    }

    pub(super) fn original_refraction_mask_enabled(&self, low_water: bool) -> bool {
        self.game == crate::GameType::PAL5
            && self.video_options.refraction
            && (low_water
                || std::env::var_os("YAOBOW_PAL5_REFRACTION_MASK").is_some_and(|v| v == "1"))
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

    /// Load the optional PAL5/PAL5Q navigation grid, preferring the loose file.
    pub fn load_map_server_map(&self, map_name: &str) -> anyhow::Result<Option<ServerMapFile>> {
        load_server_map(&self.loose_files, &self.vfs, map_name)
    }

    pub(super) fn load_map_camera_paths(&self, map_name: &str) -> anyhow::Result<PathFile> {
        anyhow::ensure!(
            !map_name.is_empty()
                && !matches!(map_name, "." | "..")
                && !map_name.contains(['/', '\\', ':']),
            "invalid camera path map name {map_name:?}"
        );
        let path = format!("Map/{map_name}/PathFile.pth");
        let mut bytes = Vec::new();
        match self.loose_files.open(&path) {
            Ok(mut file) => file.read_to_end(&mut bytes),
            Err(loose_error) => match self.vfs.open(format!("/{path}")) {
                Ok(mut file) => file.read_to_end(&mut bytes),
                Err(error) if error.kind() == ErrorKind::NotFound => {
                    if loose_error.kind() == ErrorKind::NotFound {
                        return Ok(PathFile::default());
                    }
                    Err(loose_error)
                }
                Err(error) => Err(error),
            },
        }
        .with_context(|| format!("reading {path}"))?;
        PathFile::read(&bytes).with_context(|| format!("decoding {path}"))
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

    pub(super) fn load_single_prop_tree(
        &self,
        map_name: &str,
    ) -> anyhow::Result<super::prop_tree::PropTree> {
        anyhow::ensure!(
            self.map_blocks(map_name, "mp") == [(0, 0)]
                && self.map_blocks(map_name, "nod") == [(0, 0)],
            "expected one exterior sector"
        );
        let path = format!("/Map/{map_name}/{map_name}_0_0.mp");
        let mut header = [0; 0x30];
        self.vfs.open(&path)?.read_exact(&mut header)?;
        super::prop_tree::PropTree::from_mp_header(&header)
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
    /// The second result reports whether every expected `.mp` was decoded.
    pub(super) fn load_map_blocks(&self, map_name: &str) -> (Vec<MapBlock>, bool) {
        use fileformats::pal5::alp::AlpFile;
        use fileformats::pal5::mp::MpFile;

        let mut out = Vec::new();
        let coordinates = self.map_blocks(map_name, "mp");
        for &(r, c) in &coordinates {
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
        let complete = out.len() == coordinates.len();
        (out, complete)
    }

    /// Read a raw asset file (e.g. a terrain `.dds`) from the vfs.
    pub fn read_file(&self, path: &str) -> anyhow::Result<Vec<u8>> {
        Ok(self.vfs.read_to_end(path)?)
    }

    pub fn titles(&self) -> &BTreeMap<i32, TitleDefinition> {
        &self.titles
    }

    pub(super) fn sprite_uvlist(&self) -> Option<&fileformats::pal5::uvlist::UvListFile> {
        Some(&self.foliage_resolver.as_ref()?.uvlist)
    }

    pub fn npc_model(&self, npc_id: i32) -> Option<(i32, Vec3)> {
        self.npc_models
            .get(&npc_id)
            .map(|npc| (npc.model_id, npc.scale))
    }

    pub fn npc_default_animation(&self, npc_id: i32) -> Option<i32> {
        self.npc_models
            .get(&npc_id)
            .map(|npc| npc.default_animation)
    }

    pub fn npc_flight_flag(&self, npc_id: i32) -> Option<i32> {
        Some(self.npc_template_queries.get(&npc_id)?.flight_flag)
    }

    pub fn npc_portrait_id(&self, npc_id: i32) -> Option<i32> {
        Some(self.npc_template_queries.get(&npc_id)?.portrait_id)
    }

    pub fn npc_collision_extents(&self, npc_id: i32) -> Option<[f32; 2]> {
        self.npc_models.get(&npc_id)?.collision_extents
    }

    pub fn npc_name(&self, npc_id: i32) -> Option<&str> {
        self.npc_names.get(&npc_id).map(String::as_str)
    }

    pub fn map_name(&self, map_id: i32) -> Option<&str> {
        self.map_names.get(&map_id).map(String::as_str)
    }

    pub fn map_indoor_flag(&self, map_id: i32) -> i32 {
        self.map_indoor_flags.get(&map_id).copied().unwrap_or(0)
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

    pub fn item_name_gbk(&self, item_id: i32) -> Option<&[u8]> {
        self.item_names.get(&item_id).map(Vec::as_slice)
    }

    pub fn animation_path(&self, model_id: i32, animation_id: i32) -> Option<&str> {
        self.role_animation(model_id, animation_id)
            .map(|clip| clip.path.as_str())
    }

    pub fn role_animation(&self, model_id: i32, animation_id: i32) -> Option<&RoleClip> {
        self.animations.get(&(model_id as u32, animation_id))
    }

    pub fn load_movie(&self, movie_id: i32) -> anyhow::Result<Box<dyn SeekRead>> {
        Ok(Box::new(std::io::BufReader::new(
            self.vfs.open(format!("/Movie/{movie_id}.bik"))?,
        )))
    }

    pub fn load_music(&self, music_id: i32) -> anyhow::Result<(Vec<u8>, Codec)> {
        let path = self
            .music_paths
            .get(&music_id)
            .ok_or_else(|| anyhow::anyhow!("PAL5 music id {music_id} is unknown"))?;
        let codec = match Path::new(path).extension().and_then(|ext| ext.to_str()) {
            Some(ext) if ext.eq_ignore_ascii_case("wav") => Codec::Wav,
            _ => Codec::Mp3,
        };
        Ok((self.vfs.read_to_end(format!("/Music/{path}"))?, codec))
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
        let folder = asset.folder_folder.to_string();
        self.load_story_actor_with_resolver(&path, Some(asset), &Pal5RoleTextureResolver(&folder))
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

    pub(super) fn skin_ambient_mix(&self, map_pre_lit: f32) -> f32 {
        self.video_options.skin_ambient_mix(self.game, map_pre_lit)
    }

    pub(super) fn cinematic_ambient_mix(&self, scene_lit: f32, entering: bool) -> f32 {
        self.video_options
            .cinematic_ambient_mix(self.game, scene_lit, entering)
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

    pub fn load_socket_effect_model(&self, model_id: u32) -> anyhow::Result<ComRc<IEntity>> {
        self.load_role_effect_model(model_id, false, ModelUsage::SocketEffect)
    }

    pub fn load_unlit_effect_model(&self, model_id: u32) -> anyhow::Result<ComRc<IEntity>> {
        self.load_role_effect_model(model_id, false, ModelUsage::UnlitEffect)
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
            ModelUsage::MapProp,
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

    fn load_uva(&self, path: &str, required: bool) -> Option<Rc<UvAnimDict>> {
        if let Some(cached) = self.uva_cache.borrow().get(path) {
            return cached.clone();
        }
        let parsed = match self.vfs.read_to_end(path) {
            Ok(bytes) => match UvAnimDict::read_from_bytes(&bytes) {
                Ok(dict) if !dict.animations.is_empty() => Some(Rc::new(dict)),
                Ok(_) => {
                    if required {
                        log::warn!("PAL5: authored UVA '{path}' contains no animations");
                    }
                    None
                }
                Err(err) => {
                    log::warn!("PAL5: failed to parse UVA '{path}': {err}");
                    None
                }
            },
            Err(err) => {
                if required {
                    log::warn!("PAL5: could not read authored UVA '{path}': {err}");
                }
                None
            }
        };
        let mut cache = self.uva_cache.borrow_mut();
        if cache.len() >= 512 {
            cache.clear();
        }
        cache.insert(path.to_string(), parsed.clone());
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
        let draw_gated_uv = usage == ModelUsage::SocketEffect;
        let uva = if draw_gated_uv {
            asset
                .filter(|role| role.has_uv_animation())
                .and_then(|role| {
                    let path = decode_gbk(role.uv_animation_path.0.clone()).replace('\\', "/");
                    if path.is_empty() {
                        log::warn!("PAL5: role {} enables UV animation without a path", role.id);
                        return None;
                    }
                    self.load_uva(&format!("/Model/{path}"), true)
                })
        } else {
            model_path
                .strip_suffix(".dff")
                .or_else(|| model_path.strip_suffix(".DFF"))
                .and_then(|stem| self.load_uva(&format!("{stem}.uva"), false))
        };
        let entity = create_entity_from_dff_chunks_ref(
            &self.component_factory,
            &self.vfs,
            Path::new(&model_path),
            model_path.clone(),
            true,
            &DffLoaderConfig {
                texture_resolver,
                hide_tagged_part_meshes: self.retail_pal5_scene || usage == ModelUsage::StoryActor,
                pal5_material_rules: true,
                // Mounted roles with either ordinary model-list flag use the same collectors.
                hide_pal5_percent_helpers: usage == ModelUsage::MapProp
                    || (usage == ModelUsage::SocketEffect
                        && asset.is_some_and(|role| role.unknown[1] == 1 || role.unknown[5] == 1)),
                ignore_root_frame_translation: false,

                bsp_material_mode: None,
                dynamic_lighting: usage != ModelUsage::UnlitEffect && !fog_exempt,
                normal_maps: !fog_exempt && usage != ModelUsage::UnlitEffect,
                pal5_clump_pipeline: use_clump_pipeline,
                billboard_lighting: (!fog_exempt
                    && matches!(self.game, crate::GameType::PAL5 | crate::GameType::PAL5Q))
                .then_some(BillboardLighting {
                    crown_lift: 20.0,
                    shadow_alpha_ref: 0.8,
                    static_lod: self.video_options.terrain_quality < 3,
                }),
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
        if usage == ModelUsage::StoryActor
            && let [clump] = chunks.as_slice()
        {
            if let Some(sphere) = pal5_actor_admission_sphere(clump) {
                entity
                    .inner::<radiance::scene::CoreEntity>()
                    .set_user_data(Some(Rc::new(sphere)));
            } else {
                log::debug!("PAL5: no supported admission sphere for {model_path}");
            }
        }
        if let Some(dict) = uva {
            if draw_gated_uv {
                crate::loaders::uv_anim::attach_draw_gated_uv_anim(&entity, &dict);
            } else {
                crate::loaders::uv_anim::attach_uv_anim(&entity, &dict);
            }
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

fn load_terrain_textures(vfs: &MiniFs) -> Option<HashMap<i32, String>> {
    const PATH: &str = "/Config/Data/T_textureConfig.ini";
    match vfs
        .read_to_end(PATH)
        .map_err(anyhow::Error::from)
        .and_then(|raw| parse_terrain_textures(&decode_gbk(raw)))
    {
        Ok(textures) => Some(textures),
        Err(err) => {
            log::warn!("PAL5 terrain: cannot load {PATH}: {err:#}; using the PAL5 fallback table");
            None
        }
    }
}

fn parse_terrain_textures(config: &str) -> anyhow::Result<HashMap<i32, String>> {
    let ini = ini::Ini::load_from_str(config.trim_start_matches('\u{feff}'))?;
    let mut textures = HashMap::new();
    for (name, props) in ini.iter() {
        if let (Some(name), Some(id)) = (name, props.get("TextureID")) {
            let id: i32 = id.parse()?;
            textures.insert(id, format!("{name}.dds"));
        }
    }
    anyhow::ensure!(!textures.is_empty(), "no terrain TextureID entries");
    Ok(textures)
}

fn decode_gbk(raw: Vec<u8>) -> String {
    encoding_rs::GBK
        .decode_without_bom_handling(&raw)
        .0
        .into_owned()
}

fn xml_attr(row: &str, name: &str) -> Option<String> {
    let marker = format!("{name}=\"");
    let rest = row.split_once(&marker)?.1;
    Some(rest.split_once('"')?.0.to_string())
}

fn parse_title_definitions(text: &str) -> BTreeMap<i32, TitleDefinition> {
    text.lines()
        .filter(|line| line.trim_start().starts_with("<row "))
        .filter_map(|row| {
            let id = xml_attr(row, "编号")?.parse().ok()?;
            let name = xml_attr(row, "名称")?;
            let role_mask = xml_attr(row, "角色")?.parse().ok()?;
            Some((id, TitleDefinition { name, role_mask }))
        })
        .collect()
}

struct NpcModel {
    model_id: i32,
    scale: Vec3,
    default_animation: i32,
    collision_extents: Option<[f32; 2]>,
}

fn load_npc_models(vfs: &MiniFs) -> HashMap<i32, NpcModel> {
    let Ok(raw) = vfs.read_to_end("/Config/Data/npcdata.xml") else {
        return HashMap::new();
    };
    decode_gbk(raw)
        .lines()
        .filter_map(parse_npc_model)
        .collect()
}

#[derive(Debug, PartialEq, Eq)]
struct NpcTemplateQueries {
    flight_flag: i32,
    portrait_id: i32,
}

fn load_npc_template_queries(vfs: &MiniFs) -> HashMap<i32, NpcTemplateQueries> {
    let mut templates = HashMap::new();
    for path in ["/Config/Data/npcdata.xml", "/Config/Data/msdata.xml"] {
        let Ok(raw) = vfs.read_to_end(path) else {
            continue;
        };
        templates.extend(decode_gbk(raw).lines().filter_map(|row| {
            let id = xml_attr(row, "编号")?.parse::<i32>().ok()?;
            let integer = |attr: &str| {
                let value = xml_attr(row, attr).unwrap_or_default();
                if value.trim().is_empty() {
                    return 0;
                }
                value.trim().parse().unwrap_or_else(|err| {
                    log::warn!("PAL5: invalid {attr} '{value}' for NPC template {id}: {err}");
                    0
                })
            };
            Some((
                id,
                NpcTemplateQueries {
                    flight_flag: integer("飞行"),
                    portrait_id: integer("情报图示id"),
                },
            ))
        }));
    }
    templates
}

fn parse_npc_model(row: &str) -> Option<(i32, NpcModel)> {
    let id = xml_attr(row, "编号")?.parse().ok()?;
    let model_id = xml_attr(row, "模型id")?.parse().ok()?;
    let scale = |attr| {
        xml_attr(row, attr)
            .and_then(|value| value.parse::<f32>().ok())
            .filter(|value| value.is_finite())
            .unwrap_or(100.0)
            / 100.0
    };
    let extent = |attr| {
        let value = xml_attr(row, attr)?;
        let value = value.trim();
        if value.is_empty() {
            return Some(0.0);
        }
        match value.parse::<i32>() {
            Ok(value) if value >= 0 => Some(value as f32),
            _ => {
                log::warn!("PAL5: invalid collision extent '{value}' for NPC {id}");
                None
            }
        }
    };
    let collision_extents = extent("碰撞面积宽")
        .zip(extent("碰撞面积长"))
        .map(|(x, z)| [x, z]);
    Some((
        id,
        NpcModel {
            model_id,
            scale: Vec3::new(scale("x缩放"), scale("y缩放"), scale("z缩放")),
            collision_extents,
            default_animation: xml_attr(row, "默认动作")
                .and_then(|value| {
                    if value.is_empty() {
                        return None;
                    }
                    match value.parse() {
                        Ok(clip) => Some(clip),
                        Err(err) => {
                            log::warn!(
                                "PAL5: invalid default animation '{value}' for NPC {id}: {err}"
                            );
                            None
                        }
                    }
                })
                .unwrap_or(0),
        },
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

fn load_server_map(
    loose_files: &impl StoreExt<File: Read>,
    vfs: &MiniFs,
    map_name: &str,
) -> anyhow::Result<Option<ServerMapFile>> {
    anyhow::ensure!(
        !map_name.is_empty()
            && !matches!(map_name, "." | "..")
            && !map_name.contains(['/', '\\', ':']),
        "invalid server map name {map_name:?}"
    );
    let path = format!("Map/{map_name}/servermap.bpd");
    let mut bytes = Vec::new();
    // Retail opens the loose file before the mounted package, unlike normal VFS priority.
    match loose_files.open(&path) {
        Ok(mut file) => file.read_to_end(&mut bytes),
        Err(loose_error) => match vfs.open(format!("/{path}")) {
            Ok(mut file) => file.read_to_end(&mut bytes),
            Err(error) if error.kind() == ErrorKind::NotFound => {
                if loose_error.kind() == ErrorKind::NotFound {
                    return Ok(None);
                }
                Err(loose_error)
            }
            Err(error) => Err(error),
        },
    }
    .with_context(|| format!("reading {path}"))?;
    ServerMapFile::read(&bytes)
        .with_context(|| format!("decoding {path}"))
        .map(Some)
}

type MapInfoIndex = (HashMap<i32, String>, HashMap<i32, u32>, HashMap<i32, i32>);

fn load_map_info(vfs: &MiniFs) -> MapInfoIndex {
    let Ok(raw) = vfs.read_to_end("/Config/Data/MapInfo.ini") else {
        return MapInfoIndex::default();
    };
    parse_map_info(&decode_gbk(raw))
}

fn parse_map_info(text: &str) -> MapInfoIndex {
    let mut maps = HashMap::new();
    let mut scripts = HashMap::new();
    let mut indoor_flags = HashMap::new();
    let mut id = None;
    let mut name = None;
    let mut script_id = None;
    let mut indoor = 0;
    let mut flush = |id: &mut Option<i32>,
                     name: &mut Option<String>,
                     script_id: &mut Option<u32>,
                     indoor: &mut i32| {
        let indoor = std::mem::take(indoor);
        if let Some(map_id) = id.take() {
            if let Some(map_name) = name.take() {
                maps.insert(map_id, map_name);
            }
            if let Some(sid) = script_id.take() {
                scripts.insert(map_id, sid);
            }
            if indoor != 0 {
                indoor_flags.insert(map_id, indoor);
            } else {
                indoor_flags.remove(&map_id);
            }
        } else {
            *name = None;
            *script_id = None;
        }
    };
    for line in text.lines().map(str::trim) {
        if line.starts_with('[') && line.ends_with(']') {
            flush(&mut id, &mut name, &mut script_id, &mut indoor);
        } else if let Some((key, value)) = line.split_once('=') {
            match key.trim() {
                "ID" => id = value.trim().parse().ok(),
                "Name" => name = Some(value.trim().to_string()),
                "scriptID" => script_id = value.trim().parse().ok(),
                "indoor" => indoor = value.trim().parse().unwrap_or(0),
                _ => {}
            }
        }
    }
    flush(&mut id, &mut name, &mut script_id, &mut indoor);
    (maps, scripts, indoor_flags)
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

fn load_item_names(vfs: &MiniFs) -> HashMap<i32, Vec<u8>> {
    let raw = match vfs.read_to_end("/Config/Data/item.xml") {
        Ok(raw) => raw,
        Err(err) => {
            log::warn!("PAL5: could not load item.xml: {err}");
            return HashMap::new();
        }
    };
    let mut items = HashMap::new();
    for row in decode_gbk(raw).lines().map(str::trim_start) {
        let Some(attributes) = row
            .strip_prefix("<row")
            .filter(|rest| rest.starts_with(|ch: char| ch.is_ascii_whitespace()))
        else {
            continue;
        };
        let mut id = None;
        let mut name = "";
        let mut parts = attributes.split('"');
        while let (Some(key), Some(value)) = (parts.next(), parts.next()) {
            match key.trim().strip_suffix('=').map(str::trim_end) {
                Some("编号") => id = Some(value),
                Some("名称") => name = value,
                _ => {}
            }
        }
        let Some(id) = id else {
            continue;
        };
        let id = id.trim();
        let id = if id.is_empty() {
            0
        } else if let Ok(id) = id.parse::<i32>() {
            id
        } else {
            log::warn!("PAL5: invalid item ID '{id}' in item.xml");
            continue;
        };
        let (name, _, had_errors) = encoding_rs::GBK.encode(name);
        if had_errors {
            log::warn!("PAL5: invalid GBK name for item {id}");
            continue;
        }
        items.entry(id).or_insert_with(|| name.into_owned());
    }
    items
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

pub fn load_path_list(vfs: &MiniFs, path: &str) -> HashMap<i32, String> {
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
    reflection_quality: i32,
    refraction: bool,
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
            reflection_quality: 0,
            refraction: false,
        }
    }
}

fn reflection_quality_scope(quality: i32) -> (f32, radiance::scene::WaterReflectionScope) {
    use radiance::scene::WaterReflectionScope::*;
    match quality {
        4.. => (1.0, Full),
        3 => (0.75, Full),
        2 => (0.50, TerrainOnly),
        _ => (1.0, SkyOnly),
    }
}

impl VideoOptions {
    fn for_prequel(self) -> Self {
        Self {
            terrain_quality: self.terrain_quality,
            glow: self.glow,
            shadow_quality: self.shadow_quality,
            particle_effect: self.particle_effect,
            prelight_percent: self.prelight_percent,
            reflection_quality: self.reflection_quality,
            refraction: self.refraction,
            ..Self::default()
        }
    }

    fn read(options: &str) -> Self {
        let mut result = Self::default();
        let mut video = false;
        for line in options.lines().map(str::trim) {
            if line.starts_with('[') {
                video = line.eq_ignore_ascii_case("[video]");
            } else if video && let Some((key, value)) = line.split_once('=') {
                let key = key.trim();
                let value = value.trim();
                if key.eq_ignore_ascii_case("Reflection") {
                    if let Ok(value) = value.parse() {
                        result.reflection_quality = value;
                    }
                    continue;
                }
                if key.eq_ignore_ascii_case("Refraction") {
                    if let Ok(value) = value.parse::<i32>() {
                        result.refraction = value != 0;
                    }
                    continue;
                }
                let Ok(value) = value.parse() else {
                    continue;
                };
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

    fn full_water_pass(&self, force_full: bool) -> super::water::FullWaterPass {
        let quality = if force_full {
            4
        } else {
            self.reflection_quality
        };
        let (reflection_far_scale, reflection_scope) = reflection_quality_scope(quality);
        super::water::FullWaterPass {
            low_shader: quality < 2,
            refraction_mask: quality >= 2 && (force_full || self.refraction),
            reflection_far_scale,
            reflection_scope,
        }
    }

    fn skin_ambient_mix(&self, game: crate::GameType, map_pre_lit: f32) -> f32 {
        let cfg_scale = self.prelight_percent as f32 * 0.01;
        match game {
            // Retail PAL5Q (`0x854fd1`/`0x8bd216`): `map_pre_lit * (PreLit * 0.01)`.
            crate::GameType::PAL5Q => map_pre_lit * cfg_scale,
            // Retail PAL5 (`0x820461`/`0x87d086`): `map_pre_lit + (1 - map_pre_lit) * (PreLit * 0.01)`.
            _ => map_pre_lit + (1.0 - map_pre_lit) * cfg_scale,
        }
    }

    fn cinematic_ambient_mix(&self, game: crate::GameType, scene_lit: f32, entering: bool) -> f32 {
        match game {
            // PAL5Q checks ShadowQuality in BeginScene, but not in the state-3 map loader.
            crate::GameType::PAL5Q if entering && self.shadow_quality == Some(0) => {
                fileformats::pal5::mapinfo::DEFAULT_SCENE_LIT
            }
            crate::GameType::PAL5Q => scene_lit,
            // PAL5 uses full material RGB in state 3, independent of the map.
            _ => 1.0,
        }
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

pub struct RoleClip {
    pub path: String,
    pub repeat_count: u32,
}

type RoleAnimations = HashMap<(u32, i32), RoleClip>;

fn model_path_key(path: &str) -> String {
    path.replace('\\', "/").to_ascii_lowercase()
}

fn load_role_tables(vfs: &MiniFs) -> (HashMap<u32, AssetItem>, RoleAnimations) {
    let index_files = [
        "/Config/role_00.bin",
        "/Config/role_01.bin",
        "/Config/role_02.bin",
        "/Config/role_03.bin",
        "/Config/role_04.bin",
        "/Config/role_05.bin",
    ];

    let mut index = HashMap::new();
    let mut animations = HashMap::new();

    for path in index_files.iter() {
        match load_role_table(vfs, path, &mut index, &mut animations) {
            Ok(_) => {}
            Err(e) => {
                log::warn!("Failed to load index file {}: {}", path, e);
            }
        }
    }

    log::info!(
        "Pal5: loaded {} scripted animation bindings",
        animations.len()
    );
    (index, animations)
}

fn load_role_table(
    vfs: &MiniFs,
    path: &str,
    index: &mut HashMap<u32, AssetItem>,
    animations: &mut RoleAnimations,
) -> anyhow::Result<()> {
    let bytes = vfs.read_to_end(path)?;
    let role_bin = RoleBinFile::read(&bytes)?;
    let groups = role_bin.read_animation_groups(&bytes);
    for item in role_bin.items {
        index.entry(item.id).or_insert(item);
    }
    for (model_id, clips) in groups? {
        for clip in clips {
            animations
                .entry((model_id, clip.id))
                .or_insert_with(|| RoleClip {
                    path: decode_gbk(clip.path.0).replace('\\', "/"),
                    repeat_count: clip.repeat_count,
                });
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use fileformats::pal5::uvlist::{UvFrame, UvListEntry, UvListFile};

    #[cfg(vulkan)]
    #[test]
    #[ignore = "requires retail assets and Vulkan; set PAL5_ASSET_ROOT and PAL5Q_ASSET_ROOT"]
    fn stock_pal5_and_pal5q_animate_plugin_bound_materials() {
        use radiance::{comdef::IEntityExt, rendering::HeadlessSceneRenderer, scene::CoreScene};

        let renderer = HeadlessSceneRenderer::try_new(320, 240).unwrap();
        for (game, root_var) in [
            (crate::GameType::PAL5, "PAL5_ASSET_ROOT"),
            (crate::GameType::PAL5Q, "PAL5Q_ASSET_ROOT"),
        ] {
            let root = std::env::var(root_var).unwrap();
            let loader = AssetLoader::new(
                renderer.factory(),
                Rc::new(packfs::init_virtual_fs(&root, None)),
                game,
                &root,
            );
            let (entity, _) = loader
                .load_model_ex(
                    "Effect/chongjiboA.dff",
                    None,
                    false,
                    ModelUsage::General,
                    1.,
                    &crate::loaders::Pal5TextureResolver {},
                )
                .unwrap();
            let scene = CoreScene::create();
            scene.add_entity(entity.clone());
            scene.load();
            scene.update(1. / 3.);

            let mut entities = vec![entity];
            let mut bound = false;
            while let Some(entity) = entities.pop() {
                entities.extend(entity.children());
                if let Some(component) = entity.get_rendering_component() {
                    for object in component.vulkan_render_objects() {
                        let material = object.material();
                        if material.uv_animation_binding() == Some("01 - Default") {
                            assert!((material.params().uv_offset[0] + 1.).abs() < 1e-5);
                            bound = true;
                        }
                    }
                }
            }
            assert!(bound, "{game:?}: missing the authored UV binding");
        }
    }

    #[test]
    fn item_names_preserve_gbk_bytes_and_use_the_first_matching_id() {
        let mut package = mini_fs::RamFs::new();
        let (xml, _, _) = encoding_rs::GBK.encode(
            r#"<row 编号="7" 名称="测试" 描述="Other text" />
               <row 编号="7" 名称="Later duplicate" />
               <row 编号="8" 名称="" />
               <row 符编号="9" 名称="Not an item ID" />
               <row	编号 = "10" 名称="Whitespace" />
               <row 编号="" 名称="" />"#,
        );
        package.touch("item.xml", xml.as_ref());
        let names = load_item_names(&MiniFs::new(false).mount("/Config/Data", package));
        assert_eq!(names[&7], b"\xb2\xe2\xca\xd4");
        assert!(names[&8].is_empty());
        assert!(!names.contains_key(&9));
        assert_eq!(names[&10], b"Whitespace");
        assert!(names[&0].is_empty());
    }

    #[test]
    fn npc_template_queries_read_both_tables_in_retail_order() {
        let mut package = mini_fs::RamFs::new();
        for (path, xml) in [
            (
                "npcdata.xml",
                r#"<row 编号="7" 飞行="-2" 情报图示id="-4" />
                   <row 编号="8" 飞行="1" 情报图示id="41" />
                   <row 编号="9" />"#,
            ),
            (
                "msdata.xml",
                r#"<row 编号="8" 飞行="" 情报图示id="" />
                   <row 编号="10" 飞行="1" 情报图示id="8194" 战斗头像id="9000" />"#,
            ),
        ] {
            let (bytes, _, _) = encoding_rs::GBK.encode(xml);
            package.touch(path, bytes.as_ref());
        }
        let vfs = MiniFs::new(false).mount("/Config/Data", package);
        assert_eq!(
            load_npc_template_queries(&vfs),
            [(7, -2, -4), (8, 0, 0), (9, 0, 0), (10, 1, 8194)]
                .into_iter()
                .map(|(id, flight_flag, portrait_id)| (
                    id,
                    NpcTemplateQueries {
                        flight_flag,
                        portrait_id
                    }
                ))
                .collect()
        );
    }

    #[test]
    fn server_map_prefers_loose_files_and_falls_back_on_open_failure() {
        let mut package = mini_fs::RamFs::new();
        // Synthetic zlib BPD with an unobstructed cell at (1, 0).
        package.touch(
            "testmap/servermap.bpd",
            &b"\x41\xe2\x01\x00\x02\x00\x00\x00\x28\x00\x00\x00\x78\x9c\x63\x61\
               \x60\x60\x60\x62\x00\x81\x61\x8e\x04\x5a\xca\x81\xfd\xe5\x3f\x1b\
               \x3b\x88\x09\x00\x1e\x48\x02\x9d"[..],
        );
        let vfs = MiniFs::new(false).mount("/Map", package);
        let mut loose = mini_fs::RamFs::new();
        loose.touch("Map/testmap/servermap.bpd", &b"truncated"[..]);
        let error = load_server_map(&loose, &vfs, "testmap").unwrap_err();
        assert!(error.is::<fileformats::pal5::server_map::ServerMapError>());

        let loose = mini_fs::RamFs::new();
        let map = load_server_map(&loose, &vfs, "testmap").unwrap().unwrap();
        assert_eq!(map.cell_flags(1, 0), Some(0x20));
        assert!(load_server_map(&loose, &vfs, "absent").unwrap().is_none());
    }

    #[test]
    fn terrain_registry_resolves_prequel_ids_without_truncating_or_using_section_order() {
        let registry = parse_terrain_textures(
            "\u{feff}[Cl009]\nTextureID=8\n[mingzhou02]\nTextureID=264\n\
             [zhuan053]\nTextureID=229\nMaterialID=7\n[other]\nMaterialID=8\n",
        )
        .unwrap();
        assert_eq!(registry.len(), 3);
        assert_eq!(registry[&8], "Cl009.dds");
        assert_eq!(registry[&229], "zhuan053.dds");
        assert_eq!(registry[&264], "mingzhou02.dds");
    }

    #[test]
    fn pal5_glow_uses_the_video_option() {
        assert!(VideoOptions::read("[system]\nGlow=0").glow);
        assert!(!VideoOptions::read("[video]\nGlow=0").glow);
        assert!(VideoOptions::read("[video]\nGlow=1").glow);
        assert!(!VideoOptions::read("[video]\nGlow=2").glow);
    }

    #[test]
    fn pal5_light_scatter_is_a_system_setting_independent_of_hdr() {
        assert!(read_light_scatter_option(
            "[system]\nlightscatter=1\n[video]\nHDR=0\nLightScatter=0"
        ));
        assert!(!read_light_scatter_option(
            "[system]\nLightScatter=0\n[video]\nHDR=1"
        ));
        assert!(!read_light_scatter_option("[video]\nLightScatter=1"));
    }

    #[test]
    fn prequel_water_full_pass_uses_video_options_or_force_full() {
        use crate::openpal5::water::FullWaterPass;
        use radiance::scene::WaterReflectionScope::{Full, SkyOnly, TerrainOnly};
        let forced_expected = FullWaterPass {
            low_shader: false,
            refraction_mask: true,
            reflection_far_scale: 1.0,
            reflection_scope: Full,
        };
        for (text, gameplay_expected) in [
            (
                "[video]\nReflection=4\nRefraction=1",
                FullWaterPass {
                    low_shader: false,
                    refraction_mask: true,
                    reflection_far_scale: 1.0,
                    reflection_scope: Full,
                },
            ),
            (
                "[video]\nReflection=4\nRefraction=0",
                FullWaterPass {
                    low_shader: false,
                    refraction_mask: false,
                    reflection_far_scale: 1.0,
                    reflection_scope: Full,
                },
            ),
            (
                "[video]\nReflection=3\nRefraction=1",
                FullWaterPass {
                    low_shader: false,
                    refraction_mask: true,
                    reflection_far_scale: 0.75,
                    reflection_scope: Full,
                },
            ),
            (
                "[video]\nReflection=3\nRefraction=0",
                FullWaterPass {
                    low_shader: false,
                    refraction_mask: false,
                    reflection_far_scale: 0.75,
                    reflection_scope: Full,
                },
            ),
            (
                "[video]\nReflection=2\nRefraction=1",
                FullWaterPass {
                    low_shader: false,
                    refraction_mask: true,
                    reflection_far_scale: 0.50,
                    reflection_scope: TerrainOnly,
                },
            ),
            (
                "[video]\nReflection=2\nRefraction=0",
                FullWaterPass {
                    low_shader: false,
                    refraction_mask: false,
                    reflection_far_scale: 0.50,
                    reflection_scope: TerrainOnly,
                },
            ),
            (
                "[video]\nReflection=1\nRefraction=1",
                FullWaterPass {
                    low_shader: true,
                    refraction_mask: false,
                    reflection_far_scale: 1.0,
                    reflection_scope: SkyOnly,
                },
            ),
            (
                "[video]\nReflection=1\nRefraction=0",
                FullWaterPass {
                    low_shader: true,
                    refraction_mask: false,
                    reflection_far_scale: 1.0,
                    reflection_scope: SkyOnly,
                },
            ),
            (
                "[video]\nReflection=0\nRefraction=1",
                FullWaterPass {
                    low_shader: true,
                    refraction_mask: false,
                    reflection_far_scale: 1.0,
                    reflection_scope: SkyOnly,
                },
            ),
            (
                "[video]\nReflection=0\nRefraction=0",
                FullWaterPass {
                    low_shader: true,
                    refraction_mask: false,
                    reflection_far_scale: 1.0,
                    reflection_scope: SkyOnly,
                },
            ),
            (
                "[system]\nReflection=4\nRefraction=1",
                FullWaterPass {
                    low_shader: true,
                    refraction_mask: false,
                    reflection_far_scale: 1.0,
                    reflection_scope: SkyOnly,
                },
            ),
        ] {
            let options = VideoOptions::read(text).for_prequel();
            assert_eq!(
                options.full_water_pass(false),
                gameplay_expected,
                "gameplay mismatch for {text:?}"
            );
            assert_eq!(
                options.full_water_pass(true),
                forced_expected,
                "force_full mismatch for {text:?}"
            );
        }
    }
    #[test]
    fn npc_model_parses_axis_percentages_with_independent_defaults() {
        let (_, model) =
            parse_npc_model(r#"<row 编号="3565" 模型id="6506" x缩放="30" z缩放="75" y缩放="" />"#)
                .unwrap();
        assert_eq!(model.model_id, 6506);
        assert_eq!(
            [model.scale.x, model.scale.y, model.scale.z],
            [0.3, 1.0, 0.75]
        );
        assert_eq!(model.default_animation, 0);
        let (_, model) = parse_npc_model(r#"<row 编号="8" 模型id="10" 默认动作="219" />"#).unwrap();
        assert_eq!(model.default_animation, 219);
    }

    #[test]
    fn npc_collision_uses_unscaled_width_then_length() {
        let (_, model) = parse_npc_model(
            r#"<row 编号="8" 模型id="10" x缩放="50" 碰撞面积长="36" 碰撞面积宽="12" />"#,
        )
        .unwrap();
        assert_eq!(model.collision_extents, Some([12., 36.]));
        let (_, model) =
            parse_npc_model(r#"<row 编号="8" 模型id="10" 碰撞面积长="" 碰撞面积宽="" />"#).unwrap();
        assert_eq!(model.collision_extents, Some([0., 0.]));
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
        let authored =
            VideoOptions::read("[video]\nTerrainQuality=2\nGrassDist=6\nVisibleRange=75");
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
        assert!(!low.for_prequel().sun_effects_enabled());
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
indoor=1

[20]
ID=24
Name=kuangfengzhai
scriptID=1118

[25]
ID=26
Name=example
indoor=2
";
        let (maps, scripts, indoor_flags) = parse_map_info(ini);
        assert_eq!(maps.get(&14).map(String::as_str), Some("kuangfengshanlu"));
        assert_eq!(scripts.get(&14), Some(&1112));
        assert_eq!(maps.get(&24).map(String::as_str), Some("kuangfengzhai"));
        assert_eq!(scripts.get(&24), Some(&1118));
        assert!(!maps.contains_key(&12));
        assert_eq!(indoor_flags, [(14, 1), (26, 2)].into_iter().collect());
    }

    #[test]
    fn parse_title_definitions_reads_names_and_eligibility_masks() {
        let text = r#"<data>
            <row 编号="6080" 名称="锦书难书" 角色="1" />
            <row 编号="6057" 名称="疾风太保" 角色="1023" />
        </data>"#;
        let titles = parse_title_definitions(text);
        assert_eq!(titles.keys().copied().collect::<Vec<_>>(), [6057, 6080]);
        assert_eq!(titles[&6080].name, "锦书难书");
        assert_eq!(titles[&6080].role_mask, 1);
        assert_eq!(titles[&6057].role_mask, 1023);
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
    fn prequel_skin_ambient_override_uses_video_prelight_percentage() {
        let options = VideoOptions::read("[video]\nPreLit=5\n[audio]\nPreLit=700");
        assert!((options.skin_ambient_mix(crate::GameType::PAL5Q, 7.0) - 0.35).abs() < 0.000001);
        let options = VideoOptions::read("[video]\nPreLit=700");
        assert_eq!(options.skin_ambient_mix(crate::GameType::PAL5Q, 7.0), 49.0);
        assert_eq!(options.skin_ambient_mix(crate::GameType::PAL5, 1.0), 1.0);
    }

    #[test]
    fn skin_ambient_mix_matches_pal5_lerp_and_pal5q_product() {
        let options = VideoOptions::read("[video]\nPreLit=50");
        assert!((options.skin_ambient_mix(crate::GameType::PAL5, 0.4) - 0.7).abs() < 1e-6);
        assert!((options.skin_ambient_mix(crate::GameType::PAL5Q, 0.4) - 0.2).abs() < 1e-6);
    }

    #[test]
    fn cinematic_ambient_mix_distinguishes_entry_from_cinematic_map_load() {
        use crate::GameType::{PAL5, PAL5Q};

        let shadows = VideoOptions::read("[video]\nShadowQuality=2\nPreLit=50");
        let no_shadows = VideoOptions::read("[video]\nShadowQuality=0\nPreLit=50");
        assert_eq!(shadows.cinematic_ambient_mix(PAL5Q, 2.25, true), 2.25);
        assert_eq!(no_shadows.cinematic_ambient_mix(PAL5Q, 2.25, true), 7.0);
        assert_eq!(no_shadows.cinematic_ambient_mix(PAL5Q, 1.5, false), 1.5);
        assert_eq!(shadows.cinematic_ambient_mix(PAL5, 2.25, true), 1.0);
        assert_eq!(no_shadows.cinematic_ambient_mix(PAL5, 1.5, false), 1.0);
    }
}
