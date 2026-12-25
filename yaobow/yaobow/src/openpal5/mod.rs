//! PAL5 story runtime (game-specific Rust, hosted in `yaobow_lib`).
//!
//! The low-level PAL5 asset/scene loaders live in `shared::openpal5`;
//! this module adds the *story runtime*: the Lua command handlers
//! ([`context`]), the Lua bridge ([`commands`]), and the per-frame
//! director ([`director`]) that runs the game scripts.

#[cfg(feature = "agent")]
pub mod agent;
mod audio;
pub mod commands;
pub mod context;
pub mod dialogs;
pub mod director;
mod effect_camera;
mod flash;
mod lua51;
mod model_effects;
mod profile;
mod script_timers;
pub mod service;
mod start_menu;
mod transition;
pub mod ui;
mod world;

pub use director::Pal5StoryDirector;
pub use service::Pal5Service;

use std::{cell::RefCell, rc::Rc};

use common::store_ext::StoreExt2;
use crosscom::ComRc;
use mini_fs::MiniFs;
use packfs::init_virtual_fs;
use radiance::audio::AudioMemorySource;
use radiance::comdef::{IApplication, IApplicationExt, IDirector};
use radiance::radiance::UiManager;
use radiance::scene::CoreScene;
use radiance_scripting::services::ImguiTextureCache;

use shared::GameType;
#[cfg(feature = "agent")]
use shared::agent_common::AgentBridge;
use shared::openpal5::asset_loader::AssetLoader;
use shared::openpal5::script::ScriptIndex;

use context::Pal5ScriptContext;

fn read_ui_font(vfs: &MiniFs, game: GameType) -> std::io::Result<Vec<u8>> {
    let path = if game == GameType::PAL5Q {
        "/Config/Data/DFGB_K5_M.ttf"
    } else {
        "/Config/Data/DFPGBTL5.TTF"
    };
    vfs.read_to_end(path)
}

fn register_ui_font(ui: &UiManager, vfs: &MiniFs, game: GameType) {
    match read_ui_font(vfs, game) {
        #[cfg(not(any(vita, target_os = "ios")))]
        Ok(font) if game == GameType::PAL5Q => {
            // ImGui's full Chinese range skips Bopomofo, used by the Prequel credits.
            const RANGES: &[u32] = &[
                0x20, 0xff, 0x2000, 0x206f, 0x3000, 0x312f, 0x31f0, 0x31ff, 0x4e00, 0x9faf, 0xff00,
                0xffef, 0xfffd, 0xfffd, 0,
            ];
            ui.imgui_context()
                .add_native_game_font_with_ranges(&font, 25.0, RANGES);
        }
        Ok(font) => ui.add_native_game_font(&font, 25.0),
        Err(error) => log::warn!("PAL5: native UI font unavailable: {error}"),
    }
}

/// Build the PAL5 story director for `game` (PAL5 / PAL5Q) from
/// `asset_path`. Mirrors `Swd5Service::create_director`: it pulls the
/// engine handles off the live application, builds the per-launch vfs +
/// asset loader + script index, pushes an empty initial scene so the
/// first VM tick sees a valid scene-manager state, and returns the
/// ready `IDirector`.
///
/// When `agent_bridge` is `Some` (`--pal5 --agent-port`), the director
/// is plumbed with the bridge (so pause/step + fast-forward take
/// effect) and the context reads the bridge's synthetic-input overlay
/// so `/v1/input/*` reaches the Lua VM.
///
/// Returns `None` when the scriptlist can't be read (e.g. missing PAL5
/// assets at `asset_path`) so the caller can surface a clear error.
pub(super) const PREQUEL_TITLE_FADE_WAIT: f32 = 2.0;
type TitleTextureCache = Rc<RefCell<ImguiTextureCache>>;

pub fn create_story_director(
    app: ComRc<IApplication>,
    asset_path: &str,
    game: GameType,
    #[cfg(feature = "agent")] agent_bridge: Option<Rc<AgentBridge>>,
) -> Option<ComRc<IDirector>> {
    create_story_director_with_slot(
        app,
        asset_path,
        game,
        #[cfg(feature = "agent")]
        agent_bridge,
        None,
        None,
        None,
        false,
        None,
    )
}

pub fn create_story_director_with_music(
    app: ComRc<IApplication>,
    asset_path: &str,
    game: GameType,
    music: Box<dyn AudioMemorySource>,
    #[cfg(feature = "agent")] agent_bridge: Option<Rc<AgentBridge>>,
) -> Option<ComRc<IDirector>> {
    create_story_director_with_slot(
        app,
        asset_path,
        game,
        #[cfg(feature = "agent")]
        agent_bridge,
        None,
        Some(music),
        None,
        false,
        None,
    )
}

pub fn create_story_director_from_slot(
    app: ComRc<IApplication>,
    asset_path: &str,
    game: GameType,
    slot: i32,
    #[cfg(feature = "agent")] agent_bridge: Option<Rc<AgentBridge>>,
) -> Option<ComRc<IDirector>> {
    create_story_director_with_slot(
        app,
        asset_path,
        game,
        #[cfg(feature = "agent")]
        agent_bridge,
        Some(slot),
        None,
        None,
        false,
        None,
    )
}

fn create_story_director_with_slot(
    app: ComRc<IApplication>,
    asset_path: &str,
    game: GameType,
    #[cfg(feature = "agent")] agent_bridge: Option<Rc<AgentBridge>>,
    load_slot: Option<i32>,
    music: Option<Box<dyn AudioMemorySource>>,
    entry_script: Option<u32>,
    title_fade_complete: bool,
    title_texture_cache: Option<TitleTextureCache>,
) -> Option<ComRc<IDirector>> {
    let engine_rc = app.engine();
    let engine = engine_rc.borrow();
    let component_factory = engine.rendering_component_factory();
    let rendering_engine = engine.rendering_engine();
    let audio_engine = engine.audio_engine();
    let scene_manager = engine.scene_manager().clone();
    let ui = engine.ui_manager();
    drop(engine);

    // Synthetic-input overlay when the agent server is enabled,
    // otherwise the real engine input. `Rc<RefCell<SyntheticInputBridge>>`
    // coerces to `Rc<RefCell<dyn InputEngine>>` at the binding site.
    #[cfg(feature = "agent")]
    let input_engine: Rc<std::cell::RefCell<dyn radiance::input::InputEngine>> =
        match agent_bridge.as_ref() {
            Some(bridge) => bridge.input_bridge.clone(),
            None => app.engine().borrow().input_engine(),
        };
    #[cfg(not(feature = "agent"))]
    let input_engine = app.engine().borrow().input_engine();

    let vfs = Rc::new(init_virtual_fs(asset_path, game.pkg_key()));
    register_ui_font(&ui, &vfs, game);
    let script_index = match ScriptIndex::load(&vfs) {
        Ok(idx) => Rc::new(idx),
        Err(e) => {
            log::error!(
                "PAL5: failed to read scriptlist.ini from {}: {}",
                asset_path,
                e
            );
            return None;
        }
    };
    let asset_loader = AssetLoader::new(component_factory.clone(), vfs, game, asset_path);

    // Empty initial scene so the VM's first tick has a valid scene
    // manager (scripts push the real scene via BeginScene/ChangeMap).
    scene_manager.push_scene(CoreScene::create());

    let mut context = Pal5ScriptContext::new(
        game,
        profile::game_cycle(game, asset_path),
        asset_loader,
        script_index,
        scene_manager.clone(),
        component_factory,
        rendering_engine,
        audio_engine,
        input_engine.clone(),
        ui.clone(),
    );
    if title_fade_complete {
        context.complete_opening_title_fade();
    }

    match Pal5StoryDirector::with_agent_bridge(
        context,
        #[cfg(feature = "agent")]
        agent_bridge,
        input_engine,
        scene_manager,
        ui,
        entry_script,
    ) {
        Ok(mut director) => {
            if let Some(music) = music {
                director.context().borrow_mut().replace_bgm(music);
            }
            if let Some(slot) = load_slot {
                if let Err(error) = director.context().borrow_mut().load_from_slot(slot) {
                    log::error!("PAL5: failed to load start-menu slot {slot}: {error}");
                    return None;
                }
            }
            if game == GameType::PAL5Q {
                let asset_path = asset_path.to_owned();
                director.set_harbor_return(move |water_time| {
                    ComRc::<IDirector>::from_object(
                        start_menu::Pal5StartMenuDirector::return_to_harbor(
                            app.clone(),
                            &asset_path,
                            title_texture_cache.clone(),
                            water_time,
                        ),
                    )
                });
            }
            Some(ComRc::<IDirector>::from_object(director))
        }
        Err(e) => {
            log::error!("PAL5: failed to build story director: {}", e);
            None
        }
    }
}
