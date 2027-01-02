//! PAL5 start menu implemented in Rust. The original XML supplies control
//! geometry/art IDs, while the authenticated title backdrop is the animated
//! `jiemian` 3D scene and the panel interactions stay host-owned.

use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::Rc,
};

use common::store_ext::StoreExt2;
use crosscom::ComRc;
use fileformats::pal5::uvlist::UvListFile;
use mini_fs::{LocalFs, MiniFs, StoreExt};
use packfs::pkg::pkg_fs::PkgFs;
use radiance::comdef::{
    IApplication, IApplicationExt, IDirector, IDirectorImpl, ISceneManager, IUiHost, IUiLayerImpl,
};
use radiance::imgui::additive::{OverlayBlend, OverlayMask};
use radiance::input::{InputEngine, Key};
use radiance::math::Vec3;
use radiance::radiance::UiManager;
use radiance::rendering::{ComponentFactory, VideoPlayer};
use radiance::scene::{CoreScene, SceneCaptureClock};
use radiance::video::VideoStreamState;
use radiance_scripting::comdef::services::ISprite;
use radiance_scripting::services::{
    ImguiTextureCache, sprite::SpriteUploader, texture_cache::next_handle_com_id,
    ui_host::draw_overlay_image,
};

use super::audio::Pal5AudioPlayer;
use super::context::{Pal5SaveData, Pal5ScriptContext, SAVE_THUMBNAIL_SIZE};
use super::flash::{FlashDissolves, FlashFrame, FlashTrack};
use super::transition::{Pal5TransitionDirector, TransitionAction};
use super::world::Pal5WorldRuntime;
use shared::GameType;

pub(super) mod flash;
pub(super) mod layout;
mod panels;
mod scene;

use flash::{FlashTimeline, StartupSplash};
use layout::{MenuAction, MenuLayout, PanelKind, Rect};
use panels::music;
use scene::TitleScene;

#[derive(Clone, Copy, Default)]
struct RootButtonFade(u8);

impl RootButtonFade {
    const LIMIT: u8 = 254;

    fn advance(self, delta_sec: f32) -> Self {
        let increment = (delta_sec * f32::from(Self::LIMIT)).max(1.0) as u8;
        Self(self.0.saturating_add(increment).min(Self::LIMIT))
    }

    fn alpha(self) -> f32 {
        f32::from(self.0) / 255.0
    }
}

const PREQUEL_TITLE_TRACK: u32 = 299;
const TITLE_MAP_ID: i32 = 9999;

const TITLE_LOGO_ID: u32 = 10474;
const MENU_ANIMATION_FPS: f32 = 30.0;

#[derive(Clone, Copy)]
struct SpriteFrame {
    texture_com_id: i32,
    u0: f32,
    v0: f32,
    u1: f32,
    v1: f32,
}

type SpriteSequence = Vec<SpriteFrame>;

struct UploadedTexture {
    texture_com_id: i64,
    pending_forgets: Rc<std::cell::RefCell<Vec<i64>>>,
}

#[derive(Default)]
struct ButtonRuntime {
    highlighted: bool,
    closing: bool,
    elapsed: f32,
}

struct ButtonHitMask {
    width: u32,
    height: u32,
    opaque: Vec<bool>,
}

impl ButtonHitMask {
    fn new(image: &image::RgbaImage) -> Self {
        let (width, height) = image.dimensions();
        let opaque = image.pixels().map(|pixel| pixel[3] >= 128).collect();
        Self {
            width,
            height,
            opaque,
        }
    }

    fn contains(&self, rect: Rect, x: f32, y: f32) -> bool {
        if !rect.contains(x, y) {
            return false;
        }
        let u = ((x - rect.x) / rect.width * self.width as f32) as u32;
        let v = ((y - rect.y) / rect.height * self.height as f32) as u32;
        let index = v.min(self.height - 1) * self.width + u.min(self.width - 1);
        self.opaque[index as usize]
    }
}

struct SaveSlot {
    slot: i32,
    summary: String,
    play_time_seconds: Option<f32>,
    portraits: [Option<u32>; 4],
    thumbnail: Option<ComRc<ISprite>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum MenuScreen {
    Root,
    Panel(PanelKind),
}

impl ButtonRuntime {
    fn advance(&mut self, highlighted: bool, delta_sec: f32) {
        if self.highlighted != highlighted {
            self.highlighted = highlighted;
            self.closing = !highlighted;
            self.elapsed = 0.0;
        } else {
            self.elapsed += delta_sec.max(0.0);
        }
    }

    fn frame<'a>(
        &self,
        sprites: &'a HashMap<u32, SpriteSequence>,
        pictures: layout::PictureStates,
        enabled: bool,
        pressed: bool,
    ) -> Option<&'a SpriteFrame> {
        let frame = (self.elapsed * MENU_ANIMATION_FPS) as usize;
        if !enabled {
            return sprites.get(&pictures.disabled)?.first();
        }
        if pressed {
            return sprites.get(&pictures.down)?.first();
        }
        let normal = sprites.get(&pictures.normal)?;
        if self.highlighted {
            normal.get(frame).or_else(|| normal.last())
        } else if self.closing {
            sprites
                .get(&pictures.hover)
                .and_then(|frames| frames.get(frame))
                .or_else(|| normal.first())
        } else {
            normal.first()
        }
    }
}

impl Drop for UploadedTexture {
    fn drop(&mut self) {
        self.pending_forgets.borrow_mut().push(self.texture_com_id);
    }
}

pub struct Pal5StartMenuDirector {
    app: ComRc<IApplication>,
    scene_manager: ComRc<ISceneManager>,
    input: Rc<RefCell<dyn InputEngine>>,
    audio: Pal5AudioPlayer,
    ui: Rc<UiManager>,
    vfs: Rc<MiniFs>,
    component_factory: Rc<dyn ComponentFactory>,
    video_player: RefCell<Box<VideoPlayer>>,
    movie_texture: RefCell<Option<imgui::TextureId>>,
    movie_bgm_paused: Cell<bool>,
    asset_path: String,
    game: GameType,
    standard_layout: MenuLayout,
    widescreen_layout: MenuLayout,
    title_scene: RefCell<Option<TitleScene>>,
    world: Option<Pal5WorldRuntime>,
    returning: bool,
    texture_cache: Option<super::TitleTextureCache>,
    scene_pushed: Cell<bool>,
    scene_frame_started: Cell<bool>,
    harbor_hull_capture: Cell<bool>,
    harbor_hull_frozen: Cell<bool>,
    logo: Option<SpriteFrame>,
    fade_overlay: Option<i32>,
    button_masks: HashMap<u32, ButtonHitMask>,
    flash: Option<FlashTimeline>,
    splash: Option<StartupSplash>,
    intro_elapsed: Cell<Option<f32>>,
    sprites: HashMap<u32, SpriteSequence>,
    _textures: Vec<UploadedTexture>,
    button_runtime: RefCell<Vec<ButtonRuntime>>,
    root_button_fade: Cell<RootButtonFade>,
    flash_dissolves: RefCell<FlashDissolves>,
    pressed_action: Cell<Option<MenuAction>>,
    panel_state: RefCell<panels::PanelState>,
    cg_available: Cell<[bool; 10]>,
    dlc_chapters: Vec<panels::DlcChapter>,
    focused_button: Cell<usize>,
    keyboard_focus: Cell<bool>,
    screen: Cell<MenuScreen>,
    pending_dlc: Cell<Option<u32>>,
    pending_load_slot: Cell<Option<i32>>,
    music_gallery: Option<music::MusicGallery>,
    save_slots: RefCell<Vec<SaveSlot>>,
    save_portraits: HashMap<i32, u32>,
    save_thumbnail_uploader: Option<SpriteUploader>,
    new_game: Cell<bool>,
    new_game_fade: Cell<Option<f32>>,
}

ComObject_Pal5StartMenuDirector!(super::Pal5StartMenuDirector);

impl Pal5StartMenuDirector {
    pub fn new(
        app: ComRc<IApplication>,
        asset_path: &str,
        game: GameType,
        texture_cache: Option<super::TitleTextureCache>,
    ) -> Self {
        Self::with_entry(app, asset_path, game, texture_cache, false)
    }

    pub(super) fn return_to_title(
        app: ComRc<IApplication>,
        asset_path: &str,
        game: GameType,
        texture_cache: Option<super::TitleTextureCache>,
        water_time: f32,
    ) -> Self {
        let title = Self::with_entry(app, asset_path, game, texture_cache, true);
        if game == GameType::PAL5Q
            && let Some(scene) = title.title_scene.borrow().as_ref()
        {
            scene.scene.inner::<CoreScene>().set_water_time(water_time);
        }
        title
    }

    fn title_water_time(&self) -> Option<f32> {
        self.title_scene
            .borrow()
            .as_ref()
            .and_then(|scene| scene.scene.inner::<CoreScene>().water_time())
    }

    fn with_entry(
        app: ComRc<IApplication>,
        asset_path: &str,
        game: GameType,
        texture_cache: Option<super::TitleTextureCache>,
        returning: bool,
    ) -> Self {
        let vfs = Rc::new(create_menu_vfs(asset_path, game));
        let (input, audio_engine, ui, component_factory, scene_manager) = {
            let engine = app.engine();
            let engine = engine.borrow();
            (
                engine.input_engine(),
                engine.audio_engine(),
                engine.ui_manager(),
                engine.rendering_component_factory(),
                engine.scene_manager().clone(),
            )
        };
        let (title_scene, prequel_map) = match TitleScene::load(
            vfs.clone(),
            component_factory.clone(),
            game,
            asset_path,
            returning,
        ) {
            Some((title, map)) => (Some(title), map),
            None => (None, None),
        };
        let world = prequel_map.and_then(|map| {
            match Pal5WorldRuntime::attach_passive_map(
                &app.engine().borrow(),
                game,
                vfs.clone(),
                asset_path,
                map,
                TITLE_MAP_ID,
            ) {
                Ok(world) => Some(world),
                Err(error) => {
                    log::warn!("PAL5Q title world runtime unavailable: {error:#}");
                    None
                }
            }
        });
        let standard_layout = load_game_layout(&vfs, game, layout::LayoutVariant::Standard);
        let widescreen_layout = load_game_layout(&vfs, game, layout::LayoutVariant::Widescreen);
        let uvlist = match vfs.read_to_end("/Config/uvlist.tb") {
            Ok(raw) => match UvListFile::read(&raw) {
                Ok(uvlist) => {
                    log::info!(
                        "PAL5 start menu decoded uvlist with {} entries",
                        uvlist.entries.len()
                    );
                    Some(uvlist)
                }
                Err(error) => {
                    log::warn!("PAL5 start menu: failed to decode uvlist.tb: {error}");
                    None
                }
            },
            Err(error) => {
                log::warn!("PAL5 start menu: failed to read uvlist.tb: {error}");
                None
            }
        };

        let flash = if returning {
            FlashTimeline::load_title_return(&vfs)
        } else {
            FlashTimeline::load(&vfs)
        }
        .map_err(|error| log::warn!("PAL5 start menu: title intro unavailable: {error}"))
        .ok();
        let splash = if returning {
            None
        } else {
            StartupSplash::load(&vfs, game)
                .map_err(|error| {
                    log::debug!("PAL5 start menu: startup splash unavailable: {error}")
                })
                .ok()
        };
        let cg_available = if game == GameType::PAL5Q {
            [false; 10]
        } else {
            available_cg_movies(&vfs, |_| true)
        };
        let dlc_chapters = if game == GameType::PAL5Q {
            Vec::new()
        } else {
            panels::load_dlc(&vfs)
        };
        let music_gallery = (game == GameType::PAL5Q).then(|| music::MusicGallery::load(&vfs));
        let save_portraits = load_save_portraits(&vfs)
            .map_err(|error| {
                log::warn!(
                    "{} save cards: cannot read portraits: {error:#}",
                    game.app_name()
                )
            })
            .unwrap_or_default();
        let save_thumbnail_uploader = texture_cache
            .as_ref()
            .filter(|_| game == GameType::PAL5Q)
            .map(|cache| SpriteUploader::new(&cache.borrow()));
        super::register_ui_font(&ui, &vfs, game);
        let (logo, sprites, mut textures, button_masks) =
            match (uvlist.as_ref(), texture_cache.as_ref()) {
                (Some(uvlist), Some(cache)) => load_assets(
                    &vfs,
                    uvlist,
                    cache,
                    game,
                    [&standard_layout, &widescreen_layout],
                    flash.as_ref(),
                    splash.as_ref(),
                    &dlc_chapters,
                    &save_portraits,
                ),
                _ => (None, HashMap::new(), Vec::new(), HashMap::new()),
            };
        let fade_overlay = texture_cache
            .as_ref()
            .filter(|_| game == GameType::PAL5Q)
            .and_then(|cache| {
                let texture_com_id = next_handle_com_id();
                let mut cache = cache.borrow_mut();
                if cache
                    .upload_pixels(texture_com_id, &[0, 0, 0, 255], 1, 1)
                    .is_none()
                {
                    log::warn!("PAL5Q title: could not upload the fade overlay");
                    return None;
                }
                textures.push(UploadedTexture {
                    texture_com_id,
                    pending_forgets: cache.pending_forgets_sink(),
                });
                Some(texture_com_id as i32)
            });
        let splash = splash.filter(|splash| {
            splash.tracks.iter().all(|track| {
                track
                    .sprite_id
                    .checked_sub(1)
                    .is_some_and(|id| sprites.contains_key(&id))
            })
        });
        let button_count = standard_layout
            .buttons
            .len()
            .max(widescreen_layout.buttons.len());
        let focused_button = standard_layout
            .buttons
            .iter()
            .position(|button| button.action == MenuAction::NewGame)
            .unwrap_or(0);

        log::info!(
            "PAL5 start menu loaded: {} controls, {} sprite sequences, {} textures",
            standard_layout.buttons.len() + widescreen_layout.buttons.len(),
            sprites.len(),
            textures.len(),
        );
        Self {
            app,
            scene_manager,
            input,
            audio: Pal5AudioPlayer::new(vfs.clone(), audio_engine),
            ui,
            component_factory: component_factory.clone(),
            video_player: RefCell::new(component_factory.create_video_player()),
            vfs,
            movie_texture: RefCell::new(None),
            movie_bgm_paused: Cell::new(false),
            asset_path: asset_path.to_string(),
            game,
            standard_layout,
            widescreen_layout,
            world,
            title_scene: RefCell::new(title_scene),
            returning,
            texture_cache,
            scene_pushed: Cell::new(false),
            scene_frame_started: Cell::new(false),
            harbor_hull_capture: Cell::new(
                game == GameType::PAL5Q
                    && !returning
                    && std::env::var("YAOBOW_PAL5Q_HARBOR_HULL_CAPTURE").as_deref() == Ok("1"),
            ),
            harbor_hull_frozen: Cell::new(false),
            logo: if game == GameType::PAL5Q { None } else { logo },
            fade_overlay,
            button_masks,
            flash,
            splash,
            intro_elapsed: Cell::new(None),
            sprites,
            _textures: textures,
            button_runtime: RefCell::new(
                (0..button_count)
                    .map(|_| ButtonRuntime::default())
                    .collect(),
            ),
            root_button_fade: Cell::default(),
            flash_dissolves: RefCell::default(),
            pressed_action: Cell::new(None),
            panel_state: RefCell::default(),
            cg_available: Cell::new(cg_available),
            dlc_chapters,
            focused_button: Cell::new(focused_button),
            keyboard_focus: Cell::new(false),
            screen: Cell::new(MenuScreen::Root),
            pending_dlc: Cell::new(None),
            pending_load_slot: Cell::new(None),
            music_gallery,
            save_slots: RefCell::new(Vec::new()),
            save_portraits,
            save_thumbnail_uploader,
            new_game: Cell::new(false),
            new_game_fade: Cell::new(None),
        }
    }

    fn layout_for_display(&self, display_width: f32, display_height: f32) -> &MenuLayout {
        match MenuLayout::for_display(display_width, display_height) {
            layout::LayoutVariant::Standard => &self.standard_layout,
            layout::LayoutVariant::Widescreen => &self.widescreen_layout,
        }
    }

    fn transform(&self, ui: &ComRc<IUiHost>) -> (&MenuLayout, f32, f32, f32) {
        let display_width = ui.display_size_x() as f32;
        let display_height = ui.display_size_y() as f32;
        let layout = self.layout_for_display(display_width, display_height);
        let scale = (display_width / layout.width).min(display_height / layout.height);
        let offset_x = (display_width - layout.width * scale) * 0.5;
        let offset_y = (display_height - layout.height * scale) * 0.5;
        (layout, scale, offset_x, offset_y)
    }

    fn skip_intro_requested(&self, ui: &ComRc<IUiHost>) -> bool {
        let input = self.input.borrow();
        input.get_key_state(Key::Escape).pressed()
            || (self.game == GameType::PAL5
                && (input.get_key_state(Key::Space).pressed()
                    || input.get_key_state(Key::GamePadEast).pressed()
                    || ui.mouse_clicked(0)))
    }

    fn draw_flash<'a>(
        &self,
        ui: &ComRc<IUiHost>,
        scale: f32,
        samples: impl IntoIterator<Item = (&'a FlashTrack, FlashFrame, f32)>,
        background: bool,
    ) {
        let center_x = ui.display_size_x() as f32 * 0.5;
        let center_y = ui.display_size_y() as f32 * 0.5;
        let x = |v| center_x + v * scale;
        let y = |v| center_y + v * scale;
        let sprite = |id: u32| {
            id.checked_sub(1)
                .and_then(|id| self.sprites.get(&id))?
                .first()
        };
        for (track, frame, threshold) in samples {
            let Some(source) = sprite(track.sprite_id) else {
                continue;
            };
            let blend = if let Some(id) = track.mask_id {
                let Some(mask) = sprite(id) else {
                    continue;
                };
                OverlayBlend::Dissolve {
                    threshold,
                    mask: Some(OverlayMask {
                        texture: mask.texture_com_id,
                        uv: [mask.u0, mask.v0, mask.u1, mask.v1],
                    }),
                }
            } else if track.cutout {
                OverlayBlend::Dissolve {
                    threshold,
                    mask: None,
                }
            } else if track.additive {
                OverlayBlend::Additive
            } else {
                OverlayBlend::Alpha
            };
            draw_overlay_image(
                source.texture_com_id,
                [x(frame.x0), y(frame.y0), x(frame.x1), y(frame.y1)],
                [source.u0, source.v0, source.u1, source.v1],
                [1.0, 1.0, 1.0, frame.alpha],
                frame.rotation,
                blend,
                background,
            );
        }
    }

    fn render_menu(&self, ui: &ComRc<IUiHost>, delta_sec: f32) {
        let (layout, scale, offset_x, offset_y) = self.transform(ui);
        let previous = self.intro_elapsed.get();
        let starting_splash = previous.is_none() && self.splash.is_some();
        if previous.is_none() {
            if let Some(splash) = &self.splash
                && let Some(elapsed) = splash.advance(delta_sec, self.skip_intro_requested(ui))
            {
                ui.fill_rect(
                    0.0,
                    0.0,
                    ui.display_size_x() as f32,
                    ui.display_size_y() as f32,
                    0.0,
                    0.0,
                    0.0,
                    1.0,
                );
                self.draw_flash(ui, scale, splash.sample(elapsed), false);
                return;
            }
            log::debug!("PAL5 title first UI frame (startup delta: {delta_sec:.3}s)");
            self.audio.play_music(self.theme_music());
        }
        let reveal = self.flash.as_ref().map_or(0.0, FlashTimeline::scene_reveal);
        let ready = self.flash.as_ref().map_or(0.0, FlashTimeline::menu_ready);
        let elapsed = previous.map_or(0.0, |time| {
            if let Some(flash) = &self.flash {
                flash.advance(
                    time,
                    delta_sec,
                    time < reveal && self.skip_intro_requested(ui),
                )
            } else {
                time + delta_sec.max(0.0)
            }
        });
        self.intro_elapsed.set(Some(elapsed));
        let prequel_intro = self.game == GameType::PAL5Q && self.flash.is_some();
        let root_was_open = previous.is_some_and(|time| time >= ready);
        if self.flash.is_some() {
            if root_was_open {
                let fade = self.root_button_fade.get();
                self.root_button_fade.set(fade.advance(delta_sec));
            } else {
                self.root_button_fade.set(RootButtonFade::default());
            }
        }
        let mut modal_panel = None;
        if let MenuScreen::Panel(kind) = self.screen.get() {
            if let Some(panel) = layout.panels.iter().find(|panel| panel.kind == kind) {
                if self.game == GameType::PAL5Q {
                    modal_panel = Some(panel);
                } else {
                    self.render_panel(
                        ui,
                        panel,
                        scale,
                        offset_x,
                        offset_y,
                        None,
                        layout.save_load.as_ref(),
                    );
                    return;
                }
            } else {
                self.screen.set(MenuScreen::Root);
            }
        }
        if let Some(flash) = &self.flash {
            flash.advance_dissolves(
                &mut self.flash_dissolves.borrow_mut(),
                elapsed,
                if previous.is_some() { delta_sec } else { 0. },
            );
            self.draw_flash(
                ui,
                scale,
                flash.sample(elapsed, &self.flash_dissolves.borrow()),
                modal_panel.is_some(),
            );
            if elapsed < reveal {
                return;
            }
        } else if let Some(logo) = &self.logo {
            let width = 1024.0 * scale;
            let height = 512.0 * scale;
            let x = ui.display_size_x() as f32 * 0.5 - 520.05 * scale;
            let y = ui.display_size_y() as f32 * 0.5 - 382.0 * scale;
            ui.image_rect(
                logo.texture_com_id,
                x,
                y,
                x + width,
                y + height,
                logo.u0,
                logo.v0,
                logo.u1,
                logo.v1,
            );
        }
        if starting_splash {
            return;
        }
        let mouse_x = ui.mouse_pos_x();
        let mouse_y = ui.mouse_pos_y();
        let menu_ready =
            elapsed >= ready && self.new_game_fade.get().is_none() && modal_panel.is_none();
        // Retail dispatches queued mouse edges before the effect opens the root.
        let pointer_ready = menu_ready && (!prequel_intro || root_was_open);
        let clicked = ui.mouse_clicked(0);
        let mouse_down = ui.mouse_down(0);
        let input = self.input.borrow();
        let keyboard_navigation = self.game != GameType::PAL5Q;
        let previous = (keyboard_navigation
            && (input.get_key_state(Key::Left).pressed()
                || input.get_key_state(Key::Up).pressed()))
            || input.get_key_state(Key::GamePadDPadLeft).pressed()
            || input.get_key_state(Key::GamePadDPadUp).pressed();
        let next = (keyboard_navigation
            && (input.get_key_state(Key::Right).pressed()
                || input.get_key_state(Key::Down).pressed()))
            || input.get_key_state(Key::GamePadDPadRight).pressed()
            || input.get_key_state(Key::GamePadDPadDown).pressed();
        if menu_ready && (previous || next) {
            self.move_focus(layout, if previous { -1 } else { 1 });
            self.keyboard_focus.set(true);
        }
        let keyboard_confirm = menu_ready
            && ((keyboard_navigation
                && (input.get_key_state(Key::Enter).pressed()
                    || input.get_key_state(Key::Space).pressed()))
                || input.get_key_state(Key::GamePadSouth).pressed());
        let mut pressed_action = if modal_panel.is_some() {
            None
        } else {
            self.pressed_action.get()
        };
        let mut runtimes = self.button_runtime.borrow_mut();
        let pointer_focus = if pointer_ready {
            layout.buttons.iter().position(|button| {
                let rect = button.rect.scaled([offset_x, offset_y], scale);
                button.enabled
                    && self.button_masks.get(&button.pictures.normal).map_or_else(
                        || rect.contains(mouse_x, mouse_y),
                        |mask| mask.contains(rect, mouse_x, mouse_y),
                    )
            })
        } else {
            None
        };
        if let Some(index) = pointer_focus {
            self.focused_button.set(index);
            self.keyboard_focus.set(false);
        }
        let alpha = self
            .flash
            .as_ref()
            .map_or(1.0, |_| self.root_button_fade.get().alpha());
        for (index, button) in layout.buttons.iter().enumerate() {
            let rect = button.rect.scaled([offset_x, offset_y], scale);
            let hovered = pointer_focus == Some(index);
            let focused =
                menu_ready && self.keyboard_focus.get() && self.focused_button.get() == index;
            let runtime = &mut runtimes[index];
            runtime.advance(hovered || focused, delta_sec);
            if button.enabled && hovered && clicked {
                pressed_action = Some(button.action);
                if self.game == GameType::PAL5Q && button.down_sound != 0 {
                    self.audio.play_sound(button.down_sound);
                }
            }
            let pressed = (hovered
                && mouse_down
                && (self.game != GameType::PAL5Q || pressed_action == Some(button.action)))
                || (focused && keyboard_confirm);
            if alpha > 0.0
                && let Some(frame) =
                    runtime.frame(&self.sprites, button.pictures, button.enabled, pressed)
            {
                let right = rect.x + rect.width;
                let bottom = rect.y + rect.height;
                if self.game == GameType::PAL5Q {
                    // Draw above the logo glow, not in the earlier ImGui pass.
                    draw_overlay_image(
                        frame.texture_com_id,
                        [rect.x, rect.y, right, bottom],
                        [frame.u0, frame.v0, frame.u1, frame.v1],
                        [1.0, 1.0, 1.0, alpha],
                        0.0,
                        OverlayBlend::Alpha,
                        modal_panel.is_some(),
                    );
                } else {
                    ui.image_rect_tinted(
                        frame.texture_com_id,
                        rect.x,
                        rect.y,
                        right,
                        bottom,
                        frame.u0,
                        frame.v0,
                        frame.u1,
                        frame.v1,
                        1.0,
                        1.0,
                        1.0,
                        alpha,
                    );
                }
            }

            if !mouse_down && pressed_action == Some(button.action) && hovered {
                let sound = if self.game == GameType::PAL5Q {
                    0
                } else {
                    button.down_sound
                };
                self.activate_action(button.action, sound);
                pressed_action = None;
            }
        }
        if keyboard_confirm {
            if let Some(button) = layout
                .buttons
                .get(self.focused_button.get())
                .filter(|button| button.enabled)
            {
                self.activate_action(button.action, button.down_sound);
            }
        }
        if !mouse_down && pressed_action.is_some() {
            pressed_action = None;
        }
        self.pressed_action.set(pressed_action);
        if let Some(panel) = modal_panel {
            if let Some(gallery) = self
                .music_gallery
                .as_ref()
                .filter(|_| panel.kind == PanelKind::Music)
            {
                gallery.render(self, ui, panel, [offset_x, offset_y], scale);
            } else {
                self.render_panel(
                    ui,
                    panel,
                    scale,
                    offset_x,
                    offset_y,
                    layout.ask_box.as_ref(),
                    layout.save_load.as_ref(),
                );
            }
        }
    }

    fn move_focus(&self, layout: &MenuLayout, direction: i32) {
        let count = layout.buttons.len();
        if count == 0 {
            return;
        }
        let mut next = self.focused_button.get() as i32;
        for _ in 0..count {
            next = (next + direction).rem_euclid(count as i32);
            if layout.buttons[next as usize].enabled {
                self.focused_button.set(next as usize);
                return;
            }
        }
    }

    fn activate_action(&self, action: MenuAction, sound_id: u32) {
        if sound_id != 0 {
            self.audio.play_sound(sound_id);
        }
        let kind = match action {
            MenuAction::NewGame => return self.new_game.set(true),
            MenuAction::Quit => return self.app.request_exit(),
            MenuAction::Dlc => PanelKind::Dlc,
            MenuAction::LoadGame => {
                *self.save_slots.borrow_mut() = load_save_slots(
                    self.game,
                    &self.vfs,
                    &self.save_portraits,
                    self.save_thumbnail_uploader.as_ref(),
                );
                PanelKind::Load
            }
            MenuAction::CgReplay => {
                if self.game == GameType::PAL5Q {
                    let unlocked = super::profile::unlocked_cg(self.game);
                    self.cg_available
                        .set(available_cg_movies(&self.vfs, |id| unlocked.contains(&id)));
                }
                PanelKind::CgReplay
            }
            MenuAction::History => PanelKind::History,
            MenuAction::Music => {
                if let Some(gallery) = &self.music_gallery {
                    gallery.open(self.game, &self.audio);
                }
                PanelKind::Music
            }
            MenuAction::Info => PanelKind::Info,
        };
        *self.panel_state.borrow_mut() = panels::PanelState::default();
        self.screen.set(MenuScreen::Panel(kind));
    }

    fn theme_music(&self) -> u32 {
        if self.game == GameType::PAL5Q {
            PREQUEL_TITLE_TRACK
        } else {
            100
        }
    }

    fn draw_sprite_id(&self, ui: &ComRc<IUiHost>, id: u32, rect: Rect) {
        let Some(frame) = self.sprites.get(&id).and_then(|frames| frames.last()) else {
            return;
        };
        ui.image_rect(
            frame.texture_com_id,
            rect.x,
            rect.y,
            rect.x + rect.width,
            rect.y + rect.height,
            frame.u0,
            frame.v0,
            frame.u1,
            frame.v1,
        );
    }

    fn play_cg(&self, movie_id: i32) {
        let path = format!("/Movie/{movie_id}.bik");
        let reader = match self.vfs.open(&path) {
            Ok(file) => Box::new(std::io::BufReader::new(file)),
            Err(error) => {
                log::warn!("PAL5 CG replay: failed to open {path}: {error}");
                return;
            }
        };
        let audio_engine = {
            let engine = self.app.engine();
            engine.borrow().audio_engine()
        };
        self.audio.stop_music();
        self.movie_bgm_paused.set(true);
        self.video_player.borrow_mut().play(
            self.component_factory.clone(),
            audio_engine,
            reader,
            radiance::video::Codec::Bik,
            false,
        );
    }
}

fn available_cg_movies(vfs: &MiniFs, is_unlocked: impl Fn(u32) -> bool) -> [bool; 10] {
    std::array::from_fn(|id| is_unlocked(id as u32) && vfs.open(format!("/Movie/{id}.bik")).is_ok())
}

fn load_save_slots(
    game: GameType,
    vfs: &MiniFs,
    save_portraits: &HashMap<i32, u32>,
    uploader: Option<&SpriteUploader>,
) -> Vec<SaveSlot> {
    let prequel_maps = if game == GameType::PAL5Q {
        load_save_map_info(vfs)
            .map_err(|error| log::warn!("PAL5Q save cards: cannot read map names: {error:#}"))
            .ok()
    } else {
        None
    };
    (0..=100)
        .filter_map(|slot| {
            let raw =
                std::fs::read_to_string(Pal5ScriptContext::save_slot_path(game, slot)).ok()?;
            let save: Pal5SaveData = serde_json::from_str(&raw).ok()?;
            let summary = if game == GameType::PAL5Q {
                prequel_maps
                    .as_ref()
                    .and_then(|maps| maps.display_name(save.map_id))
                    .map_or_else(|| format!("地图 {}", save.map_id), str::to_owned)
            } else {
                format!(
                    "地图 {}  进度 {}  {} 文",
                    save.map_id,
                    save.flags.get(&5001).copied().unwrap_or(0),
                    save.money,
                )
            };
            Some(SaveSlot {
                slot,
                summary,
                play_time_seconds: save.play_time_seconds,
                portraits: save_party_portraits(&save.party, save_portraits),
                thumbnail: uploader.and_then(|uploader| {
                    let png = save.thumbnail_png.as_deref()?;
                    save_thumbnail_sprite(uploader, png)
                        .map_err(|error| {
                            log::warn!("PAL5Q: invalid thumbnail in slot {slot}: {error:#}")
                        })
                        .ok()
                }),
            })
        })
        .collect()
}

fn save_thumbnail_sprite(uploader: &SpriteUploader, png: &[u8]) -> anyhow::Result<ComRc<ISprite>> {
    let (width, height) = SAVE_THUMBNAIL_SIZE;
    let rgba = decode_save_thumbnail(png)?;
    uploader
        .upload(rgba.into_raw(), width, height)
        .ok_or_else(|| anyhow::anyhow!("could not queue thumbnail pixels"))
}

fn decode_save_thumbnail(png: &[u8]) -> anyhow::Result<image::RgbaImage> {
    anyhow::ensure!(png.len() <= 32 * 1024, "oversized thumbnail");
    let reader =
        || image::io::Reader::with_format(std::io::Cursor::new(png), image::ImageFormat::Png);
    anyhow::ensure!(
        reader().into_dimensions()? == SAVE_THUMBNAIL_SIZE,
        "unexpected thumbnail dimensions"
    );
    Ok(reader().decode()?.to_rgba8())
}

fn save_party_portraits(party: &[i32], portraits: &HashMap<i32, u32>) -> [Option<u32>; 4] {
    std::array::from_fn(|index| party.get(index).and_then(|id| portraits.get(id)).copied())
}

fn load_save_portraits(vfs: &MiniFs) -> anyhow::Result<HashMap<i32, u32>> {
    let bytes = vfs.read_to_end("/Config/Data/cdata.xml")?;
    let text = encoding_rs::GBK
        .decode_without_bom_handling_and_without_replacement(&bytes)
        .ok_or_else(|| anyhow::anyhow!("could not decode cdata.xml: invalid GBK"))?;
    let xml = roxmltree::Document::parse(&text)?;
    Ok(xml
        .descendants()
        .filter(|node| node.has_tag_name("row"))
        .filter_map(|row| {
            let role = row.attribute("编号")?.parse().ok()?;
            let picture = row
                .attribute("存档头像")?
                .parse::<u32>()
                .ok()?
                .checked_sub(1)?;
            Some((role, picture))
        })
        .collect())
}

fn load_save_map_info(vfs: &MiniFs) -> anyhow::Result<fileformats::pal5::mapinfo::MapInfoFile> {
    use fileformats::pal5::mapinfo::MapInfoFile;

    let bytes = vfs.read_to_end("/Config/Data/MapInfo.ini")?;
    let (decoded, _) = encoding_rs::GBK.decode_without_bom_handling(&bytes);
    Ok(MapInfoFile::parse(&decoded))
}

fn create_menu_vfs(asset_path: &str, game: GameType) -> MiniFs {
    let root = std::path::Path::new(asset_path);
    let mut vfs = MiniFs::new(false).mount("/", LocalFs::new(root));
    let Some(key) = game.pkg_key() else {
        return vfs;
    };
    for (relative, mount) in [
        ("Config/Data.pkg", "/Config/Data"),
        ("Map.pkg", "/Map"),
        ("UI.pkg", "/UI"),
        ("Texture.pkg", "/Texture"),
        ("Model.pkg", "/Model"),
        ("flash.pkg", "/flash"),
        ("script.pkg", "/script"),
        ("Music.pkg", "/Music"),
        ("Sound.pkg", "/Sound"),
    ] {
        let package = root.join(relative);
        if !package.exists() {
            continue;
        }
        match PkgFs::new(package, key) {
            Ok(store) => vfs = vfs.mount(mount, store),
            Err(error) => log::warn!(
                "PAL5 start menu: failed to mount {} at {mount}: {error:#}",
                root.join(relative).display()
            ),
        }
    }
    vfs
}

fn load_frame(
    vfs: &MiniFs,
    uvlist: &UvListFile,
    cache: &Rc<std::cell::RefCell<ImguiTextureCache>>,
    id: u32,
    uploaded: &mut HashMap<String, i32>,
    textures: &mut Vec<UploadedTexture>,
) -> Option<SpriteSequence> {
    let entry = uvlist.entries.get(&id)?;
    let mut sequence = Vec::with_capacity(entry.frames.len());
    for frame in &entry.frames {
        let atlas = format!(
            "/Texture/{}",
            frame.atlas.replace('\\', "/").trim_start_matches('/')
        );
        let texture_com_id = if let Some(texture_com_id) = uploaded.get(&atlas).copied() {
            texture_com_id
        } else {
            let image = super::ui::read_atlas_image(vfs, &atlas)
                .map_err(|error| log::warn!("PAL5 start menu: failed to load {atlas}: {error:#}"))
                .ok()?;
            let (width, height) = image.dimensions();
            let com_id = next_handle_com_id();
            let pending_forgets = {
                let mut cache = cache.borrow_mut();
                cache.upload_pixels(com_id, &image.into_raw(), width, height)?;
                cache.pending_forgets_sink()
            };
            textures.push(UploadedTexture {
                texture_com_id: com_id,
                pending_forgets,
            });
            let texture_com_id = com_id as i32;
            uploaded.insert(atlas, texture_com_id);
            texture_com_id
        };
        sequence.push(SpriteFrame {
            texture_com_id,
            u0: frame.u0,
            v0: frame.v0,
            u1: frame.u1,
            v1: frame.v1,
        });
    }
    Some(sequence)
}

fn load_assets(
    vfs: &MiniFs,
    uvlist: &UvListFile,
    cache: &Rc<std::cell::RefCell<ImguiTextureCache>>,
    game: GameType,
    layouts: [&MenuLayout; 2],
    flash: Option<&FlashTimeline>,
    splash: Option<&StartupSplash>,
    dlc_chapters: &[panels::DlcChapter],
    save_portraits: &HashMap<i32, u32>,
) -> (
    Option<SpriteFrame>,
    HashMap<u32, SpriteSequence>,
    Vec<UploadedTexture>,
    HashMap<u32, ButtonHitMask>,
) {
    let mut uploaded = HashMap::new();
    let mut textures = Vec::new();
    let mut sprites = HashMap::new();
    let mut button_masks = HashMap::new();
    let mut decoded = HashMap::new();
    let logo = load_frame(
        vfs,
        uvlist,
        cache,
        TITLE_LOGO_ID,
        &mut uploaded,
        &mut textures,
    )
    .and_then(|frames| frames.into_iter().last());
    if let Some(flash) = flash {
        for track in &flash.tracks {
            let Some(id) = track.sprite_id.checked_sub(1) else {
                continue;
            };
            if let Some(mask) = track.mask_id.and_then(|id| id.checked_sub(1)) {
                ensure_sprite(
                    mask,
                    vfs,
                    uvlist,
                    cache,
                    &mut uploaded,
                    &mut textures,
                    &mut sprites,
                );
            }
            ensure_sprite(
                id,
                vfs,
                uvlist,
                cache,
                &mut uploaded,
                &mut textures,
                &mut sprites,
            );
        }
    }
    if let Some(splash) = splash {
        for id in splash
            .tracks
            .iter()
            .filter_map(|track| track.sprite_id.checked_sub(1))
        {
            ensure_sprite(
                id,
                vfs,
                uvlist,
                cache,
                &mut uploaded,
                &mut textures,
                &mut sprites,
            );
        }
    }
    for layout in layouts {
        for button in &layout.buttons {
            let id = button.pictures.normal;
            if let std::collections::hash_map::Entry::Vacant(entry) = button_masks.entry(id)
                && let Some(image) = super::ui::sprite_pixels(vfs, uvlist, id, &mut decoded)
            {
                entry.insert(ButtonHitMask::new(&image));
            }
            for id in [
                button.pictures.normal,
                button.pictures.hover,
                button.pictures.down,
                button.pictures.disabled,
            ] {
                if !sprites.contains_key(&id) {
                    if let Some(frames) =
                        load_frame(vfs, uvlist, cache, id, &mut uploaded, &mut textures)
                    {
                        sprites.insert(id, frames);
                    }
                }
            }
        }
        for panel in &layout.panels {
            for id in panels::picture_ids(panel, dlc_chapters, layout.save_load.as_ref(), game) {
                ensure_sprite(
                    id,
                    vfs,
                    uvlist,
                    cache,
                    &mut uploaded,
                    &mut textures,
                    &mut sprites,
                );
            }
        }
        if let Some(ask_box) = &layout.ask_box {
            for id in ask_box.picture_ids() {
                ensure_sprite(
                    id,
                    vfs,
                    uvlist,
                    cache,
                    &mut uploaded,
                    &mut textures,
                    &mut sprites,
                );
            }
        }
    }
    for &id in save_portraits.values() {
        ensure_sprite(
            id,
            vfs,
            uvlist,
            cache,
            &mut uploaded,
            &mut textures,
            &mut sprites,
        );
    }
    (logo, sprites, textures, button_masks)
}

fn ensure_sprite(
    id: u32,
    vfs: &MiniFs,
    uvlist: &UvListFile,
    cache: &Rc<std::cell::RefCell<ImguiTextureCache>>,
    uploaded: &mut HashMap<String, i32>,
    textures: &mut Vec<UploadedTexture>,
    sprites: &mut HashMap<u32, SpriteSequence>,
) {
    if sprites.contains_key(&id) {
        return;
    }
    if let Some(frames) = load_frame(vfs, uvlist, cache, id, uploaded, textures) {
        sprites.insert(id, frames);
    }
}

fn load_layout(vfs: &MiniFs, path: &str) -> anyhow::Result<MenuLayout> {
    layout::parse_layout(&vfs.read_to_end(path)?)
        .map_err(|error| anyhow::anyhow!("failed to parse {path}: {error}"))
}

fn load_game_layout(vfs: &MiniFs, game: GameType, variant: layout::LayoutVariant) -> MenuLayout {
    let widescreen = variant == layout::LayoutVariant::Widescreen;
    let mut menu = load_layout(vfs, layout::menu_layout_path(variant)).unwrap_or_else(|error| {
        log::warn!(
            "{} start menu: {error}; using built-in {variant:?} fallback",
            game.app_name()
        );
        synthetic_layout(widescreen)
    });
    match vfs
        .read_to_end(crate::openpal5::dialogs::ask_box::AskBoxDialog::PATH)
        .map_err(anyhow::Error::from)
        .and_then(|bytes| crate::openpal5::dialogs::ask_box::AskBoxDialog::parse(&bytes))
    {
        Ok(ask_box) => menu.ask_box = Some(ask_box),
        Err(error) => log::warn!(
            "{} start menu: load confirmation unavailable: {error}",
            game.app_name()
        ),
    }
    let option_path = crate::openpal5::dialogs::save_load::SaveLoadDialog::path(variant);
    match vfs
        .read_to_end(option_path)
        .map_err(anyhow::Error::from)
        .and_then(|bytes| crate::openpal5::dialogs::save_load::SaveLoadDialog::parse(&bytes))
    {
        Ok(save_load) => menu.save_load = Some(save_load),
        Err(error) => log::warn!(
            "{} start menu: {option_path} unavailable: {error}",
            game.app_name()
        ),
    }
    if game == GameType::PAL5Q {
        // Pal5QDLC.ini directs players to the in-game DLC button, not the title menu.
        menu.buttons
            .retain(|button| button.action != MenuAction::Dlc);
        menu.panels.retain(|panel| panel.kind != PanelKind::Dlc);
        let music_path = layout::music_layout_path(variant);
        match vfs
            .read_to_end(music_path)
            .map_err(anyhow::Error::from)
            .and_then(|bytes| layout::parse_music_panel(&bytes))
        {
            Ok(panel) => {
                menu.panels.push(panel);
                let music = menu
                    .buttons
                    .iter()
                    .position(|button| button.action == MenuAction::Music);
                let history = menu
                    .buttons
                    .iter()
                    .position(|button| button.action == MenuAction::History);
                if let (Some(music), Some(history)) = (music, history) {
                    // The 1280 XML reverses these slots relative to the retail
                    // menu and the 1440 XML. Keep navigation in visual order.
                    if menu.buttons[music].rect.x > menu.buttons[history].rect.x {
                        let x = menu.buttons[music].rect.x;
                        menu.buttons[music].rect.x = menu.buttons[history].rect.x;
                        menu.buttons[history].rect.x = x;
                    }
                    if music > history {
                        menu.buttons.swap(music, history);
                    }
                }
            }
            Err(error) => {
                log::warn!("PAL5Q start menu: {music_path} unavailable: {error}");
                menu.buttons
                    .retain(|button| button.action != MenuAction::Music);
            }
        }
    }
    menu
}

fn synthetic_layout(widescreen: bool) -> MenuLayout {
    let (width, height, y, positions) = if widescreen {
        (
            1440.0,
            900.0,
            393.0,
            [703.0, 778.0, 853.0, 930.0, 1010.0, 1084.0, 1162.0],
        )
    } else {
        (
            1280.0,
            1024.0,
            455.0,
            [623.0, 698.0, 773.0, 850.0, 930.0, 1004.0, 1082.0],
        )
    };
    let buttons = [
        (MenuAction::Dlc, positions[0], 9200, 9201, 9202, 9203),
        (MenuAction::NewGame, positions[1], 2721, 2722, 2723, 2721),
        (MenuAction::LoadGame, positions[2], 2792, 2793, 2794, 2792),
        (MenuAction::CgReplay, positions[3], 2780, 2781, 2782, 2780),
        (MenuAction::History, positions[4], 2784, 2785, 2786, 2784),
        (MenuAction::Info, positions[5], 2788, 2789, 2790, 2788),
        (MenuAction::Quit, positions[6], 2796, 2797, 2798, 2796),
    ]
    .map(
        |(action, x, normal, hover, down, disabled)| layout::MenuButton {
            action,
            rect: Rect {
                x,
                y,
                width: 128.0,
                height: 512.0,
            },
            pictures: layout::PictureStates {
                normal,
                hover,
                down,
                disabled,
            },
            enabled: true,
            down_sound: 1046,
        },
    )
    .to_vec();
    MenuLayout {
        width,
        height,
        buttons,
        panels: Vec::new(),
        save_load: None,
        ask_box: None,
    }
}

impl IDirectorImpl for Pal5StartMenuDirector {
    fn activate(&self) {
        log::info!("PAL5 start menu activated");
        self.scene_frame_started.set(false);
        if self.returning && !self.scene_pushed.get() {
            if let Some(title) = self.title_scene.borrow().as_ref() {
                self.scene_manager.push_scene(title.scene.clone());
                self.scene_pushed.set(true);
            }
        }
    }

    fn update(&self, delta_sec: f32) -> Option<ComRc<IDirector>> {
        // The first update's delta includes asset loading, not visible animation time.
        if !self.harbor_hull_frozen.get()
            && self.game == GameType::PAL5Q
            && (!self.returning || self.scene_frame_started.get())
            && let Some(world) = &self.world
        {
            world.advance_water_time(delta_sec);
        }
        let new_game = self.new_game.replace(false);
        if self.game == GameType::PAL5Q && new_game {
            self.new_game_fade.set(Some(0.0));
            if let Some(world) = &self.world {
                world.stop_presentation();
            }
        } else if let Some(elapsed) = self.new_game_fade.get() {
            let elapsed = elapsed + delta_sec.max(0.0);
            self.new_game_fade.set(Some(elapsed));
            self.audio.set_music_gain(1.0 - elapsed.min(1.0));
            if elapsed >= super::PREQUEL_TITLE_FADE_WAIT {
                return Some(ComRc::<IDirector>::from_object(
                    Pal5TransitionDirector::new(
                        self.app.clone(),
                        &self.asset_path,
                        self.game,
                        TransitionAction::PrequelNewGame,
                        self.texture_cache.clone(),
                    )
                    .with_title_water_time(self.title_water_time()),
                ));
            }
        }
        let intro_elapsed = self.intro_elapsed.get();
        let reveal = self.flash.as_ref().map_or(0.0, FlashTimeline::scene_reveal);
        if !self.harbor_hull_frozen.get()
            && let Some(elapsed) = intro_elapsed.or(self.returning.then_some(reveal))
            && let Some(title_scene) = self.title_scene.borrow_mut().as_mut()
        {
            title_scene.update_effects(elapsed >= reveal, delta_sec);
        }
        let scene_ready =
            intro_elapsed.is_some_and(|elapsed| self.game != GameType::PAL5Q || elapsed >= reveal);
        if !self.harbor_hull_frozen.get()
            && self.game == GameType::PAL5Q
            && intro_elapsed.is_some_and(|elapsed| elapsed > 0.0)
        {
            if self.new_game_fade.get().is_none()
                && let Some(world) = &self.world
            {
                world.step_passive(delta_sec, self.audio.music_id());
            }
            if let Some(world) = &self.world {
                // The first logo frame still carries the preceding splash or load delta.
                world.advance_sky(delta_sec);
            }
        }
        if scene_ready && self.scene_frame_started.replace(true) {
            if let Some(title_scene) = self.title_scene.borrow_mut().as_mut() {
                if !self.scene_pushed.get() {
                    log::debug!(
                        "PAL5 title animation clock started (frame delta: {delta_sec:.3}s)"
                    );
                    self.scene_manager.push_scene(title_scene.scene.clone());
                    self.scene_pushed.set(true);
                }
                if self.game == GameType::PAL5 {
                    title_scene.advance_sky(delta_sec);
                }
                if !self.harbor_hull_frozen.get() {
                    title_scene.update_camera(delta_sec);
                }
                if let Some(world) = &self.world {
                    if self.harbor_hull_capture.replace(false) {
                        if world
                            .context()
                            .borrow_mut()
                            .seek_harbor_hull_capture(2.597_354_4)
                        {
                            // Invert the reflection at water Y=10 to target the retained mirror eye.
                            let eye = Vec3::new(7754.7124, 258.57623, 2848.5762);
                            let look = Vec3::new(
                                eye.x + 0.21191223,
                                eye.y + 0.20348097,
                                eye.z + 0.9558694,
                            );
                            {
                                use radiance::comdef::ISceneExt;
                                let mut camera = title_scene.scene.camera_mut();
                                camera.transform_mut().set_position(&eye).look_at(&look);
                                camera.set_perspective_half_tans(1.4333334, 0.80625004);
                                camera.set_clip_planes(10.0, 5000.0);
                            }
                            title_scene
                                .scene
                                .inner::<CoreScene>()
                                .set_capture_clock(Some(SceneCaptureClock {
                                    // Publish the sought pose to the mesh palettes before freezing.
                                    step: Some(0.0),
                                    elapsed: std::time::Duration::ZERO,
                                }));
                            self.harbor_hull_frozen.set(true);
                            world.sync_camera_view(0.0);
                            log::info!("PAL5Q harbor hull capture frozen at retail idle sample");
                        } else {
                            log::warn!("PAL5Q harbor hull capture could not seek ship 527");
                        }
                    }
                    if !self.harbor_hull_frozen.get() {
                        world.sync_camera_view(delta_sec);
                    }
                }
            }
        }
        if let Some(slot) = self.pending_load_slot.take() {
            let transition = Pal5TransitionDirector::new(
                self.app.clone(),
                &self.asset_path,
                self.game,
                TransitionAction::LoadSlot(slot),
                self.texture_cache.clone(),
            )
            .with_title_water_time(self.title_water_time());
            return Some(ComRc::<IDirector>::from_object(transition));
        }
        if let Some(script) = self.pending_dlc.take() {
            let transition = Pal5TransitionDirector::new(
                self.app.clone(),
                &self.asset_path,
                self.game,
                TransitionAction::Dlc(script, self.audio.take_music()),
                self.texture_cache.clone(),
            );
            return Some(ComRc::<IDirector>::from_object(transition));
        }
        if !new_game || self.game == GameType::PAL5Q {
            return None;
        }
        let transition = Pal5TransitionDirector::new(
            self.app.clone(),
            &self.asset_path,
            self.game,
            TransitionAction::NewGame(self.audio.take_music()),
            self.texture_cache.clone(),
        );
        Some(ComRc::<IDirector>::from_object(transition))
    }

    fn deactivate(&self) {
        self.video_player.borrow_mut().stop();
        self.audio.stop_all();
        if let Some(world) = &self.world {
            world.stop_presentation();
        }
        self.ui
            .ui()
            .set_mouse_cursor(Some(imgui::MouseCursor::Arrow));
        if self.scene_pushed.replace(false) {
            self.scene_manager.pop_scene();
        }
    }
}

impl IUiLayerImpl for Pal5StartMenuDirector {
    fn render(&self, ui: ComRc<IUiHost>, delta_sec: f32) {
        self.audio.update();
        if self.video_player.borrow().get_state() == VideoStreamState::Playing {
            let input = self.input.borrow();
            let escape = input.get_key_state(Key::Escape).pressed();
            let controller_back = input.get_key_state(Key::GamePadEast).pressed();
            if escape
                || (self.game != GameType::PAL5Q && input.get_key_state(Key::Space).pressed())
                || controller_back
            {
                self.video_player.borrow_mut().stop();
                if self.game != GameType::PAL5Q || controller_back {
                    return;
                }
            } else {
                if self.game == GameType::PAL5Q {
                    self.app.engine().borrow().skip_scene_draw_this_frame();
                }
                let source_size = self.video_player.borrow().get_source_size();
                if let Some(source_size) = source_size {
                    let texture = *self.movie_texture.borrow();
                    let ui = self.ui.ui();
                    let mut player = self.video_player.borrow_mut();
                    let next = if self.game == GameType::PAL5Q {
                        let viewport = ui.io().display_size;
                        shared::utils::show_video_window(
                            ui,
                            &mut player,
                            texture,
                            viewport,
                            viewport,
                        )
                    } else {
                        shared::utils::play_movie(ui, &mut player, texture, source_size, false)
                    };
                    *self.movie_texture.borrow_mut() = next;
                }
                let cursor = match self.screen.get() {
                    MenuScreen::Root => None,
                    MenuScreen::Panel(_) => Some(imgui::MouseCursor::Arrow),
                };
                self.ui.ui().set_mouse_cursor(cursor);
                return;
            }
        }
        if self.movie_bgm_paused.replace(false) {
            self.audio.play_music(self.theme_music());
        }
        ui.begin_window_fullscreen("##pal5_start_menu", 128);
        self.render_menu(&ui, delta_sec);
        ui.end_window_fullscreen();
        if let Some(elapsed) = self.new_game_fade.get() {
            let alpha = elapsed.min(1.0);
            if let Some(texture) = self.fade_overlay {
                // Queue after the logo overlays, which Vulkan draws after ImGui.
                draw_overlay_image(
                    texture,
                    [
                        -1.0,
                        -1.0,
                        ui.display_size_x() as f32 + 1.0,
                        ui.display_size_y() as f32 + 1.0,
                    ],
                    [0.0, 0.0, 1.0, 1.0],
                    [1.0, 1.0, 1.0, alpha],
                    0.0,
                    OverlayBlend::Alpha,
                    false,
                );
            } else {
                let frame = self.ui.ui();
                frame
                    .get_foreground_draw_list()
                    .add_rect([0.0, 0.0], frame.io().display_size, [0.0, 0.0, 0.0, alpha])
                    .filled(true)
                    .build();
            }
        }
        self.ui.ui().set_mouse_cursor(None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TitleTestApplication;
    radiance::ComObject_Application!(super::TitleTestApplication);

    impl radiance::comdef::IComponentContainerImpl for TitleTestApplication {
        fn add_component(&self, _: uuid::Uuid, _: ComRc<radiance::comdef::IComponent>) {
            unreachable!()
        }
        fn get_component(&self, _: uuid::Uuid) -> Option<ComRc<radiance::comdef::IComponent>> {
            unreachable!()
        }
        fn remove_component(&self, _: uuid::Uuid) -> Option<ComRc<radiance::comdef::IComponent>> {
            unreachable!()
        }
    }

    impl radiance::comdef::IApplicationImpl for TitleTestApplication {
        fn initialize(&self) {
            unreachable!()
        }
        fn run(&self) {
            unreachable!()
        }
        fn request_exit(&self) {
            unreachable!()
        }
        fn dpi_scale(&self) -> f32 {
            1.
        }
    }

    struct TitleTestFactory;

    impl ComponentFactory for TitleTestFactory {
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
            _: &radiance::rendering::MaterialDef,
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
        fn create_video_player(&self) -> Box<VideoPlayer> {
            unreachable!()
        }
    }

    #[test]
    fn retained_ui_acceptance_pal5q_title_cancels_background_press_across_gallery() {
        use radiance::{
            audio::SoftwareAudioEngine,
            input::{Axis, AxisState, KeyState, SyntheticInputBridge},
            scene::DefaultSceneManager,
        };
        use radiance_scripting::services::ui_host_recording::RecordingUiHost;

        let _imgui = crate::openpal5::IMGUI_TEST_LOCK.lock().unwrap();

        struct NoInput;
        impl InputEngine for NoInput {
            fn get_key_state(&self, _: Key) -> KeyState {
                KeyState::default()
            }
            fn get_axis_state(&self, _: Axis) -> AxisState {
                AxisState::default()
            }
        }

        let panel = layout::parse_music_panel(
            br#"<Head><Planemusic Left="50" Top="50" Width="400" Height="300">
                <ButtonReturn Left="20" Top="20" Width="80" Height="40" Enabled="1"/>
                </Planemusic></Head>"#,
        )
        .unwrap();
        let button = |action, x| layout::MenuButton {
            action,
            rect: Rect::new(x, 450., 100., 60.),
            pictures: layout::PictureStates {
                normal: 1,
                hover: 1,
                down: 1,
                disabled: 1,
            },
            enabled: true,
            down_sound: 0,
        };
        let layout = MenuLayout {
            width: 800.,
            height: 600.,
            buttons: vec![
                button(MenuAction::NewGame, 600.),
                button(MenuAction::Music, 100.),
            ],
            panels: vec![panel],
            save_load: None,
            ask_box: None,
        };
        let vfs = Rc::new(MiniFs::new(false));
        let input = Rc::new(RefCell::new(SyntheticInputBridge::new(Rc::new(
            RefCell::new(NoInput),
        ))));
        let menu = Pal5StartMenuDirector {
            app: ComRc::from_object(TitleTestApplication),
            scene_manager: ComRc::from_object(DefaultSceneManager::new()),
            input: input.clone(),
            audio: Pal5AudioPlayer::new(
                vfs.clone(),
                Rc::new(SoftwareAudioEngine::new_headless(44100)),
            ),
            ui: Rc::new(UiManager::new_headless()),
            vfs: vfs.clone(),
            component_factory: Rc::new(TitleTestFactory),
            video_player: RefCell::new(Box::new(VideoPlayer::new())),
            movie_texture: RefCell::default(),
            movie_bgm_paused: Cell::default(),
            asset_path: String::new(),
            game: GameType::PAL5Q,
            widescreen_layout: layout.clone(),
            standard_layout: layout,
            title_scene: RefCell::default(),
            world: None,
            returning: false,
            texture_cache: None,
            scene_pushed: Cell::default(),
            scene_frame_started: Cell::default(),
            harbor_hull_capture: Cell::default(),
            harbor_hull_frozen: Cell::default(),
            logo: None,
            fade_overlay: None,
            button_masks: HashMap::new(),
            flash: None,
            splash: None,
            intro_elapsed: Cell::new(Some(1.)),
            sprites: HashMap::new(),
            _textures: Vec::new(),
            button_runtime: RefCell::new(vec![ButtonRuntime::default(), ButtonRuntime::default()]),
            root_button_fade: Cell::default(),
            flash_dissolves: RefCell::default(),
            pressed_action: Cell::default(),
            panel_state: RefCell::default(),
            cg_available: Cell::default(),
            dlc_chapters: Vec::new(),
            focused_button: Cell::default(),
            keyboard_focus: Cell::default(),
            screen: Cell::new(MenuScreen::Root),
            pending_dlc: Cell::default(),
            pending_load_slot: Cell::default(),
            music_gallery: Some(music::MusicGallery::load(&vfs)),
            save_slots: RefCell::default(),
            save_portraits: HashMap::new(),
            save_thumbnail_uploader: None,
            new_game: Cell::default(),
            new_game_fade: Cell::default(),
        };
        let (recording, ui) = RecordingUiHost::create();
        recording.set_display_size(800, 600);
        let frame = |point, clicked, held, key| {
            *recording.mouse_pos.borrow_mut() = point;
            recording.mouse_clicked_buttons.borrow_mut()[0] = clicked;
            recording.set_mouse_down(held);
            if let Some(key) = key {
                input.borrow().tap(key);
            }
            menu.render_menu(&ui, 0.016);
            input.borrow().end_frame();
        };
        let new_game = (650., 480.);
        frame(new_game, true, true, None);
        assert_eq!(menu.pressed_action.get(), Some(MenuAction::NewGame));
        frame((0., 0.), false, true, Some(Key::GamePadDPadRight));
        frame((0., 0.), false, true, Some(Key::GamePadSouth));
        assert!(matches!(
            menu.screen.get(),
            MenuScreen::Panel(PanelKind::Music)
        ));

        frame(new_game, false, true, Some(Key::GamePadEast));
        assert!(matches!(menu.screen.get(), MenuScreen::Root));
        frame(new_game, false, false, None);
        assert!(
            !menu.new_game.get(),
            "the old title press must not survive the gallery"
        );

        frame((150., 480.), true, true, None);
        frame((150., 480.), false, false, None);
        assert!(matches!(
            menu.screen.get(),
            MenuScreen::Panel(PanelKind::Music)
        ));
        frame(new_game, true, true, None);
        frame(new_game, false, false, None);
        assert!(
            !menu.new_game.get(),
            "the title must not receive clicks under the gallery"
        );
        frame((0., 0.), false, false, Some(Key::GamePadEast));
        frame(new_game, true, true, None);
        frame(new_game, false, false, None);
        assert!(
            menu.new_game.get(),
            "a new press works after the gallery closes"
        );
    }

    #[test]
    fn save_thumbnail_rejects_bad_data_and_unexpected_dimensions() {
        assert!(decode_save_thumbnail(b"invalid image").is_err());
        assert!(decode_save_thumbnail(&vec![0; 32 * 1024 + 1]).is_err());
        let mut png = Vec::new();
        image::DynamicImage::ImageRgba8(image::RgbaImage::new(1, 1))
            .write_to(&mut png, image::ImageOutputFormat::Png)
            .unwrap();
        assert!(decode_save_thumbnail(&png).is_err());
    }

    #[test]
    fn fallback_preserves_original_layouts() {
        let widescreen = synthetic_layout(true);
        assert_eq!((widescreen.width, widescreen.height), (1440.0, 900.0));
        assert_eq!(widescreen.buttons[0].rect.x, 703.0);
        assert_eq!(widescreen.buttons[6].rect.x, 1162.0);

        let standard = synthetic_layout(false);
        assert_eq!((standard.width, standard.height), (1280.0, 1024.0));
        assert_eq!(standard.buttons[0].rect.x, 623.0);
        assert_eq!(standard.buttons[6].rect.x, 1082.0);
    }

    #[test]
    fn button_replays_open_and_close_without_looping_idle() {
        let mut runtime = ButtonRuntime::default();
        let sequence = |base| {
            (0..3)
                .map(|u| SpriteFrame {
                    texture_com_id: u + base,
                    u0: u as f32,
                    v0: 0.0,
                    u1: 0.0,
                    v1: 0.0,
                })
                .collect::<Vec<_>>()
        };
        let sprites = HashMap::from([(42, sequence(1)), (43, sequence(4)), (44, sequence(7))]);
        let pictures = layout::PictureStates {
            normal: 42,
            hover: 43,
            down: 44,
            disabled: 42,
        };
        let image = |runtime: &ButtonRuntime, pressed| {
            runtime
                .frame(&sprites, pictures, true, pressed)
                .unwrap()
                .texture_com_id
        };
        runtime.advance(false, 1.0);
        assert_eq!(image(&runtime, false), 1);
        runtime.advance(true, 1.0);
        assert_eq!(image(&runtime, false), 1);
        runtime.advance(true, 1.1 / MENU_ANIMATION_FPS);
        assert_eq!(image(&runtime, false), 2);
        assert_eq!(image(&runtime, true), 7);
        runtime.advance(true, 1.0);
        assert_eq!(image(&runtime, false), 3);
        runtime.advance(false, 1.0);
        assert_eq!(image(&runtime, false), 4);
        runtime.advance(false, 1.0);
        assert_eq!(image(&runtime, false), 1);
    }

    #[test]
    fn hit_test_excludes_right_and_bottom_edges() {
        let rect = Rect {
            x: 10.0,
            y: 20.0,
            width: 30.0,
            height: 40.0,
        };
        assert!(rect.contains(10.0, 20.0));
        assert!(rect.contains(39.9, 59.9));
        assert!(!rect.contains(40.0, 30.0));
        assert!(!rect.contains(30.0, 60.0));
    }

    #[test]
    fn root_button_fade_truncates_each_update_and_caps_packed_alpha() {
        let mut fade = RootButtonFade::default();
        fade = fade
            .advance(1.0 / 60.0)
            .advance(1.0 / 60.0)
            .advance(1.0 / 60.0);
        assert_eq!(fade.alpha(), 12.0 / 255.0);
        fade = fade.advance(1.0 / 300.0);
        assert_eq!(fade.alpha(), 13.0 / 255.0);
        fade = fade.advance(2.0);
        assert_eq!(fade.advance(1.0 / 60.0).alpha(), 254.0 / 255.0);
    }
}
