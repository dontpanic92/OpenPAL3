//! `IPreviewerHub` Rust implementation.
//!
//! Routes a vfs path to the appropriate previewer based on file extension /
//! contents and returns the matching foreign handle. The hub owns no
//! per-file state — handles do — so opening many files in parallel is fine.

use std::cell::RefCell;
use std::io::BufReader;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use common::store_ext::StoreExt2;
use crosscom::ComRc;
use editor_core::{
    pal3::{Pal3Model, Pal3ModelFormat},
    preview::{self, ModelFormat, PreviewKind, PreviewPolicy},
};
use fileformats::{binrw::BinRead, nod::NodFile};
use mini_fs::{MiniFs, StoreExt};
use radiance::audio::AudioEngine;
use radiance::comdef::{IEntity, ISceneManager};
use radiance::rendering::ComponentFactory;
use radiance::video::Codec as VideoCodec;
use radiance_scripting::services::{ImguiTextureCache, render_target::RenderTargetRegistrar};
use shared::GameType;
use shared::openpal3::loaders::{
    nav_loader::nav_load_from_file, sce_loader::sce_load_from_file, scn_loader::scn_load_from_file,
    tli::TliDict,
};

use crate::comdef::editor_services::{
    IAudioHandle, IImageHandle, IModelHandle, IPreviewerHub, IPreviewerHubImpl, IResourceManager,
    ISceneHandle,
};
use crate::comdef::services::{IUiLayoutHandle, IVideoHandle};
use crate::directors::DevToolsAssetLoader;
use crate::services::handles::{
    AudioHandle, ImageHandle, ModelHandle, UiLayoutHandle, VideoHandle,
};
use crate::services::resource_manager::ResourceManager;
use crate::services::scene_handle::SceneHandle;

// PreviewKind enum (mirrors the comment in yaobow_editor_services.idl).
// Keep ordinals aligned with `ContentKind` in
// `yaobow_editor/scripts/editor_consts.p7::ContentKind`.
const KIND_UNSUPPORTED: i32 = 0;
const KIND_TEXT: i32 = 1;
const KIND_IMAGE: i32 = 2;
const KIND_AUDIO: i32 = 3;
const KIND_VIDEO: i32 = 4;
const KIND_MODEL: i32 = 5;
const KIND_STRUCTURED: i32 = 6;
// Ordinal 7 is reserved for `Scene` in the script-side enum (it's
// never returned by classification — scenes go through
// `open_scene` ahead of classify in `open_content_tab`).
const KIND_UI_LAYOUT: i32 = 8;

pub struct PreviewerHub {
    vfs: Rc<MiniFs>,
    asset_loader: DevToolsAssetLoader,
    game_type: GameType,
    factory: Rc<dyn ComponentFactory>,
    audio_engine: Rc<dyn AudioEngine>,
    // Held to keep the scene manager rooted alongside the hub; the hub
    // delegates scene reads through the resources handle rather than touching
    // this field directly.
    #[allow(dead_code)]
    scene_manager: ComRc<ISceneManager>,
    input: Rc<RefCell<dyn radiance::input::InputEngine>>,
    cache: Rc<RefCell<ImguiTextureCache>>,
    targets: RenderTargetRegistrar,
    preview_registry: Rc<crate::services::preview_registry::PreviewRegistry>,
    resources: RefCell<Option<ComRc<IResourceManager>>>,
    last_string: RefCell<String>,
}

ComObject_PreviewerHub!(super::PreviewerHub);

impl PreviewerHub {
    pub fn create(
        vfs: Rc<MiniFs>,
        asset_loader: DevToolsAssetLoader,
        game_type: GameType,
        factory: Rc<dyn ComponentFactory>,
        audio_engine: Rc<dyn AudioEngine>,
        scene_manager: ComRc<ISceneManager>,
        input: Rc<RefCell<dyn radiance::input::InputEngine>>,
        cache: Rc<RefCell<ImguiTextureCache>>,
        preview_registry: Rc<crate::services::preview_registry::PreviewRegistry>,
    ) -> ComRc<IPreviewerHub> {
        let targets = RenderTargetRegistrar::new(&cache.borrow());
        ComRc::from_object(Self {
            vfs,
            asset_loader,
            game_type,
            factory,
            audio_engine,
            scene_manager,
            input,
            cache,
            targets,
            preview_registry,
            resources: RefCell::new(None),
            last_string: RefCell::new(String::new()),
        })
    }

    fn set_last(&self, s: String) -> &str {
        // Strip interior NUL bytes: binary blobs decoded as text (e.g. PAL
        // `.cfg` files) can contain `\0`, which would make the codegen
        // `CString::new` on the COM boundary fail with `NulError` and panic.
        let s = if s.contains('\0') {
            s.replace('\0', "")
        } else {
            s
        };
        *self.last_string.borrow_mut() = s;
        // SAFETY: see ConfigService::get_asset_path — single-threaded
        // script/UI path; codegen copies the &str into a CString immediately.
        unsafe { (*self.last_string.as_ptr()).as_str() }
    }

    fn preview_kind(&self, path: &str) -> PreviewKind {
        preview::classify(self.game_type, path, PreviewPolicy::Legacy)
    }
}

fn extension(path: &str) -> Option<String> {
    Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_lowercase())
}

/// Peek the first ~512 bytes of an .xml file and return KIND_UI_LAYOUT
/// when the root element is `<GUILayout>`. Returns KIND_UNSUPPORTED
/// otherwise. Cheap: the open + small read costs <1ms on local disk
/// and is only triggered on the explicit click that opens the file.
fn classify_xml(vfs: &mini_fs::MiniFs, path: &str) -> i32 {
    use std::io::Read;
    let mut file = match vfs.open(path) {
        Ok(f) => f,
        Err(e) => {
            log::info!(
                "classify_xml: vfs.open({}) failed: {} — treating as Unsupported",
                path,
                e
            );
            return KIND_UNSUPPORTED;
        }
    };
    let mut buf = [0u8; 512];
    let n = file.read(&mut buf).unwrap_or(0);
    let is_layout = shared::loaders::cegui::layout::looks_like_gui_layout(&buf[..n]);
    log::info!(
        "classify_xml({}): read {} bytes, is_gui_layout={}",
        path,
        n,
        is_layout
    );
    if is_layout {
        KIND_UI_LAYOUT
    } else {
        KIND_UNSUPPORTED
    }
}

fn jsonify<T: ?Sized + serde::Serialize>(t: &T) -> String {
    serde_json::to_string_pretty(t).unwrap_or_else(|_| "Cannot serialize into Json".to_string())
}

impl IPreviewerHubImpl for PreviewerHub {
    fn classify(&self, vfs_path: &str) -> i32 {
        match self.preview_kind(vfs_path) {
            PreviewKind::Text => KIND_TEXT,
            PreviewKind::Texture(_) => KIND_IMAGE,
            PreviewKind::Audio(_) => KIND_AUDIO,
            PreviewKind::Video => KIND_VIDEO,
            PreviewKind::Model(_) => KIND_MODEL,
            PreviewKind::Structured => KIND_STRUCTURED,
            _ if extension(vfs_path).as_deref() == Some("xml") => classify_xml(&self.vfs, vfs_path),
            _ => KIND_UNSUPPORTED,
        }
    }

    fn open_text(&self, vfs_path: &str) -> &str {
        let text = preview::read_legacy_text(&self.vfs, vfs_path)
            .unwrap_or_else(|error| format!("Cannot open this file: {error:#}"));
        self.set_last(text)
    }

    fn dump_structured(&self, vfs_path: &str) -> &str {
        let path = PathBuf::from(vfs_path);
        let text = match extension(vfs_path).as_deref() {
            Some("scn") => jsonify(&scn_load_from_file(
                &self.vfs,
                &path,
                if self.game_type.is_pal3_family() {
                    self.game_type
                } else {
                    GameType::PAL3
                },
            )),
            Some("nav") => jsonify(&nav_load_from_file(&self.vfs, &path)),
            Some("sce") => jsonify(&sce_load_from_file(&self.vfs, &path)),
            Some("anm") => match preview::read_anm_tracks(&self.vfs, vfs_path) {
                Ok(anm) => jsonify(&anm.unwrap_or_default()),
                Err(e) => e.to_string(),
            },
            Some("nod") => match self.vfs.open(&path) {
                Ok(file) => match NodFile::read(&mut BufReader::new(file)) {
                    Ok(nod) => jsonify(&nod),
                    Err(e) => e.to_string(),
                },
                Err(e) => e.to_string(),
            },
            Some("tli") => match self.vfs.read_to_end(&path) {
                Ok(bytes) => jsonify(&TliDict::parse(&bytes)),
                Err(e) => e.to_string(),
            },
            _ => "Unsupported".to_string(),
        };
        self.set_last(text)
    }

    fn open_image(&self, vfs_path: &str) -> Option<ComRc<IImageHandle>> {
        let PreviewKind::Texture(format) = self.preview_kind(vfs_path) else {
            return None;
        };
        let rgba = preview::decode_texture_with_policy(
            &self.vfs,
            self.game_type,
            vfs_path,
            format,
            PreviewPolicy::Legacy,
        )
        .map_err(|error| log::warn!("Texture preview failed for {vfs_path}: {error:#}"))
        .ok()?;
        let (width, height) = rgba.dimensions();
        ImageHandle::create(self.cache.clone(), rgba.as_raw(), width, height)
    }

    fn open_audio(&self, vfs_path: &str) -> Option<ComRc<IAudioHandle>> {
        let PreviewKind::Audio(codec) = self.preview_kind(vfs_path) else {
            return None;
        };
        let data = preview::read_audio_bytes(&self.vfs, vfs_path)
            .map_err(|error| log::warn!("Audio preview failed for {vfs_path}: {error:#}"))
            .ok()?;
        let mut source = self.audio_engine.create_source();
        source.set_data(data, codec);
        Some(AudioHandle::create(source))
    }

    fn open_video(&self, vfs_path: &str) -> Option<ComRc<IVideoHandle>> {
        let path = PathBuf::from(vfs_path);
        if !matches!(self.preview_kind(vfs_path), PreviewKind::Video) {
            return None;
        }

        let reader = Box::new(BufReader::new(self.vfs.open(&path).ok()?));
        let mut player = self.factory.create_video_player();
        let size = player.play(
            self.factory.clone(),
            self.audio_engine.clone(),
            reader,
            VideoCodec::Bik,
            true,
        )?;
        Some(VideoHandle::create(
            self.cache.clone(),
            player,
            size.0,
            size.1,
        ))
    }

    fn open_model(&self, vfs_path: &str) -> Option<ComRc<IModelHandle>> {
        let PreviewKind::Model(format) = self.preview_kind(vfs_path) else {
            return None;
        };
        let (text, entity, glb_exporter) = match format {
            ModelFormat::Pal3(format) => {
                let (text, entity) =
                    load_pal3_model(&self.vfs, vfs_path, &self.asset_loader, format)
                        .map_err(|error| {
                            log::warn!("Model preview failed for {vfs_path}: {error:#}")
                        })
                        .ok()?;
                let path = vfs_path.to_owned();
                let vfs = self.vfs.clone();
                let exporter: Box<dyn Fn() -> anyhow::Result<Vec<u8>>> =
                    Box::new(move || format.export(&vfs, &path));
                (text, entity, Some(exporter))
            }
            ModelFormat::Dff | ModelFormat::Anm => {
                let (text, entity) = load_dff(
                    &self.vfs,
                    vfs_path,
                    &self.asset_loader,
                    self.game_type,
                    format,
                )?;
                (text, entity, None)
            }
            ModelFormat::Bsp => {
                let (text, entity) =
                    load_bsp(&self.vfs, vfs_path, &self.asset_loader, self.game_type)?;
                (text, entity, None)
            }
        };
        Some(ModelHandle::create(
            text,
            entity,
            self.factory.clone(),
            self.targets.clone(),
            self.preview_registry.clone(),
            glb_exporter,
        ))
    }

    fn open_scene(&self, vfs_path: &str) -> Option<ComRc<ISceneHandle>> {
        // PAL4 only in v1: the underlying `Pal4Scene::load` is the
        // single scene-loading path the editor calls; other games keep
        // their existing per-file previewers untouched.
        let pal4 = self.asset_loader.pal4()?;
        SceneHandle::try_create_pal4(
            vfs_path,
            &pal4,
            self.input.clone(),
            self.factory.clone(),
            self.targets.clone(),
            self.preview_registry.clone(),
        )
    }

    fn open_ui_layout(&self, vfs_path: &str) -> Option<ComRc<IUiLayoutHandle>> {
        log::info!("open_ui_layout({}): begin", vfs_path);
        // Only accept files our classifier flagged as <GUILayout>.
        // Saves the parser the bother of failing on, say, an unrelated
        // .scheme XML the user may right-click.
        let kind = self.classify(vfs_path);
        if kind != KIND_UI_LAYOUT {
            log::info!(
                "open_ui_layout({}): classify returned {} (not KIND_UI_LAYOUT={}), aborting",
                vfs_path,
                kind,
                KIND_UI_LAYOUT
            );
            return None;
        }
        let h = UiLayoutHandle::try_create(&self.vfs, vfs_path, self.cache.clone());
        log::info!(
            "open_ui_layout({}): result={}",
            vfs_path,
            if h.is_some() { "ok" } else { "None" }
        );
        h
    }

    fn resources(&self) -> ComRc<IResourceManager> {
        if let Some(r) = self.resources.borrow().as_ref() {
            return r.clone();
        }
        let r = ResourceManager::create(self.vfs.clone());
        *self.resources.borrow_mut() = Some(r.clone());
        r
    }
}

fn load_pal3_model(
    vfs: &MiniFs,
    path: &str,
    asset_loader: &DevToolsAssetLoader,
    format: Pal3ModelFormat,
) -> anyhow::Result<(String, ComRc<IEntity>)> {
    use anyhow::Context as _;
    use radiance::scene::CoreEntity;
    use shared::openpal3::{
        comdef::IRoleController,
        loaders::pol::create_entity_from_pol_file,
        scene::{
            RoleAnimationRepeatMode, RoleController, create_animated_mesh_from_mv3_file,
            create_entity_from_cvd_file,
        },
    };

    let model = format.load(vfs, path)?;
    let path = Path::new(path);
    let factory = asset_loader.component_factory();
    let name = "preview".to_owned();
    Ok(match &model {
        Pal3Model::Mv3(file) => {
            let entity = CoreEntity::create(name, true);
            let anim =
                create_animated_mesh_from_mv3_file(entity.clone(), &factory, vfs, path, file)?;
            let asset_mgr = asset_loader
                .pal3()
                .context("missing PAL3 preview asset manager")?
                .clone();
            // Register the selected clip as idle so entity loading cannot replace it
            // with a stock role's idle animation.
            let controller = RoleController::new_from_idle_animation(
                entity.clone(),
                asset_mgr,
                "__preview__",
                "preview",
                anim.clone(),
            );
            entity.add_component(IRoleController::uuid(), ComRc::from_object(controller));
            if let Some(controller) = RoleController::get_role_controller(entity.clone()) {
                let controller = controller.inner::<RoleController>();
                controller.play_anim_mesh(
                    "preview".to_owned(),
                    anim,
                    RoleAnimationRepeatMode::Loop,
                );
                controller.set_active(true);
            }
            (jsonify(file), entity)
        }
        Pal3Model::Cvd(file) => (
            jsonify(file),
            create_entity_from_cvd_file(factory, vfs, path, name, file),
        ),
        Pal3Model::Pol(file) => (
            jsonify(file),
            create_entity_from_pol_file(&factory, vfs, path, name, file),
        ),
    })
}

fn load_dff(
    vfs: &MiniFs,
    path: &str,
    asset_loader: &DevToolsAssetLoader,
    game_type: GameType,
    format: ModelFormat,
) -> Option<(String, ComRc<IEntity>)> {
    use radiance::comdef::{IArmatureComponent, IComponent};
    use shared::loaders::{
        Pal4TextureResolver,
        dff::{DffLoaderConfig, create_entity_from_dff_chunks_ref},
    };
    use shared::openpal4::{
        actor::{
            IPal4ActorAnimationControllerExt, Pal4ActorAnimationConfig,
            Pal4ActorAnimationController,
        },
        comdef::IPal4ActorAnimationController,
    };

    let config = DffLoaderConfig::new(&Pal4TextureResolver);
    let factory = asset_loader.component_factory();
    let read_chunks = |path| {
        preview::read_preview_dff(vfs, path)
            .map_err(|error| log::warn!("DFF preview failed for {path}: {error:#}"))
            .ok()
    };
    if matches!(format, ModelFormat::Dff) {
        let chunks = read_chunks(path)?;
        let entity = create_entity_from_dff_chunks_ref(
            &factory,
            vfs,
            Path::new(path),
            "preview".to_owned(),
            true,
            &config,
            &chunks,
        );
        return Some((jsonify(&chunks), entity));
    }
    if game_type != GameType::PAL4 {
        return None;
    }

    let tracks = preview::read_anm_tracks(vfs, path)
        .map_err(|error| log::warn!("ANM preview failed for {path}: {error:#}"))
        .ok()?
        .unwrap_or_default();
    let folder = Path::new(path).parent()?;
    let actor_name = folder.file_name()?.to_str()?;
    let dff_path = folder.join(format!("{actor_name}.dff"));
    let chunks = read_chunks(dff_path.to_str()?)?;
    let entity = create_entity_from_dff_chunks_ref(
        &factory,
        vfs,
        &dff_path,
        "preview".to_owned(),
        true,
        &config,
        &chunks,
    );
    let armature = entity
        .get_component(IArmatureComponent::uuid())?
        .query_interface::<IArmatureComponent>()?;
    let controller =
        Pal4ActorAnimationController::create(actor_name.to_owned(), asset_loader.pal4()?, armature);
    entity.add_component(
        IPal4ActorAnimationController::uuid(),
        controller.query_interface::<IComponent>()?,
    );
    let text = jsonify(&tracks);
    controller.play_animation(tracks, vec![], Pal4ActorAnimationConfig::Looping);
    Some((text, entity))
}

fn load_bsp(
    vfs: &MiniFs,
    path: &str,
    asset_loader: &DevToolsAssetLoader,
    game_type: GameType,
) -> Option<(String, ComRc<IEntity>)> {
    use radiance::scene::CoreEntity;
    use shared::loaders::bsp::create_entity_from_bsp_world_data;
    let worlds = preview::read_bsp(vfs, path)
        .map_err(|error| log::warn!("BSP preview failed for {path}: {error:#}"))
        .ok()?;
    let entity = CoreEntity::create("preview".to_owned(), true);
    let config = game_type.dff_loader_config()?;
    if let Some(world) = worlds.first() {
        create_entity_from_bsp_world_data(
            &asset_loader.component_factory(),
            vfs,
            Path::new(path),
            entity.clone(),
            config,
            world,
        );
    }
    Some((jsonify(&worlds), entity))
}
