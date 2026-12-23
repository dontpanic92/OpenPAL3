use std::{
    cell::{OnceCell, RefCell},
    collections::HashMap,
    io::{BufReader, Cursor, Read},
    path::Path,
    rc::Rc,
};

use anyhow::Context;
use common::store_ext::StoreExt2;
use crosscom::ComRc;
use fileformats::{
    binrw::BinRead,
    npc::NpcInfoFile,
    pal4::{
        amf::AmdFile,
        cam::CameraDataFile,
        eft::{EftEffect, EftFile},
        evf::EvfFile,
        gob::GobFile,
        ltmap::LtMapCfg,
    },
    rwbs::{clump::Clump, extension::Extension, read_anm, read_dff, uva::UvAnimDict},
};
use mini_fs::{MiniFs, StoreExt};
use radiance::{
    audio::AudioEngine,
    comdef::{IArmatureComponent, IComponent, IEntity, IScene},
    components::mesh::{
        armature::ArmatureComponent, event::AnimationEvent, skinned_mesh::AnimKeyFrame,
    },
    input::InputEngine,
    math::{Mat44, Vec3},
    rendering::{ComponentFactory, Sprite},
    scene::CoreScene,
    utils::{SeekRead, ray_casting::RayCaster},
};

use crate::{
    loaders::{
        Pal4TextureResolver, TextureResolver,
        anm::{load_amf, load_anm, load_anm_action},
        bsp::{create_entity_from_bsp_model, create_entity_from_bsp_world, load_bsp_model},
        dff::{
            DffLoaderConfig, create_entity_from_dff_chunks_ref, create_entity_from_dff_model,
            create_pal4_actor_entity_from_dff_chunks, create_pal4_effect_entity_from_dff_model,
            create_pal4_object_entity_from_dff_chunks, frame_transform,
        },
        smp::load_smp,
    },
    scripting::angelscript::ScriptModule,
};

use super::{
    actor::{IPal4ActorAnimationControllerExt, Pal4ActorAnimationController},
    combat::catalog::CombatCatalog,
    comdef::IPal4ActorAnimationController,
    gameplay::GameplayCatalog,
    npc_navigation::NpcFloor,
    uv_anim::attach_uv_anim,
};

fn sky_clump_radius(clump: &Clump) -> anyhow::Result<f32> {
    let mut sphere: Option<(Vec3, f32)> = None;
    // The retail clump reader inserts each streamed atomic at the list head.
    for atomic in clump.atomics.iter().rev() {
        let geometry = clump
            .geometries
            .get(atomic.geometry as usize)
            .context("sky atomic references a missing geometry")?;
        anyhow::ensure!(
            !geometry.extensions.iter().any(|extension| {
                let Extension::UserDataPlugin(data) = extension else {
                    return false;
                };
                data.data().values().any(|values| {
                    values.iter().any(|value| {
                        value
                            .get_string()
                            .is_some_and(|s| s.len() > 5 && s.starts_with("hook_"))
                    })
                })
            }),
            "sky has hook geometry whose native user-data array order is not represented"
        );
        let bound = geometry
            .morph_targets
            .first()
            .context("sky atomic has no bounding sphere")?;
        let mut center = [
            bound.bounding_sphere_x,
            bound.bounding_sphere_y,
            bound.bounding_sphere_z,
        ];
        let mut index = atomic.frame as usize;
        // The native sky query is clump-relative, and transforms only the center.
        for _ in 0..clump.frames.len() {
            let frame = clump.frames.get(index).context("missing sky frame")?;
            if frame.parent < 0 {
                break;
            }
            center = frame_transform(frame).transform_renderware_point(center);
            index = frame.parent as usize;
        }
        anyhow::ensure!(
            index == 0 && clump.frames[0].parent < 0,
            "sky atomic is outside the clump root frame"
        );
        let radius = bound.radius;
        anyhow::ensure!(
            center.iter().all(|v| v.is_finite()) && radius.is_finite() && radius >= 0.,
            "invalid sky bounding sphere"
        );
        let center = Vec3::new(center[0], center[1], center[2]);
        sphere = Some(match sphere {
            Some((prior, prior_radius)) => {
                let delta = Vec3::sub(&center, &prior);
                let distance = delta.norm();
                if distance + radius <= prior_radius {
                    (prior, prior_radius)
                } else {
                    let offset = if distance > 0. {
                        (radius - prior_radius) / distance
                    } else {
                        0.
                    };
                    (
                        Vec3::new(
                            (center.x + prior.x + delta.x * offset) * 0.5,
                            (center.y + prior.y + delta.y * offset) * 0.5,
                            (center.z + prior.z + delta.z * offset) * 0.5,
                        ),
                        (distance + prior_radius + radius) * 0.5,
                    )
                }
            }
            None => (center, radius),
        });
    }
    sphere
        .map(|(_, radius)| radius)
        .context("sky has no bounded atomics")
}

fn eft_script_name(name: &str) -> Option<String> {
    let path = name.replace('\\', "/");
    path.split('/')
        .all(|part| !matches!(part, "" | "." | "..") && !part.contains(':'))
        .then_some(path)
}

fn effect_script_candidates(directory: &str, name: &str, extension: &str) -> [String; 4] {
    [
        format!("{directory}/{name}.{extension}"),
        format!("{directory}/{}.{extension}", name.to_ascii_uppercase()),
        format!("{directory}/{}.{extension}", name.to_ascii_lowercase()),
        format!("{directory}/{name}.{}", extension.to_ascii_uppercase()),
    ]
}

pub(super) fn read_catalog_model(
    vfs: &MiniFs,
    equipment: bool,
    model: &str,
    texture: &str,
) -> anyhow::Result<(String, Vec<Clump>)> {
    let valid = |name: &str| {
        name.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    };
    anyhow::ensure!(
        !model.is_empty() && valid(model) && valid(texture),
        "invalid catalog model or texture name"
    );
    let pack = if equipment { "PALWeapon" } else { "PALObject" };
    let mut path = format!("/gamedata/{pack}/{model}/{model}.dff");
    if equipment && !vfs.exists(&path) {
        path = format!("/gamedata/PALObject/{model}/{model}.dff");
    }
    let bytes = vfs
        .read_to_end(&path)
        .with_context(|| format!("reading {path}"))?;
    let mut chunks = read_dff(&bytes).with_context(|| format!("parsing {path}"))?;
    if !texture.is_empty() {
        // The texture cache keys by name, so isolate different skins on the same model.
        let key = format!("pal4-catalog:{path}#{texture}");
        for chunk in &mut chunks {
            for geometry in &mut chunk.geometries {
                for material in &mut geometry.materials {
                    if let Some(diffuse) = &mut material.texture {
                        diffuse.name = key.clone();
                    }
                }
            }
        }
    }
    Ok((path, chunks))
}

pub(super) struct CatalogTextureResolver;

impl TextureResolver for CatalogTextureResolver {
    fn resolve_texture(&self, vfs: &MiniFs, path: &Path, name: &str) -> Option<Vec<u8>> {
        let name = name.rsplit_once('#').map_or(name, |(_, name)| name);
        Pal4TextureResolver.resolve_texture(vfs, path, name)
    }
}

// Vfs paths inside the per-launch PAL4 vfs (ui.cpk mounts at
// `/gamedata/ui/`) for the ZJM start-menu backdrop.
const ZJM_BSP_PATH: &str = "/gamedata/ui/uiWorld/zjm/ZJM.bsp";
const ZJM_WATER_DFF: &str = "/gamedata/ui/uiWorld/zjm/ZJM_water.dff";
const ZJM_WATER_UVA: &str = "/gamedata/ui/uiWorld/zjm/ZJM_water.uva";
const ZJM_TRANS_DFF: &str = "/gamedata/ui/uiWorld/zjm/ZJM_trans.dff";
const ZJM_TRANS_UVA: &str = "/gamedata/ui/uiWorld/zjm/ZJM_trans.uva";

pub struct AssetLoader {
    crt_random: Rc<super::random::Pal4CrtRandom>,
    pub(super) eft_bias_random: Rc<super::random::EftBiasRandom>,
    effect_definitions: RefCell<HashMap<String, Rc<EftEffect>>>,
    // The bounded field hosts validate the raw task graph before building their drawables.
    field_effect_sources: RefCell<HashMap<String, Rc<EftFile>>>,
    pub(super) released_effect_roots: Rc<RefCell<super::effect_cache::ReleasedEffectRoots>>,
    combat_random: super::combat::rng::LiveCombatRandom,
    audio_mix: std::sync::Arc<crate::audio_mix::AudioMix>,
    vfs: Rc<MiniFs>,
    component_factory: Rc<dyn ComponentFactory>,
    /// Engine audio backend, used to mint sources for entity-attached
    /// audio nodes (e.g. GOB SOUND emitters).
    audio_engine: Rc<dyn AudioEngine>,
    // Reserved for asset-side input wiring (e.g., portrait-driven inputs);
    // currently held to keep the lifetime symmetric with other PAL4 loaders.
    #[allow(dead_code)]
    input: Rc<RefCell<dyn InputEngine>>,
    texture_resolver: Pal4TextureResolver,
    portraits: HashMap<String, ImageSetImage>,
    gameplay_catalog: OnceCell<Rc<GameplayCatalog>>,
    combat_catalog: OnceCell<Rc<CombatCatalog>>,
    dialog_artwork: OnceCell<Option<Rc<super::native_dialog::DialogArtwork>>>,
    actor_local_spheres: RefCell<HashMap<String, Option<(Vec3, f32)>>>,
    actor_local_bounds: RefCell<HashMap<String, (Vec3, Vec3)>>,
}

pub(super) struct CombatPickAtomic {
    pub mesh: RayCaster,
    pub sphere_center: Vec3,
}

struct SoundEngine {
    engine: Rc<dyn AudioEngine>,
    mix: std::sync::Arc<crate::audio_mix::AudioMix>,
}

impl AudioEngine for SoundEngine {
    fn create_source(&self) -> Box<dyn radiance::audio::AudioMemorySource> {
        crate::audio_mix::mixed_source(
            self.engine.create_source(),
            self.mix.clone(),
            crate::audio_mix::AudioChannel::Sound,
        )
    }

    fn create_custom_decoder_source(&self) -> Box<dyn radiance::audio::AudioCustomDecoderSource> {
        self.engine.create_custom_decoder_source()
    }
}

impl AssetLoader {
    pub fn new(
        component_factory: Rc<dyn ComponentFactory>,
        audio_engine: Rc<dyn AudioEngine>,
        input: Rc<RefCell<dyn InputEngine>>,
        vfs: MiniFs,
    ) -> Rc<Self> {
        let portraits = load_portraits(&component_factory, &vfs);
        let vfs = Rc::new(vfs);
        Rc::new(Self {
            crt_random: Rc::new(super::random::Pal4CrtRandom::new()),
            eft_bias_random: Rc::new(super::random::EftBiasRandom::new()),
            effect_definitions: Default::default(),
            field_effect_sources: Default::default(),
            released_effect_roots: Default::default(),
            combat_random: super::combat::rng::LiveCombatRandom::new(),
            audio_mix: std::sync::Arc::new(crate::audio_mix::AudioMix::load()),
            component_factory,
            audio_engine,
            input,
            vfs,
            texture_resolver: Pal4TextureResolver {},
            portraits,
            gameplay_catalog: OnceCell::new(),
            combat_catalog: OnceCell::new(),
            dialog_artwork: OnceCell::new(),
            actor_local_spheres: RefCell::new(HashMap::new()),
            actor_local_bounds: RefCell::new(HashMap::new()),
        })
    }

    pub fn component_factory(&self) -> Rc<dyn ComponentFactory> {
        self.component_factory.clone()
    }

    pub(crate) fn crt_random(&self) -> Rc<super::random::Pal4CrtRandom> {
        self.crt_random.clone()
    }

    pub(crate) fn combat_random(&self, seed_override: Option<u64>) -> super::combat::CombatRng {
        self.combat_random.for_battle(seed_override)
    }

    pub(crate) fn open_help(&self) {
        self.combat_random.open_help();
    }

    pub fn audio_engine(&self) -> Rc<dyn AudioEngine> {
        Rc::new(SoundEngine {
            engine: self.audio_engine.clone(),
            mix: self.audio_mix.clone(),
        })
    }

    pub fn audio_mix(&self) -> std::sync::Arc<crate::audio_mix::AudioMix> {
        self.audio_mix.clone()
    }

    pub fn vfs(&self) -> &MiniFs {
        &self.vfs
    }

    pub fn vfs_rc(&self) -> Rc<MiniFs> {
        self.vfs.clone()
    }

    pub fn gameplay_catalog(&self) -> anyhow::Result<Rc<GameplayCatalog>> {
        if let Some(catalog) = self.gameplay_catalog.get() {
            return Ok(catalog.clone());
        }
        let catalog = Rc::new(GameplayCatalog::load(&self.vfs)?);
        let _ = self.gameplay_catalog.set(catalog.clone());
        Ok(catalog)
    }

    pub fn combat_catalog(&self) -> anyhow::Result<Rc<CombatCatalog>> {
        if let Some(catalog) = self.combat_catalog.get() {
            return Ok(catalog.clone());
        }
        let catalog = Rc::new(CombatCatalog::load(&self.vfs)?);
        let _ = self.combat_catalog.set(catalog.clone());
        Ok(catalog)
    }

    /// Build the ZJM start-menu backdrop scene: BSP + optional water +
    /// optional translucent overlay, with self-ticking UV-animation
    /// components wired onto the animated surfaces. Returns `None` only
    /// when the BSP itself can't be loaded; missing water / trans / uva
    /// overlays are treated as optional and only logged.
    ///
    /// The returned scene self-animates once pushed — the engine ticks
    /// the attached `UvAnimationComponent`s each frame while the scene
    /// is active, so the caller only has to push it.
    pub fn load_menu_scene(&self) -> Option<ComRc<IScene>> {
        match self.load_zjm_world() {
            Ok(scene) => Some(scene),
            Err(err) => {
                log::warn!("AssetLoader::load_menu_scene: {:#}", err);
                None
            }
        }
    }

    /// Build the ZJM start-menu scene. Returns `Err` only when the BSP
    /// itself can't be loaded; missing water / trans / uva files are
    /// optional and only logged at debug.
    fn load_zjm_world(&self) -> anyhow::Result<ComRc<IScene>> {
        // BSP: identity lightmap tint — UI worlds don't ship a
        // `_ltMap.cfg`. `bsp_lightmap_tint = None` falls back to the
        // identity-modulation path inside the BSP material builder.
        let bsp_config = DffLoaderConfig {
            texture_resolver: &self.texture_resolver,
            keep_right_to_render_only: false,
            hide_tagged_part_meshes: false,
            pal5_material_rules: false,
            force_unique_materials: false,
            ignore_root_frame_translation: false,
            bsp_lightmap_tint: None,
            dynamic_lighting: false,
            normal_maps: false,
            pal5_clump_pipeline: false,
            billboard_lighting: None,
            fog_exempt: false,
            foliage_resolver: None,
        };
        let bsp = create_entity_from_bsp_model(
            &self.component_factory,
            &self.vfs,
            ZJM_BSP_PATH,
            "zjm_world".to_string(),
            &bsp_config,
        )?;

        let scene = CoreScene::create();
        scene.add_entity(bsp);

        // Water / trans DFFs are loaded with `force_unique_materials =
        // true` so per-frame UV xform mutations don't bleed into
        // unrelated geometry sharing a material key.
        let overlay_config = DffLoaderConfig {
            texture_resolver: &self.texture_resolver,
            keep_right_to_render_only: false,
            hide_tagged_part_meshes: false,
            pal5_material_rules: false,
            force_unique_materials: true,
            ignore_root_frame_translation: false,
            bsp_lightmap_tint: None,
            dynamic_lighting: false,
            normal_maps: false,
            pal5_clump_pipeline: false,
            billboard_lighting: None,
            fog_exempt: false,
            foliage_resolver: None,
        };
        self.attach_uv_overlay(
            &scene,
            ZJM_WATER_DFF,
            ZJM_WATER_UVA,
            "zjm_water",
            &overlay_config,
        );
        self.attach_uv_overlay(
            &scene,
            ZJM_TRANS_DFF,
            ZJM_TRANS_UVA,
            "zjm_trans",
            &overlay_config,
        );

        Ok(scene)
    }

    /// Optionally load `dff_path` as a UV-animated overlay and wire its
    /// sibling `uva_path`'s self-ticking component. Missing files are
    /// logged at debug and skipped — the start menu degrades gracefully
    /// to BSP-only if a Steam install ever ships without these assets.
    fn attach_uv_overlay(
        &self,
        scene: &ComRc<IScene>,
        dff_path: &str,
        uva_path: &str,
        name: &str,
        config: &DffLoaderConfig<'_>,
    ) {
        let entity = match create_entity_from_dff_model(
            &self.component_factory,
            &self.vfs,
            dff_path,
            name.to_string(),
            true,
            config,
        ) {
            Ok(e) => e,
            Err(err) => {
                log::debug!("load_menu_scene: optional menu overlay {dff_path} missing: {err:#}");
                return;
            }
        };
        scene.add_entity(entity.clone());

        let Ok(uva_bytes) = self.vfs.read_to_end(uva_path) else {
            log::debug!("load_menu_scene: menu overlay {dff_path} has no sibling {uva_path}");
            return;
        };
        match UvAnimDict::read_from_bytes(&uva_bytes) {
            Ok(dict) => {
                log::info!(
                    "load_menu_scene: {name} loaded with {} UV animation(s) from {uva_path}",
                    dict.animations.len()
                );
                attach_uv_anim(&entity, &dict);
            }
            Err(err) => {
                log::warn!("load_menu_scene: failed to parse {uva_path}: {err}");
            }
        }
    }

    pub fn load_script_module(&self, scene: &str) -> anyhow::Result<Rc<RefCell<ScriptModule>>> {
        let content = self
            .vfs
            .read_to_end(&format!("/gamedata/script/{}.csb", scene))?;
        Ok(Rc::new(RefCell::new(
            ScriptModule::read_from_buffer(&content).unwrap(),
        )))
    }

    /// Load the global music-config module (`gamedata/script/Music.csb`).
    ///
    /// Unlike the per-scene modules, this one is shared by every scene:
    /// it holds one `<SCENE>_MUSIC` function per scene that selects the
    /// block's default background track via `giBGMConfigIsInArea` /
    /// `giBGMConfigSetMusic`. Callers cache the parsed module (it is
    /// global, not per-scene).
    pub fn load_music_module(&self) -> anyhow::Result<Rc<RefCell<ScriptModule>>> {
        self.load_script_module("Music")
    }

    pub fn load_object(
        &self,
        object_name: &str,
        folder: &str,
        file_name: &str,
    ) -> Option<ComRc<IEntity>> {
        self.load_object_model(object_name, folder, file_name, false)
            .map(|(entity, _)| entity)
    }

    pub(super) fn load_object_model(
        &self,
        object_name: &str,
        folder: &str,
        file_name: &str,
        measure_radius: bool,
    ) -> Option<(ComRc<IEntity>, Option<f32>)> {
        let path = format!("/{}{}.dff", folder, file_name).replace("\\", "/");
        // PAL4 game-object DFFs bake a small world-rest pivot into
        // their root frame that the original engine discards. Without
        // this, geometry sits a few units off from the GOB-authored
        // position (mostly a vertical gap). See
        // `DffLoaderConfig::ignore_root_frame_translation`.
        let config = DffLoaderConfig {
            texture_resolver: &self.texture_resolver,
            keep_right_to_render_only: false,
            hide_tagged_part_meshes: false,
            pal5_material_rules: false,
            force_unique_materials: false,
            ignore_root_frame_translation: true,
            bsp_lightmap_tint: None,
            dynamic_lighting: false,
            normal_maps: false,
            pal5_clump_pipeline: false,
            billboard_lighting: None,
            fog_exempt: false,
            foliage_resolver: None,
        };
        let bytes = self
            .vfs
            .read_to_end(&path)
            .map_err(|e| log::warn!("load_object: failed to read DFF {path}: {e:#}"))
            .ok()?;
        let chunks = read_dff(&bytes)
            .map_err(|e| log::warn!("load_object: failed to parse DFF {path}: {e:#}"))
            .ok()?;
        let radius = if measure_radius {
            let radius = Self::compute_clump_local_sphere(&chunks).map(|(_, radius)| radius);
            if radius.is_none() {
                log::warn!("load_object: obstacle DFF {path} has no valid bounding sphere");
            }
            radius
        } else {
            None
        };
        let entity = create_pal4_object_entity_from_dff_chunks(
            &self.component_factory,
            &self.vfs,
            std::path::Path::new(&path),
            object_name.to_string(),
            &config,
            &chunks,
        );
        Some((entity, radius))
    }

    pub fn load_actor(
        self: &Rc<Self>,
        entity_name: &str,
        actor_name: &str,
        default_act: Option<&str>,
    ) -> anyhow::Result<ComRc<IEntity>> {
        self.load_actor_impl(entity_name, actor_name, default_act, None)
    }

    pub(super) fn load_combat_actor(
        self: &Rc<Self>,
        entity_name: &str,
        actor_name: &str,
        default_act: Option<&str>,
    ) -> anyhow::Result<(ComRc<IEntity>, Vec<CombatPickAtomic>)> {
        let mut pick_mesh = Vec::new();
        let entity =
            self.load_actor_impl(entity_name, actor_name, default_act, Some(&mut pick_mesh))?;
        Ok((entity, pick_mesh))
    }

    fn load_actor_impl(
        self: &Rc<Self>,
        entity_name: &str,
        actor_name: &str,
        default_act: Option<&str>,
        pick_mesh: Option<&mut Vec<CombatPickAtomic>>,
    ) -> anyhow::Result<ComRc<IEntity>> {
        let model_path = format!("/gamedata/PALActor/{}/{}.dff", actor_name, actor_name);
        let bytes = self
            .vfs
            .read_to_end(&model_path)
            .with_context(|| format!("opening actor DFF {model_path}"))?;
        let chunks = read_dff(&bytes).with_context(|| format!("parsing actor DFF {model_path}"))?;
        self.actor_local_spheres.borrow_mut().insert(
            actor_name.to_owned(),
            Self::compute_clump_local_sphere(&chunks),
        );
        if let Some(bounds) = Self::compute_actor_local_bounds(&chunks) {
            self.actor_local_bounds
                .borrow_mut()
                .insert(actor_name.to_owned(), bounds);
        }
        if let Some(pick_mesh) = pick_mesh {
            Self::add_actor_pick_meshes(pick_mesh, &chunks);
        }
        let entity = create_pal4_actor_entity_from_dff_chunks(
            &self.component_factory,
            &self.vfs,
            std::path::Path::new(&model_path),
            entity_name.to_string(),
            &DffLoaderConfig {
                texture_resolver: &self.texture_resolver,
                keep_right_to_render_only: true,
                hide_tagged_part_meshes: false,
                pal5_material_rules: false,
                force_unique_materials: false,
                ignore_root_frame_translation: false,
                bsp_lightmap_tint: None,
                dynamic_lighting: false,
                normal_maps: false,
                pal5_clump_pipeline: false,
                billboard_lighting: None,
                fog_exempt: false,
                foliage_resolver: None,
            },
            &chunks,
        );

        let armature = entity
            .get_component(IArmatureComponent::uuid())
            .unwrap()
            .query_interface::<IArmatureComponent>()
            .unwrap();
        armature
            .inner::<ArmatureComponent>()
            .use_renderware_actor_playback();

        let controller =
            Pal4ActorAnimationController::create(actor_name.to_string(), self.clone(), armature);
        entity.add_component(
            IPal4ActorAnimationController::uuid(),
            controller.query_interface::<IComponent>().unwrap(),
        );

        if let Some(default_act) = default_act {
            let anm = self.load_anm(actor_name, default_act).unwrap_or(vec![]);
            let events = self.load_amf(actor_name, default_act);
            controller.set_default(anm, events);
            controller.play_default();
        }

        Ok(entity)
    }

    pub(crate) fn actor_interaction_diameter(&self, actor_name: &str) -> f32 {
        self.actor_local_sphere(actor_name)
            .map_or(0., |(_, radius)| radius * 2.)
    }

    pub(super) fn actor_local_sphere(&self, actor_name: &str) -> Option<(Vec3, f32)> {
        self.actor_local_spheres
            .borrow()
            .get(actor_name)
            .copied()
            .flatten()
    }

    pub(crate) fn actor_local_bounds(&self, actor_name: &str) -> Option<(Vec3, Vec3)> {
        self.actor_local_bounds.borrow().get(actor_name).copied()
    }

    pub fn load_evf(&self, scene_name: &str, block_name: &str) -> anyhow::Result<EvfFile> {
        let path = format!(
            "/gamedata/scenedata/{}/{}/{}.evf",
            scene_name, block_name, block_name,
        );

        let mut reader = BufReader::new(
            self.vfs
                .open(&path)
                .with_context(|| format!("opening EVF {}", path))?,
        );
        Ok(EvfFile::read(&mut reader).with_context(|| format!("parsing EVF {}", path))?)
    }

    fn atomic_to_clump(clump: &Clump, mut frame_index: usize) -> Mat44 {
        let mut transform = Mat44::new_identity();
        for _ in 0..clump.frames.len() {
            let Some(frame) = clump.frames.get(frame_index) else {
                break;
            };
            // Native local bounds cancel the clump root's world transform.
            if frame.parent < 0 || frame.parent as usize == frame_index {
                break;
            }
            let mut local = Mat44::new_identity();
            for (column, vector) in [&frame.right, &frame.up, &frame.at, &frame.pos]
                .iter()
                .enumerate()
            {
                local.floats_mut()[0][column] = vector.x;
                local.floats_mut()[1][column] = vector.y;
                local.floats_mut()[2][column] = vector.z;
            }
            transform = Mat44::multiplied(&local, &transform);
            frame_index = frame.parent as usize;
        }
        transform
    }

    fn compute_actor_local_bounds(chunks: &[Clump]) -> Option<(Vec3, Vec3)> {
        let mut min = Vec3::new(f32::INFINITY, f32::INFINITY, f32::INFINITY);
        let mut max = Vec3::new(f32::NEG_INFINITY, f32::NEG_INFINITY, f32::NEG_INFINITY);
        for clump in chunks {
            for atomic in &clump.atomics {
                let Some(vertices) = clump
                    .geometries
                    .get(atomic.geometry as usize)
                    .and_then(|geometry| geometry.morph_targets.first())
                    .and_then(|target| target.vertices.as_ref())
                else {
                    continue;
                };
                let transform = Self::atomic_to_clump(clump, atomic.frame as usize);
                for v in vertices {
                    let p = Vec3::crossed_mat(&Vec3::new(v.x, v.y, v.z), &transform);
                    if p.x.is_finite() && p.y.is_finite() && p.z.is_finite() {
                        min = Vec3::new(min.x.min(p.x), min.y.min(p.y), min.z.min(p.z));
                        max = Vec3::new(max.x.max(p.x), max.y.max(p.y), max.z.max(p.z));
                    }
                }
            }
        }
        min.y.is_finite().then_some((min, max))
    }

    fn add_actor_pick_meshes(pick_mesh: &mut Vec<CombatPickAtomic>, chunks: &[Clump]) {
        for clump in chunks {
            for atomic in clump.atomics.iter().rev() {
                let Some(geometry) = clump.geometries.get(atomic.geometry as usize) else {
                    continue;
                };
                let Some(target) = geometry.morph_targets.first() else {
                    continue;
                };
                let Some(vertices) = target.vertices.as_ref() else {
                    continue;
                };
                let indices: Vec<_> = geometry
                    .triangles
                    .iter()
                    .filter(|t| t.index.iter().all(|&i| (i as usize) < vertices.len()))
                    .flat_map(|t| t.index.map(u32::from))
                    .collect();
                if !indices.is_empty() {
                    let transform = Self::atomic_to_clump(clump, atomic.frame as usize);
                    let vertices = vertices
                        .iter()
                        .map(|v| Vec3::crossed_mat(&Vec3::new(v.x, v.y, v.z), &transform))
                        .collect();
                    let mut mesh = RayCaster::new();
                    mesh.add_mesh(vertices, indices);
                    let center = Vec3::new(
                        target.bounding_sphere_x,
                        target.bounding_sphere_y,
                        target.bounding_sphere_z,
                    );
                    pick_mesh.push(CombatPickAtomic {
                        mesh,
                        sphere_center: Vec3::crossed_mat(&center, &transform),
                    });
                }
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn compute_actor_interaction_diameter(chunks: &[Clump]) -> f32 {
        Self::compute_clump_local_sphere(chunks).map_or(0., |(_, radius)| radius * 2.)
    }

    fn compute_clump_local_sphere(chunks: &[Clump]) -> Option<(Vec3, f32)> {
        let mut sphere: Option<(Vec3, f32)> = None;
        for clump in chunks {
            // Native DFF loading prepends each atomic to the clump's linked list.
            for atomic in clump.atomics.iter().rev() {
                let Some(target) = clump
                    .geometries
                    .get(atomic.geometry as usize)
                    .and_then(|geometry| geometry.morph_targets.first())
                else {
                    continue;
                };
                if !target.radius.is_finite() || target.radius < 0. {
                    continue;
                }
                let transform = Self::atomic_to_clump(clump, atomic.frame as usize);
                let center = Vec3::crossed_mat(
                    &Vec3::new(
                        target.bounding_sphere_x,
                        target.bounding_sphere_y,
                        target.bounding_sphere_z,
                    ),
                    &transform,
                );
                if ![center.x, center.y, center.z]
                    .iter()
                    .all(|value| value.is_finite())
                {
                    continue;
                }
                sphere = Some(match sphere {
                    None => (center, target.radius),
                    Some((previous, radius)) => {
                        let delta = Vec3::new(
                            center.x - previous.x,
                            center.y - previous.y,
                            center.z - previous.z,
                        );
                        let distance =
                            (delta.x * delta.x + delta.y * delta.y + delta.z * delta.z).sqrt();
                        if distance + target.radius <= radius {
                            (previous, radius)
                        } else if distance == 0. {
                            (center, target.radius.max(radius))
                        } else {
                            let merged = (distance + radius + target.radius) * 0.5;
                            let shift = (merged - radius) / distance;
                            (
                                Vec3::new(
                                    previous.x + delta.x * shift,
                                    previous.y + delta.y * shift,
                                    previous.z + delta.z * shift,
                                ),
                                merged,
                            )
                        }
                    }
                });
            }
        }
        sphere
    }

    pub fn load_run_animation(&self, actor_name: &str) -> anyhow::Result<Animation> {
        self.load_animation(actor_name, "C03")
            .or_else(|_| self.load_animation(actor_name, "C02"))
    }

    pub fn load_animation(&self, actor_name: &str, act_name: &str) -> anyhow::Result<Animation> {
        let keyframes = self.load_anm(actor_name, act_name)?;
        let events = self.load_amf(actor_name, act_name);
        Ok(Animation { keyframes, events })
    }

    pub(super) fn load_actor_start_animation(
        &self,
        actor_name: &str,
    ) -> anyhow::Result<(String, Animation)> {
        let folder = format!("/gamedata/PALActor/{actor_name}");
        let table_path = format!("{folder}/{actor_name}.tab");
        let table = self
            .vfs
            .read_to_end(&table_path)
            .with_context(|| format!("opening actor animation table {table_path}"))?;
        let table = String::from_utf8_lossy(&table);
        let (alias, file) = table
            .lines()
            .find_map(|line| line.trim().strip_prefix('{'))
            .and_then(|line| line.split_once('}'))
            .and_then(|(entry, _)| entry.split_once('$'))
            .context("missing initial actor animation table entry")?;
        let (alias, file) = (alias.trim(), file.trim());
        anyhow::ensure!(
            !alias.is_empty() && !file.is_empty(),
            "empty actor animation table entry"
        );
        let keyframes = load_anm(&self.vfs, &format!("{folder}/{file}"))?;
        let stem = file.rsplit_once('.').map_or(file, |(stem, _)| stem);
        let events = self.load_amf(actor_name, stem);
        Ok((alias.to_owned(), Animation { keyframes, events }))
    }

    /// Load a game-object animation (`<folder>/<act>.anm`).
    ///
    /// Unlike [`Self::load_animation`], which resolves against the
    /// `PALActor` tree by actor name, game objects are addressed by the
    /// raw `folder` recorded in the GOB entry (e.g.
    /// `gamedata\PALObject\OM01\`, but also per-scene `PALWorld\...`
    /// folders). The `.anm` sits next to the object's `.dff`, sharing
    /// the `file_name` stem; `act_name` is normally that same stem
    /// (auto-play) but may be a script-supplied action file for
    /// `giObjectDoAction`. Objects ship no `.amf`, so events are empty.
    pub fn load_object_animation(&self, folder: &str, act_name: &str) -> anyhow::Result<Animation> {
        let keyframes = self.load_object_anm(folder, act_name)?;
        Ok(Animation {
            keyframes,
            events: vec![],
        })
    }

    pub fn load_object_anm(
        &self,
        folder: &str,
        act_name: &str,
    ) -> anyhow::Result<Vec<Vec<AnimKeyFrame>>> {
        let path = format!("/{}{}.anm", folder, act_name).replace("\\", "/");
        Ok(load_anm(&self.vfs, &path)?)
    }

    pub(crate) fn load_object_action(
        &self,
        folder: &str,
        act_name: &str,
    ) -> anyhow::Result<fileformats::rwbs::anm::AnmAction> {
        let path = format!("/{}{}.anm", folder, act_name).replace("\\", "/");
        let bytes = self.vfs.read_to_end(&path)?;
        read_anm(&bytes)?
            .into_iter()
            .next()
            .with_context(|| format!("no animation in {path}"))
    }

    pub fn load_anm(
        &self,
        actor_name: &str,
        act_name: &str,
    ) -> anyhow::Result<Vec<Vec<AnimKeyFrame>>> {
        let act_path = format!("/gamedata/PALActor/{}/{}.anm", actor_name, act_name);
        Ok(load_anm(&self.vfs, &act_path)?)
    }

    pub fn load_amf(&self, actor_name: &str, act_name: &str) -> Vec<AnimationEvent> {
        let amf_path = format!("/gamedata/PALActor/{}/{}.amf", actor_name, act_name);
        load_amf(&self.vfs, &amf_path).unwrap_or(vec![])
    }

    pub(crate) fn load_amd(&self, actor_name: &str, act_name: &str) -> Option<AmdFile> {
        let path = format!("/gamedata/PALActor/{actor_name}/{act_name}.amd");
        AmdFile::read(&mut BufReader::new(self.vfs.open(&path).ok()?)).ok()
    }

    /// Whether `/gamedata/scenedata/<scene>/<block>/<file_name>` exists.
    /// Used to resolve `giArenaLoad`'s sub-block overlays, which only
    /// carry *some* of a block's gameplay files.
    pub fn scene_data_file_exists(
        &self,
        scene_name: &str,
        block_name: &str,
        file_name: &str,
    ) -> bool {
        let path = format!(
            "/gamedata/scenedata/{}/{}/{}",
            scene_name, block_name, file_name
        );
        self.vfs.exists(&path)
    }

    pub fn load_gob(&self, scene_name: &str, block_name: &str) -> anyhow::Result<GobFile> {
        let path = format!(
            "/gamedata/scenedata/{}/{}/GameObjs.gob",
            scene_name, block_name,
        );

        let mut reader = BufReader::new(
            self.vfs
                .open(&path)
                .with_context(|| format!("opening GOB {}", path))?,
        );
        Ok(GobFile::read(&mut reader).with_context(|| format!("parsing GOB {}", path))?)
    }

    pub(super) fn load_scene(
        &self,
        scene_name: &str,
        block_name: &str,
        camera_collision: Option<&mut super::camera_collision::CameraCollision>,
    ) -> anyhow::Result<(ComRc<IScene>, ComRc<IEntity>)> {
        let path = format!(
            "/gamedata/PALWorld/{}/{}/{}.bsp",
            scene_name, block_name, block_name,
        );

        // Per-scene lightmap modulation (`<block>_ltMap.cfg`). The
        // baked lightmap path itself is *always* engaged on PAL4 BSPs
        // (every BSP material's `texture.name` is a `*LightingMap`; the
        // paired `*DiffuseMap.dds` is derived by string substitution),
        // so we pass an identity `[1, 1, 1, 1]` tint when the scene
        // doesn't ship a `_ltMap.cfg`. With a config, the bake itself
        // is shared across day/night variants (Q01 ↔ Q01Y reference
        // the same `*LightingMap.dds`) — `_ltMap.cfg` is the only knob
        // that differs. Stamping the tint into `MaterialParams.tint`
        // is enough — `MaterialIdentity` already includes params, so
        // distinct tints yield distinct backend materials without
        // `make_unique`.
        let (mut ltmap, has_cfg) = match self.try_load_scene_ltmap(scene_name, block_name) {
            Some(c) => (c, true),
            None => (LtMapCfg::IDENTITY, false),
        };
        // Some PAL4 `_ltMap.cfg` files ship with `intensity = 0` (e.g.
        // `M01/1/1_ltMap.cfg`). The lightmap shader multiplies its
        // output by `MaterialParams.intensity` (UBO `misc.y`), so a
        // literal zero blacks out the entire BSP and the world mesh
        // "vanishes". Treat zero as a sentinel meaning "intensity
        // disabled — use the identity multiplier 1.0" so the
        // unmodulated lightmap survives the multiply. The RGB tint is
        // intentionally left untouched (a tint of `[0, 0, 0]` would
        // similarly zero the output, but we have not observed that in
        // shipped data; revisit if it ever surfaces).
        if ltmap.intensity == 0.0 {
            log::warn!(
                "[ltmap] {}/{}: cfg intensity is 0; treating as 1.0 to avoid black BSP",
                scene_name,
                block_name,
            );
            ltmap.intensity = 1.0;
        }
        log::debug!(
            "[ltmap] {}/{}: tint={:?} intensity={} (cfg={})",
            scene_name,
            block_name,
            ltmap.tint,
            ltmap.intensity,
            if has_cfg {
                "found"
            } else {
                "missing→identity"
            },
        );
        let bsp_lightmap_tint =
            Some([ltmap.tint[0], ltmap.tint[1], ltmap.tint[2], ltmap.intensity]);

        let scene = CoreScene::create();
        let entity = load_bsp_model(
            &self.component_factory,
            &self.vfs,
            path,
            "world".to_string(),
            &DffLoaderConfig {
                texture_resolver: &self.texture_resolver,
                keep_right_to_render_only: false,
                hide_tagged_part_meshes: false,
                pal5_material_rules: false,
                force_unique_materials: false,
                ignore_root_frame_translation: false,
                bsp_lightmap_tint,
                dynamic_lighting: false,
                normal_maps: false,
                pal5_clump_pipeline: false,
                billboard_lighting: None,
                fog_exempt: false,
                foliage_resolver: None,
            },
            Some(scene.inner::<CoreScene>()),
            |sector| {
                if let Some(collision) = camera_collision
                    && let Err(error) = collision.add_bsp(sector)
                {
                    log::warn!("PAL4 camera BSP {scene_name}/{block_name}: {error:#}");
                }
            },
        )?;

        scene.add_entity(entity.clone());

        println!("Loaded scene: {} {}", scene_name, block_name);
        Ok((scene, entity))
    }

    /// Load a PAL4 3D combat arena from `/gamedata/PALWorld/CombatWorld/<scene>/`.
    /// Probes case variants of `<scene>.bsp`, applies optional `<scene>_ltMap.cfg`
    /// lightmap modulation and `<scene>_sky.dff` skybox, and falls back to `m01`
    /// when a requested arena name is absent.
    pub fn load_combat_scene(&self, combat_scene: &str) -> anyhow::Result<ComRc<IScene>> {
        let mut candidates = Vec::new();
        let trimmed = combat_scene.trim();
        if !trimmed.is_empty() {
            candidates.push(trimmed.to_string());
            let lower = trimmed.to_ascii_lowercase();
            if lower != trimmed {
                candidates.push(lower);
            }
            let upper = trimmed.to_ascii_uppercase();
            if upper != trimmed {
                candidates.push(upper);
            }
        }
        if !candidates.iter().any(|c| c.eq_ignore_ascii_case("m01")) {
            candidates.push("m01".to_string());
            candidates.push("M01".to_string());
        }

        // `packfs` mounts `CombatWorld/<scene>.cpk` at
        // `/gamedata/PALWorld/CombatWorld/<scene>` and each CPK wraps its
        // files in an inner `<SCENE>/` directory (so `m01.cpk` exposes
        // `/gamedata/PALWorld/CombatWorld/m01/M01/M01.bsp`). Also probe
        // unpacked (`.../<dir>/<stem>.bsp`) and flat (`.../<stem>.bsp`)
        // layouts as fallbacks.
        let mut resolved: Option<(String, String)> = None;
        'outer: for dir in &candidates {
            let variants = [
                dir.as_str(),
                &dir.to_ascii_uppercase(),
                &dir.to_ascii_lowercase(),
            ];
            for file_stem in variants {
                for inner in variants {
                    let cpk_prefix = format!("/gamedata/PALWorld/CombatWorld/{}/{}", dir, inner);
                    let cpk_path = format!("{}/{}.bsp", cpk_prefix, file_stem);
                    if self.vfs.exists(&cpk_path) {
                        resolved = Some((cpk_prefix, file_stem.to_string()));
                        break 'outer;
                    }
                }
                let nested_prefix = format!("/gamedata/PALWorld/CombatWorld/{}", dir);
                let nested_path = format!("{}/{}.bsp", nested_prefix, file_stem);
                if self.vfs.exists(&nested_path) {
                    resolved = Some((nested_prefix, file_stem.to_string()));
                    break 'outer;
                }
                let flat_prefix = "/gamedata/PALWorld/CombatWorld".to_string();
                let flat_path = format!("{}/{}.bsp", flat_prefix, file_stem);
                if self.vfs.exists(&flat_path) {
                    resolved = Some((flat_prefix, file_stem.to_string()));
                    break 'outer;
                }
            }
        }

        let Some((base_dir, stem)) = resolved else {
            anyhow::bail!("combat arena BSP not found for '{}'", combat_scene);
        };

        let bsp_path = format!("{}/{}.bsp", base_dir, stem);
        let ltmap_path = format!("{}/{}_ltMap.cfg", base_dir, stem);
        let mut ltmap = if self.vfs.exists(&ltmap_path) {
            self.vfs
                .read_to_end(&ltmap_path)
                .ok()
                .and_then(|data| LtMapCfg::read(&mut Cursor::new(data)).ok())
                .unwrap_or(LtMapCfg::IDENTITY)
        } else {
            LtMapCfg::IDENTITY
        };
        if ltmap.intensity == 0.0 {
            ltmap.intensity = 1.0;
        }
        let bsp_lightmap_tint =
            Some([ltmap.tint[0], ltmap.tint[1], ltmap.tint[2], ltmap.intensity]);

        let scene = CoreScene::create();
        let entity = create_entity_from_bsp_world(
            scene.inner::<CoreScene>(),
            &self.component_factory,
            &self.vfs,
            bsp_path,
            format!("combat_world_{}", stem),
            &DffLoaderConfig {
                texture_resolver: &self.texture_resolver,
                keep_right_to_render_only: false,
                hide_tagged_part_meshes: false,
                pal5_material_rules: false,
                force_unique_materials: false,
                ignore_root_frame_translation: false,
                bsp_lightmap_tint,
                dynamic_lighting: false,
                normal_maps: false,
                pal5_clump_pipeline: false,
                billboard_lighting: None,
                fog_exempt: false,
                foliage_resolver: None,
            },
        )?;
        scene.add_entity(entity);

        // Match `pal4_dump.exe` World::load (`0x65fa5e..0x65fb20`, invoked by
        // `CombatWorld` at `0x5d366e`): in addition to the main `.bsp`, combat
        // arenas ship optional `_clip.dff`, `_clipNA.dff`, `_sky.dff`, and
        // `_water.dff` layers, each optionally paired with a sibling `.uva`
        // UV-animation dictionary (e.g. `M02A_water.dff`/`M02A_water.uva`,
        // `M19B_sky.dff`/`_sky.uva`, and 25+ `*_clipNA.dff` arenas).
        // `_floor.dff` is collision-only (`0x518c6c`) and is intentionally not
        // added as visible geometry.
        for (suffix, obj_name) in COMBAT_WORLD_AUX_LAYERS {
            self.attach_combat_world_layer(&scene, &base_dir, &stem, suffix, obj_name);
        }

        log::info!("Loaded PAL4 combat arena: {}/{}", base_dir, stem);
        Ok(scene)
    }

    fn attach_combat_world_layer(
        &self,
        scene: &ComRc<IScene>,
        base_dir: &str,
        stem: &str,
        suffix: &str,
        object_name: &str,
    ) {
        let dff_path = format!("{}/{}_{}.dff", base_dir, stem, suffix);
        if !self.vfs.exists(&dff_path) {
            return;
        }
        let uva_path = format!("{}/{}_{}.uva", base_dir, stem, suffix);
        let uva = if self.vfs.exists(&uva_path) {
            self.vfs
                .read_to_end(&uva_path)
                .ok()
                .and_then(|data| match UvAnimDict::read_from_bytes(&data) {
                    Ok(dict) => Some(dict),
                    Err(e) => {
                        log::warn!("load_combat_scene: failed to parse {}: {}", uva_path, e);
                        None
                    }
                })
        } else {
            None
        };
        let force_unique_materials = uva.is_some();
        let entity = match create_entity_from_dff_model(
            &self.component_factory,
            &self.vfs,
            dff_path.clone(),
            object_name.to_string(),
            true,
            &DffLoaderConfig {
                force_unique_materials,
                ..DffLoaderConfig::new(&self.texture_resolver)
            },
        ) {
            Ok(e) => e,
            Err(e) => {
                log::warn!("load_combat_scene: failed to load {}: {:#}", dff_path, e);
                return;
            }
        };
        scene.add_entity(entity.clone());
        if let Some(dict) = uva {
            log::debug!(
                "load_combat_scene: attached {} UV animation(s) from {}",
                dict.animations.len(),
                uva_path
            );
            crate::openpal4::uv_anim::attach_uv_anim(&entity, &dict);
        }
    }

    /// Load a PAL4 3D effect DFF clump from `/gamedata/effect/Effect/clump/HY/<name>/<name>.dff`.
    /// Returns `None` gracefully when the asset is missing (e.g. headless test environments).
    pub fn load_effect_clump(&self, clump_name: &str) -> Option<ComRc<IEntity>> {
        self.load_named_effect_clump(clump_name, false)
    }

    fn load_named_effect_clump(
        &self,
        clump_name: &str,
        fog_exempt: bool,
    ) -> Option<ComRc<IEntity>> {
        let trimmed = clump_name.trim();
        if trimmed.is_empty() {
            return None;
        }
        let candidates = [
            format!(
                "/gamedata/effect/Effect/clump/HY/{}/{}.dff",
                trimmed, trimmed
            ),
            format!(
                "/gamedata/effect/Effect/clump/HY/{}/{}.DFF",
                trimmed, trimmed
            ),
        ];
        for path in candidates {
            if self.vfs.exists(&path) {
                if let Some(entity) = self.try_load_dff_with_fog_exemption(
                    path,
                    format!("vfx_{}", trimmed),
                    fog_exempt,
                ) {
                    return Some(entity);
                }
            }
        }
        None
    }

    /// Loads an effect DFF clump from an `.eft` `Attr_Clump_FileName` relative
    /// path such as `"HY\\404\\404"` or `"HY\\fazhen\\fazhen"`.
    pub fn load_effect_clump_rel(&self, rel_path: &str) -> Option<ComRc<IEntity>> {
        let normalized = rel_path.trim().replace('\\', "/");
        let trimmed = normalized.trim_start_matches('/');
        if trimmed.is_empty() {
            return None;
        }
        for ext in ["dff", "DFF"] {
            let path = format!("/gamedata/effect/Effect/clump/{trimmed}.{ext}");
            if self.vfs.exists(&path) {
                let tag = trimmed.rsplit('/').next().unwrap_or(trimmed);
                let mut config = DffLoaderConfig::new(&self.texture_resolver);
                config.fog_exempt = true;
                match create_pal4_effect_entity_from_dff_model(
                    &self.component_factory,
                    &self.vfs,
                    Path::new(&path),
                    format!("eft_{tag}"),
                    &config,
                ) {
                    Ok(entity) => return Some(entity),
                    Err(error) => log::warn!("try_load_dff: failed to load {path}: {error:#}"),
                }
            }
        }
        None
    }

    pub(super) fn load_effect_clump_animation(
        &self,
        rel_path: &str,
    ) -> anyhow::Result<Option<(u32, f32, Vec<Vec<AnimKeyFrame>>)>> {
        let normalized = rel_path.trim().replace('\\', "/");
        let stem = normalized.trim_start_matches('/');
        let path = format!("/gamedata/effect/Effect/clump/{stem}.anm");
        if !self.vfs.exists(&path) {
            return Ok(None);
        }
        let data = self
            .vfs
            .read_to_end(&path)
            .with_context(|| format!("reading {path}"))?;
        let clips = read_anm(&data).with_context(|| format!("parsing {path}"))?;
        let clip = clips
            .first()
            .with_context(|| format!("no animation in {path}"))?;
        anyhow::ensure!(
            clip.duration.is_finite()
                && clip.duration > 0.0
                && !clip.keyframes.is_empty()
                && clip.keyframes[0].ts == 0.0,
            "invalid animation duration or tracks in {path}"
        );
        Ok(Some((clip.kf_type, clip.duration, load_anm_action(clip))))
    }

    /// Loads and decodes a PAL4 `.eft` effect script from
    /// `/gamedata/effect/Effect/script/<name>.eft`.
    pub(super) fn acquire_effect_script(
        &self,
        effect_name: &str,
    ) -> Option<(String, Rc<EftEffect>)> {
        let key = effect_name.to_ascii_uppercase();
        if let Some(effect) = self.effect_definitions.borrow().get(&key).cloned() {
            return Some((key, effect));
        }
        let field_source = self.field_effect_sources.borrow().get(&key).cloned();
        let source = match field_source {
            Some(source) => source,
            None => {
                let source = Rc::new(self.read_combat_effect_script(effect_name)?);
                if matches!(key.as_str(), "H_077" | "H_168" | "H_187") {
                    self.field_effect_sources
                        .borrow_mut()
                        .insert(key.clone(), source.clone());
                }
                source
            }
        };
        let effect = Rc::new(source.decode());
        self.effect_definitions
            .borrow_mut()
            .insert(key.clone(), effect.clone());
        Some((key, effect))
    }

    pub(super) fn acquire_field_effect_script(&self, name: &str) -> anyhow::Result<Rc<EftFile>> {
        if let Some(source) = self.field_effect_sources.borrow().get(name).cloned() {
            return Ok(source);
        }
        let path = format!("/gamedata/effect/script/{name}.eft");
        let source = Rc::new(Self::parse_effect_source(&self.vfs.read_to_end(&path)?)?);
        self.field_effect_sources
            .borrow_mut()
            .insert(name.to_owned(), source.clone());
        Ok(source)
    }

    #[cfg(test)]
    pub(super) fn insert_effect_script_fixture(&self, key: &str, effect: Rc<EftEffect>) {
        self.effect_definitions
            .borrow_mut()
            .insert(key.to_ascii_uppercase(), effect);
    }

    pub fn load_effect_script(&self, effect_name: &str) -> Option<EftEffect> {
        Some(self.read_combat_effect_script(effect_name)?.decode())
    }

    pub(super) fn read_model_hook_effect(
        &self,
        effect_name: &str,
    ) -> Option<std::io::Result<Vec<u8>>> {
        let name = eft_script_name(effect_name)?;
        let mut file = ["/gamedata/effect/Effect/script", "/gamedata/effect/script"]
            .into_iter()
            .find_map(|directory| {
                self.vfs
                    .try_open_files(&effect_script_candidates(directory, &name, "hef"))
                    .ok()
            })?;
        let mut bytes = Vec::new();
        Some(file.read_to_end(&mut bytes).map(|_| bytes))
    }

    fn read_combat_effect_script(&self, effect_name: &str) -> Option<EftFile> {
        let name = eft_script_name(effect_name)?;
        let candidates = effect_script_candidates("/gamedata/effect/Effect/script", &name, "eft");
        let file = self.vfs.try_open_files(&candidates).ok()?;
        let mut bytes = Vec::new();
        if let Err(err) = BufReader::new(file).read_to_end(&mut bytes) {
            log::warn!("Failed to read PAL4 effect {effect_name:?}: {err}");
            return None;
        }
        match Self::parse_effect_source(&bytes) {
            Ok(eft) => Some(eft),
            Err(err) => {
                log::warn!("Failed to parse PAL4 effect {effect_name:?}: {err}");
                None
            }
        }
    }

    fn parse_effect_source(bytes: &[u8]) -> anyhow::Result<EftFile> {
        let eft = EftFile::read(bytes)?;
        eft.validate_playback_root()?;
        Ok(eft)
    }

    /// Try to load the optional `<block>_ltMap.cfg` — a 16-byte
    /// per-scene lightmap modulation config (RGB tint + scalar
    /// intensity) consumed by the BSP `TexturedLightmap` material path.
    /// See `fileformats::pal4::ltmap` and `generated/ltmap.md`.
    ///
    /// Returns `None` when the scene does not ship one; callers should
    /// fall back to identity modulation (white tint, full intensity).
    pub fn try_load_scene_ltmap(&self, scene_name: &str, block_name: &str) -> Option<LtMapCfg> {
        let path = format!(
            "/gamedata/PALWorld/{}/{}/{}_ltMap.cfg",
            scene_name, block_name, block_name,
        );

        if !self.vfs.exists(&path) {
            return None;
        }
        let data = self.vfs.read_to_end(&path).ok()?;
        match LtMapCfg::read(&mut Cursor::new(data)) {
            Ok(cfg) => {
                log::debug!(
                    "[ltmap] {}/{}: tint={:?} intensity={}",
                    scene_name,
                    block_name,
                    cfg.tint,
                    cfg.intensity
                );
                Some(cfg)
            }
            Err(e) => {
                log::error!("[ltmap] failed to parse {}: {}", path, e);
                None
            }
        }
    }

    pub(super) fn try_load_scene_sky(
        &self,
        scene_name: &str,
        block_name: &str,
    ) -> Option<(ComRc<IEntity>, Option<f32>)> {
        let path = format!(
            "/gamedata/PALWorld/{}/{}/{}_sky.dff",
            scene_name, block_name, block_name,
        );

        let chunks = match self.vfs.read_to_end(&path) {
            Ok(data) => read_dff(&data),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return None,
            Err(error) => Err(error.into()),
        }
        .map_err(|error| log::warn!("Failed to load PAL4 field sky {path}: {error:#}"))
        .ok()?;
        let radius = (|| {
            let [clump] = chunks.as_slice() else {
                anyhow::bail!("expected a single sky clump");
            };
            let radius = sky_clump_radius(clump)?;
            anyhow::ensure!(
                (2. * radius).is_finite() && 2. * radius > super::scene::FieldCameraClip::NEAR,
                "sky far plane is invalid"
            );
            Ok(radius)
        })()
        .map_err(|error: anyhow::Error| {
            log::warn!("Failed to bound PAL4 field sky {path}: {error:#}")
        })
        .ok();
        let entity = create_entity_from_dff_chunks_ref(
            &self.component_factory,
            &self.vfs,
            Path::new(&path),
            "sky".to_string(),
            true,
            &self.aux_dff_config(false),
            &chunks,
        );
        Some((entity, radius))
    }

    pub fn try_load_scene_clip(
        &self,
        scene_name: &str,
        block_name: &str,
    ) -> Option<ComRc<IEntity>> {
        let path = format!(
            "/gamedata/PALWorld/{}/{}/{}_clip.dff",
            scene_name, block_name, block_name,
        );

        self.try_load_dff(path, "clip".to_string())
    }

    pub fn try_load_scene_clip_na(
        &self,
        scene_name: &str,
        block_name: &str,
    ) -> Option<ComRc<IEntity>> {
        let path = format!(
            "/gamedata/PALWorld/{}/{}/{}_clipNA.dff",
            scene_name, block_name, block_name,
        );

        self.try_load_dff(path, "clipNA".to_string())
    }

    /// Try to load the optional `<block>_water.dff` (animated water
    /// surface). Mirrors `try_load_scene_clip` / `try_load_scene_sky` �?    /// returns `None` for scenes that don't ship a water mesh.
    ///
    /// The on-disk layout for PAL4 water assets isn't uniform across
    /// scene categories (M-series �?`/gamedata/scenedata/...`, Q-series
    /// �?`/gamedata/{scene}/q01/{block}/...`, combat �?`/gamedata/
    /// PALWorld/CombatWorld/...`), so this method probes several
    /// plausible candidates and loads the first that exists.
    pub fn try_load_scene_water(
        &self,
        scene_name: &str,
        block_name: &str,
    ) -> Option<ComRc<IEntity>> {
        let candidates = self.water_candidate_paths(scene_name, block_name, "dff");
        let path = self.find_first_existing(&candidates)?;
        log::debug!("[uv-anim] loading water DFF from {}", path);
        let entity = create_entity_from_dff_model(
            &self.component_factory,
            &self.vfs,
            path.clone(),
            "water".to_string(),
            true,
            &DffLoaderConfig {
                texture_resolver: &self.texture_resolver,
                keep_right_to_render_only: false,
                hide_tagged_part_meshes: false,
                pal5_material_rules: false,
                // Water materials are mutated per-frame by a UvAnimationComponent.
                // Opt them out of the shared material cache so the UV
                // transform doesn't leak onto unrelated geometry that
                // happens to share the same texture+params.
                force_unique_materials: true,
                ignore_root_frame_translation: false,
                bsp_lightmap_tint: None,
                dynamic_lighting: false,
                normal_maps: false,
                pal5_clump_pipeline: false,
                billboard_lighting: None,
                fog_exempt: false,
                foliage_resolver: None,
            },
        )
        .map_err(|e| log::warn!("try_load_scene_water: failed to load {}: {:#}", path, e))
        .ok()?;
        Some(entity)
    }

    /// Try to load the UV-animation dictionary sibling of the water mesh
    /// (`<block>_water.uva`). Returns `None` if the file is missing or
    /// fails to parse �?water surfaces without a `.uva` render statically
    /// with identity UVs.
    pub fn try_load_scene_water_uva(
        &self,
        scene_name: &str,
        block_name: &str,
    ) -> Option<UvAnimDict> {
        let candidates = self.water_candidate_paths(scene_name, block_name, "uva");
        let path = self.find_first_existing(&candidates)?;
        let data = self.vfs.read_to_end(&path).ok()?;
        match UvAnimDict::read_from_bytes(&data) {
            Ok(dict) => {
                log::debug!(
                    "[uv-anim] parsed {} animation(s) from {}",
                    dict.animations.len(),
                    path
                );
                Some(dict)
            }
            Err(e) => {
                log::error!("[uv-anim] failed to parse {}: {}", path, e);
                None
            }
        }
    }

    fn find_first_existing(&self, candidates: &[String]) -> Option<String> {
        for c in candidates {
            let exists = self.vfs.exists(c);
            log::debug!("[uv-anim] probe {} -> exists={}", c, exists);
            if exists {
                return Some(c.clone());
            }
        }
        // Most PAL4 scenes don't ship water; keep this at debug so it
        // doesn't drown the log on every scene load. Bump to info when
        // diagnosing a scene that SHOULD have water but isn't being
        // detected.
        log::debug!(
            "[uv-anim] no water asset found; tried {} path(s): {:?}",
            candidates.len(),
            candidates
        );
        None
    }

    /// Build the list of candidate VFS paths for a water asset, ordered
    /// most→least likely based on observed disk layouts:
    ///
    /// 1. `/gamedata/PALWorld/{scene}/{block}/{block}_water.<ext>`
    ///    (mirrors `_clip.dff` / `_sky.dff` �?combat scenes)
    /// 2. `/gamedata/{scene}/q01/{block}/{block}_water.<ext>`
    ///    (Q-series quest layout: Q01_water lives at this shape)
    /// 3. `/gamedata/{scene}/{block_lower}/{block}/{block}_water.<ext>`
    ///    (general form of #2 for any block-lowercase mid-folder)
    /// 4. `/gamedata/scenedata/{scene}/{block}/{block}_water.<ext>`
    ///    (M-series scenedata layout, parallel to `_floor.dff`)
    /// 5. `/gamedata/ui2/ui/uiWorld/{block_lower}/{block}_water.<ext>`
    ///    (UI worlds �?BJ_water, ZJM_water live here)
    fn water_candidate_paths(&self, scene_name: &str, block_name: &str, ext: &str) -> Vec<String> {
        let bl = block_name.to_lowercase();
        vec![
            format!(
                "/gamedata/PALWorld/{}/{}/{}_water.{}",
                scene_name, block_name, block_name, ext
            ),
            format!(
                "/gamedata/{}/q01/{}/{}_water.{}",
                scene_name, block_name, block_name, ext
            ),
            format!(
                "/gamedata/{}/{}/{}/{}_water.{}",
                scene_name, bl, block_name, block_name, ext
            ),
            format!(
                "/gamedata/scenedata/{}/{}/{}_water.{}",
                scene_name, block_name, block_name, ext
            ),
            format!(
                "/gamedata/ui2/ui/uiWorld/{}/{}_water.{}",
                bl, block_name, ext
            ),
        ]
    }

    fn try_load_dff(&self, path: String, object_name: String) -> Option<ComRc<IEntity>> {
        self.try_load_dff_with_fog_exemption(path, object_name, false)
    }

    fn try_load_dff_with_fog_exemption(
        &self,
        path: String,
        object_name: String,
        fog_exempt: bool,
    ) -> Option<ComRc<IEntity>> {
        if self.vfs.exists(&path) {
            create_entity_from_dff_model(
                &self.component_factory,
                &self.vfs,
                path.clone(),
                object_name,
                true,
                &self.aux_dff_config(fog_exempt),
            )
            .map_err(|e| log::warn!("try_load_dff: failed to load {}: {:#}", path, e))
            .ok()
        } else {
            None
        }
    }

    fn aux_dff_config(&self, fog_exempt: bool) -> DffLoaderConfig<'_> {
        DffLoaderConfig {
            fog_exempt,
            ..DffLoaderConfig::new(&self.texture_resolver)
        }
    }

    pub fn load_scene_floor(&self, scene_name: &str, block_name: &str) -> Option<ComRc<IEntity>> {
        self.try_load_dff(
            Self::scene_floor_path(scene_name, block_name),
            "floor".into(),
        )
    }

    fn scene_floor_path(scene_name: &str, block_name: &str) -> String {
        format!("/gamedata/scenedata/{scene_name}/{block_name}/{block_name}_floor.dff")
    }

    pub(super) fn load_scene_floor_with_navigation(
        &self,
        scene_name: &str,
        block_name: &str,
    ) -> (Option<ComRc<IEntity>>, Option<NpcFloor>) {
        let path = Self::scene_floor_path(scene_name, block_name);
        let chunks = match self
            .vfs
            .read_to_end(&path)
            .with_context(|| format!("opening NPC floor {path}"))
            .and_then(|bytes| read_dff(&bytes).with_context(|| format!("parsing NPC floor {path}")))
        {
            Ok(chunks) => chunks,
            Err(error) => {
                log::warn!("{error:#}");
                return (None, None);
            }
        };
        let graph = NpcFloor::from_clumps(&chunks)
            .map_err(|error| log::warn!("PAL4 NPC floor {scene_name}/{block_name}: {error:#}"))
            .ok();
        let entity = create_entity_from_dff_chunks_ref(
            &self.component_factory,
            &self.vfs,
            Path::new(&path),
            "floor".into(),
            true,
            &self.aux_dff_config(false),
            &chunks,
        );
        (Some(entity), graph)
    }

    pub fn load_scene_wall(&self, scene_name: &str, block_name: &str) -> Option<ComRc<IEntity>> {
        let path = format!(
            "/gamedata/scenedata/{}/{}/{}_wall.dff",
            scene_name, block_name, block_name,
        );

        self.try_load_dff(path, "wall".to_string())
    }

    pub fn load_npc_info(&self, scene_name: &str, block_name: &str) -> anyhow::Result<NpcInfoFile> {
        let path = format!(
            "/gamedata/scenedata/{}/{}/npcInfo.npc",
            scene_name, block_name,
        );

        let data = self
            .vfs
            .read_to_end(&path)
            .with_context(|| format!("opening npcInfo {}", path))?;
        let mut cursor = Cursor::new(data);
        Ok(NpcInfoFile::read(&mut cursor).with_context(|| format!("parsing npcInfo {}", path))?)
    }

    pub fn load_monster_info(
        &self,
        scene_name: &str,
        block_name: &str,
    ) -> anyhow::Result<fileformats::npc::MonsterInfoFile> {
        let path = format!(
            "/gamedata/scenedata/{}/{}/mstInfo.mst",
            scene_name, block_name,
        );

        let data = self
            .vfs
            .read_to_end(&path)
            .with_context(|| format!("opening mstInfo {}", path))?;
        let mut cursor = Cursor::new(data);
        Ok(fileformats::npc::MonsterInfoFile::read(&mut cursor)
            .with_context(|| format!("parsing mstInfo {}", path))?)
    }

    pub fn load_video(&self, video_name: &str) -> anyhow::Result<Box<dyn SeekRead>> {
        let video_folder = match video_name.to_lowercase().as_str() {
            "1a.bik" | "end2.bik" | "pal4a.bik" => "VideoA",
            _ => "videob",
        };

        let path = format!("/gamedata/{}/{}", video_folder, video_name);
        println!("Loading video: {}", path);
        Ok(Box::new(BufReader::new(self.vfs.open(&path)?)))
    }

    pub fn load_music(&self, music_name: &str) -> anyhow::Result<Vec<u8>> {
        let path = format!("/gamedata/Music/{}.smp", music_name);
        let data = load_smp(self.vfs.read_to_end(path)?)?;
        Ok(data)
    }

    pub fn load_sound(&self, sound_name: &str, ext: &str) -> anyhow::Result<Vec<u8>> {
        let path = format!("/gamedata/PALSound/{}.{}", sound_name, ext);
        let data = self.vfs.read_to_end(path)?;
        Ok(data)
    }

    pub(crate) fn load_eft_sound(&self, file_name: &str) -> anyhow::Result<Vec<u8>> {
        let file_name = file_name.replace('\\', "/");
        Ok(self
            .vfs
            .read_to_end(format!("/gamedata/PALSound/{file_name}"))?)
    }

    pub fn load_camera_data(
        &self,
        camera_data_name: &str,
        scene_name: &str,
        block_name: &str,
    ) -> anyhow::Result<CameraDataFile> {
        let path = format!(
            "/gamedata/scenedata/{}/{}/{}.cam",
            scene_name, block_name, camera_data_name,
        );
        let data = CameraDataFile::read(&mut Cursor::new(self.vfs.read_to_end(path)?))?;
        Ok(data)
    }

    pub fn load_portrait(&self, name: &str) -> Option<ImageSetImage> {
        self.portraits.get(&name.to_lowercase()).cloned()
    }

    pub(crate) fn dialog_artwork(&self) -> Option<Rc<super::native_dialog::DialogArtwork>> {
        self.dialog_artwork
            .get_or_init(|| match super::native_dialog::DialogArtwork::load(self) {
                Ok(artwork) => Some(Rc::new(artwork)),
                Err(error) => {
                    log::error!("Cannot load PAL4 dialog artwork: {error:#}");
                    None
                }
            })
            .clone()
    }
}

#[derive(Clone)]
pub struct ImageSetImage {
    pub name: String,
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
    pub sprite: Rc<Sprite>,
}

fn load_portraits(
    component_factory: &Rc<dyn ComponentFactory>,
    vfs: &MiniFs,
) -> HashMap<String, ImageSetImage> {
    let portrait_files = [
        "/gamedata/ui/portrait/portrait0_0.imageset",
        "/gamedata/ui/portrait/portrait1_0.imageset",
        "/gamedata/ui/portrait/portrait2_0.imageset",
        "/gamedata/ui/portrait/portrait3_0.imageset",
        "/gamedata/ui/portrait/portrait4_0.imageset",
        "/gamedata/ui/portrait/portrait5_0.imageset",
        "/gamedata/ui/portrait/portrait6_0.imageset",
        "/gamedata/ui/portrait/portrait7_0.imageset",
        "/gamedata/ui/portrait/portrait8_0.imageset",
    ];

    let mut portraits = HashMap::new();
    let mut sprite_cache = HashMap::new();
    for portrait_file in &portrait_files {
        let ret = load_portraits_single(
            component_factory,
            vfs,
            portrait_file,
            &mut portraits,
            &mut sprite_cache,
        );
        if let Err(e) = ret {
            log::error!("load_portraits_single failed: {:?}", e);
        }
    }

    portraits
}

fn load_portraits_single(
    component_factory: &Rc<dyn ComponentFactory>,
    vfs: &MiniFs,
    imageset: &str,
    portraits: &mut HashMap<String, ImageSetImage>,
    sprite_cache: &mut HashMap<String, Rc<Sprite>>,
) -> anyhow::Result<()> {
    use crate::loaders::cegui::imageset as cegui_imageset;

    let parsed = cegui_imageset::load_imageset(vfs, imageset)?;
    let image_file = parsed.image_path.clone();

    for (_, rect) in &parsed.images {
        let sprite = sprite_cache
            .entry(image_file.clone())
            .or_insert_with(|| {
                let image = {
                    let buf = vfs.read_to_end(&image_file).unwrap();
                    image::load_from_memory_with_format(&buf, image::ImageFormat::Png)
                        .unwrap()
                        .to_rgba8()
                };
                Rc::new(Sprite::load_from_image(image, component_factory.as_ref()))
            })
            .clone();
        let key = rect.name.to_lowercase();
        portraits.insert(
            key.clone(),
            ImageSetImage {
                name: key,
                x: rect.x,
                y: rect.y,
                width: rect.width,
                height: rect.height,
                sprite,
            },
        );
    }

    Ok(())
}

/// Auxiliary visual mesh layers loaded alongside `<stem>.bsp` for PAL4 combat
/// arenas (`pal4_dump.exe` `World::load` `0x65fa5e..0x65fb20`, called by
/// `CombatWorld` at `0x5d366e`). Each layer is optionally paired with a sibling
/// `<stem>_<suffix>.uva` UV-animation dictionary. `_floor.dff` is collision-only
/// (`0x518c6c`) and is intentionally omitted from visible layers.
const COMBAT_WORLD_AUX_LAYERS: [(&str, &str); 4] = [
    ("clip", "combat_clip"),
    ("clipNA", "combat_clip_na"),
    ("sky", "combat_sky"),
    ("water", "combat_water"),
];

pub struct Animation {
    pub keyframes: Vec<Vec<AnimKeyFrame>>,
    pub events: Vec<AnimationEvent>,
}

#[cfg(test)]
mod tests {
    use super::COMBAT_WORLD_AUX_LAYERS;

    #[test]
    fn combat_world_aux_layers_match_pal4_world_load() {
        let suffixes: Vec<&str> = COMBAT_WORLD_AUX_LAYERS.iter().map(|(s, _)| *s).collect();
        assert_eq!(suffixes, vec!["clip", "clipNA", "sky", "water"]);
        assert!(
            !suffixes.contains(&"floor"),
            "_floor.dff is collision-only and must not be rendered as a visible layer"
        );
    }

    #[test]
    #[cfg(target_os = "windows")]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn stock_q09y_sky_camera_clip_uses_the_authored_sphere() {
        use super::{StoreExt2, read_dff, sky_clump_radius};

        let root = std::env::var("PAL4_ASSET_ROOT").unwrap();
        let vfs = packfs::init_virtual_fs(&root, None);
        let data = vfs
            .read_to_end("/gamedata/PALWorld/Q09/Q09Y/Q09Y_sky.dff")
            .unwrap();
        let mut chunks = read_dff(&data).unwrap();
        assert_eq!(chunks.len(), 1);
        let mut clump = chunks.pop().unwrap();
        assert_eq!(2. * sky_clump_radius(&clump).unwrap(), 11278.177);

        let mut fixture = read_dff(&data).unwrap().pop().unwrap();
        let mut child = fixture.frames.pop().unwrap();
        child.parent = 0;
        child.pos.x = 1.;
        child.pos.y = 0.;
        child.pos.z = 0.;
        let mut atomic = fixture.atomics.pop().unwrap();
        atomic.frame = clump.frames.len() as u32;
        atomic.geometry = 1;
        clump.frames.push(child);
        clump.atomics[0].frame = 0;
        clump.atomics.insert(0, atomic);
        clump.geometries.push(fixture.geometries.pop().unwrap());
        for (geometry, radius) in clump.geometries.iter_mut().zip([2., 4.]) {
            let sphere = &mut geometry.morph_targets[0];
            sphere.bounding_sphere_x = 0.;
            sphere.bounding_sphere_y = 0.;
            sphere.bounding_sphere_z = 0.;
            sphere.radius = radius;
        }
        assert_eq!(sky_clump_radius(&clump).unwrap(), 3.5);
        clump.atomics.reverse();
        assert_eq!(sky_clump_radius(&clump).unwrap(), 4.);
    }
}
