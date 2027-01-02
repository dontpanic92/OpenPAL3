use common::store_ext::StoreExt2;
use crosscom::ComRc;
use fileformats::mv3::read_mv3;
use fileformats::pal3::effect::EffectCatalog;
use fileformats::pal3::effect_link::EffectLinks;
use fileformats::pal3::msh;
use fileformats::pal3::scene_names::SceneNames;
use ini::Ini;
use mini_fs::MiniFs;
use mini_fs::prelude::*;
use radiance::comdef::{IAnimatedMeshComponent, IEntity, IScene};
use radiance::math::Vec3;
use radiance::rendering::ComponentFactory;
use radiance::scene::{CoreScene, ISceneExt, SceneLight, SceneLighting};
use radiance::utils::SeekRead;
use std::io::BufReader;
use std::path::{Path, PathBuf};
use std::{
    cell::{OnceCell, RefCell},
    io,
    rc::Rc,
};

use radiance::platform_time::{SystemTime, UNIX_EPOCH};
use crate::GameType;
use crate::scripting::sce::weather::WeatherGraphics;

use super::comdef::IScnSceneComponent;
use super::loaders::nav_loader::NavFile;
use super::loaders::nav_loader::nav_load_from_file;
use super::loaders::pol::create_pol_entity_from_open_file;
use super::loaders::sce_loader::SceFile;
use super::loaders::sce_loader::sce_load_from_file;
use super::loaders::scn_loader::{ScnFile, scn_load_from_file};
use super::loaders::stats::StatsData;
use super::loaders::texture::TextureSource;
use super::scene::ScnScene;
use super::scene::create_cvd_entity_from_open_file;
use super::scene::create_mv3_animation_from_open_file;
use super::scene::create_mv3_entity;
use super::states::stats::FieldPoisonMode;

// gbGfxManager's default ambient in both PAL3 and PAL3A.
const PAL3_SCENE_AMBIENT: [f32; 3] = [0.2; 3];

pub(super) fn world_emissive_factor(cpk_name: &str, is_night: bool) -> f32 {
    // Original scene policy: PAL3 0x423540, PAL3A 0x4239a9.
    if is_night
        && !["m19", "m20", "m25"]
            .iter()
            .any(|name| cpk_name.eq_ignore_ascii_case(name))
    {
        0.
    } else {
        0.7
    }
}

pub struct AssetManager {
    factory: Rc<dyn ComponentFactory>,
    game: GameType,
    scene_path: PathBuf,
    music_path: PathBuf,
    movie_path: PathBuf,
    movie_end_path: PathBuf,
    movie_effect_path: PathBuf,
    snd_path: PathBuf,
    basedata_path: PathBuf,
    vfs: Rc<MiniFs>,
    // Runtime mounts are fixed for this manager; editor previews use the
    // unscoped loaders so a live overlay can change the selected extension.
    texture_scope: u64,
    stats_data: OnceCell<Rc<StatsData>>,
    scene_names: OnceCell<Rc<SceneNames>>,
    combat_effect_links: OnceCell<Rc<EffectLinks>>,
    combat_effect_catalog: OnceCell<Rc<EffectCatalog>>,
    weather_graphics: RefCell<WeatherGraphics>,
}

impl AssetManager {
    pub fn new(factory: Rc<dyn ComponentFactory>, vfs: Rc<MiniFs>) -> Self {
        Self::new_for_game(factory, vfs, GameType::PAL3)
    }

    /// PAL3 and PAL3A share this loader; the variant selects per-game
    /// scene layout (PAL3A keeps every `.scn`/`.nav` in `scn.cpk` under
    /// `/scene/scn/Scn/<cpk>/`, PAL3 next to each scene cpk).
    pub fn new_for_game(
        factory: Rc<dyn ComponentFactory>,
        vfs: Rc<MiniFs>,
        game: GameType,
    ) -> Self {
        Self {
            factory,
            game,
            basedata_path: PathBuf::from("/basedata/basedata"),
            scene_path: PathBuf::from("/scene"),
            music_path: PathBuf::from("/music/music/music"),
            movie_path: PathBuf::from("/movie/movie/movie"),
            movie_end_path: PathBuf::from("/movie/movie_end/movie"),
            movie_effect_path: PathBuf::from("/movie/movie/2deffect"),
            snd_path: PathBuf::from("/snd"),
            vfs,
            texture_scope: TextureSource::new_scope(),
            stats_data: OnceCell::new(),
            scene_names: OnceCell::new(),
            combat_effect_links: OnceCell::new(),
            combat_effect_catalog: OnceCell::new(),
            weather_graphics: RefCell::new(WeatherGraphics::new(
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap_or_else(|error| error.duration())
                    .as_millis() as u32,
            )),
        }
    }

    pub fn vfs(&self) -> &MiniFs {
        &self.vfs
    }

    pub(crate) fn weather_graphics(&self) -> &RefCell<WeatherGraphics> {
        &self.weather_graphics
    }

    pub(super) fn texture_source(&self) -> TextureSource<'_> {
        TextureSource::new(&self.vfs, Some(self.texture_scope))
    }

    pub fn game(&self) -> GameType {
        self.game
    }

    pub fn scene_names(&self) -> Rc<SceneNames> {
        self.scene_names
            .get_or_init(|| {
                let names = if self.game.is_pal3_family() {
                    match self
                        .vfs
                        .read_to_end_from_gbk(self.basedata_path.join("datascript/SceneName.txt"))
                    {
                        Ok(text) => SceneNames::parse(&text),
                        Err(error) => {
                            log::warn!("Cannot read PAL3 scene names: {error}");
                            SceneNames::default()
                        }
                    }
                } else {
                    SceneNames::default()
                };
                Rc::new(names)
            })
            .clone()
    }

    pub(crate) fn field_poison_notice(&self, mode: FieldPoisonMode) -> Option<String> {
        let key = match mode {
            FieldPoisonMode::HalfCurrentThenOne => "p0",
            FieldPoisonMode::HalfMaximum => "p2",
            FieldPoisonMode::FivePercent => "p3",
        };
        self.field_notice(key)
    }

    pub(super) fn field_notice(&self, key: &str) -> Option<String> {
        let text = self
            .vfs
            .read_to_end_from_gbk(self.basedata_path.join("datascript/lang.txt"))
            .ok()?;
        text.lines().find_map(|line| {
            let (label, text) = line.split_once('$')?;
            if label.trim() != key {
                return None;
            }
            let (text, _) = text.split_once('&')?;
            (!text.is_empty()).then(|| text.to_owned())
        })
    }

    pub(super) fn pal3a_chest_dialogue(&self, key: &str) -> Option<String> {
        let path = self.basedata_path.join("datascript/lang.txt");
        match self.vfs.read_to_end_from_gbk(&path) {
            Ok(language) => match super::encampment::language_entry(&language, key) {
                Some(text) if !text.is_empty() => Some(text.to_owned()),
                _ => {
                    log::warn!("Missing PAL3A chest dialogue {key}");
                    None
                }
            },
            Err(error) => {
                log::warn!(
                    "Cannot read PAL3A chest dialogue from {}: {error}",
                    path.display()
                );
                None
            }
        }
    }

    pub fn stats_data(&self) -> Rc<StatsData> {
        assert!(self.game.is_pal3_family());
        self.stats_data
            .get_or_init(|| {
                let database_name = match self.game {
                    GameType::PAL3A => "cbdata/PAL3A_Softstar.gdb",
                    _ => "cbdata/PAL3_Softstar.gdb",
                };
                let database = self
                    .vfs
                    .read_to_end(self.basedata_path.join(database_name))
                    .expect("Cannot read PAL3 stat database");
                let combat = self
                    .vfs
                    .read_to_end_from_gbk(self.basedata_path.join("datascript/combat.ini"))
                    .expect("Cannot read PAL3 EXP table");
                let mut stats = StatsData::load_for_game(&database, &combat, self.game)
                    .expect("Invalid PAL3-family stat data");
                if self.game == GameType::PAL3A {
                    let result = (|| -> anyhow::Result<()> {
                        let text = self
                            .vfs
                            .read_to_end_from_gbk(self.basedata_path.join("datascript/task.txt"))
                            .map_err(|error| anyhow::anyhow!("{error}"))?;
                        stats.load_tasks(&text)
                    })();
                    if let Err(error) = result {
                        log::warn!("Cannot load PAL3A task journal: {error:#}");
                    }
                    let result = self
                        .vfs
                        .read_to_end_from_gbk(self.basedata_path.join("datascript/NameSys.txt"))
                        .map_err(|error| anyhow::anyhow!("{error}"))
                        .and_then(|text| stats.load_status_title_thresholds(&text));
                    if let Err(error) = result {
                        log::warn!("Cannot load PAL3A title thresholds: {error:#}");
                    }
                }
                Rc::new(stats)
            })
            .clone()
    }

    pub fn vfs_rc(&self) -> Rc<MiniFs> {
        self.vfs.clone()
    }

    pub fn combat_effect_links(&self) -> Rc<EffectLinks> {
        assert!(matches!(self.game, GameType::PAL3 | GameType::PAL3A));
        self.combat_effect_links
            .get_or_init(|| {
                let bytes = self
                    .vfs
                    .read_to_end(self.basedata_path.join("cbdata/efflinker.dat"))
                    .expect("Cannot read PAL3-family combat effect links");
                Rc::new(EffectLinks::read(&bytes).expect("Invalid PAL3-family combat effect links"))
            })
            .clone()
    }

    pub fn combat_effect_catalog(&self) -> Rc<EffectCatalog> {
        assert!(matches!(self.game, GameType::PAL3 | GameType::PAL3A));
        self.combat_effect_catalog
            .get_or_init(|| {
                let bytes = self
                    .vfs
                    .read_to_end(self.basedata_path.join("cbdata/flexeff.data"))
                    .expect("Cannot read PAL3-family combat effect catalog");
                let catalog = match self.game {
                    GameType::PAL3A => EffectCatalog::read_pal3a(&bytes),
                    _ => EffectCatalog::read(&bytes),
                }
                .expect("Invalid PAL3-family combat effect catalog");
                Rc::new(catalog)
            })
            .clone()
    }

    pub fn component_factory(&self) -> Rc<dyn ComponentFactory> {
        self.factory.clone()
    }

    pub fn scene_exists(&self, cpk_name: &str, scn_name: &str) -> bool {
        self.vfs.open(self.scn_path(cpk_name, scn_name)).is_ok()
    }

    pub fn load_ghost_hunt_data(&self) -> std::io::Result<super::ghost_hunt::GhostHuntData> {
        self.read_ghost_hunt_assets().map(|(data, _)| data)
    }

    fn read_ghost_hunt_assets(
        &self,
    ) -> std::io::Result<(super::ghost_hunt::GhostHuntData, ScnFile)> {
        use super::ghost_hunt::{ARENA, GhostHuntData};
        use fileformats::pal3::ghost_hunt::GhostHuntCatalog;

        if self.game != GameType::PAL3A {
            return Err(std::io::Error::new(
                std::io::ErrorKind::Unsupported,
                "Ghost Hunt assets require PAL3A",
            ));
        }
        let bytes = self
            .vfs
            .read_to_end(self.basedata_path.join("datascript/cg_obj.txt"))?;
        let (cow, had_errors) = encoding_rs::GBK.decode_without_bom_handling(&bytes);
        let text = if had_errors {
            cow.replace('\u{FFFD}', "")
        } else {
            cow.into_owned()
        };
        let catalog = GhostHuntCatalog::parse(&text)?;
        let path = self.scn_path(ARENA.0, ARENA.1);
        self.vfs.open(&path)?;
        let arena = scn_load_from_file(&self.vfs, path, self.game);
        let scene_config = self
            .vfs
            .read_to_end_from_gbk(self.basedata_path.join("datascript/scene.txt"))
            .unwrap_or_default();
        Ok((
            GhostHuntData::from_scene(catalog, &arena, &scene_config),
            arena,
        ))
    }

    pub(crate) fn load_ghost_hunt_arena(
        self: &Rc<Self>,
    ) -> std::io::Result<(ComRc<IScene>, super::ghost_hunt::GhostHuntData)> {
        let (data, scn) = self.read_ghost_hunt_assets()?;
        let nav_path = self.nav_path(&scn.cpk_name, &scn.scn_base_name);
        self.vfs.open(&nav_path)?;
        let nav = nav_load_from_file(&self.vfs, nav_path);
        if nav.maps.is_empty() || data.regions.is_empty() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "Ghost Hunt arena has no navigation map or marked regions",
            ));
        }
        let (cpk, block) = super::ghost_hunt::ARENA;
        Ok((self.build_scn(cpk, block, scn, nav), data))
    }

    pub fn load_scn(self: &Rc<Self>, cpk_name: &str, scn_name: &str) -> ComRc<IScene> {
        self.load_adventure_scn(cpk_name, scn_name, false, false)
    }

    pub(crate) fn load_adventure_scn(
        self: &Rc<Self>,
        cpk_name: &str,
        scn_name: &str,
        deferred: bool,
        q01_unlocked: bool,
    ) -> ComRc<IScene> {
        let scene_path = self.scn_path(cpk_name, scn_name);
        let mut scn_file = scn_load_from_file(&self.vfs, scene_path, self.game);
        if self.game == crate::GameType::PAL3A
            && cpk_name.eq_ignore_ascii_case("q01")
            && let Some(node) = scn_file.nodes.iter_mut().find(|node| node.index == 0xa3)
        {
            node.active = u8::from(q01_unlocked);
        }
        let nav_file = self.load_nav(&scn_file.cpk_name, &scn_file.scn_base_name);
        let scene = self.build_scn(cpk_name, scn_name, scn_file, nav_file);
        if deferred {
            scene
                .get_component(IScnSceneComponent::uuid())
                .unwrap()
                .query_interface::<IScnSceneComponent>()
                .unwrap()
                .inner::<ScnScene>()
                .defer_loading();
        }
        scene
    }

    fn build_scn(
        self: &Rc<Self>,
        cpk_name: &str,
        scn_name: &str,
        scn_file: ScnFile,
        nav_file: NavFile,
    ) -> ComRc<IScene> {
        let scene = CoreScene::create();
        scene
            .inner::<CoreScene>()
            .set_scene_preparer(Rc::new(crate::openpal3::presentation::Pal3ScenePreparer));
        scene.set_lighting(self.load_lgt(cpk_name, &scn_file.scn_base_name, scn_file.is_night));
        let component = ScnScene::new(scene.clone(), &self, cpk_name, scn_name, scn_file, nav_file);
        scene.add_component(IScnSceneComponent::uuid(), ComRc::from_object(component));
        scene
    }

    #[cfg(test)]
    pub(crate) fn load_scn_deferred(
        self: &Rc<Self>,
        cpk_name: &str,
        scn_name: &str,
    ) -> ComRc<IScene> {
        self.load_adventure_scn(cpk_name, scn_name, true, false)
    }

    /// Load the scene's dynamic light table into a [`SceneLighting`] consumed
    /// by the dynamically-lit actor shader. Unlike model lookup, both originals
    /// only check the `1/` light set at night; missing tables leave ambient light.
    fn load_lgt(&self, cpk_name: &str, scn_base_name: &str, is_night: bool) -> SceneLighting {
        let base_folder = self.scene_path.join(cpk_name).join(scn_base_name);
        let folder = if is_night {
            base_folder.join("1")
        } else {
            base_folder
        };
        let path = folder.join(scn_base_name).with_extension("lgt");
        let lights = self.read_lgt_lights(&path).unwrap_or_default();
        let mut lighting = SceneLighting::new(PAL3_SCENE_AMBIENT, lights);
        lighting.emissive_scale = world_emissive_factor(cpk_name, is_night);
        log::info!(
            "PAL3 .lgt loaded from {}: {} lights, ambient {:?}",
            path.display(),
            lighting.lights.len(),
            lighting.ambient
        );
        lighting
    }

    pub(crate) fn load_battle_lighting(&self, arena_model_path: &Path) -> SceneLighting {
        let path = arena_model_path.with_extension("lgt");
        SceneLighting {
            ambient: PAL3_SCENE_AMBIENT,
            lights: self.read_lgt_lights(&path).unwrap_or_default(),
            ..SceneLighting::default()
        }
    }

    fn read_lgt_lights(&self, path: &Path) -> Option<Vec<SceneLight>> {
        let bytes = self.vfs.read_to_end(path).ok()?;
        let lgt = match fileformats::pal3::lgt::read_lgt(&mut io::Cursor::new(bytes)) {
            Ok(lgt) => lgt,
            Err(error) => {
                log::warn!("Failed to parse {}: {error}", path.display());
                return None;
            }
        };
        Some(
            lgt.lights
                .iter()
                .map(|l| {
                    let p = l.position();
                    let mut light =
                        SceneLight::with_range(Vec3::new(p[0], p[1], p[2]), l.color, l.range);
                    let p = l.shader_position();
                    light.shading = Some(radiance::scene::SceneLightShading {
                        position: Vec3::new(p[0], p[1], p[2]),
                        diffuse: l.diffuse_color(),
                        ambient: l.ambient_color(),
                        specular: Some(l.specular_color()),
                        attenuation: l.attenuation(),
                        affects_baked: false,
                    });
                    light
                })
                .collect(),
        )
    }

    pub fn load_sce(&self, cpk_name: &str) -> SceFile {
        // PAL3 keeps each scene's `.sce` in its scene cpk
        // (`/scene/<cpk>/<cpk>.sce`); PAL3A collects them in `sce.cpk`
        // as `/scene/sce/Sce/<cpk>.sce`.
        let sce_path = match self.game {
            GameType::PAL3A => self
                .scene_path
                .join("sce")
                .join("Sce")
                .join(cpk_name)
                .with_extension("sce"),
            _ => self
                .scene_path
                .join(cpk_name)
                .join(cpk_name)
                .with_extension("sce"),
        };
        sce_load_from_file(&self.vfs, sce_path)
    }

    pub fn load_init_sce(&self) -> SceFile {
        let init_sce = self.basedata_path.join("init.sce");
        sce_load_from_file(&self.vfs, init_sce)
    }

    pub fn load_big_map_sce(&self) -> anyhow::Result<SceFile> {
        let path = self.basedata_path.join("ui/bigmap/bigmap.sce");
        let mut reader = self.vfs.open(path)?;
        Ok(super::loaders::sce_loader::sce_load_from_reader(
            &mut reader,
        ))
    }

    /// PAL3 stores each scene's `.scn` next to its cpk
    /// (`/scene/<cpk>/<scn>.scn`); PAL3A collects every `.scn` in
    /// `scn.cpk` as `/scene/scn/Scn/<cpk>/<cpk>_<scn>.scn`.
    fn scn_path(&self, cpk_name: &str, scn_name: &str) -> PathBuf {
        match self.game {
            GameType::PAL3A => self
                .scene_path
                .join("scn")
                .join("Scn")
                .join(cpk_name)
                .join(format!("{}_{}", cpk_name, scn_name))
                .with_extension("scn"),
            _ => self
                .scene_path
                .join(cpk_name)
                .join(scn_name)
                .with_extension("scn"),
        }
    }

    pub fn load_nav(&self, cpk_name: &str, scn_name: &str) -> NavFile {
        nav_load_from_file(&self.vfs, self.nav_path(cpk_name, scn_name))
    }

    fn nav_path(&self, cpk_name: &str, scn_name: &str) -> PathBuf {
        match self.game {
            GameType::PAL3A => self
                .scene_path
                .join("scn")
                .join("Scn")
                .join(cpk_name)
                .join(scn_name)
                .join(scn_name)
                .with_extension("nav"),
            _ => self
                .scene_path
                .join(cpk_name)
                .join(scn_name)
                .join(scn_name)
                .with_extension("nav"),
        }
    }

    pub fn load_role(
        self: &Rc<Self>,
        role_name: &str,
        default_action: &str,
        name: String,
        visible: bool,
    ) -> Option<ComRc<IEntity>> {
        create_mv3_entity(self.clone(), role_name, default_action, name, visible).ok()
    }

    /// Build the fixed circle blob shadow child entity (`shadow.tga`) attached
    /// under each role. Returns `None` if the texture is unavailable.
    pub fn build_role_shadow(&self) -> Option<ComRc<IEntity>> {
        super::scene::build_role_shadow(&self.factory, &self.vfs, &self.basedata_path, self.game)
    }

    /// Start the presentation after Ghost Hunt consumes tool 6705. Refresh an
    /// existing playback for the same role; drop it when the session or role changes.
    #[cfg(any(vulkan, vitagl, wgpu_web))]
    pub fn start_ghost_hunt_shadow(
        &self,
        role: &ComRc<IEntity>,
    ) -> Option<super::scene::Pal3aShadowFrames> {
        if self.game != GameType::PAL3A {
            return None;
        }
        super::scene::Pal3aShadowFrames::start(&self.factory, &self.vfs, &self.basedata_path, role)
    }

    pub fn load_role_anim_config(&self, role_name: &str) -> Ini {
        let path = self
            .basedata_path
            .join("ROLE")
            .join(role_name)
            .join(role_name)
            .with_extension("ini");

        let raw = self.vfs.read_to_end(&path).unwrap();
        let (cow, had_errors) = encoding_rs::GBK.decode_without_bom_handling(&raw);
        let mv3_ini = if had_errors {
            cow.replace('\u{FFFD}', "")
        } else {
            cow.into_owned()
        };
        Ini::load_from_str(&mv3_ini).unwrap()
    }

    pub(crate) fn initial_role_bounds(
        &self,
        role: &str,
        presented_clip: &str,
    ) -> Option<(Vec3, Vec3)> {
        if !self.game.is_pal3_family() {
            return None;
        }
        let directory = self.basedata_path.join("ROLE").join(role);
        let primary = directory.join(role).with_extension("ini");
        let definitions = match self.vfs.read_to_end(&primary) {
            Ok(data) => vec![(primary, data)],
            Err(error) if error.kind() == io::ErrorKind::NotFound => (0..10)
                .filter_map(|index| {
                    let path = directory.join(format!("{index:02}.ini"));
                    match self.vfs.read_to_end(&path) {
                        Ok(data) => Some((path, data)),
                        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
                        Err(error) => {
                            log::warn!(
                                "Cannot read PAL3 actor definition {}: {error}",
                                path.display()
                            );
                            None
                        }
                    }
                })
                .collect(),
            Err(error) => {
                log::warn!(
                    "Cannot read PAL3 actor definition {}: {error}",
                    primary.display()
                );
                return None;
            }
        };
        let mut files = Vec::new();
        for (path, data) in definitions {
            let (text, _) = encoding_rs::GBK.decode_without_bom_handling(&data);
            let is_mv3 = text
                .lines()
                .next()
                .is_some_and(|line| line.contains("#MV3#"));
            let ini = match Ini::load_from_str(&text) {
                Ok(ini) => ini,
                Err(error) => {
                    log::warn!(
                        "Cannot parse PAL3 actor definition {}: {error}",
                        path.display()
                    );
                    continue;
                }
            };
            if !is_mv3 {
                if files.is_empty()
                    && let Some(mesh) = ini.get_from(Some("actor"), "mesh")
                {
                    let path = directory.join(mesh.replace('\\', "/"));
                    return match self
                        .vfs
                        .read_to_end(&path)
                        .and_then(|bytes| msh::read_mesh(&bytes))
                    {
                        Ok(mesh) => super::scene::mesh_bounds(&mesh),
                        Err(error) => {
                            log::warn!(
                                "Cannot read PAL3 initial actor mesh {}: {error}",
                                path.display()
                            );
                            None
                        }
                    };
                }
                continue;
            }
            for index in 1.. {
                let Some(action) = ini.section(Some(format!("action_{index}"))) else {
                    break;
                };
                if let (Some(name), Some(file)) = (action.get("name"), action.get("file")) {
                    files.push((
                        name.to_ascii_lowercase(),
                        directory.join(file.replace('\\', "/")),
                    ));
                }
            }
        }
        let prefix = role.as_bytes().first().copied();
        let clips: &[&str] = match (self.game, prefix) {
            (_, Some(b'1')) => &["c01"],
            (GameType::PAL3, Some(b'2')) => &["z1"],
            (GameType::PAL3, _) => &["z0", "z1"],
            (GameType::PAL3A, _) if role.eq_ignore_ascii_case("dxa") => &["dxa"],
            (GameType::PAL3A, _) if role.eq_ignore_ascii_case("dxd") => &["dxd"],
            (GameType::PAL3A, Some(b'3' | b'4' | b'6' | b'B' | b'b')) => &["z0", "z1"],
            _ => &["z1"],
        };
        let (_, path) = clips
            .iter()
            .find_map(|clip| files.iter().find(|(name, _)| name == clip))
            .or_else(|| files.first())?;
        if path
            .to_string_lossy()
            .eq_ignore_ascii_case(&self.mv3_path(role, presented_clip).to_string_lossy())
        {
            return None;
        }
        match self
            .vfs
            .open(path)
            .map_err(anyhow::Error::from)
            .and_then(|file| read_mv3(&mut BufReader::new(file)))
        {
            Ok(mv3) => super::scene::mv3_model_bounds(&mv3),
            Err(error) => {
                log::warn!(
                    "Cannot read PAL3 initial actor bounds {}: {error:#}",
                    path.display()
                );
                None
            }
        }
    }

    pub fn load_role_anim_first<'a>(
        &self,
        entity: ComRc<IEntity>,
        role_name: &str,
        action_names: &[&'a str],
    ) -> Option<(&'a str, ComRc<IAnimatedMeshComponent>)> {
        for action_name in action_names {
            let anim = self.load_role_anim(entity.clone(), role_name, action_name);
            if anim.is_some() {
                return Some((action_name, anim.unwrap()));
            }
        }

        None
    }

    pub fn load_role_anim(
        &self,
        entity: ComRc<IEntity>,
        role_name: &str,
        action_name: &str,
    ) -> Option<ComRc<IAnimatedMeshComponent>> {
        let path = self.mv3_path(role_name, action_name);

        if let Ok(file) = self.vfs.open(&path) {
            create_mv3_animation_from_open_file(entity, &self.factory, &self.vfs, &path, file).ok()
        } else {
            super::scene::create_animation_from_msh(
                entity,
                &self.component_factory(),
                &self.vfs,
                path.parent()?,
                action_name,
            )
            .ok()
        }
    }

    pub fn mv3_path(&self, role_name: &str, action_name: &str) -> PathBuf {
        self.basedata_path
            .join("ROLE")
            .join(role_name)
            .join(action_name)
            .with_extension("mv3")
    }

    pub fn load_scn_pol(
        &self,
        cpk_name: &str,
        scn_name: &str,
        pol_name: &str,
        is_night: bool,
        index: u16,
    ) -> Option<ComRc<IEntity>> {
        let folder = self.scene_path.join(cpk_name).join(scn_name);
        let mut paths = vec![];
        if is_night {
            paths.push(folder.join("1").join(pol_name).with_extension("pol"));
        }

        paths.push(folder.join(pol_name).with_extension("pol"));

        for path in &paths {
            if let Ok(file) = self.vfs.open(path) {
                return Some(
                    create_pol_entity_from_open_file(
                        &self.factory,
                        self.texture_source(),
                        path,
                        file,
                        format!("OBJECT_{}", index),
                        true,
                    )
                    .unwrap(),
                );
            }
        }

        None
    }

    pub(crate) fn load_minigame_model(&self, path: &str) -> anyhow::Result<ComRc<IEntity>> {
        let path = self.basedata_path.join(path);
        let file = self.vfs.open(&path)?;
        create_pol_entity_from_open_file(
            &self.factory,
            self.texture_source(),
            &path,
            file,
            path.to_string_lossy().into(),
            true,
        )
    }

    pub fn load_scn_cvd(
        &self,
        cpk_name: &str,
        scn_name: &str,
        cvd_name: &str,
        is_night: bool,
        index: u16,
    ) -> Option<ComRc<IEntity>> {
        let folder = self.scene_path.join(cpk_name).join(scn_name);
        let mut paths = vec![];
        if is_night {
            paths.push(folder.join("1").join(cvd_name).with_extension("cvd"));
        }

        paths.push(folder.join(cvd_name).with_extension("cvd"));

        for path in &paths {
            if let Ok(file) = self.vfs.open(path) {
                return Some(
                    create_cvd_entity_from_open_file(
                        self.factory.clone(),
                        self.texture_source(),
                        path,
                        file,
                        format!("OBJECT_{}", index),
                        true,
                    )
                    .unwrap(),
                );
            }
        }

        None
    }

    pub fn load_object_item_pol(
        &self,
        obj_name: &str,
        index: u16,
        visible: bool,
    ) -> Option<ComRc<IEntity>> {
        let path = self.get_object_item_path(obj_name);
        let file = self.vfs.open(&path).ok()?;
        Some(
            create_pol_entity_from_open_file(
                &self.factory,
                self.texture_source(),
                &path,
                file,
                format!("OBJECT_{}", index),
                visible,
            )
            .unwrap(),
        )
    }

    pub fn load_object_item_cvd(
        &self,
        obj_name: &str,
        index: u16,
        visible: bool,
    ) -> Option<ComRc<IEntity>> {
        let path = self.get_object_item_path(obj_name);
        let file = self.vfs.open(&path).ok()?;
        Some(
            create_cvd_entity_from_open_file(
                self.factory.clone(),
                self.texture_source(),
                &path,
                file,
                format!("OBJECT_{}", index),
                visible,
            )
            .unwrap(),
        )
    }

    /// Path to the PAL3 scene-effect (`EffectScn`) asset root.
    fn effect_scn_root(&self) -> PathBuf {
        self.basedata_path.join("EffectScn")
    }

    /// Build the title-specific flame and optional holder for a scene effect.
    pub fn load_scene_effect(&self, effect_id: u32, index: u16) -> Option<ComRc<IEntity>> {
        crate::openpal3::scene::build_effect(
            &self.factory,
            &self.vfs,
            &self.effect_scn_root(),
            self.game,
            effect_id,
            index,
        )
    }

    pub fn load_music_data(&self, music_name: &str) -> Vec<u8> {
        self.try_load_music_data(music_name).unwrap()
    }

    pub fn try_load_music_data(&self, music_name: &str) -> io::Result<Vec<u8>> {
        let path = self.music_path.join(music_name).with_extension("mp3");
        self.vfs.read_to_end(path)
    }

    pub fn load_movie_data(&self, movie_name: &str) -> Box<dyn SeekRead> {
        self.try_load_movie_data(movie_name).unwrap()
    }

    pub fn try_load_movie_data(&self, movie_name: &str) -> io::Result<Box<dyn SeekRead>> {
        let movie = self.movie_path.join(movie_name).with_extension("bik");
        let end_movie = self.movie_end_path.join(movie_name).with_extension("bik");
        let effect_movie = self
            .movie_effect_path
            .join(movie_name)
            .with_extension("bik");
        let file = self
            .vfs
            .open(movie)
            .or_else(|_| self.vfs.open(end_movie))
            .or_else(|_| self.vfs.open(effect_movie))?;

        Ok(Box::new(BufReader::new(file)))
    }

    pub fn load_snd_data(&self, snd_name: &str) -> io::Result<Vec<u8>> {
        let path = self.snd_path.join(snd_name).with_extension("wav");
        self.vfs.read_to_end(path)
    }

    fn get_object_item_path(&self, obj_name: &str) -> PathBuf {
        if obj_name.contains('.') {
            self.basedata_path.join("object").join(&obj_name)
        } else {
            self.basedata_path
                .join("item")
                .join(&obj_name)
                .join(&obj_name)
                .with_extension("pol")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mini_fs::{Entries, RamFile, RamFs, Store};
    use std::cell::RefCell;

    use crate::openpal3::scene::mechanism_tests::UnusedFactory;

    type AccessLog = Rc<RefCell<Vec<PathBuf>>>;

    struct CountingStore {
        files: RamFs,
        opens: AccessLog,
        listings: AccessLog,
    }

    impl Store for CountingStore {
        type File = RamFile;

        fn open_path(&self, path: &Path) -> io::Result<Self::File> {
            self.opens.borrow_mut().push(path.into());
            self.files.open_path(path)
        }

        fn entries_path(&self, path: &Path) -> io::Result<Entries<'_>> {
            self.listings.borrow_mut().push(path.into());
            self.files.entries_path(path)
        }
    }

    fn counting_assets(files: RamFs) -> (AssetManager, AccessLog, AccessLog) {
        let opens = AccessLog::default();
        let listings = AccessLog::default();
        let store = CountingStore {
            files,
            opens: opens.clone(),
            listings: listings.clone(),
        };
        let vfs = Rc::new(MiniFs::new(false).mount("/", store));
        (
            AssetManager::new(Rc::new(UnusedFactory), vfs),
            opens,
            listings,
        )
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH"]
    fn pal3_night_actors_use_the_authored_light_set_or_ambient_without_daytime_lights() {
        let assets = AssetManager::new(
            Rc::new(UnusedFactory),
            Rc::new(packfs::init_virtual_fs(
                std::env::var("PAL3_ASSET_PATH").unwrap(),
                None,
            )),
        );
        for (day, night, has_night_lights) in [("s", "sa", false), ("y", "ya", true)] {
            let scn = scn_load_from_file(&assets.vfs, assets.scn_path("q01", night), assets.game);
            assert!(scn.is_night);
            assert_eq!(scn.scn_base_name.to_ascii_lowercase(), day);
            assert!(!assets.load_lgt("q01", day, false).lights.is_empty());
            let lighting = assets.load_lgt("q01", day, true);
            assert_eq!(!lighting.lights.is_empty(), has_night_lights);
            assert_eq!(lighting.emissive_scale, 0.);
        }
    }

    #[test]
    fn pal3_model_loads_reuse_opened_files_and_keep_night_precedence() {
        let mut files = RamFs::new();
        let pol = &b"POLY\0\0\0\0\0\0\0\0"[..];
        let cvd = &b"cvdf\0\0\0\0"[..];
        files.touch("scene/m01/1/model.pol", pol);
        files.touch("scene/m01/1/1/model.cvd", cvd);
        files.touch("scene/m01/1/model.cvd", cvd);
        files.touch("basedata/basedata/object/item.pol", pol);
        files.touch("basedata/basedata/object/item.cvd", cvd);
        let (assets, opens, _) = counting_assets(files);

        assert!(assets.load_scn_pol("m01", "1", "model", true, 0).is_some());
        assert!(assets.load_scn_cvd("m01", "1", "model", true, 0).is_some());
        assert!(assets.load_object_item_pol("item.pol", 0, true).is_some());
        assert!(assets.load_object_item_cvd("item.cvd", 0, true).is_some());
        assert_eq!(
            opens.take(),
            [
                "scene/m01/1/1/model.pol",
                "scene/m01/1/model.pol",
                "scene/m01/1/1/model.cvd",
                "scene/m01/1/1/model.ani",
                "basedata/basedata/object/item.pol",
                "basedata/basedata/object/item.cvd",
                "basedata/basedata/object/item.ani",
            ]
            .map(PathBuf::from)
        );
    }

    #[test]
    fn pal3_mv3_load_reuses_opened_file_and_only_falls_back_on_open_failure() {
        let mut bytes = b"MV3\0".to_vec();
        let header = [0u32, 0, 0, 0, 1, 0];
        bytes.extend(header.into_iter().flat_map(u32::to_le_bytes));
        bytes.extend([0; 104]); // One MV3 model header without frames or meshes.
        let mut files = RamFs::new();
        files.touch("basedata/basedata/ROLE/actor/idle.mv3", bytes);
        files.touch("basedata/basedata/ROLE/actor/bad.mv3", &b"bad"[..]);
        let (assets, opens, listings) = counting_assets(files);
        let entity = radiance::scene::CoreEntity::create("actor".into(), true);

        assert!(
            assets
                .load_role_anim(entity.clone(), "actor", "idle")
                .is_some()
        );
        assert!(
            assets
                .load_role_anim(entity.clone(), "actor", "bad")
                .is_none()
        );
        assert!(listings.borrow().is_empty());
        assert!(assets.load_role_anim(entity, "actor", "missing").is_none());
        assert_eq!(
            listings.take(),
            [PathBuf::from("basedata/basedata/ROLE/actor")]
        );
        assert_eq!(
            opens.take(),
            ["idle.mv3", "bad.mv3", "missing.mv3"]
                .map(|name| Path::new("basedata/basedata/ROLE/actor").join(name))
        );
    }
}
