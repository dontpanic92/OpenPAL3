use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};

use crosscom::ComRc;
use mini_fs::{LocalFs, MiniFs, ZipFs};
use radiance::comdef::{IApplication, IApplicationExt, IDirector};
use radiance_scripting::comdef::services::{IAppServiceImpl, IHostContext};
use radiance_scripting::services::{
    AudioService, GameRegistry, HostContext, InputService, TextureService, VfsService,
};
use shared::GameType;
use shared::config::YaobowConfig;
use shared::config_service::ConfigService;

/// Rust-side composition only. Scripts receive the generic host and their
/// own typed game service, never this collection.
pub struct YaobowHostContext {
    pub host: ComRc<IHostContext>,
    #[cfg(feature = "pal3-runtime")]
    pal3: ComRc<shared::openpal3::comdef::IPal3Service>,
    #[cfg(feature = "pal4")]
    pal4: ComRc<shared::openpal4::comdef::IPal4Service>,
    #[cfg(feature = "pal5-runtime")]
    pal5: ComRc<shared::openpal5::comdef::IPal5Service>,
    #[cfg(any(feature = "swd5", feature = "swdhc", feature = "swdcf"))]
    swd5: ComRc<shared::openswd5::comdef::ISwd5Service>,
}

impl YaobowHostContext {
    pub fn create(app: ComRc<IApplication>, config: Rc<RefCell<YaobowConfig>>) -> Rc<Self> {
        Rc::new_cyclic(|services| {
            let app_service = ComRc::from_object(YaobowAppService {
                app: app.clone(),
                services: services.clone(),
                config: config.clone(),
            });
            let engine_rc = app.engine();
            let engine = engine_rc.borrow();
            let vfs = load_app_vfs();
            let host = HostContext::new(
                engine.scene_manager(),
                AudioService::create(engine.audio_engine(), vfs.clone()),
                TextureService::create(engine.rendering_component_factory(), vfs.clone()),
                VfsService::create(vfs),
                InputService::create(engine.input_engine()),
                GameRegistry::for_config_keys(
                    GameType::enabled()
                        .filter(|game| !matches!(game, GameType::Gujian | GameType::Gujian2))
                        .map(|game| game.config_key()),
                ),
                app_service,
                ConfigService::create_with_imgui(config, Some(engine.ui_manager().imgui_context())),
            );
            Self {
                host,
                #[cfg(feature = "pal3-runtime")]
                pal3: crate::openpal3::Pal3Service::create(app.clone()),
                #[cfg(feature = "pal4")]
                pal4: shared::openpal4::service::Pal4Service::create(app.clone()),
                #[cfg(feature = "pal5-runtime")]
                pal5: crate::openpal5::Pal5Service::create(app.clone()),
                #[cfg(any(feature = "swd5", feature = "swdhc", feature = "swdcf"))]
                swd5: shared::openswd5::service::Swd5Service::create(app.clone()),
            }
        })
    }

    #[cfg(feature = "pal3-runtime")]
    pub fn pal3(&self) -> ComRc<shared::openpal3::comdef::IPal3Service> {
        self.pal3.clone()
    }

    #[cfg(feature = "pal4")]
    pub fn pal4(&self) -> ComRc<shared::openpal4::comdef::IPal4Service> {
        self.pal4.clone()
    }

    #[cfg(feature = "pal5-runtime")]
    pub fn pal5(&self) -> ComRc<shared::openpal5::comdef::IPal5Service> {
        self.pal5.clone()
    }

    #[cfg(any(feature = "swd5", feature = "swdhc", feature = "swdcf"))]
    pub fn swd5(&self) -> ComRc<shared::openswd5::comdef::ISwd5Service> {
        self.swd5.clone()
    }

    pub fn launch(&self, game: GameType, asset_path: &str) -> Result<ComRc<IDirector>, String> {
        if !game.is_enabled() {
            return Err(format!(
                "{} support is not enabled in this build",
                game.config_key()
            ));
        }
        let ordinal = super::ordinal_for_game(game);
        match game {
            #[cfg(feature = "pal3-runtime")]
            GameType::PAL3 | GameType::PAL3A => Ok(self.pal3.create_director(asset_path, ordinal)),
            #[cfg(feature = "pal4")]
            GameType::PAL4 => Ok(self.pal4.create_director(asset_path)),
            #[cfg(feature = "pal5-runtime")]
            GameType::PAL5 | GameType::PAL5Q => self
                .pal5
                .create_director(asset_path, ordinal)
                .ok_or_else(|| {
                    format!("Cannot create {} director at {asset_path}", game.app_name())
                }),
            #[cfg(any(feature = "swd5", feature = "swdhc", feature = "swdcf"))]
            GameType::SWD5 | GameType::SWDHC | GameType::SWDCF => {
                Ok(self.swd5.create_director(asset_path, ordinal))
            }
            _ => Err(format!("Unsupported game type: {}", game.config_key())),
        }
    }
}

struct YaobowAppService {
    app: ComRc<IApplication>,
    services: Weak<YaobowHostContext>,
    config: Rc<RefCell<YaobowConfig>>,
}

radiance_scripting::ComObject_AppService!(super::YaobowAppService);

impl IAppServiceImpl for YaobowAppService {
    fn open_game(&self, ordinal: i32) -> Option<ComRc<IDirector>> {
        let key = radiance_scripting::services::game_registry::ordinal_to_config_key(ordinal)?;
        let game = GameType::from_config_key(key)?;
        let path = self.config.borrow().asset_path_for(game).to_owned();
        match self.services.upgrade()?.launch(game, &path) {
            Ok(director) => {
                self.app
                    .set_title(&format!("{} - Project Yaobow", game.app_name()));
                Some(director)
            }
            Err(error) => {
                log::error!("{error}");
                None
            }
        }
    }

    fn exit(&self) {
        self.app.request_exit();
    }

    fn set_title(&self, title: &str) {
        self.app.set_title(title);
    }
}

fn load_app_vfs() -> Rc<MiniFs> {
    let mut vfs = MiniFs::new(false);
    let zip = PathBuf::from(ASSET_PATH);
    let local1 = PathBuf::from("./yaobow/yaobow-assets");
    let local2 = PathBuf::from("../yaobow-assets");
    let local3 = PathBuf::from("/usr/share/yaobow/yaobow-assets");

    if Path::exists(&zip) {
        vfs = vfs.mount("/", ZipFs::new(std::fs::File::open(zip).unwrap()));
    } else if Path::exists(&local1) {
        vfs = vfs.mount("/", LocalFs::new(&local1));
    } else if Path::exists(&local2) {
        vfs = vfs.mount("/", LocalFs::new(&local2));
    } else if Path::exists(&local3) {
        vfs = vfs.mount("/", LocalFs::new(&local3));
    }
    Rc::new(vfs)
}

#[cfg(windows)]
const ASSET_PATH: &str = "./yaobow-assets.zip";
#[cfg(any(linux, macos))]
const ASSET_PATH: &str = "../shared/yaobow/yaobow-assets.zip";
#[cfg(vita)]
const ASSET_PATH: &str = "ux0:data/yaobow-assets.zip";
#[cfg(not(any(windows, linux, macos, vita)))]
const ASSET_PATH: &str = "./yaobow-assets.zip";
