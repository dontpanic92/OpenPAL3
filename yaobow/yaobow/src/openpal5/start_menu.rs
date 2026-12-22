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
use radiance::radiance::UiManager;
use radiance::rendering::{ComponentFactory, VideoPlayer};
use radiance::scene::CoreScene;
use radiance::video::VideoStreamState;
use radiance_scripting::comdef::services::ISprite;
use radiance_scripting::services::{
    ImguiTextureCache, sprite::SpriteUploader, texture_cache::next_handle_com_id,
    ui_host::draw_overlay_image,
};

use super::context::{Pal5SaveData, Pal5ScriptContext, SAVE_THUMBNAIL_SIZE};
use super::transition::{Pal5TransitionDirector, TransitionAction};
use shared::GameType;

mod audio;
pub(super) mod flash;
mod harbor;
pub(super) mod layout;
mod panels;
mod scene;

use audio::{MenuAudio, PREQUEL_TITLE_TRACK};
use flash::{
    DISSOLVE_LEVELS, FlashFrame, FlashTimeline, FlashTrack, PrequelButtonFade, PrequelDissolves,
    StartupSplash,
};
use harbor::HarborScript;
use layout::{MenuAction, MenuLayout, PanelKind, Rect};
use panels::music;
use scene::TitleScene;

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
    center: [f32; 2],
}

impl ButtonHitMask {
    fn new(image: &image::RgbaImage) -> Self {
        let (width, height) = image.dimensions();
        let mut min = [width, height];
        let mut max = [0, 0];
        let opaque = image
            .enumerate_pixels()
            .map(|(x, y, pixel)| {
                if pixel[3] < 128 {
                    return false;
                }
                min[0] = min[0].min(x);
                min[1] = min[1].min(y);
                max[0] = max[0].max(x + 1);
                max[1] = max[1].max(y + 1);
                true
            })
            .collect();
        let center = if max[0] > min[0] {
            [
                (min[0] + max[0]) as f32 / (2 * width) as f32,
                (min[1] + max[1]) as f32 / (2 * height) as f32,
            ]
        } else {
            [0.5; 2]
        };
        Self {
            width,
            height,
            opaque,
            center,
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
    audio: MenuAudio,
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
    harbor_script: RefCell<Option<HarborScript>>,
    harbor_return: bool,
    texture_cache: Option<super::TitleTextureCache>,
    scene_pushed: Cell<bool>,
    scene_frame_started: Cell<bool>,
    logo: Option<SpriteFrame>,
    fade_overlay: Option<i32>,
    button_masks: HashMap<u32, ButtonHitMask>,
    flash: Option<FlashTimeline>,
    splash: Option<StartupSplash>,
    intro_elapsed: Cell<Option<f32>>,
    sprites: HashMap<u32, SpriteSequence>,
    _textures: Vec<UploadedTexture>,
    button_runtime: RefCell<Vec<ButtonRuntime>>,
    prequel_button_fade: Cell<PrequelButtonFade>,
    prequel_dissolves: RefCell<PrequelDissolves>,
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

    pub(super) fn return_to_harbor(
        app: ComRc<IApplication>,
        asset_path: &str,
        texture_cache: Option<super::TitleTextureCache>,
        water_time: f32,
    ) -> Self {
        let title = Self::with_entry(app, asset_path, GameType::PAL5Q, texture_cache, true);
        if let Some(scene) = title.title_scene.borrow().as_ref() {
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
        harbor_return: bool,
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
        let title_scene = TitleScene::load(vfs.clone(), component_factory.clone(), game);
        let harbor_script = title_scene
            .as_ref()
            .filter(|_| game == GameType::PAL5Q)
            .and_then(|title| {
                match HarborScript::load(
                    &app.engine().borrow(),
                    vfs.clone(),
                    title.scene.clone(),
                    asset_path,
                ) {
                    Ok(script) => Some(script),
                    Err(error) => {
                        log::warn!("PAL5Q title harbor script unavailable: {error:#}");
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

        let flash = if harbor_return {
            FlashTimeline::load_harbor_return(&vfs)
        } else {
            FlashTimeline::load(&vfs, game)
        }
        .map_err(|error| log::warn!("PAL5 start menu: title intro unavailable: {error}"))
        .ok();
        let splash = if harbor_return {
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
        let save_portraits = if game == GameType::PAL5Q {
            load_save_portraits(&vfs)
                .map_err(|error| log::warn!("PAL5Q save cards: cannot read portraits: {error:#}"))
                .unwrap_or_default()
        } else {
            HashMap::new()
        };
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
            audio: MenuAudio::new(vfs.clone(), audio_engine),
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
            harbor_script: RefCell::new(harbor_script),
            title_scene: RefCell::new(title_scene),
            harbor_return,
            texture_cache,
            scene_pushed: Cell::new(false),
            scene_frame_started: Cell::new(false),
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
            prequel_button_fade: Cell::default(),
            prequel_dissolves: RefCell::default(),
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
        input.get_key_state(Key::Space).pressed()
            || input.get_key_state(Key::Escape).pressed()
            || input.get_key_state(Key::GamePadEast).pressed()
            || ui.mouse_clicked(0)
    }

    fn draw_flash<'a>(
        &self,
        ui: &ComRc<IUiHost>,
        scale: f32,
        samples: impl Iterator<Item = (&'a FlashTrack, FlashFrame, usize)>,
    ) {
        let mut kinds = Vec::new();
        let mut textures = Vec::new();
        let mut commands = Vec::new();
        let center_x = ui.display_size_x() as f32 * 0.5;
        let center_y = ui.display_size_y() as f32 * 0.5;
        for (track, frame, level) in samples {
            let Some(sprite) = track
                .sprite_id
                .checked_sub(1)
                .and_then(|id| self.sprites.get(&id))
                .and_then(|frames| frames.get(level).or_else(|| frames.first()))
            else {
                continue;
            };
            let x0 = center_x + frame.x0 * scale;
            let y0 = center_y + frame.y0 * scale;
            let x1 = center_x + frame.x1 * scale;
            let y1 = center_y + frame.y1 * scale;
            if track.additive {
                ui.image_rect_additive(
                    sprite.texture_com_id,
                    x0,
                    y0,
                    x1,
                    y1,
                    sprite.u0,
                    sprite.v0,
                    sprite.u1,
                    sprite.v1,
                    1.0,
                    1.0,
                    1.0,
                    frame.alpha,
                );
                continue;
            }
            kinds.push(i32::from(frame.rotation.abs() > f32::EPSILON));
            textures.push(sprite.texture_com_id);
            commands.extend_from_slice(&[
                x0,
                y0,
                x1,
                y1,
                sprite.u0,
                sprite.v0,
                sprite.u1,
                sprite.v1,
                (x0 + x1) * 0.5,
                (y0 + y1) * 0.5,
                frame.rotation,
                frame.alpha,
            ]);
        }
        ui.image_batch(&kinds, &textures, &commands);
    }

    fn draw_prequel_flash(
        &self,
        ui: &ComRc<IUiHost>,
        scale: f32,
        timeline: &FlashTimeline,
        elapsed: f32,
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
        for (track, frame, threshold) in
            timeline.sample_prequel(elapsed, &self.prequel_dissolves.borrow())
        {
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
                self.draw_flash(ui, scale, splash.sample(elapsed));
                return;
            }
            log::debug!("PAL5 title first UI frame (startup delta: {delta_sec:.3}s)");
            self.audio.play_music(self.theme_music());
        }
        let mut elapsed = previous.map_or(0.0, |time| time + delta_sec.max(0.0));
        let reveal = self.flash.as_ref().map_or(0.0, FlashTimeline::scene_reveal);
        let ready = self.flash.as_ref().map_or(0.0, FlashTimeline::menu_ready);
        let skipped = self.game != GameType::PAL5Q
            && !starting_splash
            && elapsed < ready
            && self.skip_intro_requested(ui);
        if skipped {
            elapsed = ready;
        }
        self.intro_elapsed.set(Some(elapsed));
        let prequel_intro = self.game == GameType::PAL5Q && self.flash.is_some();
        let root_was_open = previous.is_some_and(|time| time >= ready);
        if prequel_intro {
            if root_was_open {
                let fade = self.prequel_button_fade.get();
                self.prequel_button_fade.set(fade.advance(delta_sec));
            } else {
                self.prequel_button_fade.set(PrequelButtonFade::default());
            }
        }
        let mut modal_panel = None;
        if let MenuScreen::Panel(kind) = self.screen.get() {
            if let Some(panel) = layout.panels.iter().find(|panel| panel.kind == kind) {
                if self.game == GameType::PAL5Q {
                    modal_panel = Some(panel);
                } else {
                    self.render_panel(ui, panel, scale, offset_x, offset_y, None);
                    return;
                }
            } else {
                self.screen.set(MenuScreen::Root);
            }
        }
        if let Some(flash) = &self.flash {
            if self.game == GameType::PAL5Q {
                flash.advance_prequel_dissolves(
                    &mut self.prequel_dissolves.borrow_mut(),
                    elapsed,
                    if previous.is_some() { delta_sec } else { 0. },
                );
                self.draw_prequel_flash(ui, scale, flash, elapsed, modal_panel.is_some());
            } else {
                self.draw_flash(ui, scale, flash.sample(elapsed));
            }
            if elapsed < reveal || skipped {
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
        let mut pressed_action = self.pressed_action.get();
        let mut runtimes = self.button_runtime.borrow_mut();
        let pointer_focus = if pointer_ready {
            layout.buttons.iter().position(|button| {
                let rect = button.rect.scaled(scale, offset_x, offset_y);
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
        for (index, button) in layout.buttons.iter().enumerate() {
            let rect = button.rect.scaled(scale, offset_x, offset_y);
            let hovered = pointer_focus == Some(index);
            let focused =
                menu_ready && self.keyboard_focus.get() && self.focused_button.get() == index;
            let runtime = &mut runtimes[index];
            runtime.advance(hovered || focused, delta_sec);
            let (alpha, reveal_scale) = self.flash.as_ref().map_or((1.0, 1.0), |flash| {
                if self.game == GameType::PAL5Q {
                    (self.prequel_button_fade.get().alpha(), 1.0)
                } else {
                    flash.button_reveal(index, layout.buttons.len() == 7, elapsed)
                }
            });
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
                let center = self
                    .button_masks
                    .get(&button.pictures.normal)
                    .map_or([0.5; 2], |mask| mask.center);
                let x = rect.x + rect.width * center[0] * (1.0 - reveal_scale);
                let y = rect.y + rect.height * center[1] * (1.0 - reveal_scale);
                let right = x + rect.width * reveal_scale;
                let bottom = y + rect.height * reveal_scale;
                if self.game == GameType::PAL5Q {
                    // Draw above the logo glow, not in the earlier ImGui pass.
                    draw_overlay_image(
                        frame.texture_com_id,
                        [x, y, right, bottom],
                        [frame.u0, frame.v0, frame.u1, frame.v1],
                        [1.0, 1.0, 1.0, alpha],
                        0.0,
                        OverlayBlend::Alpha,
                        modal_panel.is_some(),
                    );
                } else {
                    ui.image_rect_tinted(
                        frame.texture_com_id,
                        x,
                        y,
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
                gallery.render(
                    self,
                    ui,
                    panel,
                    |rect| rect.scaled(scale, offset_x, offset_y),
                    scale,
                );
            } else {
                let load_confirmation = layout
                    .panels
                    .iter()
                    .find(|panel| panel.kind == PanelKind::LoadConfirm);
                self.render_panel(ui, panel, scale, offset_x, offset_y, load_confirmation);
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
                    let unlocked = super::profile::unlocked_cg();
                    self.cg_available
                        .set(available_cg_movies(&self.vfs, |id| unlocked.contains(&id)));
                }
                PanelKind::CgReplay
            }
            MenuAction::History => PanelKind::History,
            MenuAction::Music => {
                if let Some(gallery) = &self.music_gallery {
                    gallery.open(&self.audio);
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
    (i32::from(game != GameType::PAL5Q)..=100)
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
    use encoding::{DecoderTrap, Encoding};

    let bytes = vfs.read_to_end("/Config/Data/cdata.xml")?;
    let text = encoding::all::GBK
        .decode(&bytes, DecoderTrap::Strict)
        .map_err(|error| anyhow::anyhow!("could not decode cdata.xml: {error}"))?;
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
    use encoding::{DecoderTrap, Encoding};
    use fileformats::pal5::mapinfo::MapInfoFile;

    let bytes = vfs.read_to_end("/Config/Data/MapInfo.ini")?;
    let decoded = encoding::all::GBK
        .decode(&bytes, DecoderTrap::Replace)
        .map_err(|error| anyhow::anyhow!("could not decode MapInfo.ini: {error}"))?;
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

fn read_title_atlas(vfs: &MiniFs, stem: &str) -> anyhow::Result<image::RgbaImage> {
    let (bytes, format) = match vfs.read_to_end(&format!("{stem}.dds")) {
        Ok(bytes) => (bytes, image::ImageFormat::Dds),
        Err(dds_error) => (
            vfs.read_to_end(&format!("{stem}.tga"))
                .map_err(|tga_error| {
                    anyhow::anyhow!("could not read DDS ({dds_error}) or TGA ({tga_error})")
                })?,
            image::ImageFormat::Tga,
        ),
    };
    Ok(image::load_from_memory_with_format(&bytes, format)?.to_rgba8())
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
            let image = read_title_atlas(vfs, &atlas)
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

pub(super) fn sprite_pixels(
    vfs: &MiniFs,
    uvlist: &UvListFile,
    id: u32,
    decoded: &mut HashMap<String, image::RgbaImage>,
) -> Option<image::RgbaImage> {
    let frame = uvlist.entries.get(&id)?.frames.first()?;
    let path = format!(
        "/Texture/{}",
        frame.atlas.replace('\\', "/").trim_start_matches('/')
    );
    let image = match decoded.entry(path) {
        std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
        std::collections::hash_map::Entry::Vacant(entry) => {
            let image = read_title_atlas(vfs, entry.key()).ok()?;
            entry.insert(image)
        }
    };
    let x = (frame.u0 * image.width() as f32).round() as u32;
    let y = (frame.v0 * image.height() as f32).round() as u32;
    let right = (frame.u1 * image.width() as f32).round() as u32;
    let bottom = (frame.v1 * image.height() as f32).round() as u32;
    (x < right && y < bottom && right <= image.width() && bottom <= image.height())
        .then(|| image::imageops::crop_imm(image, x, y, right - x, bottom - y).to_image())
}

fn load_dissolve(
    source: image::RgbaImage,
    mask: image::RgbaImage,
    cache: &Rc<RefCell<ImguiTextureCache>>,
    textures: &mut Vec<UploadedTexture>,
) -> Option<SpriteSequence> {
    let (width, height) = source.dimensions();
    let mask = if mask.dimensions() == (width, height) {
        mask
    } else {
        image::imageops::resize(&mask, width, height, image::imageops::FilterType::Triangle)
    };
    // Bake the native two-texture alpha ramp into a single ImGui atlas.
    let columns = 4;
    let rows = (DISSOLVE_LEVELS as u32).div_ceil(columns);
    let mut atlas = image::RgbaImage::new(width * columns, height * rows);
    let mut frames = Vec::with_capacity(DISSOLVE_LEVELS);
    let com_id = next_handle_com_id();
    for level in 0..DISSOLVE_LEVELS {
        let x = level as u32 % columns * width;
        let y = level as u32 / columns * height;
        for (sx, sy, pixel) in source.enumerate_pixels() {
            let mut color = *pixel;
            color[3] = flash::masked_alpha(color[3], mask.get_pixel(sx, sy)[3], level);
            atlas.put_pixel(x + sx, y + sy, color);
        }
        frames.push(SpriteFrame {
            texture_com_id: com_id as i32,
            u0: (x as f32 + 0.5) / atlas.width() as f32,
            v0: (y as f32 + 0.5) / atlas.height() as f32,
            u1: ((x + width) as f32 - 0.5) / atlas.width() as f32,
            v1: ((y + height) as f32 - 0.5) / atlas.height() as f32,
        });
    }
    let pending_forgets = {
        let mut cache = cache.borrow_mut();
        cache.upload_pixels(com_id, atlas.as_raw(), atlas.width(), atlas.height())?;
        cache.pending_forgets_sink()
    };
    textures.push(UploadedTexture {
        texture_com_id: com_id,
        pending_forgets,
    });
    Some(frames)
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
        for track in flash.tracks.iter().filter(|track| track.effect_id != 25) {
            let Some(id) = track.sprite_id.checked_sub(1) else {
                continue;
            };
            if let Some(mask) = track.mask_id.and_then(|id| id.checked_sub(1)) {
                if flash.is_prequel() {
                    ensure_sprite(
                        mask,
                        vfs,
                        uvlist,
                        cache,
                        &mut uploaded,
                        &mut textures,
                        &mut sprites,
                    );
                } else {
                    if let (Some(source), Some(mask_pixels)) = (
                        sprite_pixels(vfs, uvlist, id, &mut decoded),
                        sprite_pixels(vfs, uvlist, mask, &mut decoded),
                    ) && let Some(frames) =
                        load_dissolve(source, mask_pixels, cache, &mut textures)
                    {
                        sprites.insert(id, frames);
                        continue;
                    }
                    if let Some(frames) =
                        load_frame(vfs, uvlist, cache, mask, &mut uploaded, &mut textures)
                    {
                        sprites.insert(id, frames);
                    }
                    continue;
                }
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
                && let Some(image) = sprite_pixels(vfs, uvlist, id, &mut decoded)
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
            ensure_sprite(
                panel.picture,
                vfs,
                uvlist,
                cache,
                &mut uploaded,
                &mut textures,
                &mut sprites,
            );
            for id in panels::picture_ids(panel, dlc_chapters, game) {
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
    let mut menu = load_layout(vfs, variant.path()).unwrap_or_else(|error| {
        log::warn!(
            "{} start menu: {error}; using built-in {variant:?} fallback",
            game.app_name()
        );
        synthetic_layout(widescreen)
    });
    if game == GameType::PAL5Q {
        // Pal5QDLC.ini directs players to the in-game DLC button, not the title menu.
        menu.buttons
            .retain(|button| button.action != MenuAction::Dlc);
        menu.panels.retain(|panel| panel.kind != PanelKind::Dlc);
        match vfs
            .read_to_end("/UI/AskBox.xml")
            .map_err(anyhow::Error::from)
            .and_then(|bytes| layout::parse_load_confirmation(&bytes))
        {
            Ok(panel) => menu.panels.push(panel),
            Err(error) => log::warn!("PAL5Q start menu: load confirmation unavailable: {error}"),
        }
        match vfs
            .read_to_end(variant.music_path())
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
                log::warn!(
                    "PAL5Q start menu: {} unavailable: {error}",
                    variant.music_path()
                );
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
    }
}

impl IDirectorImpl for Pal5StartMenuDirector {
    fn activate(&self) {
        log::info!("PAL5 start menu activated");
        self.scene_frame_started.set(false);
        if self.harbor_return && !self.scene_pushed.get() {
            if let Some(title) = self.title_scene.borrow().as_ref() {
                self.scene_manager.push_scene(title.scene.clone());
                self.scene_pushed.set(true);
            }
        }
    }

    fn update(&self, delta_sec: f32) -> Option<ComRc<IDirector>> {
        // The first update's delta includes asset loading, not visible animation time.
        if self.game == GameType::PAL5Q
            && (!self.harbor_return || self.scene_frame_started.get())
            && let Some(title_scene) = self.title_scene.borrow().as_ref()
        {
            title_scene.advance_water_time(delta_sec);
        }
        let new_game = self.new_game.replace(false);
        if self.game == GameType::PAL5Q && new_game {
            self.new_game_fade.set(Some(0.0));
            if let Some(script) = self.harbor_script.borrow_mut().as_mut() {
                script.stop_sounds();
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
        if let Some(elapsed) = intro_elapsed.or(self.harbor_return.then_some(reveal))
            && let Some(title_scene) = self.title_scene.borrow_mut().as_mut()
        {
            title_scene.update_effects(elapsed >= reveal, delta_sec);
        }
        let scene_ready =
            intro_elapsed.is_some_and(|elapsed| self.game != GameType::PAL5Q || elapsed >= reveal);
        if self.game == GameType::PAL5Q && intro_elapsed.is_some_and(|elapsed| elapsed > 0.0) {
            if self.new_game_fade.get().is_none()
                && let Some(script) = self.harbor_script.borrow_mut().as_mut()
            {
                script.update(delta_sec, self.audio.music_id());
            }
            if let Some(title_scene) = self.title_scene.borrow_mut().as_mut() {
                // The first logo frame still carries the preceding splash or load delta.
                title_scene.advance_sky(delta_sec);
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
                title_scene.update(delta_sec);
                if self.game == GameType::PAL5Q {
                    let renderer = self.app.engine().borrow().rendering_engine();
                    title_scene.update_camera_effects(delta_sec, &mut *renderer.borrow_mut());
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
        if let Some(script) = self.harbor_script.borrow_mut().as_mut() {
            script.stop_sounds();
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

#[cfg(all(test, windows))]
fn verify_installed_menu_uploads(vfs: &MiniFs, factory: Rc<dyn ComponentFactory>) {
    let standard = load_layout(vfs, layout::LayoutVariant::Standard.path()).unwrap();
    let widescreen = load_layout(vfs, layout::LayoutVariant::Widescreen.path()).unwrap();
    let uvlist = UvListFile::read(&vfs.read_to_end("/Config/uvlist.tb").unwrap()).unwrap();
    let flash = FlashTimeline::load(vfs, GameType::PAL5).unwrap();
    let splash = StartupSplash::load(vfs, GameType::PAL5).unwrap();
    let cache = Rc::new(RefCell::new(ImguiTextureCache::new(factory)));
    let dlc = panels::load_dlc(vfs);
    let (logo, sprites, _textures, masks) = load_assets(
        vfs,
        &uvlist,
        &cache,
        GameType::PAL5,
        [&standard, &widescreen],
        Some(&flash),
        Some(&splash),
        &dlc,
        &HashMap::new(),
    );
    assert!(logo.is_some());
    for (track, _, _) in flash.sample(10.0) {
        let frames = &sprites[&(track.sprite_id - 1)];
        assert_eq!(
            frames.len(),
            if track.mask_id.is_some() {
                DISSOLVE_LEVELS
            } else {
                1
            }
        );
    }
    assert!(masks.contains_key(&2721));
    assert_eq!(sprites[&2722].len(), 30);
    for id in splash.tracks.iter().map(|track| track.sprite_id - 1) {
        assert!(
            sprites.contains_key(&id),
            "missing startup splash sprite {id}"
        );
    }
    for id in [2623, 2653, 2375, 2376, 2315, 2822, 9218] {
        assert!(sprites.contains_key(&id), "missing panel sprite {id}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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

    #[cfg(windows)]
    #[test]
    #[ignore = "requires PAL5Q_ASSET_PATH, a Bink decoder, Vulkan and OpenAL; opens an owned window"]
    fn installed_prequel_logo_flash_hands_off_to_the_harbor() {
        use crate::openpal5::profile;
        use radiance::application::Application;
        use radiance::comdef::{IEntityExt, ISceneExt};
        use radiance::imgui::MouseInput;
        use radiance::input::SyntheticInputBridge;
        use radiance::rendering::{RenderingEngineOptions, SceneScaleMode};
        use radiance_scripting::UiManagerImmediateExt;

        shared::video::register_opengb_video_decoders();
        let root = std::env::var("PAL5Q_ASSET_PATH").expect("PAL5Q_ASSET_PATH");
        let options = if std::env::var_os("PAL5_TITLE_LOGICAL").is_some() {
            RenderingEngineOptions {
                scene_scale_mode: SceneScaleMode::Logical,
                logical_extent: Some((1280, 960)),
            }
        } else {
            RenderingEngineOptions::default()
        };
        let test_panic_hook = std::panic::take_hook();
        let app = ComRc::<IApplication>::from_object(Application::with_options(options));
        std::panic::set_hook(test_panic_hook);
        let callback_app = app.clone();
        app.add_engine_ready_callback(Box::new(move || {
            let app = callback_app;
            let cache = radiance_scripting::install_imgui_ui_renderer(&app);
            let engine = app.engine();
            let engine = engine.borrow();
            let manager = engine.scene_manager();
            let mut title = Pal5StartMenuDirector::new(
                app.clone(),
                &root,
                GameType::PAL5Q,
                Some(cache),
            );
            let input = Rc::new(RefCell::new(SyntheticInputBridge::new(title.input.clone())));
            title.input = input.clone();
            let director = ComRc::<IDirector>::from_object(title);
            manager.set_director(director.clone());
            let title = director.inner::<Pal5StartMenuDirector>();
            assert!(
                title.splash.is_some(),
                "all five startup sprites must upload"
            );
            let load_panel = title
                .widescreen_layout
                .panels
                .iter()
                .find(|panel| panel.kind == PanelKind::Load)
                .unwrap();
            for id in panels::picture_ids(load_panel, &[], GameType::PAL5Q) {
                assert!(title.sprites.contains_key(&id), "missing Load sprite {id}");
            }
            assert!(
                title.sprites.contains_key(&panels::PREQUEL_CG_FRAME),
                "missing Prequel CG card frame"
            );
            {
                use radiance::comdef::{IArmatureComponent, ISkyboxComponent};
                use radiance::components::mesh::skinned_mesh::ArmatureComponent;

                let scene = title.title_scene.borrow().as_ref().unwrap().scene.clone();
                let sky = scene
                    .entities()
                    .into_iter()
                    .find(|entity| entity.get_component(ISkyboxComponent::uuid()).is_some())
                    .unwrap();
                let ship = scene
                    .entities()
                    .into_iter()
                    .find(|entity| {
                        let p = entity.transform().borrow().position();
                        [p.x, p.y, p.z] == [7180., -40., 4245.]
                    })
                    .expect("ship 527 at its authored mooring");
                let armature = ship
                    .get_component(IArmatureComponent::uuid())
                    .unwrap()
                    .query_interface::<IArmatureComponent>()
                    .unwrap();
                assert!(title.update(32.0).is_none());
                let world = scene.inner::<radiance::scene::CoreScene>();
                assert_eq!(world.water_time(), Some(0.0));
                assert!(title.update(0.125).is_none());
                assert_eq!(world.water_time(), Some(0.125));
                let initial_sky = *sky.transform().borrow().matrix();
                assert_eq!(initial_sky[0][2], 0.0);
                title.intro_elapsed.set(Some(0.0));
                assert!(title.update(1.0).is_none());
                assert_eq!(sky.transform().borrow().matrix()[0][2], 0.0);
                title.intro_elapsed.set(Some(10.0));
                assert!(title.update(10.0).is_none());
                let yaw = sky.transform().borrow().matrix()[0][2].asin().to_degrees();
                assert!((yaw - 2.0).abs() < 1e-5, "retail sky rotates during the logo");
                sky.transform().borrow_mut().set_matrix(initial_sky);
                world.set_water_time(0.125);
                title.intro_elapsed.set(None);
                assert!(!title.scene_pushed.get());
                assert!(
                    armature.inner::<ArmatureComponent>().animation_looping(),
                    "the title's startup delta must not start the sailing clip"
                );
            }
            let capture_dir = std::env::var_os("PAL5_TITLE_CAPTURE_DIR");
            let seek_title = |before_render: f32| {
                title.intro_elapsed.set(Some(before_render));
                let mut playback = title.prequel_dissolves.borrow_mut();
                *playback = PrequelDissolves::default();
                let flash = title.flash.as_ref().unwrap();
                let step = 1.0 / 60.0;
                let mut elapsed = 0.0;
                flash.advance_prequel_dissolves(&mut playback, elapsed, 0.);
                while elapsed < before_render {
                    let next = (elapsed + step).min(before_render);
                    flash.advance_prequel_dissolves(&mut playback, next, next - elapsed);
                    elapsed = next;
                }
                let open = title.flash.as_ref().unwrap().menu_ready();
                let ticks = ((before_render - open).max(0.0) * 60.0).floor() as usize;
                let fade = (0..ticks).fold(PrequelButtonFade::default(), |fade, _| {
                    fade.advance(1.0 / 60.0)
                });
                title.prequel_button_fade.set(fade);
            };
            if radiance::perf::enabled() {
                let frames = std::env::var("PAL5_TITLE_PROFILE_FRAMES")
                    .ok()
                    .and_then(|value| value.parse::<u32>().ok())
                    .filter(|&value| value != 0)
                    .unwrap_or(60);
                for _ in 0..10 {
                    seek_title(21.1);
                    engine.update(1.0 / 60.0);
                }
                let before = std::time::Instant::now();
                for _ in 0..frames {
                    engine.update(1.0 / 60.0);
                }
                eprintln!(
                    "PAL5Q harbor frame avg ({frames} frames): {:.2?}",
                    before.elapsed() / frames
                );
                for (name, value) in radiance::perf::snapshot() {
                    eprintln!("{name}: {}", value.format_value());
                }
                if std::env::var_os("PAL5_TITLE_EXPECT_SNAPSHOT").is_some() {
                    let metrics = radiance::perf::snapshot();
                    assert!(metrics.iter().any(|(name, value)| {
                        *name == "vulkan.harbor_refraction_snapshot"
                            && matches!(value, radiance::perf::MetricSnapshot::Counter { total, .. } if *total >= u64::from(frames))
                    }), "the harbor must use the active-camera snapshot");
                    assert!(
                        !metrics.iter().any(|(name, _)| *name == "vulkan.harbor_refraction_replay"),
                        "supported harbor targets must not replay pre-water geometry"
                    );
                    assert!(metrics.iter().any(|(name, value)| {
                        *name == "vulkan.harbor_reflection_blended_skin"
                            && matches!(value, radiance::perf::MetricSnapshot::Counter { total, .. } if *total >= u64::from(frames))
                    }), "the reflected harbor must submit the title's blended skin draws");
                }
            }
            let open = title.flash.as_ref().unwrap().menu_ready();
            seek_title(open - 1.0 / 120.0);
            engine.update(1.0 / 60.0);
            assert!(title.intro_elapsed.get().unwrap() >= open);
            assert_eq!(title.prequel_button_fade.get().alpha(), 0.0);
            engine.update(1.0 / 60.0);
            assert_eq!(title.prequel_button_fade.get().alpha(), 4.0 / 255.0);
            for time in [6.52, 7.5, 11.3, 15.9, 16.75, 18.3, 19.45, 20.2, 20.5, 21.1] {
                seek_title(time - 1.0 / 60.0);
                engine.update(1.0 / 60.0);
                let frame = engine
                    .rendering_engine()
                    .borrow_mut()
                    .capture_last_frame()
                    .expect("presented PAL5Q title frame");
                if let Some(directory) = &capture_dir {
                    image::save_buffer(
                        std::path::Path::new(&directory)
                            .join(format!("prequel-title-{time:.2}.png")),
                        &frame.rgba,
                        frame.width,
                        frame.height,
                        image::ColorType::Rgba8,
                    )
                    .unwrap();
                }
                let area = (frame.width * frame.height) as usize;
                let pixels = frame.rgba.chunks_exact(4);
                match time {
                    6.52 => {
                        let width = frame.width as usize;
                        let height = frame.height as usize;
                        let brightest_below_matte = frame
                            .rgba
                            .chunks_exact(width * 4)
                            .skip(height * 3 / 4)
                            .take(height * 3 / 20)
                            .flat_map(|row| row[width / 4 * 4..width / 2 * 4].chunks_exact(4))
                            .flat_map(|pixel| pixel[..3].iter().copied())
                            .max()
                            .unwrap();
                        assert!(
                            brightest_below_matte <= 12,
                            "gem shine spills below the matte"
                        );
                    }
                    11.3 => {
                        // The lettering is the saturated purple region over the crystal and matte.
                        let purple = pixels
                            .filter(|p| p[1] < 55 && p[0].min(p[2]) > p[1] + 30)
                            .count();
                        assert!(purple > area / 150, "the opening lettering is obscured");
                    }
                    15.9 => {
                        let white = pixels.filter(|p| p[..3].iter().all(|&c| c > 230)).count();
                        assert!(white > area * 9 / 10, "missing the full-screen flash");
                    }
                    20.5 => {
                        let colored = pixels
                            .skip((frame.height * 2 / 3 * frame.width) as usize)
                            .filter(|p| {
                                let [r, g, b] = [p[0], p[1], p[2]];
                                r.max(g).max(b) - r.min(g).min(b) > 16
                            })
                            .count();
                        assert!(colored > area / 12, "the settled harbor is obscured");
                    }
                    21.1 => {
                        let (width, height) = (frame.width as f32, frame.height as f32);
                        let layout = title.layout_for_display(width, height);
                        let scale = (width / layout.width).min(height / layout.height);
                        let button = layout
                            .buttons
                            .iter()
                            .find(|button| button.action == MenuAction::NewGame)
                            .unwrap();
                        let center = title.button_masks[&button.pictures.normal].center;
                        let rect = button.rect.scaled(
                            scale,
                            (width - layout.width * scale) * 0.5,
                            (height - layout.height * scale) * 0.5,
                        );
                        let x = (rect.x + rect.width * center[0]) as usize;
                        let y = (rect.y + rect.height * center[1]) as usize;
                        let radius = (14.0 * scale).ceil() as usize;
                        let dark = (y - radius..y + radius)
                            .flat_map(|row| {
                                let start = (row * frame.width as usize + x - radius) * 4;
                                frame.rgba[start..start + radius * 8].chunks_exact(4)
                            })
                            .filter(|p| p[..3].iter().all(|&c| c < 25))
                            .count();
                        assert!(
                            dark > radius * radius,
                            "logo glow washed out the New Game button plate ({dark} dark pixels)"
                        );
                        {
                            let mouse = engine.ui_manager().imgui_context().mouse_input();
                            let edge = |down, position| {
                                mouse
                                    .borrow_mut()
                                    .enqueue(MouseInput::Button {
                                        button: imgui::MouseButton::Left,
                                        down,
                                        position: Some(position),
                                    })
                                    .unwrap();
                                engine.update(0.0);
                            };
                            let at_button = [x as f32, y as f32];
                            for (dt, fade_step) in [(0.01, 2.0), (0.05, 12.0)] {
                                let queue_edge = |down| {
                                    mouse
                                        .borrow_mut()
                                        .enqueue(MouseInput::Button {
                                            button: imgui::MouseButton::Left,
                                            down,
                                            position: Some(at_button),
                                        })
                                        .unwrap();
                                };

                                seek_title(open - 2.5 * dt);
                                queue_edge(true);
                                engine.update(dt);
                                for _ in 0..2 {
                                    assert_eq!(title.pressed_action.get(), None);
                                    engine.update(dt);
                                }
                                assert!(title.intro_elapsed.get().unwrap() >= open);
                                assert_eq!(title.prequel_button_fade.get().alpha(), 0.0);
                                queue_edge(false);
                                engine.update(dt);
                                assert!(
                                    title.new_game_fade.get().is_none(),
                                    "a pre-cue press must not activate"
                                );

                                for press_before_cue in [true, false] {
                                    seek_title(open - 0.5 * dt);
                                    if press_before_cue {
                                        queue_edge(true);
                                    }
                                    engine.update(dt);
                                    assert_eq!(title.prequel_button_fade.get().alpha(), 0.0);
                                    assert_eq!(
                                        title.pressed_action.get(),
                                        None,
                                        "input dispatched before the cue must not capture"
                                    );
                                    if !press_before_cue {
                                        queue_edge(true);
                                    }
                                    engine.update(dt);
                                    assert_eq!(
                                        title.prequel_button_fade.get().alpha(),
                                        fade_step / 255.0
                                    );
                                    assert_eq!(
                                        title.pressed_action.get(),
                                        (!press_before_cue).then_some(MenuAction::NewGame)
                                    );
                                    assert!(
                                        title.new_game_fade.get().is_none(),
                                        "press must wait for release"
                                    );
                                    queue_edge(false);
                                    engine.update(dt);
                                    assert_eq!(
                                        title.new_game_fade.take().is_some(),
                                        !press_before_cue
                                    );
                                }
                            }
                            seek_title(time - 1.0 / 60.0);
                            engine.update(1.0 / 60.0);
                            let pixels = || {
                                let frame = engine
                                    .rendering_engine()
                                    .borrow_mut()
                                    .capture_last_frame()
                                    .unwrap();
                                let left = rect.x.max(0.0) as usize;
                                let right = (rect.x + rect.width).min(width) as usize;
                                let top = rect.y.max(0.0) as usize;
                                let bottom = (rect.y + rect.height).min(height) as usize;
                                (top..bottom)
                                    .flat_map(|row| {
                                        let start = (row * frame.width as usize + left) * 4;
                                        frame.rgba[start..start + (right - left) * 4]
                                            .iter()
                                            .copied()
                                    })
                                    .collect::<Vec<_>>()
                            };
                            let changed = |a: &[u8], b: &[u8]| {
                                a.iter()
                                    .zip(b)
                                    .filter(|&(&a, &b)| a.abs_diff(b) > 8)
                                    .count()
                            };
                            edge(true, [0.0, 0.0]);
                            mouse
                                .borrow_mut()
                                .enqueue(MouseInput::Move(at_button))
                                .unwrap();
                            engine.update(0.0);
                            let held_outside = pixels();
                            edge(false, at_button);
                            let hovered = pixels();
                            assert!(!title.new_game.get(), "drag-in release must not activate");
                            let before = title.audio.ui_sound_starts();
                            edge(true, at_button);
                            assert_eq!(title.audio.ui_sound_starts(), before + 1);
                            let pressed = pixels();
                            let pressed_difference = changed(&hovered, &pressed);
                            assert!(pressed_difference > 100, "pressed art must visibly differ");
                            assert!(
                                changed(&hovered, &held_outside) < pressed_difference / 4,
                                "dragging onto an uncaptured button must show hover, not pressed art"
                            );
                            assert!(!title.new_game.get(), "press must not activate New Game");
                            edge(false, [0.0, 0.0]);
                            assert!(!title.new_game.get(), "drag-off release must not activate");
                            assert!(title.screen.get() == MenuScreen::Root);
                            mouse.borrow_mut().enqueue(MouseInput::Reset).unwrap();
                        }
                        for (action, kind, name) in [
                            (MenuAction::Music, PanelKind::Music, "music"),
                            (MenuAction::LoadGame, PanelKind::Load, "load"),
                            (MenuAction::CgReplay, PanelKind::CgReplay, "cg"),
                            (MenuAction::History, PanelKind::History, "history"),
                            (MenuAction::Info, PanelKind::Info, "info"),
                        ] {
                            if kind == PanelKind::Music {
                                let profile_dir = std::env::temp_dir().join(format!(
                                    "yaobow-pal5q-gallery-{}",
                                    std::process::id()
                                ));
                                std::fs::create_dir(&profile_dir).unwrap();
                                profile::TEST_PROFILE_DIR.set(Some(profile_dir.clone()));
                                profile::unlock_soundtrack(151);
                                title.activate_action(action, 0);
                                profile::TEST_PROFILE_DIR.set(None);
                                std::fs::remove_file(profile_dir.join("soundtrack.json")).unwrap();
                                std::fs::remove_dir(profile_dir).unwrap();
                            } else {
                                title.activate_action(action, 0);
                            }
                            if kind == PanelKind::Load {
                                let mouse = engine.ui_manager().imgui_context().mouse_input();
                                let fit = |rect: Rect| {
                                    rect.scaled(
                                        scale,
                                        (width - layout.width * scale) * 0.5,
                                        (height - layout.height * scale) * 0.5,
                                    )
                                };
                                let point = |rect: Rect| {
                                    let rect = fit(rect);
                                    [rect.x + rect.width * 0.5, rect.y + rect.height * 0.5]
                                };
                                let control = |kind, name| {
                                    layout
                                        .panels
                                        .iter()
                                        .find(|panel| panel.kind == kind)
                                        .unwrap()
                                        .controls
                                        .iter()
                                        .find(|control| control.name == name)
                                        .unwrap()
                                        .rect
                                };
                                let list = control(PanelKind::Load, "ButtonLoadContent");
                                let slot = |row| {
                                    point(Rect {
                                        x: list.x + 100.0,
                                        y: list.y + 13.0 + row as f32 * 84.0,
                                        width: 150.0,
                                        height: 78.0,
                                    })
                                };
                                let cancel = point(control(PanelKind::LoadConfirm, "ButtonCancel"));
                                let ok = point(control(PanelKind::LoadConfirm, "ButtonOK"));
                                let queue = |down, position| {
                                    mouse
                                        .borrow_mut()
                                        .enqueue(MouseInput::Button {
                                            button: imgui::MouseButton::Left,
                                            down,
                                            position: Some(position),
                                        })
                                        .unwrap();
                                };
                                let button = |down, position| {
                                    queue(down, position);
                                    engine.update(0.0);
                                };
                                // Exercise the UI without handing a synthetic save to the story loader.
                                let ui_button = |down, position| {
                                    queue(down, position);
                                    engine.ui_manager().update(0.0, |_| {
                                        engine
                                            .ui_manager()
                                            .with_ui_host(|ui| title.render_menu(ui, 0.0))
                                            .unwrap();
                                    });
                                };
                                let (thumb_width, thumb_height) = SAVE_THUMBNAIL_SIZE;
                                let mut thumbnail_png = Vec::new();
                                image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
                                    thumb_width,
                                    thumb_height,
                                    image::Rgba([255, 0, 254, 255]),
                                ))
                                .write_to(&mut thumbnail_png, image::ImageOutputFormat::Png)
                                .unwrap();
                                let thumbnail = save_thumbnail_sprite(
                                    title.save_thumbnail_uploader.as_ref().unwrap(),
                                    &thumbnail_png,
                                )
                                .unwrap();
                                title.save_slots.replace(vec![SaveSlot {
                                    slot: 1,
                                    summary: "In-memory confirmation fixture".to_owned(),
                                    play_time_seconds: Some(3723.75),
                                    portraits: save_party_portraits(
                                        &[1, -1, 16, 512, 2],
                                        &title.save_portraits,
                                    ),
                                    thumbnail: Some(thumbnail),
                                }]);
                                let expected_portraits =
                                    [Some(13308), None, Some(13316), Some(13312)];
                                assert_eq!(
                                    title.save_slots.borrow()[0].portraits,
                                    expected_portraits
                                );
                                for id in expected_portraits.into_iter().flatten() {
                                    assert!(title.sprites.contains_key(&id));
                                }
                                let screen = point(Rect {
                                    x: list.x + 489.0,
                                    y: list.y + 13.0 + 84.0 + 10.0,
                                    width: 80.0,
                                    height: 60.0,
                                });
                                let capture = || {
                                    engine.update(0.0);
                                    engine
                                        .rendering_engine()
                                        .borrow_mut()
                                        .capture_last_frame()
                                        .unwrap()
                                };
                                let frame_with_portraits = (0..3)
                                    .map(|_| capture())
                                    .find(|frame| {
                                        let x = (screen[0] * frame.width as f32 / width) as usize;
                                        let y = (screen[1] * frame.height as f32 / height) as usize;
                                        let offset = (y * frame.width as usize + x) * 4;
                                        let pixel = &frame.rgba[offset..offset + 4];
                                        pixel[0] >= 240 && pixel[1] < 16 && pixel[2] >= 240
                                    })
                                    .expect("saved image must fill the thumbnail cell");
                                let (summary, play_time) = {
                                    let mut slots = title.save_slots.borrow_mut();
                                    let slot = &mut slots[0];
                                    slot.portraits = [None; 4];
                                    (
                                        std::mem::take(&mut slot.summary),
                                        slot.play_time_seconds.take(),
                                    )
                                };
                                let blank = capture();
                                {
                                    let mut slots = title.save_slots.borrow_mut();
                                    let slot = &mut slots[0];
                                    slot.portraits = expected_portraits;
                                    slot.summary = summary;
                                    slot.play_time_seconds = play_time;
                                }
                                assert_eq!(
                                    (blank.width, blank.height),
                                    (frame_with_portraits.width, frame_with_portraits.height)
                                );
                                for (column, portrait) in expected_portraits.iter().enumerate() {
                                    let cell = fit(Rect {
                                        x: list.x + 67.0 + column as f32 * 62.0 + 5.0,
                                        y: list.y + 13.0 + 84.0 + 7.0 + 5.0,
                                        width: 40.0,
                                        height: 50.0,
                                    });
                                    let x = |v| (v * blank.width as f32 / width) as usize;
                                    let y = |v| (v * blank.height as f32 / height) as usize;
                                    let xs = x(cell.x)..x(cell.x + cell.width);
                                    let ys = y(cell.y)..y(cell.y + cell.height);
                                    let pixels = xs.len() * ys.len();
                                    let changed = ys
                                        .flat_map(|y| {
                                            xs.clone().map(move |x| (y * blank.width as usize + x) * 4)
                                        })
                                        .filter(|&i| {
                                            blank.rgba[i..i + 3]
                                                .iter()
                                                .zip(&frame_with_portraits.rgba[i..i + 3])
                                                .any(|(&a, &b)| a.abs_diff(b) >= 24)
                                        })
                                        .count();
                                    if portrait.is_some() {
                                        assert!(
                                            changed > pixels / 4,
                                            "portrait cell {column} did not draw: {changed}/{pixels}"
                                        );
                                    } else {
                                        assert!(
                                            changed < pixels / 20,
                                            "empty portrait cell {column} changed: {changed}/{pixels}"
                                        );
                                    }
                                }
                                for (label, top, label_width) in
                                    [("map", 12.0, 155.0), ("play time", 39.0, 150.0)]
                                {
                                    let field = fit(Rect {
                                        x: list.x + 332.0,
                                        y: list.y + 13.0 + 84.0 + top,
                                        width: label_width,
                                        height: 26.0,
                                    });
                                    let mut rows = (field.y.ceil() as usize
                                        ..(field.y + field.height).floor() as usize)
                                        .filter(|&y| {
                                            (field.x.ceil() as usize
                                                ..(field.x + field.width).floor() as usize)
                                                .any(|x| {
                                                    let i = (y * blank.width as usize + x) * 4;
                                                    let before = &blank.rgba[i..i + 3];
                                                    let after = &frame_with_portraits.rgba[i..i + 3];
                                                    after.iter().zip(before).all(|(&a, &b)| {
                                                        a > 180 && a.saturating_sub(b) > 40
                                                    })
                                                })
                                        });
                                    let first = rows
                                        .next()
                                        .unwrap_or_else(|| panic!("missing {label} caption ink"));
                                    let last = rows.next_back().unwrap_or(first);
                                    let ink_mid = (first + last) as f32 * 0.5;
                                    let field_mid = field.y + field.height * 0.5;
                                    assert!(
                                        (ink_mid - field_mid).abs() <= field.height * 0.12,
                                        "{label} caption must be centered: ink {first}..{last}, field {field:?}"
                                    );
                                }
                                let selected = || title.panel_state.borrow().confirming_slot();
                                button(true, slot(0));
                                button(false, slot(0));
                                assert_eq!(selected(), None, "empty cards must not open AskBox");
                                button(true, slot(1));
                                assert_eq!(selected(), None, "press must not open AskBox");
                                button(false, [0.0, 0.0]);
                                assert_eq!(selected(), None, "drag-off must not open AskBox");
                                button(true, slot(1));
                                button(false, slot(1));
                                assert_eq!(selected(), Some(1));
                                assert!(title.pending_load_slot.get().is_none());
                                input.borrow().tap(Key::GamePadDPadDown);
                                engine.update(0.0);
                                input.borrow().end_frame();
                                assert!(title.panel_state.borrow().at_start());
                                button(true, cancel);
                                assert_eq!(selected(), Some(1), "Cancel must wait for release");
                                button(false, cancel);
                                assert_eq!(selected(), None);
                                assert!(manager.director().is_some_and(|active| {
                                    std::ptr::eq(active.inner::<Pal5StartMenuDirector>(), title)
                                }));
                                assert!(title.screen.get() == MenuScreen::Panel(PanelKind::Load));
                                button(true, slot(1));
                                button(false, slot(1));
                                let sounds = title.audio.ui_sound_starts();
                                ui_button(true, ok);
                                assert_eq!(title.audio.ui_sound_starts(), sounds + 1);
                                assert_eq!(selected(), Some(1), "OK must wait for release");
                                ui_button(false, ok);
                                assert_eq!(title.pending_load_slot.take(), Some(1));
                                assert_eq!(selected(), None);
                                let scrollbar = |y| {
                                    point(Rect {
                                        x: list.x + 599.0,
                                        y: list.y + y,
                                        width: 30.0,
                                        height: 30.0,
                                    })
                                };
                                let sounds = title.audio.ui_sound_starts();
                                ui_button(true, scrollbar(40.0));
                                assert_eq!(title.audio.ui_sound_starts(), sounds + 1);
                                ui_button(false, scrollbar(40.0));
                                ui_button(true, scrollbar(120.0));
                                assert!(!title.panel_state.borrow().at_start());
                                assert_eq!(title.audio.ui_sound_starts(), sounds + 1);
                                ui_button(false, scrollbar(120.0));
                                *title.panel_state.borrow_mut() = Default::default();
                                mouse.borrow_mut().enqueue(MouseInput::Reset).unwrap();
                            }
                            if kind == PanelKind::CgReplay {
                                title.cg_available.set([false; 10]);
                            }
                            if kind == PanelKind::Music {
                                input.borrow().tap(Key::Right);
                            } else if matches!(
                                kind,
                                PanelKind::Load | PanelKind::History | PanelKind::Info
                            ) {
                                input.borrow().tap(Key::Down);
                            }
                            input.borrow().tap(Key::Escape);
                            engine.update(0.0);
                            input.borrow().end_frame();
                            assert!(title.screen.get() == MenuScreen::Panel(kind),
                                "Escape must leave the {kind:?} dialog open");
                            if kind == PanelKind::Music {
                                assert_eq!(title.music_gallery.as_ref().unwrap().selected_tab(), 0);
                            } else if kind == PanelKind::Load {
                                assert!(title.panel_state.borrow().at_start());
                                assert!(title.pending_load_slot.get().is_none());
                            } else if matches!(kind, PanelKind::History | PanelKind::Info) {
                                assert!(title.panel_state.borrow().at_start(),
                                    "{kind:?} must ignore keyboard Down");
                            }
                            let dialog = engine
                                .rendering_engine()
                                .borrow_mut()
                                .capture_last_frame()
                                .expect("presented PAL5Q title dialog");
                            assert_eq!((dialog.width, dialog.height), (frame.width, frame.height));
                            let retained_logo = frame
                                .rgba
                                .chunks_exact(4)
                                .zip(dialog.rgba.chunks_exact(4))
                                .take(area / 4)
                                .filter(|(root, panel)| {
                                    root[0] > 170
                                        && root[1] > 185
                                        && root[2] > 235
                                        && root[..3] == panel[..3]
                                })
                                .count();
                            assert!(
                                retained_logo > area / 1_000,
                                "{kind:?} must retain the title crystal above its dialog"
                            );
                            if let Some(directory) = &capture_dir {
                                image::save_buffer(
                                    std::path::Path::new(directory)
                                        .join(format!("prequel-title-{name}.png")),
                                    &dialog.rgba,
                                    dialog.width,
                                    dialog.height,
                                    image::ColorType::Rgba8,
                                )
                                .unwrap();
                            }
                            if kind == PanelKind::CgReplay {
                                let mut availability = [false; 10];
                                availability[0] = true;
                                title.cg_available.set(availability);
                                engine.update(0.0);
                                let unlocked = engine
                                    .rendering_engine()
                                    .borrow_mut()
                                    .capture_last_frame()
                                    .unwrap();
                                let card = layout
                                    .panels
                                    .iter()
                                    .find(|panel| panel.kind == kind)
                                    .unwrap()
                                    .controls
                                    .iter()
                                    .find(|control| control.cg_movie == Some(0))
                                    .unwrap();
                                let card = card.rect.scaled(
                                    scale,
                                    (width - layout.width * scale) * 0.5,
                                    (height - layout.height * scale) * 0.5,
                                );
                                let different = |x: usize, y: usize| {
                                    let i = (y * dialog.width as usize + x) * 4;
                                    dialog.rgba[i..i + 3]
                                        .iter()
                                        .zip(&unlocked.rgba[i..i + 3])
                                        .any(|(&locked, &unlocked)| locked.abs_diff(unlocked) > 8)
                                };
                                let x = card.x.ceil() as usize;
                                let y = card.y.ceil() as usize;
                                let w = card.width.floor() as usize - 1;
                                let h = card.height.floor() as usize - 1;
                                let same_edge = (y + h / 4..y + 3 * h / 4)
                                    .flat_map(|row| {
                                        (x - 2..x + 3)
                                            .chain(x + w - 3..x + w + 3)
                                            .map(move |col| (col, row))
                                    })
                                    .filter(|&(col, row)| {
                                        let i = (row * dialog.width as usize + col) * 4;
                                        dialog.rgba[i..i + 3].iter().all(|&c| c < 165)
                                            && !different(col, row)
                                    })
                                    .count();
                                assert!(same_edge > h / 3, "the unlocked card lost its frame");
                                assert!((x + w / 4..x + 3 * w / 4)
                                    .any(|x| different(x, y + h / 2)));
                                let mouse = engine.ui_manager().imgui_context().mouse_input();
                                let edge = |down, position| {
                                    mouse
                                        .borrow_mut()
                                        .enqueue(MouseInput::Button {
                                            button: imgui::MouseButton::Left,
                                            down,
                                            position: Some(position),
                                        })
                                        .unwrap();
                                    engine.update(0.0);
                                };
                                let center = [
                                    card.x + card.width * 0.5,
                                    card.y + card.height * 0.5,
                                ];
                                title.cg_available.set([false; 10]);
                                let before = title.audio.ui_sound_starts();
                                edge(true, center);
                                assert_eq!(title.audio.ui_sound_starts(), before);
                                edge(false, center);
                                title.cg_available.set(availability);
                                let before = title.audio.ui_sound_starts();
                                edge(true, center);
                                assert_eq!(title.audio.ui_sound_starts(), before + 1);
                                edge(false, [0.0, 0.0]);
                                assert_ne!(
                                    title.video_player.borrow().get_state(),
                                    VideoStreamState::Playing
                                );
                                mouse.borrow_mut().enqueue(MouseInput::Reset).unwrap();
                            }
                            if kind == PanelKind::Music {
                                let gallery = title.music_gallery.as_ref().unwrap();
                                let panel = layout.panels.iter().find(|p| p.kind == kind).unwrap();
                                let position = |name, fraction| {
                                    let control =
                                        panel.controls.iter().find(|c| c.name == name).unwrap();
                                    let rect = control.rect.scaled(
                                        scale,
                                        (width - layout.width * scale) * 0.5,
                                        (height - layout.height * scale) * 0.5,
                                    );
                                    [rect.x + rect.width * 0.5, rect.y + rect.height * fraction]
                                };
                                let mouse = engine.ui_manager().imgui_context().mouse_input();
                                let button = |down, position| {
                                    mouse
                                        .borrow_mut()
                                        .enqueue(MouseInput::Button {
                                            button: imgui::MouseButton::Left,
                                            down,
                                            position: Some(position),
                                        })
                                        .unwrap();
                                    engine.update(0.0);
                                };
                                let left = position("ListBoxlLeft", 0.08);
                                let sixth = position("ListBoxlLeft", 0.95);
                                let right = position("ListBoxlRight", 0.08);
                                for key in [Key::Down, Key::Up, Key::PageDown] {
                                    input.borrow().tap(key);
                                    engine.update(0.0);
                                    input.borrow().end_frame();
                                    assert_eq!(gallery.selected_track(), None);
                                }
                                mouse
                                    .borrow_mut()
                                    .enqueue(MouseInput::Scroll {
                                        delta: [0.0, -1.0],
                                        position: Some(left),
                                    })
                                    .unwrap();
                                engine.update(0.0);
                                button(true, left);
                                engine.update(0.0);
                                assert_eq!(gallery.selected_track(), Some(151));
                                button(false, right);
                                assert_eq!(gallery.selected_track(), Some(151));
                                let active_tab = position("Button1", 0.5);
                                let before_click = title.audio.ui_sound_starts();
                                button(true, active_tab);
                                assert_eq!(title.audio.ui_sound_starts(), before_click);
                                button(false, active_tab);
                                assert_eq!(title.audio.ui_sound_starts(), before_click);
                                assert_eq!(gallery.selected_track(), Some(151));
                                let before_play = title.audio.music_id();
                                assert_ne!(before_play, Some(151));
                                for key in [Key::Enter, Key::Space] {
                                    input.borrow().tap(key);
                                    engine.update(0.0);
                                    input.borrow().end_frame();
                                    assert_eq!(
                                        title.audio.music_id(),
                                        before_play,
                                        "{key:?} must not start a soundtrack preview"
                                    );
                                }
                                input.borrow().tap(Key::GamePadSouth);
                                engine.update(0.0);
                                input.borrow().end_frame();
                                assert_eq!(title.audio.music_id(), Some(151));
                                let preview_source = title.audio.music_source_address().unwrap();
                                let play = position("ButtonPlay", 0.5);
                                button(true, play);
                                button(false, play);
                                assert_eq!(
                                    title.audio.music_source_address(),
                                    Some(preview_source),
                                    "replaying the active preview must not rewind the track",
                                );
                                button(true, sixth);
                                assert_eq!(gallery.selected_track(), Some(156));
                                button(false, right);
                                assert_eq!(gallery.selected_track(), Some(156));
                                button(true, right);
                                assert_eq!(gallery.selected_track(), Some(157));
                                button(false, right);
                                button(true, play);
                                button(false, play);
                                input.borrow().tap(Key::GamePadSouth);
                                engine.update(0.0);
                                input.borrow().end_frame();
                                assert_eq!(title.audio.music_id(), Some(151));
                                input.borrow().tap(Key::GamePadDPadDown);
                                engine.update(0.0);
                                input.borrow().end_frame();
                                assert_eq!(gallery.selected_track(), Some(151));
                                let next_tab = position("Button2", 0.5);
                                let before_click = title.audio.ui_sound_starts();
                                button(true, next_tab);
                                assert_eq!(title.audio.ui_sound_starts(), before_click + 1);
                                assert_eq!(gallery.selected_tab(), 0);
                                button(false, next_tab);
                                assert_eq!(title.audio.ui_sound_starts(), before_click + 1);
                                assert_eq!(gallery.selected_tab(), 1);
                                assert_eq!(gallery.selected_track(), None);
                                input.borrow().tap(Key::GamePadDPadRight);
                                engine.update(0.0);
                                input.borrow().end_frame();
                                assert_eq!(gallery.selected_tab(), 2);
                                assert_eq!(gallery.selected_track(), None);
                                mouse.borrow_mut().enqueue(MouseInput::Reset).unwrap();
                            }
                            if kind == PanelKind::History {
                                let bar = layout
                                    .panels
                                    .iter()
                                    .find(|panel| panel.kind == kind)
                                    .unwrap()
                                    .controls
                                    .iter()
                                    .find(|control| control.scrollbar.is_some())
                                    .unwrap();
                                let scrollbar = bar.scrollbar.unwrap();
                                let rect = bar.rect.scaled(
                                    scale,
                                    (width - layout.width * scale) * 0.5,
                                    (height - layout.height * scale) * 0.5,
                                );
                                let [x, y] = [
                                    (rect.x + rect.width * 0.5).floor(),
                                    (rect.y
                                        + (scrollbar.end_size + scrollbar.thumb_size * 0.5) * scale)
                                        .floor(),
                                ];
                                let mouse = engine.ui_manager().imgui_context().mouse_input();
                                let button = |down, position| {
                                    mouse
                                        .borrow_mut()
                                        .enqueue(MouseInput::Button {
                                            button: imgui::MouseButton::Left,
                                            down,
                                            position: Some(position),
                                        })
                                        .unwrap();
                                    engine.update(0.0);
                                };
                                let move_pointer = |position| {
                                    mouse
                                        .borrow_mut()
                                        .enqueue(MouseInput::Move(position))
                                        .unwrap();
                                    engine.update(0.0);
                                };
                                let thumb_pixels = || {
                                    let frame = engine
                                        .rendering_engine()
                                        .borrow_mut()
                                        .capture_last_frame()
                                        .unwrap();
                                    let left = rect.x.ceil() as usize;
                                    let right = (rect.x + rect.width).floor() as usize;
                                    let top = rect.y + scrollbar.end_size * scale;
                                    let bottom = top + scrollbar.thumb_size * scale;
                                    (top.ceil() as usize..bottom.floor() as usize)
                                        .flat_map(|row| {
                                            let start = row * frame.width as usize;
                                            frame.rgba[(start + left) * 4..(start + right) * 4]
                                                .iter()
                                                .copied()
                                        })
                                        .collect::<Vec<_>>()
                                };
                                button(true, [x, y]);
                                assert!(title.panel_state.borrow().at_start());
                                let pressed = thumb_pixels();
                                for (drag_y, row) in [(y + 1.0, 1.0), (y, 0.0)] {
                                    move_pointer([x, drag_y]);
                                    assert_eq!(
                                        title.panel_state.borrow().scroll_offset(),
                                        row,
                                        "History rounds fractional drag positions up"
                                    );
                                }
                                let outside = [rect.x - rect.width, y];
                                move_pointer(outside);
                                assert!(title.panel_state.borrow().at_start());
                                let dragging = thumb_pixels();
                                button(false, outside);
                                let released = thumb_pixels();
                                let distinct_pixels = pressed
                                    .chunks_exact(4)
                                    .zip(dragging.chunks_exact(4))
                                    .zip(released.chunks_exact(4))
                                    .filter(|&((pressed, dragging), released)| {
                                        pressed == dragging && pressed != released
                                    })
                                    .count();
                                assert!(
                                    distinct_pixels > pressed.len() / 40,
                                    "History must retain its pressed thumb artwork outside its hit area"
                                );
                                mouse.borrow_mut().enqueue(MouseInput::Reset).unwrap();
                            }
                            if matches!(kind, PanelKind::History | PanelKind::Info) {
                                input.borrow().tap(Key::GamePadDPadDown);
                                engine.update(0.0);
                                input.borrow().end_frame();
                                assert!(!title.panel_state.borrow().at_start(),
                                    "{kind:?} must retain Yaobow D-pad scrolling");
                            }
                            input.borrow().tap(Key::GamePadEast);
                            engine.update(0.0);
                            input.borrow().end_frame();
                            assert!(title.screen.get() == MenuScreen::Root,
                                "controller back must close the {kind:?} dialog");
                            if kind == PanelKind::Music {
                                assert_eq!(title.audio.music_id(), Some(PREQUEL_TITLE_TRACK));
                                let theme_source = title.audio.music_source_address().unwrap();
                                title.activate_action(action, 0);
                                assert!(title.screen.get() == MenuScreen::Panel(PanelKind::Music));
                                input.borrow().tap(Key::GamePadEast);
                                engine.update(0.0);
                                input.borrow().end_frame();
                                assert!(title.screen.get() == MenuScreen::Root);
                                assert_eq!(
                                    title.audio.music_source_address(),
                                    Some(theme_source),
                                    "closing an unused gallery must not rewind the title theme",
                                );
                            }
                        }
                    }
                    _ => {}
                }
            }
            let harbor = title.title_scene.borrow().as_ref().unwrap().scene.clone();
            let water = harbor
                .entities()
                .into_iter()
                .find(|entity| entity.name() == "PAL5_WATER_0_132")
                .expect("authored harbor water");
            {
                use radiance::components::mesh::StaticMeshComponent;
                use radiance::rendering::{AddressMode, DepthMode, FilterMode, VertexComponents};

                let mesh = water
                    .get_component(radiance::comdef::IStaticMeshComponent::uuid())
                    .unwrap()
                    .query_interface::<radiance::comdef::IStaticMeshComponent>()
                    .unwrap();
                let geometry = mesh.inner::<StaticMeshComponent>().get_geometries();
                assert_eq!(geometry.len(), 1);
                assert_eq!(geometry[0].indices.len(), 15_000);
                assert_eq!(geometry[0].material.depth(), DepthMode::TestOnlyLessEqual);
                let [wave, mask] = geometry[0].material.samplers() else {
                    panic!("expected the harbor wave and mask samplers");
                };
                assert_eq!([wave.address_u, wave.address_v], [AddressMode::Repeat; 2]);
                assert_eq!([mask.address_u, mask.address_v], [AddressMode::Clamp; 2]);
                for sampler in [wave, mask] {
                    assert_eq!(
                        [sampler.min_filter, sampler.mag_filter],
                        [FilterMode::Linear; 2]
                    );
                    assert!(!sampler.anisotropy);
                }
                let vertices = &geometry[0].vertices;
                assert_eq!(vertices.count(), 2_601);
                let first = vertices.position(0).unwrap();
                assert_eq!([first.x, first.y, first.z], [-10125., 0., 8100.]);
                let color = vertices
                    .layout()
                    .get_offset(VertexComponents::DIFFUSE_ARGB)
                    .unwrap();
                let stride = vertices.data().len() / vertices.count();
                assert!(
                    vertices
                        .data()
                        .chunks_exact(stride)
                        .all(|v| v[color + 3] == 127)
                );
            }
            let loader = shared::openpal5::asset_loader::AssetLoader::new(
                title.component_factory.clone(),
                title.vfs.clone(),
                GameType::PAL5Q,
            );
            let env = loader.load_map_env("jiemian").unwrap();
            let fallback =
                shared::openpal5::water::build_water_entities(&loader, &env.waters, false);
            assert_eq!(fallback.len(), 1);
            let capture_water = || {
                engine.update(0.0);
                engine
                    .rendering_engine()
                    .borrow_mut()
                    .capture_last_frame()
                    .unwrap()
            };
            {
                use radiance::comdef::{IComponent, IStaticMeshComponent};
                use radiance::components::mesh::StaticMeshComponent;
                use radiance::rendering::{MaterialDef, TextureStore};

                let component = water.get_component(IStaticMeshComponent::uuid()).unwrap();
                let mesh = component.query_interface::<IStaticMeshComponent>().unwrap();
                let mesh = mesh.inner::<StaticMeshComponent>();
                let original = mesh.get_geometries()[0].material.clone();
                let capture = |material| {
                    mesh.replace_material(0, material);
                    component
                        .query_interface::<IComponent>()
                        .unwrap()
                        .on_loading();
                    capture_water()
                };
                // Isolate the actual glint contribution from the reflected scenery.
                let mut params = *original.params();
                params.uv_scale[1] = 0.0;
                // Leave headroom for red glints over the bright sunset reflection.
                params.ambient[0] = 0.6;
                let with = capture(original.clone().with_params(params));
                params.tint[..3].fill(0.0);
                params.emissive[..3].fill(0.0);
                let without = capture(original.clone().with_params(params));

                // Flat waves give every visible water pixel the same crest, at quarter coverage.
                let solid = |name, rgba| {
                    TextureStore::get_or_update_raw(name, || {
                        Some(image::RgbaImage::from_pixel(1, 1, image::Rgba(rgba)))
                    })
                };
                let textures = vec![
                    solid("title-test-flat-water", [128, 128, 255, 255]),
                    solid("title-test-quarter-mask", [64, 0, 0, 255]),
                ];
                let capture_crest = |intensity| {
                    let mut params = params;
                    params.tint[..3].fill(intensity);
                    params.ambient[..3].fill(1.0);
                    capture(
                        MaterialDef::builder(original.program())
                            .textures_with_samplers(textures.clone(), original.samplers().to_vec())
                            .blend(original.blend())
                            .depth(original.depth())
                            .cull(original.cull())
                            .params(params)
                            .build(),
                    )
                };
                let flat = capture_crest(0.0);
                let bright = capture_crest(4.0);
                let brighter = capture_crest(8.0);
                mesh.replace_material(0, original);
                component
                    .query_interface::<IComponent>()
                    .unwrap()
                    .on_loading();

                assert_eq!((with.width, with.height), (without.width, without.height));
                let start = (with.width * (with.height * 2 / 3) * 4) as usize;
                let highlights = with.rgba[start..]
                    .chunks_exact(4)
                    .zip(without.rgba[start..].chunks_exact(4))
                    .filter(|(on, off)| on[0] > off[0].saturating_add(16))
                    .count();
                assert!(
                    highlights > (with.width * with.height) as usize / 1000,
                    "the harbor water lost its glints: {highlights} brightened pixels"
                );
                let responsive = flat.rgba[start..]
                    .chunks_exact(4)
                    .zip(bright.rgba[start..].chunks_exact(4))
                    .zip(brighter.rgba[start..].chunks_exact(4))
                    .filter(|&((base, bright), brighter)| {
                        bright[0] > base[0].saturating_add(12)
                            && bright[0].abs_diff(brighter[0]) <= 2
                    })
                    .count();
                assert!(
                    responsive > (with.width * with.height) as usize / 100,
                    "the crest must saturate before applying coverage: {responsive} pixels"
                );
            }
            let profile_water = |label| {
                if radiance::perf::enabled() {
                    for _ in 0..5 {
                        engine.update(0.0);
                    }
                    let start = std::time::Instant::now();
                    for _ in 0..30 {
                        engine.update(0.0);
                    }
                    eprintln!(
                        "PAL5Q harbor water {label}: {:.2?}/frame",
                        start.elapsed() / 30
                    );
                }
            };
            let dual = capture_water();
            let world = harbor.inner::<radiance::scene::CoreScene>();
            let phase = world.water_time().unwrap();
            world.set_water_time(phase + 20.0);
            let shifted = capture_water();
            world.set_water_time(phase);
            let water_rows = (dual.width * (dual.height * 2 / 3) * 4) as usize;
            let phase_pixels = dual.rgba[water_rows..]
                .chunks_exact(4)
                .zip(shifted.rgba[water_rows..].chunks_exact(4))
                .filter(|(a, b)| a[0].abs_diff(b[0]) > 8)
                .count();
            assert!(
                phase_pixels > (dual.width * dual.height) as usize / 1000,
                "changing only the water clock must move the harbor waves"
            );
            profile_water("dual");
            water.set_visible(false);
            harbor.add_entity(fallback[0].clone());
            let single = capture_water();
            profile_water("single");
            fallback[0].set_visible(false);
            water.set_visible(true);
            assert_eq!((dual.width, dual.height), (single.width, single.height));
            let region_start = (dual.width * (dual.height * 2 / 3) * 4) as usize;
            let changed_water_pixels = dual.rgba[region_start..]
                .chunks_exact(4)
                .zip(single.rgba[region_start..].chunks_exact(4))
                .filter(|(dual, single)| {
                    dual[..3]
                        .iter()
                        .zip(single.iter())
                        .any(|(&a, &b)| a.abs_diff(b) > 16)
                })
                .count();
            assert!(
                changed_water_pixels > (dual.width * dual.height) as usize / 250,
                "the two-input water path did not change the rendered harbor"
            );
            let sky_end = (dual.width * (dual.height / 4) * 4) as usize;
            let changed_sky_pixels = dual.rgba[..sky_end]
                .chunks_exact(4)
                .zip(single.rgba[..sky_end].chunks_exact(4))
                .filter(|(dual, single)| dual != single)
                .count();
            assert_eq!(
                changed_sky_pixels, 0,
                "changing water must not affect the sky"
            );
            if let Some(directory) = &capture_dir {
                for (label, frame) in [("dual", dual), ("single", single)] {
                    image::save_buffer(
                        std::path::Path::new(directory).join(format!("harbor-water-{label}.png")),
                        &frame.rgba,
                        frame.width,
                        frame.height,
                        image::ColorType::Rgba8,
                    )
                    .unwrap();
                }
            }
            let active = harbor.lighting().clone();
            if std::env::var_os("PAL5_TITLE_BLOOM").is_some() {
                assert!(active.bloom.is_some(), "missing authored harbor Glow");
                let with = capture_water();
                let mut disabled = active.clone();
                disabled.bloom = None;
                harbor.set_lighting(disabled);
                let without = capture_water();
                harbor.set_lighting(active.clone());
                assert_eq!((with.width, with.height), (without.width, without.height));
                let brightened = with
                    .rgba
                    .chunks_exact(4)
                    .zip(without.rgba.chunks_exact(4))
                    .filter(|(on, off)| on[0] > off[0].saturating_add(12))
                    .count();
                assert!(
                    brightened > (with.width * with.height) as usize / 8,
                    "authored Glow did not brighten the harbor: {brightened} red pixels"
                );
            }
            if active.light_scatter.is_some() {
                let mut disabled = active.clone();
                disabled.light_scatter = None;
                let capture = || {
                    engine.update(0.0);
                    engine
                        .rendering_engine()
                        .borrow_mut()
                        .capture_last_frame()
                        .unwrap()
                };
                harbor.set_lighting(disabled);
                let without = capture();
                harbor.set_lighting(active);
                let with = capture();
                assert_eq!((with.width, with.height), (without.width, without.height));
                let sky_bytes = (with.width * with.height / 8 * 4) as usize;
                let brightened = with.rgba[..sky_bytes]
                    .chunks_exact(4)
                    .zip(without.rgba[..sky_bytes].chunks_exact(4))
                    .filter(|(on, off)| on[2] > off[2].saturating_add(5))
                    .count();
                assert!(
                    brightened > sky_bytes / 40,
                    "scattering did not brighten the harbor sky"
                );
                if let Some(directory) = &capture_dir {
                    for (label, frame) in [("off", without), ("on", with)] {
                        image::save_buffer(
                            std::path::Path::new(directory)
                                .join(format!("harbor-scatter-{label}.png")),
                            &frame.rgba,
                            frame.width,
                            frame.height,
                            image::ColorType::Rgba8,
                        )
                        .unwrap();
                    }
                }
            }
            assert!(title.intro_elapsed.get().unwrap() >= title.flash.as_ref().unwrap().menu_ready());
            for key in [Key::Enter, Key::Space, Key::Right, Key::Down, Key::Left, Key::Up] {
                input.borrow().tap(key);
                engine.update(0.0);
                input.borrow().end_frame();
                assert!(title.new_game_fade.get().is_none(), "{key:?} started New Game");
                assert!(matches!(title.screen.get(), MenuScreen::Root), "{key:?} opened a panel");
                assert!(!title.keyboard_focus.get(), "{key:?} changed menu focus");
            }
            let capture = || {
                engine
                    .rendering_engine()
                    .borrow_mut()
                    .capture_last_frame()
                    .unwrap()
            };
            title.activate_action(MenuAction::CgReplay, 0);
            engine.update(0.0);
            let visible_entities = || {
                radiance::perf::snapshot().into_iter().find_map(|(name, metric)| {
                    if name == "vulkan.render.visible_entities"
                        && let radiance::perf::MetricSnapshot::Gauge { last, .. } = metric
                    {
                        Some(last)
                    } else {
                        None
                    }
                })
            };
            if radiance::perf::enabled() {
                assert!(visible_entities().is_some_and(|count| count > 0));
            }
            let mut availability = [false; 10];
            availability[0] = true;
            title.cg_available.set(availability);
            let tap = |key| {
                input.borrow().tap(key);
                engine.update(0.0);
                input.borrow().end_frame();
            };
            for key in [Key::Up, Key::Left, Key::Down, Key::Right, Key::GamePadSouth] {
                tap(key);
                assert_ne!(
                    title.video_player.borrow().get_state(),
                    VideoStreamState::Playing,
                    "{key:?} started a CG without controller navigation or a mouse click"
                );
            }
            tap(Key::GamePadDPadRight);
            for key in [Key::Enter, Key::Space] {
                tap(key);
                assert_ne!(
                    title.video_player.borrow().get_state(),
                    VideoStreamState::Playing,
                    "{key:?} started a controller-focused CG"
                );
            }
            tap(Key::GamePadSouth);
            assert_eq!(
                title.video_player.borrow().get_state(),
                VideoStreamState::Playing
            );
            title.video_player.borrow_mut().seek_ms(5000);
            let decoded = (0..60).any(|_| {
                engine.update(0.0);
                if title.movie_texture.borrow().is_some() {
                    return true;
                }
                std::thread::sleep(std::time::Duration::from_millis(16));
                false
            });
            assert!(decoded, "the first CG frame did not decode");
            let world = harbor.inner::<radiance::scene::CoreScene>();
            let water_time = world.water_time().unwrap();
            engine.update(1.0 / 60.0);
            assert!(world.water_time().unwrap() > water_time);
            if radiance::perf::enabled() {
                assert_eq!(
                    visible_entities(),
                    Some(0),
                    "CG playback must not submit the hidden harbor"
                );
            }
            let movie = capture();
            let (width, height) = (movie.width as usize, movie.height as usize);
            let vertical_bar = height.saturating_sub(width * 9 / 16) / 2;
            if vertical_bar > 8 {
                // This shot has warm clouds at the top, where aspect fit leaves a bar.
                let region = (width / 4..3 * width / 4, vertical_bar / 4..vertical_bar / 2);
                let area = region.0.len() * region.1.len();
                let clouds = region
                    .1
                    .flat_map(|y| region.0.clone().map(move |x| (y * width + x) * 4))
                    .filter(|&i| movie.rgba[i] > movie.rgba[i + 2].saturating_add(16))
                    .count();
                assert!(
                    clouds > area / 2,
                    "CG replay must cover the viewport: {clouds}/{area}"
                );
            }
            input.borrow().tap(Key::Space);
            engine.update(0.0);
            input.borrow().end_frame();
            assert_eq!(
                title.video_player.borrow().get_state(),
                VideoStreamState::Playing,
                "Space must not cancel Prequel CG replay"
            );
            input.borrow().tap(Key::Escape);
            engine.update(0.0);
            input.borrow().end_frame();
            assert_ne!(
                title.video_player.borrow().get_state(),
                VideoStreamState::Playing,
                "Escape must cancel Prequel CG replay"
            );
            assert!(title.screen.get() == MenuScreen::Panel(PanelKind::CgReplay));
            assert_eq!(
                title.audio.music_id(),
                Some(299),
                "Escape must restore the gallery and title music on the cancellation frame"
            );
            if radiance::perf::enabled() {
                assert!(visible_entities().is_some_and(|count| count > 0));
            }
            input.borrow().tap(Key::GamePadEast);
            engine.update(0.0);
            input.borrow().end_frame();

            title.activate_action(MenuAction::NewGame, 0);
            engine.update(0.0);
            engine.update(0.5);
            engine.update(0.0);
            assert!(
                title.scene_pushed.get(),
                "the harbor must remain during the fade"
            );
            let mid_fade = capture();
            assert!(
                mid_fade.rgba.chunks_exact(4).any(|pixel| pixel[2] > 45),
                "the title cut to black instead of fading"
            );
            engine.update(0.5);
            engine.update(0.0);
            let black = capture();
            assert_eq!(title.new_game_fade.get(), Some(1.0));
            assert!(
                black.rgba.chunks_exact(4).all(|pixel| pixel[..3] == [0; 3]),
                "the title did not finish fading after one second"
            );
            engine.update(0.75);
            assert!(
                title.scene_pushed.get(),
                "the harbor was closed before the authored wait"
            );
            engine.update(0.25);
            assert!(
                !title.scene_pushed.get(),
                "the harbor did not close after the authored wait"
            );
            let last_harbor_phase = world.water_time().unwrap();
            engine.update(0.125);
            for _ in 0..4 {
                engine.update(0.0);
            }
            let story = manager.director().expect("story successor");
            assert!(
                story
                    .query_interface::<crate::comdef::IPal5StoryDirector>()
                    .is_some()
            );
            assert_eq!(
                story
                    .inner::<super::super::Pal5StoryDirector>()
                    .title_water_time(),
                last_harbor_phase + 0.125,
                "story must inherit the harbor phase plus the transition frame"
            );
            assert_eq!(
                manager.scene().unwrap().inner::<CoreScene>().water_time(),
                None,
                "the title clock must not override gameplay water"
            );
            let picker = capture();
            assert!(
                picker
                    .rgba
                    .chunks_exact(4)
                    .filter(|pixel| pixel[1] > 80)
                    .count()
                    > 5_000,
                "the difficulty picker did not appear after the title fade"
            );
            engine
                .ui_manager()
                .update(1.0 / 60.0, |_| manager.unset_director());
            app.request_exit();
        }));
        app.initialize();
        app.run();
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "requires PAL5Q_ASSET_PATH, Vulkan and OpenAL; opens an owned window"]
    fn installed_prequel_story_restart_starts_fresh_harbor_title() {
        use super::super::profile;
        use radiance::application::Application;
        use radiance::comdef::{IEntityExt, ISceneExt, ISkyboxComponent};
        use radiance::scene::ISceneManagerExt;

        let root = std::env::var("PAL5Q_ASSET_PATH").unwrap();
        let test_panic_hook = std::panic::take_hook();
        let app = ComRc::<IApplication>::from_object(Application::new());
        std::panic::set_hook(test_panic_hook);
        let callback_app = app.clone();
        app.add_engine_ready_callback(Box::new(move || {
            let app = callback_app;
            let profile_dir = std::env::temp_dir()
                .join(format!("yaobow-pal5q-ending-test-{}", std::process::id()));
            std::fs::create_dir(&profile_dir).unwrap();
            profile::TEST_PROFILE_DIR.set(Some(profile_dir.clone()));

            let cache = radiance_scripting::install_imgui_ui_renderer(&app);
            let story = super::super::create_story_director_with_slot(
                app.clone(),
                &root,
                GameType::PAL5Q,
                #[cfg(feature = "agent")]
                None,
                None,
                None,
                None,
                false,
                Some(cache.clone()),
            )
            .expect("installed Prequel story");
            let story_director = story.inner::<super::super::Pal5StoryDirector>();
            story_director.set_title_water_time(42.0);
            let context = story_director.context();
            assert_eq!(
                context.borrow().snapshot_save_data().play_time_seconds,
                Some(0.0)
            );
            let track_ids = [162, 170, 223, 224, 221, 222];
            let music_calls = track_ids
                .iter()
                .map(|id| format!("global.PlayMusic({id}, 0); assert(global.GetMusicID() == {id});"))
                .collect::<String>();
            let ending = format!(
                "function Ending() global.SetGameCycle(global.GetGameCycle() + 1); \
                 {music_calls} global.PlayMusic(-1, 0); \
                 assert(global.GetMusicID() ~= 222); global.Restart(); global.Wait(10) end"
            );
            story
                .inner::<super::super::Pal5StoryDirector>()
                .set_test_entry(ending.as_bytes(), "Ending")
                .unwrap();
            let engine = app.engine();
            let engine = engine.borrow();
            let manager = engine.scene_manager();
            manager.set_director(story);
            manager.push_scene(radiance::scene::CoreScene::create());
            assert_eq!(manager.scenes().len(), 2);

            engine.update(1.0 / 60.0);
            assert_eq!(
                context.borrow().snapshot_save_data().play_time_seconds,
                Some(1.0 / 60.0),
            );
            let director = manager.director().expect("title successor");
            assert!(
                director
                    .query_interface::<crate::comdef::IPal5StoryDirector>()
                    .is_none()
            );
            let title = director.inner::<Pal5StartMenuDirector>();
            let returned_water_time = 42.0 + 1.0 / 60.0;
            assert_eq!(title.title_water_time(), Some(returned_water_time));
            assert!(title.scene_pushed.get());
            assert_eq!(manager.scenes().len(), 1);
            assert_eq!(profile::game_cycle(GameType::PAL5Q, &root), 2);
            assert!(
                !manager.scene().unwrap().entities().iter().any(|entity| {
                    let position = entity.transform().borrow().position();
                    [position.x, position.z] == [7906., 3595.]
                }),
                "the restarted harbor must not stage the first-cycle greeter"
            );
            assert!(title.splash.is_none());
            assert!(title.intro_elapsed.get().is_none());
            let sky = manager
                .scene()
                .unwrap()
                .entities()
                .into_iter()
                .find(|entity| entity.get_component(ISkyboxComponent::uuid()).is_some())
                .unwrap();
            assert!(Rc::ptr_eq(title.texture_cache.as_ref().unwrap(), &cache));
            let flash = title.flash.as_ref().expect("authored effect 944");
            assert_eq!(flash.scene_reveal(), 0.0);
            assert!(flash.menu_ready() > 0.0);
            assert!(
                flash
                    .tracks
                    .iter()
                    .all(|track| title.sprites.contains_key(&(track.sprite_id - 1)))
            );

            engine.update(1.0 / 60.0);
            assert_eq!(title.intro_elapsed.get(), Some(0.0));
            assert_eq!(title.title_water_time(), Some(returned_water_time));
            assert_eq!(sky.transform().borrow().matrix()[0][2], 0.0);
            engine.update(1.0 / 60.0);
            assert_eq!(
                title.title_water_time(),
                Some(returned_water_time + 1.0 / 60.0)
            );
            let yaw = sky.transform().borrow().matrix()[0][2].asin().to_degrees();
            assert!((yaw - 0.2 / 60.0).abs() < 1e-6);
            assert_eq!(manager.scenes().len(), 1);
            title.activate_action(MenuAction::Music, 0);
            assert_eq!(
                title.music_gallery.as_ref().unwrap().unlocked(),
                track_ids.into_iter().collect()
            );

            let mut save = context.borrow().snapshot_save_data();
            save.map_id = 7;
            save.play_time_seconds = Some(3723.75);
            let load_slot = 1;
            let fixture = Pal5ScriptContext::save_slot_path(GameType::PAL5Q, load_slot);
            assert_eq!(fixture.parent(), Some(profile_dir.as_path()));
            std::fs::write(&fixture, serde_json::to_vec(&save).unwrap()).unwrap();

            let phase_before_load = title.title_water_time().unwrap();
            title.pending_load_slot.set(Some(load_slot));
            engine.update(0.125);
            engine.update(0.25);
            let loaded_director = manager.director().expect("loaded story");
            assert!(
                loaded_director
                    .query_interface::<crate::comdef::IPal5StoryDirector>()
                    .is_some()
            );
            let loaded_story = loaded_director.inner::<super::super::Pal5StoryDirector>();
            assert_eq!(
                loaded_story.title_water_time(),
                phase_before_load + 0.125 + 0.25
            );
            let loaded_context = loaded_story.context();
            assert_eq!(loaded_context.borrow().snapshot_save_data().map_id, 7);
            assert_eq!(
                loaded_context
                    .borrow()
                    .snapshot_save_data()
                    .play_time_seconds,
                Some(3723.75)
            );
            assert_eq!(
                manager.scene().unwrap().inner::<CoreScene>().water_time(),
                None,
                "loading from the harbor must not override gameplay water"
            );
            engine
                .ui_manager()
                .update(0.25, |_| loaded_context.borrow_mut().update(0.25));
            assert_eq!(
                loaded_context
                    .borrow()
                    .snapshot_save_data()
                    .play_time_seconds,
                Some(3724.0)
            );
            let path = profile_dir.join("thumbnail-fixture.json");
            loaded_context.borrow().write_save(&path).unwrap();
            let saved: Pal5SaveData =
                serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
            let image = decode_save_thumbnail(saved.thumbnail_png.as_deref().unwrap()).unwrap();
            let corner = image.get_pixel(0, 0);
            assert!(image.pixels().any(|pixel| pixel != corner));
            assert!(image.pixels().all(|pixel| pixel[3] == 255));
            std::fs::remove_file(path).unwrap();
            std::fs::remove_file(fixture).unwrap();
            engine.ui_manager().update(0.0, |_| {
                manager.unset_director();
                manager.unload_all_scenes();
            });
            assert!(manager.scenes().is_empty());
            profile::TEST_PROFILE_DIR.set(None);
            std::fs::remove_file(profile_dir.join("game_cycle.json")).unwrap();
            std::fs::remove_file(profile_dir.join("soundtrack.json")).unwrap();
            std::fs::remove_dir(profile_dir).unwrap();
            app.request_exit();
        }));
        app.initialize();
        app.run();
    }

    #[test]
    #[ignore = "requires PAL5Q_ASSET_PATH with a local PAL5Q installation"]
    fn installed_prequel_menu_uses_its_own_layouts_music_and_logo() {
        let root = std::env::var("PAL5Q_ASSET_PATH").unwrap();
        let game = GameType::PAL5Q;
        let vfs = create_menu_vfs(&root, game);
        let uvlist = UvListFile::read(&vfs.read_to_end("/Config/uvlist.tb").unwrap()).unwrap();
        let mut pixels = HashMap::new();
        let maps = load_save_map_info(&vfs).unwrap();
        assert_eq!(maps.display_name(7), Some("猿啼峰"));
        let portraits = load_save_portraits(&vfs).unwrap();
        assert_eq!(
            save_party_portraits(&[1, -1, 16, 512, 2], &portraits),
            [Some(13308), None, Some(13316), Some(13312)]
        );
        for id in portraits.values() {
            let portrait = sprite_pixels(&vfs, &uvlist, *id, &mut pixels).unwrap();
            assert!(portrait.pixels().any(|pixel| pixel[3] > 0));
        }
        for path in ["/UI/OptionDlg1280.xml", "/UI/OptionDlg1440.xml"] {
            use encoding::{DecoderTrap, Encoding};

            let bytes = vfs.read_to_end(path).unwrap();
            let text = encoding::all::GBK
                .decode(&bytes, DecoderTrap::Strict)
                .unwrap();
            let xml = roxmltree::Document::parse(&text).unwrap();
            for (name, top, width) in [("LabelMapName1", "12", "155"), ("LabelTime1", "39", "150")]
            {
                let label = xml
                    .descendants()
                    .find(|node| node.has_tag_name(name))
                    .unwrap();
                for (key, value) in [
                    ("Left", "332"),
                    ("Top", top),
                    ("Width", width),
                    ("Height", "26"),
                    ("CapFontSize", "20"),
                    ("ALignH", "0"),
                    ("ALignV", "3"),
                ] {
                    assert_eq!(label.attribute(key), Some(value), "{path}: {name} {key}");
                }
            }
            let thumbnail = xml
                .descendants()
                .find(|node| node.has_tag_name("LabelScreen1"))
                .unwrap();
            for (key, value) in [
                ("Left", "489"),
                ("Top", "10"),
                ("Width", "80"),
                ("Height", "60"),
            ] {
                assert_eq!(thumbnail.attribute(key), Some(value), "{path}: {key}");
            }
            for (column, left) in ["67", "129", "191", "253"].into_iter().enumerate() {
                let tag = format!("LabelCh1{}", column + 1);
                let portrait = xml
                    .descendants()
                    .find(|node| node.has_tag_name(tag.as_str()))
                    .unwrap();
                for (key, value) in [
                    ("Left", left),
                    ("Top", "7"),
                    ("Width", "50"),
                    ("Height", "60"),
                ] {
                    assert_eq!(portrait.attribute(key), Some(value), "{path}: {tag} {key}");
                }
            }
        }
        assert_eq!(available_cg_movies(&vfs, |_| false), [false; 10]);
        let mut watched = [false; 10];
        watched[0] = true;
        watched[9] = true;
        assert_eq!(
            available_cg_movies(&vfs, |id| watched[id as usize]),
            watched
        );
        assert_eq!(
            available_cg_movies(&MiniFs::new(false), |_| true),
            [false; 10],
            "an unlock without its movie must not enable a card"
        );
        for variant in [
            layout::LayoutVariant::Standard,
            layout::LayoutVariant::Widescreen,
        ] {
            let menu = load_game_layout(&vfs, game, variant);
            for kind in [PanelKind::History, PanelKind::Info] {
                let text = menu
                    .panels
                    .iter()
                    .find(|panel| panel.kind == kind)
                    .unwrap()
                    .controls
                    .iter()
                    .find(|control| control.text.is_some())
                    .unwrap();
                assert_eq!(
                    text.text_color,
                    Some([0.0, 60.0 / 255.0, 128.0 / 255.0, 1.0])
                );
            }
            assert_eq!(
                menu.buttons
                    .iter()
                    .map(|button| button.action)
                    .collect::<Vec<_>>(),
                [
                    MenuAction::NewGame,
                    MenuAction::LoadGame,
                    MenuAction::CgReplay,
                    MenuAction::Music,
                    MenuAction::History,
                    MenuAction::Info,
                    MenuAction::Quit,
                ]
            );
            assert!(menu.buttons.windows(2).all(|p| p[0].rect.x < p[1].rect.x));
            let music = menu
                .buttons
                .iter()
                .find(|button| button.action == MenuAction::Music)
                .unwrap();
            for id in [
                music.pictures.normal,
                music.pictures.hover,
                music.pictures.down,
            ] {
                assert!(
                    sprite_pixels(&vfs, &uvlist, id, &mut pixels).is_some(),
                    "missing music button sprite {id}"
                );
            }
            let panel = menu
                .panels
                .iter()
                .find(|panel| panel.kind == PanelKind::Music)
                .unwrap();
            for name in [
                "Button1",
                "Button2",
                "Button3",
                "Button4",
                "Button5",
                "ButtonPlay",
                "ButtonReturn",
                "ListBoxlLeft",
                "ListBoxlRight",
            ] {
                assert!(
                    panel.controls.iter().any(|control| control.name == name),
                    "missing {name}"
                );
            }
        }
        let logo = FlashTimeline::load(&vfs, game).unwrap();
        let fresh = PrequelDissolves::default();
        let visible = |time| {
            logo.sample_prequel(time, &fresh)
                .into_iter()
                .map(|(track, _, _)| track.effect_id)
                .collect::<Vec<_>>()
        };
        assert_eq!(visible(0.0), [27]);
        assert_eq!(visible(1.0), [27, 271]);
        assert!(!visible(5.99).contains(&278));
        assert!(visible(6.0).contains(&278));
        for (step_ms, samples) in [
            (
                10,
                &[(400, 0.871_372_6), (1120, 0.007_372_553), (1130, 0.)][..],
            ),
            (
                50,
                &[(400, 0.971_764_7), (2450, 0.039_215_71), (2550, 0.)][..],
            ),
        ] {
            let mut playback = PrequelDissolves::default();
            let threshold = |elapsed, playback: &PrequelDissolves| {
                logo.sample_prequel(elapsed, playback)
                    .into_iter()
                    .find(|(track, _, _)| track.effect_id == 271 && track.sprite_id == 10771)
                    .unwrap()
                    .2
            };
            let delta = step_ms as f32 / 1000.;
            logo.advance_prequel_dissolves(&mut playback, 1., delta);
            assert_eq!(threshold(1., &playback), 1.);
            for age_ms in (step_ms..=samples.last().unwrap().0).step_by(step_ms as usize) {
                let elapsed = 1. + age_ms as f32 / 1000.;
                logo.advance_prequel_dissolves(&mut playback, elapsed, delta);
                if let Some((_, expected)) = samples.iter().find(|(age, _)| *age == age_ms) {
                    let actual = threshold(elapsed, &playback);
                    if *expected == 0. {
                        assert_eq!(actual, 0., "{step_ms} ms steps, clip age {age_ms} ms");
                        continue;
                    }
                    assert!(
                        (actual - expected).abs() < 0.000_001,
                        "{step_ms} ms steps, clip age {age_ms} ms: {actual} instead of {expected}"
                    );
                }
            }
        }
        let opening = visible(7.5);
        let matte = opening.iter().rposition(|&id| id == 279).unwrap();
        let lettering = opening.iter().position(|&id| id == 280).unwrap();
        assert!(matte < lettering);
        assert_eq!(logo.scene_reveal(), 16.0);
        assert_eq!(logo.menu_ready(), 19.55);
        let fade_end = 20.9;
        assert!(visible(15.9).contains(&30));
        assert!(!visible(16.0).contains(&27));
        let settled = logo.sample_prequel(fade_end, &fresh);
        assert!(settled.iter().any(|(track, _, _)| track.effect_id == 286));
        assert!(!settled.iter().any(|(track, _, _)| track.effect_id == 284));
        assert_eq!(visible(fade_end), [286, 288, 287, 285]);
        for track in &logo.tracks {
            for id in std::iter::once(track.sprite_id).chain(track.mask_id) {
                assert!(
                    sprite_pixels(&vfs, &uvlist, id - 1, &mut pixels).is_some(),
                    "missing flash sprite {id}"
                );
            }
        }
        let (track, frame, _) = settled
            .into_iter()
            .find(|(track, _, _)| track.effect_id == 285)
            .unwrap();
        assert_eq!(track.sprite_id, 10785);
        assert!(frame.alpha > 0.0);
        assert_eq!(
            sprite_pixels(&vfs, &uvlist, track.sprite_id - 1, &mut pixels)
                .unwrap()
                .dimensions(),
            (1024, 512)
        );
        assert!(
            super::super::read_ui_font(&vfs, game)
                .unwrap()
                .starts_with(b"\0\x01\0\0")
        );
    }

    #[test]
    #[ignore = "requires PAL5_ASSET_PATH with a local PAL5 installation"]
    fn installed_pal5_ui_font_resolves_through_both_game_mounts() {
        let root = std::env::var("PAL5_ASSET_PATH").unwrap();
        let game = GameType::PAL5;
        let menu = create_menu_vfs(&root, game);
        let story = packfs::init_virtual_fs(&root, game.pkg_key());
        let font = super::super::read_ui_font(&menu, game).unwrap();
        assert!(font.starts_with(b"\0\x01\0\0"));
        assert!(super::super::read_ui_font(&story, game).unwrap() == font);
    }

    #[test]
    #[ignore = "requires PAL5_ASSET_PATH with a packaged PAL5 installation"]
    fn packaged_menu_vfs_resolves_button_atlas() {
        let root = std::env::var("PAL5_ASSET_PATH").expect("PAL5_ASSET_PATH");
        let vfs = create_menu_vfs(&root, GameType::PAL5);
        assert!(
            vfs.read_to_end("/Texture/UI/UIP5/button04@.dds")
                .unwrap()
                .starts_with(b"DDS ")
        );
        let standard = load_layout(&vfs, layout::LayoutVariant::Standard.path()).unwrap();
        assert!((6..=7).contains(&standard.buttons.len()));
        for action in [
            MenuAction::NewGame,
            MenuAction::LoadGame,
            MenuAction::CgReplay,
            MenuAction::History,
            MenuAction::Info,
            MenuAction::Quit,
        ] {
            assert!(
                standard
                    .buttons
                    .iter()
                    .any(|button| button.action == action)
            );
        }
    }

    #[test]
    #[ignore = "requires PAL5_ASSET_PATH with a local PAL5 installation"]
    fn installed_intro_black_mask_resolves_to_black_atlas_pixels() {
        let root = std::env::var("PAL5_ASSET_PATH").expect("PAL5_ASSET_PATH");
        let vfs = create_menu_vfs(&root, GameType::PAL5);
        let uvlist = UvListFile::read(&vfs.read_to_end("/Config/uvlist.tb").unwrap()).unwrap();
        let entry = &uvlist.entries[&10455].frames[0];
        let raw = vfs
            .read_to_end(format!("/Texture/{}.dds", entry.atlas.replace('\\', "/")))
            .unwrap();
        let image = image::load_from_memory_with_format(&raw, image::ImageFormat::Dds)
            .unwrap()
            .to_rgba8();
        let x = ((entry.u0 + entry.u1) * 0.5 * image.width() as f32) as u32;
        let y = ((entry.v0 + entry.v1) * 0.5 * image.height() as f32) as u32;
        assert_eq!(image.get_pixel(x, y).0, [0, 0, 0, 255]);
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
    #[ignore = "requires PAL5_ASSET_PATH to point at a local PAL5 installation"]
    fn installed_button_hit_masks_reject_transparent_overlaps_at_scaled_coordinates() {
        let root = std::env::var("PAL5_ASSET_PATH").expect("PAL5_ASSET_PATH");
        let vfs = create_menu_vfs(&root, shared::GameType::PAL5);
        let uvlist = UvListFile::read(&vfs.read_to_end("/Config/uvlist.tb").unwrap()).unwrap();
        let mut decoded = HashMap::new();
        for variant in [
            layout::LayoutVariant::Standard,
            layout::LayoutVariant::Widescreen,
        ] {
            let layout = load_layout(&vfs, variant.path()).unwrap();
            let masks: Vec<_> = layout
                .buttons
                .iter()
                .map(|button| {
                    let image =
                        sprite_pixels(&vfs, &uvlist, button.pictures.normal, &mut decoded).unwrap();
                    ButtonHitMask::new(&image)
                })
                .collect();
            for (index, button) in layout.buttons.iter().enumerate() {
                let rect = button.rect.scaled(0.75, 96., 20.);
                let x = rect.x + rect.width * (78. / 128.);
                let y = rect.y + rect.height * (198. / 512.);
                let hits: Vec<_> = layout
                    .buttons
                    .iter()
                    .zip(&masks)
                    .enumerate()
                    .filter(|(_, (b, mask))| mask.contains(b.rect.scaled(0.75, 96., 20.), x, y))
                    .map(|(i, _)| i)
                    .collect();
                assert_eq!(hits, [index]);
                assert!(!masks[index].contains(rect, x, rect.y + rect.height * 0.9));
                if button.action == MenuAction::NewGame {
                    assert_eq!(button.pictures.hover, 2722);
                }
            }
        }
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
}
