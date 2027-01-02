use std::{
    cell::{OnceCell, RefCell},
    collections::HashMap,
    io::{BufReader, Cursor, Read},
    path::Path,
    rc::Rc,
};

use crate::compat::rw::math::RenderWareMat44Ext;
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
        fog::FieldFog,
        gob::GobFile,
        ltmap::LtMapCfg,
    },
    rwbs::{clump::Clump, extension::Extension, read_anm, read_dff, uva::UvAnimDict},
};
use mini_fs::{MiniFs, StoreExt};

use crate::compat::rw::animation::RenderWareArmatureExt;
use radiance::{
    audio::AudioEngine,
    comdef::{IArmatureComponent, IComponent, IEntity, IEntityExt, IScene},
    components::mesh::{
        armature::ArmatureComponent, event::AnimationEvent, skinned_mesh::AnimKeyFrame,
    },
    input::InputEngine,
    math::{Mat44, Vec3},
    rendering::{ComponentFactory, Pal4ShadowMaskBatch, Sprite},
    scene::{CoreScene, Fog, FogFalloff},
    utils::{SeekRead, ray_casting::RayCaster},
};

use crate::{
    loaders::{
        Pal4TextureResolver, TextureResolver,
        anm::{load_amf, load_anm, load_anm_action},
        bsp::load_bsp_model,
        dff::{
            DffLoaderConfig, Pal4GobTexture, create_entity_from_dff_chunks_ref,
            create_entity_from_dff_model, create_pal4_actor_entity_from_dff_chunks,
            create_pal4_effect_entity_from_dff_model, create_pal4_object_entity_from_dff_chunks,
            create_pal4_world_layer_from_dff_chunks, frame_transform,
            load_pal4_actor_replacement_texture,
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
    uv_anim::attach_pal4_uv_anim,
};

fn decode_field_fog(bytes: &[u8]) -> anyhow::Result<Option<Fog>> {
    let fog = FieldFog::read(&mut Cursor::new(bytes))?;
    if !fog.enabled || fog.mode == 0 {
        return Ok(None);
    }
    let falloff = match fog.mode {
        1 | 2 => {
            let density = fog.density;
            anyhow::ensure!(
                density.is_finite() && density >= 0.0,
                "invalid exponential fog density {density}"
            );
            if fog.mode == 1 {
                FogFalloff::Exponential { density }
            } else {
                FogFalloff::ExponentialSquared { density }
            }
        }
        3 => {
            anyhow::ensure!(
                fog.start.is_finite() && fog.end.is_finite() && fog.end > fog.start,
                "invalid linear fog range {} to {}",
                fog.start,
                fog.end
            );
            FogFalloff::Linear {
                start: fog.start,
                end: fog.end,
            }
        }
        mode => anyhow::bail!("unsupported D3D fog mode {mode}"),
    };
    let [_, r, g, b] = fog.argb.to_be_bytes();
    Ok(Some(Fog {
        color: [r, g, b].map(|channel| f32::from(channel) / 255.0),
        falloff,
    }))
}

fn merge_bounding_spheres(prior: (Vec3, f32), next: (Vec3, f32)) -> (Vec3, f32) {
    let (prior_center, prior_radius) = prior;
    let (center, radius) = next;
    let delta = Vec3::sub(&center, &prior_center);
    let distance = delta.norm();
    if distance + radius <= prior_radius {
        (prior_center, prior_radius)
    } else if distance == 0. {
        (center, radius.max(prior_radius))
    } else {
        let merged = (distance + prior_radius + radius) * 0.5;
        let shift = (merged - prior_radius) / distance;
        (
            Vec3::new(
                prior_center.x + delta.x * shift,
                prior_center.y + delta.y * shift,
                prior_center.z + delta.z * shift,
            ),
            merged,
        )
    }
}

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
        let next = (Vec3::new(center[0], center[1], center[2]), radius);
        sphere = Some(match sphere {
            Some(prior) => merge_bounding_spheres(prior, next),
            None => next,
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

// VFS base directory & stem inside ui.cpk (`/gamedata/ui/`) for the ZJM
// start-menu backdrop world.
const ZJM_WORLD_DIR: &str = "/gamedata/ui/uiWorld/zjm";
const ZJM_WORLD_STEM: &str = "ZJM";

pub struct AssetLoader {
    crt_random: Rc<super::random::Pal4CrtRandom>,
    pub(super) eft_bias_random: Rc<super::random::EftBiasRandom>,
    effect_definitions: RefCell<HashMap<String, Rc<EftEffect>>>,
    // The bounded field hosts validate the raw task graph before building their drawables.
    field_effect_sources: RefCell<HashMap<String, Rc<EftFile>>>,
    pub(super) released_effect_roots: Rc<RefCell<super::effect_cache::ReleasedEffectRoots>>,
    combat_random: super::combat::rng::LiveCombatRandom,
    audio_mix: std::sync::Arc<radiance::audio::AudioMix>,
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
    actor_shadow_batches: RefCell<HashMap<String, Option<Rc<[Pal4ShadowMaskBatch]>>>>,
}

pub(super) struct CombatPickAtomic {
    pub mesh: RayCaster,
    pub sphere_center: Vec3,
}

struct SoundEngine {
    engine: Rc<dyn AudioEngine>,
    mix: std::sync::Arc<radiance::audio::AudioMix>,
}

impl AudioEngine for SoundEngine {
    fn create_source(&self) -> Box<dyn radiance::audio::AudioMemorySource> {
        radiance::audio::create_mixed_source(
            self.engine.as_ref(),
            &self.mix,
            radiance::audio::AudioChannel::Sound,
        )
    }

    fn create_custom_decoder_source(&self) -> Box<dyn radiance::audio::AudioCustomDecoderSource> {
        self.engine.create_custom_decoder_source()
    }

    fn audio_mix(&self) -> Option<std::sync::Arc<radiance::audio::AudioMix>> {
        Some(self.mix.clone())
    }

    fn set_channel_volume(&self, channel: radiance::audio::AudioChannel, volume: f32) -> bool {
        self.mix.set_volume(channel, volume)
    }

    fn channel_volume(&self, channel: radiance::audio::AudioChannel) -> f32 {
        self.mix.volume(channel)
    }
}

pub(super) const FIELD_WORLD_ROOT: &str = "world";

impl AssetLoader {
    pub fn new(
        component_factory: Rc<dyn ComponentFactory>,
        audio_engine: Rc<dyn AudioEngine>,
        input: Rc<RefCell<dyn InputEngine>>,
        vfs: MiniFs,
    ) -> Rc<Self> {
        let portraits = load_portraits(&component_factory, &vfs);
        Self::with_portraits(
            component_factory,
            audio_engine,
            input,
            Rc::new(vfs),
            portraits,
        )
    }

    pub fn new_for_scene_preview(
        component_factory: Rc<dyn ComponentFactory>,
        audio_engine: Rc<dyn AudioEngine>,
        input: Rc<RefCell<dyn InputEngine>>,
        vfs: Rc<MiniFs>,
    ) -> Rc<Self> {
        Self::with_portraits(component_factory, audio_engine, input, vfs, HashMap::new())
    }

    fn with_portraits(
        component_factory: Rc<dyn ComponentFactory>,
        audio_engine: Rc<dyn AudioEngine>,
        input: Rc<RefCell<dyn InputEngine>>,
        vfs: Rc<MiniFs>,
        portraits: HashMap<String, ImageSetImage>,
    ) -> Rc<Self> {
        let audio_mix = audio_engine.audio_mix().unwrap_or_else(|| {
            let cfg = crate::config::YaobowConfig::load();
            std::sync::Arc::new(radiance::audio::AudioMix::new(
                cfg.music_volume(),
                cfg.sound_volume(),
            ))
        });
        Rc::new(Self {
            crt_random: Rc::new(super::random::Pal4CrtRandom::new()),
            eft_bias_random: Rc::new(super::random::EftBiasRandom::new()),
            effect_definitions: Default::default(),
            field_effect_sources: Default::default(),
            released_effect_roots: Default::default(),
            combat_random: super::combat::rng::LiveCombatRandom::new(),
            audio_mix,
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
            actor_shadow_batches: RefCell::new(HashMap::new()),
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

    pub fn audio_mix(&self) -> std::sync::Arc<radiance::audio::AudioMix> {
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

    /// Build the ZJM start-menu scene via the shared PAL4 `World::load`
    /// pipeline (`<stem>.bsp` + optional `_ltMap.cfg` + 5 aux layers & `.uva`).
    fn load_zjm_world(&self) -> anyhow::Result<ComRc<IScene>> {
        let (scene, _) = self.load_world_bsp(
            ZJM_WORLD_DIR,
            ZJM_WORLD_STEM,
            "zjm_world".to_string(),
            None,
            false,
        )?;
        self.attach_world_aux_layers(&scene, ZJM_WORLD_DIR, ZJM_WORLD_STEM, "zjm_", false);
        Ok(scene)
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
        self.load_object_model(object_name, folder, file_name, "", false)
            .map(|(entity, _)| entity)
    }

    pub(super) fn load_object_model(
        &self,
        object_name: &str,
        folder: &str,
        file_name: &str,
        secondary_key: &str,
        measure_radius: bool,
    ) -> Option<(ComRc<IEntity>, Option<f32>)> {
        let path = format!("/{}{}.dff", folder, file_name).replace("\\", "/");
        let model = Path::new(&path);
        let bytes = self
            .vfs
            .read_to_end(model)
            .map_err(|e| log::warn!("load_object: failed to read DFF {path}: {e:#}"))
            .ok()?;
        let mut chunks = read_dff(&bytes)
            .map_err(|e| log::warn!("load_object: failed to parse DFF {path}: {e:#}"))
            .ok()?;
        let binding = Pal4GobTexture::bind(
            &self.vfs,
            model,
            &self.texture_resolver,
            &mut chunks,
            secondary_key,
        )
        .unwrap_or_else(|error| {
            log::warn!("PAL4 GOB texture replacement skipped for {path}: {error:#}");
            None
        });
        let resolver = binding
            .as_ref()
            .map_or(&self.texture_resolver as &dyn TextureResolver, |b| b);
        // PAL4 game-object DFFs bake a small world-rest pivot into
        // their root frame that the original engine discards. Without
        // this, geometry sits a few units off from the GOB-authored
        // position (mostly a vertical gap). See
        // `DffLoaderConfig::ignore_root_frame_translation`.
        let config = DffLoaderConfig {
            ignore_root_frame_translation: true,
            ..DffLoaderConfig::new(resolver)
        };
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
            model,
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
        self.load_actor_impl(entity_name, actor_name, default_act, None, true)
    }

    pub(super) fn load_combat_actor(
        self: &Rc<Self>,
        entity_name: &str,
        actor_name: &str,
        default_act: Option<&str>,
    ) -> anyhow::Result<(ComRc<IEntity>, Vec<CombatPickAtomic>)> {
        let mut pick_mesh = Vec::new();
        let entity = self.load_actor_impl(
            entity_name,
            actor_name,
            default_act,
            Some(&mut pick_mesh),
            false,
        )?;
        Ok((entity, pick_mesh))
    }

    pub(super) fn load_combat_alternate_actor(
        self: &Rc<Self>,
        entity_name: &str,
        actor_name: &str,
    ) -> anyhow::Result<ComRc<IEntity>> {
        self.load_actor_impl(entity_name, actor_name, None, None, false)
    }

    pub(super) fn actor_shadow_batches(
        &self,
        actor_name: &str,
    ) -> Option<Rc<[Pal4ShadowMaskBatch]>> {
        use super::shadow_projector::{ShadowHookNames, ShadowProxy};

        if let Some(batches) = self.actor_shadow_batches.borrow().get(actor_name) {
            return batches.clone();
        }
        let model_path = format!("/gamedata/PALActor/{actor_name}/{actor_name}.dff");
        let batches = (|| {
            let Some(proxy) = ShadowProxy::load(&self.vfs, Path::new(&model_path))? else {
                return Ok(None);
            };
            let hooks = ShadowHookNames::load(&self.vfs)?;
            let batches = proxy.mask_batches(&self.vfs, &hooks)?;
            Ok(Some(Rc::from(batches)))
        })()
        .unwrap_or_else(|error: anyhow::Error| {
            log::warn!("PAL4 shadow proxy {model_path}: {error:#}");
            None
        });
        self.actor_shadow_batches
            .borrow_mut()
            .insert(actor_name.to_owned(), batches.clone());
        batches
    }

    fn load_actor_impl(
        self: &Rc<Self>,
        entity_name: &str,
        actor_name: &str,
        default_act: Option<&str>,
        pick_mesh: Option<&mut Vec<CombatPickAtomic>>,
        field: bool,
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
        let (entity, materials) = create_pal4_actor_entity_from_dff_chunks(
            &self.component_factory,
            &self.vfs,
            std::path::Path::new(&model_path),
            entity_name.to_string(),
            &DffLoaderConfig::new(&self.texture_resolver),
            &chunks,
            field,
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
        controller
            .inner::<Pal4ActorAnimationController>()
            .bind_emotion(materials.face);
        controller
            .inner::<Pal4ActorAnimationController>()
            .bind_leg_material(materials.legs);
        entity.add_component(
            IPal4ActorAnimationController::uuid(),
            controller.query_interface::<IComponent>().unwrap(),
        );

        if let Some(default_act) = default_act {
            let anm = self.load_anm(actor_name, default_act).unwrap_or(vec![]);
            let events = self.load_amf(actor_name, default_act);
            controller
                .inner::<Pal4ActorAnimationController>()
                .set_named_default(default_act, anm, events);
            controller.play_default();
        }

        Ok(entity)
    }

    pub(super) fn resolve_actor_replacement_texture(
        &self,
        model: &str,
        name: &str,
        straight_alpha: bool,
    ) -> Option<std::sync::Arc<radiance::rendering::TextureDef>> {
        let path = format!("/gamedata/PALActor/{model}/{model}.dff");
        load_pal4_actor_replacement_texture(
            &self.vfs,
            Path::new(&path),
            &self.texture_resolver,
            name,
            straight_alpha,
        )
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

    pub(super) fn atomic_to_clump(clump: &Clump, mut frame_index: usize) -> Mat44 {
        let mut transform = Mat44::new_identity();
        for _ in 0..clump.frames.len() {
            let Some(frame) = clump.frames.get(frame_index) else {
                break;
            };
            // Native local bounds cancel the clump root's world transform.
            if frame.parent < 0 || frame.parent as usize == frame_index {
                break;
            }
            transform = Mat44::multiplied(&frame_transform(frame), &transform);
            frame_index = frame.parent as usize;
        }
        transform
    }

    pub(super) fn load_actor_collision_atomics(
        &self,
        actor: &ComRc<IEntity>,
        model: &str,
    ) -> anyhow::Result<Vec<super::game_context::ActorCollisionAtomic>> {
        use crate::loaders::dff::PAL4_COLLISION_FRAME_TAG;

        fn collect_frames(entity: &ComRc<IEntity>, frames: &mut HashMap<String, ComRc<IEntity>>) {
            for tag in entity.tags() {
                if tag.starts_with(PAL4_COLLISION_FRAME_TAG) {
                    frames.insert(tag, entity.clone());
                }
            }
            for child in entity.children() {
                collect_frames(&child, frames);
            }
        }

        let path = format!("/gamedata/PALActor/{model}/{model}.dff");
        let bytes = self
            .vfs
            .read_to_end(&path)
            .with_context(|| format!("reading {path}"))?;
        let clumps = read_dff(&bytes).with_context(|| format!("parsing {path}"))?;
        let mut frames = HashMap::new();
        collect_frames(actor, &mut frames);
        let mut atomics = Vec::new();
        for (index, clump) in clumps.iter().enumerate() {
            // DFF streaming prepends atomics; attachment appends registry rows in that order.
            for atomic in clump.atomics.iter().rev() {
                let frame = frames
                    .get(&format!(
                        "{PAL4_COLLISION_FRAME_TAG}{index}:{}",
                        atomic.frame
                    ))
                    .context("missing actor collision frame")?;
                let geometry = &clump.geometries[atomic.geometry as usize];
                let target = geometry
                    .morph_targets
                    .first()
                    .context("missing actor collision morph target")?;
                let vertices = target
                    .vertices
                    .as_ref()
                    .context("missing actor collision vertices")?;
                let indices: Vec<_> = geometry
                    .triangles
                    .iter()
                    .flat_map(|t| t.index.map(u32::from))
                    .collect();
                anyhow::ensure!(
                    indices.iter().all(|&i| (i as usize) < vertices.len()),
                    "actor collision triangle references a missing vertex in {path}"
                );
                let mut mesh = RayCaster::new();
                mesh.add_mesh(
                    vertices.iter().map(|v| Vec3::new(v.x, v.y, v.z)).collect(),
                    indices,
                );
                atomics.push(super::game_context::ActorCollisionAtomic::new(
                    mesh,
                    frame.clone(),
                    Vec3::new(
                        target.bounding_sphere_x,
                        target.bounding_sphere_y,
                        target.bounding_sphere_z,
                    ),
                    target.radius,
                ));
            }
        }
        Ok(atomics)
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

    pub(super) fn compute_clump_local_sphere(chunks: &[Clump]) -> Option<(Vec3, f32)> {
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
                    Some(previous) => merge_bounding_spheres(previous, (center, target.radius)),
                });
            }
        }
        sphere
    }

    pub fn load_run_animation(&self, actor_name: &str) -> anyhow::Result<Animation> {
        self.load_run_animation_with_clip(actor_name)
            .map(|(_, animation)| animation)
    }

    pub(super) fn load_run_animation_with_clip(
        &self,
        actor_name: &str,
    ) -> anyhow::Result<(&'static str, Animation)> {
        self.load_animation(actor_name, "C03")
            .map(|clip| ("C03", clip))
            .or_else(|_| {
                self.load_animation(actor_name, "C02")
                    .map(|clip| ("C02", clip))
            })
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
        let (alias, file) = self.load_initial_animation_entry(&folder, actor_name)?;
        let animation = self.load_actor_table_clip(actor_name, &folder, &file)?;
        Ok((alias, animation))
    }

    pub(super) fn load_actor_animation_alias(
        &self,
        actor_name: &str,
        alias: &str,
    ) -> anyhow::Result<Animation> {
        let folder = format!("/gamedata/PALActor/{actor_name}");
        let file = self.load_animation_alias_file(&folder, actor_name, alias)?;
        self.load_actor_table_clip(actor_name, &folder, &file)
    }

    fn load_actor_table_clip(
        &self,
        actor_name: &str,
        folder: &str,
        file: &str,
    ) -> anyhow::Result<Animation> {
        let keyframes = load_anm(&self.vfs, &format!("{folder}/{file}"))?;
        let stem = file.rsplit_once('.').map_or(file, |(stem, _)| stem);
        let events = self.load_amf(actor_name, stem);
        Ok(Animation { keyframes, events })
    }

    fn load_initial_animation_entry(
        &self,
        folder: &str,
        model: &str,
    ) -> anyhow::Result<(String, String)> {
        let table_path = format!("{}/{model}.tab", folder.trim_end_matches('/'));
        let table = self
            .vfs
            .read_to_end(&table_path)
            .with_context(|| format!("opening animation table {table_path}"))?;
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
        Ok((alias.to_owned(), file.to_owned()))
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
        self.read_object_action(&path)
    }

    pub(super) fn load_script_object_action(
        &self,
        folder: &str,
        model: &str,
        alias: &str,
    ) -> anyhow::Result<fileformats::rwbs::anm::AnmAction> {
        let folder = folder.replace('\\', "/");
        let folder = format!("/{}", folder.trim_matches('/'));
        let file = self.load_animation_alias_file(&folder, model, alias)?;
        self.read_object_action(&format!("{folder}/{file}"))
    }

    fn load_animation_alias_file(
        &self,
        folder: &str,
        model: &str,
        alias: &str,
    ) -> anyhow::Result<String> {
        let table_path = format!("{folder}/{model}.tab");
        let table = self
            .vfs
            .read_to_end(&table_path)
            .with_context(|| format!("opening animation table {table_path}"))?;
        let table = String::from_utf8_lossy(&table);
        let file = table
            .lines()
            .filter_map(|line| line.trim().strip_prefix('{'))
            .filter_map(|line| line.split_once('}'))
            .filter_map(|(entry, _)| entry.split_once('$'))
            .find(|(name, _)| name.trim().eq_ignore_ascii_case(alias))
            .map(|(_, file)| file.trim())
            .ok_or_else(|| {
                std::io::Error::new(
                    std::io::ErrorKind::NotFound,
                    format!("animation alias {alias:?} is absent from {table_path}"),
                )
            })?;
        anyhow::ensure!(!file.is_empty(), "empty animation filename in {table_path}");
        Ok(file.to_owned())
    }

    pub(super) fn load_object_start_action(
        &self,
        folder: &str,
        model: &str,
    ) -> anyhow::Result<(String, fileformats::rwbs::anm::AnmAction)> {
        let folder = folder.replace('\\', "/");
        let folder = format!("/{}", folder.trim_matches('/'));
        let (alias, file) = self.load_initial_animation_entry(&folder, model)?;
        Ok((alias, self.read_object_action(&format!("{folder}/{file}"))?))
    }

    fn read_object_action(&self, path: &str) -> anyhow::Result<fileformats::rwbs::anm::AnmAction> {
        let bytes = self.vfs.read_to_end(path)?;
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

    fn field_world_dir(scene_name: &str, block_name: &str) -> String {
        format!("/gamedata/PALWorld/{scene_name}/{block_name}")
    }

    fn load_world_ltmap(&self, base_dir: &str, stem: &str) -> Option<LtMapCfg> {
        let path = format!("{base_dir}/{stem}_ltMap.cfg");
        match self.vfs.read_to_end(&path) {
            Ok(data) => match LtMapCfg::read(&mut Cursor::new(data)) {
                Ok(cfg) => Some(cfg),
                Err(e) => {
                    log::error!("[ltmap] failed to parse {path}: {e}");
                    None
                }
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => {
                log::warn!("[ltmap] failed to read {path}: {e}");
                None
            }
        }
    }

    fn load_world_bsp(
        &self,
        base_dir: &str,
        stem: &str,
        entity_name: String,
        camera_collision: Option<&mut super::camera_collision::CameraCollision>,
        shadow_receivers: bool,
    ) -> anyhow::Result<(ComRc<IScene>, ComRc<IEntity>)> {
        let path = format!("{base_dir}/{stem}.bsp");
        use crate::loaders::dff::BspMaterialMode;
        let bsp_material_mode =
            self.load_world_ltmap(base_dir, stem)
                .map_or(BspMaterialMode::Diffuse, |cfg| {
                    BspMaterialMode::Lightmapped {
                        saturation: cfg.saturation,
                        brightness: cfg.brightness,
                    }
                });
        let scene = CoreScene::create();
        let filters = self.load_world_filters(base_dir);
        scene
            .inner::<CoreScene>()
            .set_user_data(Some(Rc::new(filters)));
        let mut receivers = None;
        let entity = load_bsp_model(
            &self.component_factory,
            &self.vfs,
            &path,
            entity_name,
            &DffLoaderConfig {
                bsp_material_mode: Some(bsp_material_mode),
                ..DffLoaderConfig::new(&self.texture_resolver)
            },
            Some(scene.inner::<CoreScene>()),
            |sector, materials| {
                filters.apply(0, materials);
                if let Some(collision) = camera_collision
                    && let Err(error) = collision.add_bsp(sector)
                {
                    log::warn!("PAL4 camera BSP {base_dir}/{stem}: {error:#}");
                }
                if shadow_receivers && cfg!(any(vulkan, vitagl)) {
                    match super::shadow_projector::ShadowReceiverWorld::from_sector(sector) {
                        Ok(world) => receivers = Some(world),
                        Err(error) => {
                            log::warn!("PAL4 shadow receiver BSP {path}: {error:#}");
                        }
                    }
                }
            },
        )?;
        if let Some(receivers) = receivers {
            scene
                .inner::<CoreScene>()
                .set_user_data(Some(Rc::new(receivers)));
        }
        scene.add_entity(entity.clone());
        Ok((scene, entity))
    }

    fn load_world_filters(&self, base_dir: &str) -> WorldFilters {
        let filter_path = format!("{base_dir}/world.flr");
        match self.vfs.read_to_end(&filter_path) {
            Ok(bytes) => {
                if bytes.len() < 24 {
                    log::warn!(
                        "Short PAL4 world filter file {filter_path}: {} bytes",
                        bytes.len()
                    );
                }
                WorldFilters::read(&bytes)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => WorldFilters::default(),
            Err(e) => {
                log::warn!("Failed to read PAL4 world filters {filter_path}: {e}");
                WorldFilters::default()
            }
        }
    }

    /// Attach all optional `World::load` auxiliary layers (`clip`, `clipNA`,
    /// `sky`, `water`, `trans`) and their sibling `.uva` UV animations under
    /// `base_dir`/`stem`. Returns the sky clump's bounding radius when a valid
    /// `_sky.dff` is present.
    fn attach_world_aux_layers(
        &self,
        scene: &ComRc<IScene>,
        base_dir: &str,
        stem: &str,
        entity_prefix: &str,
        field: bool,
    ) -> Option<f32> {
        let mut sky_radius = None;
        let config = DffLoaderConfig::new(&self.texture_resolver);
        let filters = scene
            .inner::<CoreScene>()
            .user_data::<WorldFilters>()
            .map_or_else(|| self.load_world_filters(base_dir), |filters| *filters);

        for (suffix, filter_slot) in WORLD_AUX_LAYERS.into_iter().zip([2, 3, 5, 4, 1]) {
            if field && cfg!(vita) && suffix == "clip" {
                continue;
            }
            let dff_path = format!("{base_dir}/{stem}_{suffix}.dff");
            let data = match self.vfs.read_to_end(&dff_path) {
                Ok(data) => data,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                Err(error) => {
                    log::warn!("Failed to read PAL4 world layer {dff_path}: {error:#}");
                    continue;
                }
            };
            let mut chunks = match read_dff(&data) {
                Ok(chunks) => chunks,
                Err(error) => {
                    log::warn!("Failed to parse PAL4 world layer {dff_path}: {error:#}");
                    continue;
                }
            };
            for geometry in chunks.iter_mut().flat_map(|clump| &mut clump.geometries) {
                filters.apply(filter_slot, &mut geometry.materials);
            }
            if suffix == "sky" {
                sky_radius = (|| {
                    let [clump] = chunks.as_slice() else {
                        anyhow::bail!("expected a single sky clump");
                    };
                    let radius = sky_clump_radius(clump)?;
                    anyhow::ensure!(
                        (2. * radius).is_finite()
                            && 2. * radius > super::scene::FieldCameraClip::NEAR,
                        "sky far plane is invalid"
                    );
                    Ok(radius)
                })()
                .map_err(|error: anyhow::Error| {
                    log::warn!("Failed to bound PAL4 world sky {dff_path}: {error:#}")
                })
                .ok();
            }
            let name = format!("{entity_prefix}{suffix}");
            let entity = create_pal4_world_layer_from_dff_chunks(
                &self.component_factory,
                &self.vfs,
                Path::new(&dff_path),
                name,
                &config,
                &chunks,
                field,
            );
            scene.add_entity(entity.clone());

            let uva_path = format!("{base_dir}/{stem}_{suffix}.uva");
            match self.vfs.read_to_end(&uva_path) {
                Ok(uva_bytes) => match UvAnimDict::read_from_bytes(&uva_bytes) {
                    Ok(dict) => {
                        log::debug!(
                            "Attached {} UV animation(s) from {uva_path}",
                            dict.animations.len(),
                        );
                        attach_pal4_uv_anim(&entity, &dict);
                    }
                    Err(error) => {
                        log::warn!("Failed to parse {uva_path}: {error}");
                    }
                },
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => {
                    log::warn!("Failed to read {uva_path}: {error:#}");
                }
            }
        }

        sky_radius
    }

    pub(super) fn attach_field_world_aux_layers(
        &self,
        scene: &ComRc<IScene>,
        scene_name: &str,
        block_name: &str,
    ) -> Option<f32> {
        let base_dir = Self::field_world_dir(scene_name, block_name);
        self.attach_world_aux_layers(scene, &base_dir, block_name, "", true)
    }

    pub(super) fn load_scene(
        &self,
        scene_name: &str,
        block_name: &str,
        camera_collision: Option<&mut super::camera_collision::CameraCollision>,
    ) -> anyhow::Result<(ComRc<IScene>, ComRc<IEntity>)> {
        let base_dir = Self::field_world_dir(scene_name, block_name);
        let result = self.load_world_bsp(
            &base_dir,
            block_name,
            FIELD_WORLD_ROOT.to_string(),
            camera_collision,
            true,
        )?;
        let scene = result.0.inner::<CoreScene>();
        super::field_order::install(scene);
        let mut lighting = scene.lighting().clone();
        lighting.ambient = [1.0; 3];
        lighting.fog = self.load_field_fog(&base_dir, block_name);
        scene.set_lighting(lighting);
        println!("Loaded scene: {} {}", scene_name, block_name);
        Ok(result)
    }

    fn load_field_fog(&self, base_dir: &str, block_name: &str) -> Option<Fog> {
        let path = format!("{base_dir}/{block_name}_fog");
        let bytes = match self.vfs.read_to_end(&path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return None,
            Err(error) => {
                log::warn!("Failed to read PAL4 field fog {path}: {error}");
                return None;
            }
        };
        match decode_field_fog(&bytes) {
            Ok(fog) => fog,
            Err(error) => {
                log::warn!("Failed to load PAL4 field fog {path}: {error}");
                None
            }
        }
    }

    /// Load a PAL4 3D combat arena from `/gamedata/PALWorld/CombatWorld/<scene>/`.
    /// Probes case variants of `<scene>.bsp`, applies optional `<scene>_ltMap.cfg`
    /// lightmap modulation and auxiliary layers (`clip`, `clipNA`, `sky`,
    /// `water`, `trans` + sibling `.uva`), and falls back to `m01` when a
    /// requested arena name is absent.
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

        let (scene, _) =
            self.load_world_bsp(&base_dir, &stem, format!("combat_world_{stem}"), None, true)?;
        self.attach_world_aux_layers(&scene, &base_dir, &stem, "combat_", false);

        log::info!("Loaded PAL4 combat arena: {}/{}", base_dir, stem);
        Ok(scene)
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

    pub(super) fn load_npc_pathways(
        &self,
        scene_name: &str,
        block_name: &str,
    ) -> anyhow::Result<fileformats::npc::NpcPathwayFile> {
        let path = format!("/gamedata/scenedata/{scene_name}/{block_name}/pathway.pwy");
        let mut reader = BufReader::new(
            self.vfs
                .open(&path)
                .with_context(|| format!("opening {path}"))?,
        );
        fileformats::npc::NpcPathwayFile::read(&mut reader)
            .with_context(|| format!("parsing {path}"))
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

/// Auxiliary visual mesh layers loaded alongside `<stem>.bsp` by retail
/// `pal4_dump.exe` `World::load` (`0x65fa5e..0x65fb20`, string table
/// `0x951818..0x95188f`). Each layer is optionally paired with a sibling
/// `<stem>_<suffix>.uva` UV-animation dictionary. `_floor.dff` is
/// collision-only (`0x518c6c`) and is intentionally omitted from visible layers.
const WORLD_AUX_LAYERS: [&str; 5] = ["clip", "clipNA", "sky", "water", "trans"];

#[derive(Clone, Copy)]
struct WorldFilters([u32; 6]);

impl Default for WorldFilters {
    fn default() -> Self {
        Self([1; 6])
    }
}

impl WorldFilters {
    fn read(data: &[u8]) -> Self {
        let mut selectors = Self::default().0;
        for (selector, bytes) in selectors.iter_mut().zip(data.chunks(4)) {
            let mut word = selector.to_le_bytes();
            word[..bytes.len()].copy_from_slice(bytes);
            *selector = u32::from_le_bytes(word);
        }
        Self(selectors)
    }

    fn apply(&self, slot: usize, materials: &mut [fileformats::rwbs::material::Material]) {
        let selector = self.0[slot];
        if selector <= 5 {
            for texture in materials
                .iter_mut()
                .filter_map(|material| material.texture.as_mut())
            {
                texture.filter_mode = selector + 1;
            }
        }
    }
}

pub struct Animation {
    pub keyframes: Vec<Vec<AnimKeyFrame>>,
    pub events: Vec<AnimationEvent>,
}

#[cfg(test)]
mod tests {
    #[test]
    fn world_flr_overrides_only_the_base_filter_for_each_layer() {
        use super::WorldFilters;
        use fileformats::rwbs::material::{Material, Texture};

        let bytes = [0u32, 5, 4, 3, 2, 6]
            .into_iter()
            .flat_map(u32::to_le_bytes)
            .collect::<Vec<_>>();
        let filters = WorldFilters::read(&bytes);
        for (slot, expected) in [1, 6, 5, 4, 3, 7].into_iter().enumerate() {
            let texture = Texture {
                filter_mode: 7,
                address_mode_u: 3,
                address_mode_v: 2,
                ..Texture::default()
            };
            let mut materials = [Material {
                texture: Some(texture.clone()),
                lightmap: Some(texture.clone()),
                dual_uv_texture: Some(texture),
                ..Material::default()
            }];
            filters.apply(slot, &mut materials);
            let base = materials[0].texture.as_ref().unwrap();
            assert_eq!(
                (base.filter_mode, base.address_mode_u, base.address_mode_v),
                (expected, 3, 2)
            );
            assert_eq!(materials[0].lightmap.as_ref().unwrap().filter_mode, 7);
            assert_eq!(
                materials[0].dual_uv_texture.as_ref().unwrap().filter_mode,
                7
            );
        }
        assert_eq!(WorldFilters::read(&bytes[..5]).0, [0, 5, 1, 1, 1, 1]);
        assert_eq!(WorldFilters::read(&[]).0, [1; 6]);
    }
    use super::{FogFalloff, WORLD_AUX_LAYERS, decode_field_fog};

    #[test]
    fn field_fog_uses_authored_argb_mode_and_range() {
        let mut bytes = [
            1, 0x13, 5, 0, 0xff, 3, 0, 0, 0, 0, 0x40, 0x60, 0x44, 0, 0, 0x86, 0x45, 0x17, 0xb7,
            0xd1, 0x38,
        ];
        let fog = decode_field_fog(&bytes).unwrap().unwrap();
        assert_eq!(fog.color, [0.0, 5.0 / 255.0, 19.0 / 255.0]);
        assert_eq!(
            fog.falloff,
            FogFalloff::Linear {
                start: 897.0,
                end: 4288.0
            }
        );

        bytes[0] = 0;
        assert!(decode_field_fog(&bytes).unwrap().is_none());
        bytes[0] = 1;
        bytes[5] = 2;
        assert_eq!(
            decode_field_fog(&bytes).unwrap().unwrap().falloff,
            FogFalloff::ExponentialSquared { density: 0.0001 }
        );
        bytes[5] = 1;
        assert_eq!(
            decode_field_fog(&bytes).unwrap().unwrap().falloff,
            FogFalloff::Exponential { density: 0.0001 }
        );
        bytes[5] = 4;
        assert!(decode_field_fog(&bytes).is_err());
        assert!(decode_field_fog(&bytes[..20]).is_err());
    }

    #[test]
    fn world_aux_layers_match_pal4_world_load() {
        assert_eq!(
            WORLD_AUX_LAYERS,
            ["clip", "clipNA", "sky", "water", "trans"]
        );
        assert!(
            !WORLD_AUX_LAYERS.contains(&"floor"),
            "_floor.dff is collision-only and must not be rendered as a visible layer"
        );
    }

    #[cfg(vulkan)]
    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn stock_q01_fog_reaches_posed_field_actor() {
        use super::super::object_blend::tests::eft_fixture_loader_with_factory;
        use radiance::{
            math::Vec3,
            rendering::HeadlessSceneRenderer,
            scene::{CoreScene, ISceneExt},
        };
        use std::path::PathBuf;

        let data = PathBuf::from(std::env::var_os("PAL4_ASSET_ROOT").unwrap()).join("gamedata");
        let vfs = ["PALActor", "Common"].into_iter().fold(
            mini_fs::MiniFs::new(false).mount(
                "/gamedata/PALWorld/Q01",
                mini_fs::LocalFs::new(&data.join("Q01/q01")),
            ),
            |vfs, dir| {
                vfs.mount(
                    &format!("/gamedata/{dir}"),
                    mini_fs::LocalFs::new(&data.join(dir)),
                )
            },
        );
        let mut renderer = HeadlessSceneRenderer::try_new(192, 192).unwrap();
        let loader = eft_fixture_loader_with_factory(vfs, renderer.factory());
        let clear = [1., 0., 1., 1.];
        for (block, start, end, rgb) in [
            ("Q01", 2025., 34229., [255, 255, 255]),
            ("Q01Y", 897., 4288., [0, 5, 19]),
        ] {
            let (scene, world) = loader.load_scene("Q01", block, None).unwrap();
            let core = scene.inner::<CoreScene>();
            let lighting = core.lighting().clone();
            let fog = lighting.fog.as_ref().unwrap();
            assert_eq!(fog.falloff, FogFalloff::Linear { start, end });
            assert_eq!(fog.color, rgb.map(|channel| f32::from(channel) / 255.));
            core.remove_entity(&world);
            scene.add_entity(loader.load_actor("Tianhe", "101", Some("C01")).unwrap());
            scene.load();
            scene.update(0.125);
            for distance in [500., 3000., 5000.] {
                {
                    let mut camera = scene.camera_mut();
                    camera.set_aspect(1.);
                    camera.set_orthographic(150.);
                    camera.set_clip_planes(1., 10000.);
                    camera
                        .transform_mut()
                        .set_position(&Vec3::new(0., 45., distance))
                        .look_at(&Vec3::new(0., 45., 0.));
                }
                core.set_lighting(lighting.clone());
                let fogged = renderer.render_scene_rgba(&scene, clear);
                let mut clear_lighting = lighting.clone();
                clear_lighting.fog = None;
                core.set_lighting(clear_lighting);
                let unfogged = renderer.render_scene_rgba(&scene, clear);
                let mut visible = 0;
                let mut changed = 0;
                let mut fog_color = 0;
                for (bare, fog) in unfogged.chunks_exact(4).zip(fogged.chunks_exact(4)) {
                    if bare == [255, 0, 255, 255] {
                        assert_eq!(bare, fog);
                        continue;
                    }
                    visible += 1;
                    changed += usize::from(bare != fog);
                    fog_color += usize::from(fog[..3] == rgb);
                }
                assert!(visible > 1000, "{block} omitted the posed actor");
                if distance < start {
                    assert_eq!(changed, 0);
                } else {
                    assert!(changed > visible / 2);
                }
                if distance > end {
                    assert!(fog_color > visible / 2, "{block} did not reach full fog");
                }
                println!(
                    "{block} at {distance}: {visible} actor, {changed} changed, {fog_color} at fog RGB"
                );
            }
        }
    }

    #[cfg(vulkan)]
    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn stock_field_world_layers_keep_prelight_and_uv_animation() {
        use super::super::object_blend::tests::eft_fixture_loader;
        use crate::programs::PAL4_PROP_PRELIT_PROGRAM;
        use radiance::{
            comdef::{IEntityExt, IStaticMeshComponent, IUvAnimationComponent},
            components::mesh::static_mesh::StaticMeshComponent,
            rendering::VertexComponents,
            scene::{CoreScene, ISceneExt},
        };

        let loader = eft_fixture_loader(packfs::init_virtual_fs(
            std::env::var("PAL4_ASSET_ROOT").unwrap(),
            None,
        ));
        let scene = CoreScene::create();
        loader.attach_field_world_aux_layers(&scene, "Q04", "CN03");
        let mut entities = scene
            .root_entities()
            .into_iter()
            .filter(|entity| entity.name() == "clipNA")
            .collect::<Vec<_>>();
        let mut authored_colors = false;
        while let Some(entity) = entities.pop() {
            entities.extend(entity.children());
            let Some(mesh) = entity.get_component(IStaticMeshComponent::uuid()) else {
                continue;
            };
            for geometry in mesh.inner::<StaticMeshComponent>().get_geometries().iter() {
                if geometry.material.program() != &PAL4_PROP_PRELIT_PROGRAM {
                    continue;
                }
                let vertices = &geometry.vertices;
                let offset = vertices
                    .layout()
                    .get_offset(VertexComponents::DIFFUSE_ARGB)
                    .unwrap();
                authored_colors |= vertices
                    .data()
                    .chunks_exact(vertices.layout().size())
                    .any(|v| v[offset..offset + 4] != [255; 4]);
            }
        }
        assert!(authored_colors, "CN03 clipNA lost its authored prelight");

        let scene = CoreScene::create();
        loader.attach_field_world_aux_layers(&scene, "M01", "2");
        let layer = scene
            .root_entities()
            .into_iter()
            .find(|entity| entity.name() == "clipNA")
            .unwrap();
        assert!(layer.get_component(IUvAnimationComponent::uuid()).is_some());
        let mut entities = vec![layer];
        let mut cloud = false;
        while let Some(entity) = entities.pop() {
            entities.extend(entity.children());
            if let Some(component) = entity.get_component(IStaticMeshComponent::uuid()) {
                for geometry in component
                    .inner::<StaticMeshComponent>()
                    .get_geometries()
                    .iter()
                {
                    for texture in geometry.material.textures() {
                        if texture.name().eq_ignore_ascii_case("yun02") {
                            assert!(texture.base_level_only());
                            cloud = true;
                        }
                    }
                }
            }
        }
        assert!(cloud, "M01/2 clipNA did not bind its animated cloud DDS");
    }

    #[cfg(vulkan)]
    #[test]
    #[ignore = "requires retail PAL4 assets; set PAL4_ASSET_ROOT"]
    fn stock_pal4_uv_plugin_binds_m01_clouds() {
        use super::super::object_blend::tests::eft_fixture_loader;
        use radiance::{
            comdef::{IEntityExt, IStaticMeshComponent, IUvAnimationComponent},
            components::mesh::static_mesh::StaticMeshComponent,
            scene::{CoreScene, ISceneExt},
        };

        let vfs = packfs::init_virtual_fs(std::env::var("PAL4_ASSET_ROOT").unwrap(), None);
        let loader = eft_fixture_loader(vfs);
        let scene = CoreScene::create();
        loader.attach_field_world_aux_layers(&scene, "M01", "2");
        let layer = scene
            .root_entities()
            .into_iter()
            .find(|entity| entity.name() == "clipNA")
            .unwrap();
        assert!(layer.get_component(IUvAnimationComponent::uuid()).is_some());
        let mut entities = vec![layer];
        let mut bound = false;
        while let Some(entity) = entities.pop() {
            entities.extend(entity.children());
            if let Some(mesh) = entity.get_component(IStaticMeshComponent::uuid()) {
                bound |= mesh
                    .inner::<StaticMeshComponent>()
                    .get_geometries()
                    .iter()
                    .any(|g| g.material.uv_animation_binding() == Some("StdMat[ 5 ]-[ 2 ]"));
            }
        }
        assert!(bound, "missing the authored cloud UV binding");
    }

    #[test]
    #[cfg(vulkan)]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn stock_title_and_combat_aux_layers_preserve_dds_and_uv_animation() {
        use super::super::object_blend::tests::eft_fixture_loader;
        use radiance::{
            comdef::{IEntityExt, IStaticMeshComponent, IUvAnimationComponent},
            components::mesh::static_mesh::StaticMeshComponent,
            scene::ISceneExt,
        };

        let loader = eft_fixture_loader(packfs::init_virtual_fs(
            std::env::var("PAL4_ASSET_ROOT").unwrap(),
            None,
        ));
        for (scene, layer_name, texture_name) in [
            (loader.load_zjm_world().unwrap(), "zjm_water", "yun02"),
            (
                loader.load_combat_scene("M02A").unwrap(),
                "combat_water",
                "yun02",
            ),
        ] {
            let layer = scene
                .root_entities()
                .into_iter()
                .find(|entity| entity.name() == layer_name)
                .unwrap();
            assert!(layer.get_component(IUvAnimationComponent::uuid()).is_some());
            let mut entities = vec![layer];
            let mut found = false;
            while let Some(entity) = entities.pop() {
                entities.extend(entity.children());
                if let Some(mesh) = entity.get_component(IStaticMeshComponent::uuid()) {
                    for geometry in mesh.inner::<StaticMeshComponent>().get_geometries().iter() {
                        assert_ne!(
                            geometry.material.program(),
                            &crate::programs::PAL4_PROP_PRELIT_PROGRAM
                        );
                        for texture in geometry.material.textures() {
                            if texture.name().eq_ignore_ascii_case(texture_name) {
                                assert!(texture.base_level_only(), "{layer_name}");
                                found = true;
                            }
                        }
                    }
                }
            }
            assert!(found, "{layer_name} did not bind {texture_name}");
        }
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
