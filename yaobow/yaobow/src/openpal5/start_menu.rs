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
use radiance::input::{InputEngine, Key};
use radiance::radiance::UiManager;
use radiance::rendering::{ComponentFactory, VideoPlayer};
use radiance::video::VideoStreamState;
use radiance_scripting::services::{ImguiTextureCache, texture_cache::next_handle_com_id};

use super::context::{Pal5SaveData, Pal5ScriptContext};
use super::transition::{Pal5TransitionDirector, TransitionAction};
use shared::GameType;

mod audio;
mod flash;
mod layout;
mod scene;

use audio::MenuAudio;
use flash::{DISSOLVE_LEVELS, FlashTimeline, MENU_READY_SEC, SCENE_REVEAL_SEC};
use layout::{MenuAction, MenuLayout, PanelKind, Rect};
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

#[derive(Clone, Debug)]
struct SaveSlot {
    slot: i32,
    summary: String,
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
    scene_pushed: Cell<bool>,
    scene_frame_started: Cell<bool>,
    logo: Option<SpriteFrame>,
    button_masks: HashMap<u32, ButtonHitMask>,
    flash: Option<FlashTimeline>,
    intro_elapsed: Cell<Option<f32>>,
    sprites: HashMap<u32, SpriteSequence>,
    _textures: Vec<UploadedTexture>,
    button_runtime: RefCell<Vec<ButtonRuntime>>,
    pressed_action: Cell<Option<MenuAction>>,
    panel_close_pressed: Cell<bool>,
    pressed_cg: Cell<Option<i32>>,
    cg_focus: Cell<i32>,
    focused_button: Cell<usize>,
    keyboard_focus: Cell<bool>,
    screen: Cell<MenuScreen>,
    load_page: Cell<usize>,
    pending_load_slot: Cell<Option<i32>>,
    save_slots: RefCell<Vec<SaveSlot>>,
    new_game: Cell<bool>,
}

ComObject_Pal5StartMenuDirector!(super::Pal5StartMenuDirector);

impl Pal5StartMenuDirector {
    pub fn new(
        app: ComRc<IApplication>,
        asset_path: &str,
        game: GameType,
        texture_cache: Option<Rc<std::cell::RefCell<ImguiTextureCache>>>,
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
        let title_scene = TitleScene::load(vfs.clone(), component_factory.clone());
        let standard_layout = load_layout(&vfs, layout::LayoutVariant::Standard.path())
            .unwrap_or_else(|error| {
                log::warn!("PAL5 start menu: {error}; using built-in standard fallback");
                synthetic_layout(false)
            });
        let widescreen_layout = load_layout(&vfs, layout::LayoutVariant::Widescreen.path())
            .unwrap_or_else(|error| {
                log::warn!("PAL5 start menu: {error}; using built-in widescreen fallback");
                synthetic_layout(true)
            });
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

        let flash = FlashTimeline::load(&vfs)
            .map_err(|error| log::warn!("PAL5 start menu: title intro unavailable: {error}"))
            .ok();
        let (logo, sprites, textures, button_masks) =
            match (uvlist.as_ref(), texture_cache.as_ref()) {
                (Some(uvlist), Some(cache)) => load_assets(
                    &vfs,
                    uvlist,
                    cache,
                    [&standard_layout, &widescreen_layout],
                    flash.as_ref(),
                ),
                _ => (None, HashMap::new(), Vec::new(), HashMap::new()),
            };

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
            title_scene: RefCell::new(title_scene),
            scene_pushed: Cell::new(false),
            scene_frame_started: Cell::new(false),
            logo,
            button_masks,
            flash,
            intro_elapsed: Cell::new(None),
            sprites,
            _textures: textures,
            button_runtime: RefCell::new((0..7).map(|_| ButtonRuntime::default()).collect()),
            pressed_action: Cell::new(None),
            panel_close_pressed: Cell::new(false),
            pressed_cg: Cell::new(None),
            cg_focus: Cell::new(1),
            focused_button: Cell::new(1),
            keyboard_focus: Cell::new(false),
            screen: Cell::new(MenuScreen::Root),
            load_page: Cell::new(0),
            pending_load_slot: Cell::new(None),
            save_slots: RefCell::new(Vec::new()),
            new_game: Cell::new(false),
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

    fn render_menu(&self, ui: &ComRc<IUiHost>, delta_sec: f32) {
        let (layout, scale, offset_x, offset_y) = self.transform(ui);
        let mut elapsed = self
            .intro_elapsed
            .get()
            .map_or(0.0, |time| time + delta_sec.max(0.0));
        if self.intro_elapsed.get().is_none() {
            log::debug!("PAL5 title first UI frame (startup delta: {delta_sec:.3}s)");
        }
        let skipped = self.flash.is_some() && elapsed < MENU_READY_SEC && {
            let input = self.input.borrow();
            input.get_key_state(Key::Space).pressed()
                || input.get_key_state(Key::Escape).pressed()
                || input.get_key_state(Key::GamePadEast).pressed()
                || ui.mouse_clicked(0)
        };
        if skipped {
            elapsed = MENU_READY_SEC;
        }
        self.intro_elapsed.set(Some(elapsed));
        if let MenuScreen::Panel(kind) = self.screen.get() {
            if let Some(panel) = layout.panels.iter().find(|panel| panel.kind == kind) {
                self.render_panel(ui, panel, scale, offset_x, offset_y);
                return;
            }
            self.screen.set(MenuScreen::Root);
        }
        if let Some(flash) = &self.flash {
            let mut kinds = Vec::new();
            let mut textures = Vec::new();
            let mut commands = Vec::new();
            let center_x = ui.display_size_x() as f32 * 0.5;
            let center_y = ui.display_size_y() as f32 * 0.5;
            for (track, frame, level) in flash.sample(elapsed) {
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
            if elapsed < SCENE_REVEAL_SEC || skipped {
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
        let mouse_x = ui.mouse_pos_x();
        let mouse_y = ui.mouse_pos_y();
        let menu_ready = self.flash.is_none() || elapsed >= MENU_READY_SEC;
        let clicked = ui.mouse_clicked(0);
        let mouse_down = ui.mouse_down(0);
        let input = self.input.borrow();
        let previous = input.get_key_state(Key::Left).pressed()
            || input.get_key_state(Key::Up).pressed()
            || input.get_key_state(Key::GamePadDPadLeft).pressed()
            || input.get_key_state(Key::GamePadDPadUp).pressed();
        let next = input.get_key_state(Key::Right).pressed()
            || input.get_key_state(Key::Down).pressed()
            || input.get_key_state(Key::GamePadDPadRight).pressed()
            || input.get_key_state(Key::GamePadDPadDown).pressed();
        if menu_ready && (previous || next) {
            self.move_focus(layout, if previous { -1 } else { 1 });
            self.keyboard_focus.set(true);
        }
        let keyboard_confirm = menu_ready
            && (input.get_key_state(Key::Enter).pressed()
                || input.get_key_state(Key::Space).pressed()
                || input.get_key_state(Key::GamePadSouth).pressed());
        let mut pressed_action = self.pressed_action.get();
        let mut runtimes = self.button_runtime.borrow_mut();
        let pointer_focus = if menu_ready {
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
                flash.button_reveal(index, layout.buttons.len() == 7, elapsed)
            });
            let pressed = (hovered && mouse_down) || (focused && keyboard_confirm);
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
                ui.image_rect_tinted(
                    frame.texture_com_id,
                    x,
                    y,
                    x + rect.width * reveal_scale,
                    y + rect.height * reveal_scale,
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

            if button.enabled && hovered && clicked {
                pressed_action = Some(button.action);
            }
            if !mouse_down && pressed_action == Some(button.action) && hovered {
                self.activate_action(button.action, button.down_sound);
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
        match action {
            MenuAction::NewGame => self.new_game.set(true),
            MenuAction::Quit => self.app.request_exit(),
            MenuAction::Dlc => self.screen.set(MenuScreen::Panel(PanelKind::Dlc)),
            MenuAction::LoadGame => {
                *self.save_slots.borrow_mut() = load_save_slots();
                self.load_page.set(0);
                self.screen.set(MenuScreen::Panel(PanelKind::Load));
            }
            MenuAction::CgReplay => {
                self.cg_focus.set(1);
                self.screen.set(MenuScreen::Panel(PanelKind::CgReplay));
            }
            MenuAction::History => self.screen.set(MenuScreen::Panel(PanelKind::History)),
            MenuAction::Info => self.screen.set(MenuScreen::Panel(PanelKind::Info)),
        }
    }

    fn render_panel(
        &self,
        ui: &ComRc<IUiHost>,
        panel: &layout::MenuPanel,
        scale: f32,
        offset_x: f32,
        offset_y: f32,
    ) {
        let panel_rect = panel.rect.scaled(scale, offset_x, offset_y);
        self.draw_sprite_id(
            ui,
            panel.picture,
            panel_rect,
            panel_rect.contains(ui.mouse_pos_x(), ui.mouse_pos_y()),
        );

        let mouse_x = ui.mouse_pos_x();
        let mouse_y = ui.mouse_pos_y();
        let clicked = ui.mouse_clicked(0);
        let mouse_down = ui.mouse_down(0);
        let mut close_pressed = self.panel_close_pressed.get();
        let input = self.input.borrow();
        if panel.kind == PanelKind::CgReplay {
            let previous = input.get_key_state(Key::Left).pressed()
                || input.get_key_state(Key::Up).pressed()
                || input.get_key_state(Key::GamePadDPadLeft).pressed()
                || input.get_key_state(Key::GamePadDPadUp).pressed();
            let next = input.get_key_state(Key::Right).pressed()
                || input.get_key_state(Key::Down).pressed()
                || input.get_key_state(Key::GamePadDPadRight).pressed()
                || input.get_key_state(Key::GamePadDPadDown).pressed();
            if previous {
                self.cg_focus
                    .set(((self.cg_focus.get() - 2).rem_euclid(10)) + 1);
            } else if next {
                self.cg_focus.set((self.cg_focus.get().rem_euclid(10)) + 1);
            }
        }
        for control in &panel.controls {
            if !control.visible {
                continue;
            }
            let rect = control.rect.scaled(scale, offset_x, offset_y);
            let hovered = rect.contains(mouse_x, mouse_y);
            let focused =
                panel.kind == PanelKind::CgReplay && control.cg_movie == Some(self.cg_focus.get());
            if let Some(pictures) = control.pictures {
                let image_id = if !control.enabled {
                    pictures.disabled
                } else if hovered && mouse_down {
                    pictures.down
                } else if hovered || focused {
                    pictures.hover
                } else {
                    pictures.normal
                };
                self.draw_sprite_id(ui, image_id, rect, hovered);
            }
            if let Some(text) = &control.text {
                ui.set_cursor_pos(rect.x, rect.y);
                let raw_ui = self.ui.ui();
                let child_bg = raw_ui.push_style_color(imgui::StyleColor::ChildBg, [0.0; 4]);
                let text_color =
                    raw_ui.push_style_color(imgui::StyleColor::Text, [0.03, 0.03, 0.03, 1.0]);
                ui.multiline_text(text, rect.width, rect.height);
                text_color.pop();
                child_bg.pop();
            }
            if panel.kind == PanelKind::Load && control.name == "ButtonLoadContent" {
                self.render_load_slots(ui, rect);
            }
            if control.closes_panel && control.enabled {
                if hovered && clicked {
                    close_pressed = true;
                }
                if close_pressed && !mouse_down && hovered {
                    if control.down_sound != 0 {
                        self.audio.play_sound(control.down_sound);
                    }
                    self.screen.set(MenuScreen::Root);
                    close_pressed = false;
                }
            }
            if control.enabled {
                if let Some(movie_id) = control.cg_movie {
                    let mut video_pressed = self.pressed_cg.get();
                    if hovered && clicked {
                        video_pressed = Some(movie_id);
                    }
                    if video_pressed == Some(movie_id) && !mouse_down && hovered {
                        self.play_cg(movie_id);
                        video_pressed = None;
                    }
                    if !mouse_down {
                        video_pressed = None;
                    }
                    self.pressed_cg.set(video_pressed);
                    let confirm = input.get_key_state(Key::Enter).pressed()
                        || input.get_key_state(Key::Space).pressed()
                        || input.get_key_state(Key::GamePadSouth).pressed();
                    if focused && confirm {
                        self.play_cg(movie_id);
                    }
                }
            }
        }
        if !mouse_down {
            close_pressed = false;
        }
        self.panel_close_pressed.set(close_pressed);

        if input.get_key_state(Key::Escape).pressed() {
            self.screen.set(MenuScreen::Root);
        }
    }

    fn render_load_slots(&self, ui: &ComRc<IUiHost>, rect: Rect) {
        const PAGE_SIZE: usize = 10;
        let raw_ui = self.ui.ui();
        let button = raw_ui.push_style_color(imgui::StyleColor::Button, [0.0; 4]);
        let hover =
            raw_ui.push_style_color(imgui::StyleColor::ButtonHovered, [1.0, 1.0, 1.0, 0.12]);
        let active =
            raw_ui.push_style_color(imgui::StyleColor::ButtonActive, [1.0, 1.0, 1.0, 0.22]);
        let text = raw_ui.push_style_color(imgui::StyleColor::Text, [0.03, 0.03, 0.03, 1.0]);
        let slots = self.save_slots.borrow();
        let slot_max = self
            .load_page
            .get()
            .wrapping_add(1)
            .saturating_mul(PAGE_SIZE)
            .min(100);
        let slot_min = slot_max.saturating_sub(PAGE_SIZE);
        let row_height = rect.height / PAGE_SIZE as f32;
        for index in slot_min..slot_max {
            let slot = index as i32 + 1;
            let label = slots
                .iter()
                .find(|entry| entry.slot == slot)
                .map(|entry| format!("存档 {slot:02}  {}", entry.summary))
                .unwrap_or_else(|| format!("存档 {slot:02}  （空）"));
            ui.set_cursor_pos(
                rect.x + 10.0,
                rect.y + (index - slot_min) as f32 * row_height,
            );
            let available = slots.iter().any(|entry| entry.slot == slot);
            if ui.button_enabled(&label, rect.width - 20.0, row_height - 2.0, available) {
                self.pending_load_slot.set(Some(slot));
            }
        }
        let page_delta = ui.mouse_wheel();
        if page_delta < 0.0 && self.load_page.get() < 9 {
            self.load_page.set(self.load_page.get() + 1);
        } else if page_delta > 0.0 && self.load_page.get() > 0 {
            self.load_page.set(self.load_page.get() - 1);
        }
        text.pop();
        active.pop();
        hover.pop();
        button.pop();
    }

    fn draw_sprite_id(&self, ui: &ComRc<IUiHost>, id: u32, rect: Rect, _hovered: bool) {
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

fn load_save_slots() -> Vec<SaveSlot> {
    (1..=100)
        .filter_map(|slot| {
            let raw = std::fs::read_to_string(Pal5ScriptContext::save_slot_path(slot)).ok()?;
            let save: Pal5SaveData = serde_json::from_str(&raw).ok()?;
            Some(SaveSlot {
                slot,
                summary: format!(
                    "地图 {}  进度 {}  {} 文",
                    save.map_id,
                    save.flags.get(&5001).copied().unwrap_or(0),
                    save.money,
                ),
            })
        })
        .collect()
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
            "/Texture/{}.dds",
            frame.atlas.replace('\\', "/").trim_start_matches('/')
        );
        let texture_com_id = if let Some(texture_com_id) = uploaded.get(&atlas).copied() {
            texture_com_id
        } else {
            let raw = vfs
                .read_to_end(&atlas)
                .map_err(|error| log::warn!("PAL5 start menu: failed to read {atlas}: {error}"))
                .ok()?;
            let image = image::load_from_memory_with_format(&raw, image::ImageFormat::Dds)
                .map_err(|error| log::warn!("PAL5 start menu: failed to decode {atlas}: {error}"))
                .ok()?
                .to_rgba8();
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

fn sprite_pixels(
    vfs: &MiniFs,
    uvlist: &UvListFile,
    id: u32,
    decoded: &mut HashMap<String, image::RgbaImage>,
) -> Option<image::RgbaImage> {
    let frame = uvlist.entries.get(&id)?.frames.first()?;
    let path = format!(
        "/Texture/{}.dds",
        frame.atlas.replace('\\', "/").trim_start_matches('/')
    );
    let image = match decoded.entry(path) {
        std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
        std::collections::hash_map::Entry::Vacant(entry) => {
            let raw = vfs.read_to_end(entry.key()).ok()?;
            entry.insert(
                image::load_from_memory_with_format(&raw, image::ImageFormat::Dds)
                    .ok()?
                    .to_rgba8(),
            )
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
    layouts: [&MenuLayout; 2],
    flash: Option<&FlashTimeline>,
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
                if let (Some(source), Some(mask_pixels)) = (
                    sprite_pixels(vfs, uvlist, id, &mut decoded),
                    sprite_pixels(vfs, uvlist, mask, &mut decoded),
                ) && let Some(frames) = load_dissolve(source, mask_pixels, cache, &mut textures)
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
            for control in &panel.controls {
                if let Some(pictures) = control.pictures {
                    for id in [
                        pictures.normal,
                        pictures.hover,
                        pictures.down,
                        pictures.disabled,
                    ] {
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
        }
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
        self.audio.play_music(100);
    }

    fn update(&self, delta_sec: f32) -> Option<ComRc<IDirector>> {
        // The first update's delta includes asset loading, not visible animation time.
        if self.intro_elapsed.get().is_some() && self.scene_frame_started.replace(true) {
            if let Some(title_scene) = self.title_scene.borrow_mut().as_mut() {
                if !self.scene_pushed.get() {
                    log::debug!(
                        "PAL5 title animation clock started (frame delta: {delta_sec:.3}s)"
                    );
                    self.scene_manager.push_scene(title_scene.scene.clone());
                    self.scene_pushed.set(true);
                }
                title_scene.update(delta_sec);
            }
        }
        if let Some(slot) = self.pending_load_slot.take() {
            let transition = Pal5TransitionDirector::new(
                self.app.clone(),
                &self.asset_path,
                self.game,
                TransitionAction::LoadSlot(slot),
            );
            return Some(ComRc::<IDirector>::from_object(transition));
        }
        if !self.new_game.replace(false) {
            return None;
        }
        let transition = Pal5TransitionDirector::new(
            self.app.clone(),
            &self.asset_path,
            self.game,
            TransitionAction::NewGame(self.audio.take_music()),
        );
        Some(ComRc::<IDirector>::from_object(transition))
    }

    fn deactivate(&self) {
        self.video_player.borrow_mut().stop();
        self.audio.stop_all();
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
            if input.get_key_state(Key::Space).pressed()
                || input.get_key_state(Key::Escape).pressed()
                || input.get_key_state(Key::GamePadEast).pressed()
            {
                self.video_player.borrow_mut().stop();
            } else {
                let source_size = self.video_player.borrow().get_source_size();
                if let Some(source_size) = source_size {
                    let texture = *self.movie_texture.borrow();
                    let next = shared::utils::play_movie(
                        self.ui.ui(),
                        &mut self.video_player.borrow_mut(),
                        texture,
                        source_size,
                        false,
                    );
                    *self.movie_texture.borrow_mut() = next;
                }
                self.ui.ui().set_mouse_cursor(None);
                return;
            }
        }
        if self.movie_bgm_paused.replace(false) {
            self.audio.play_music(100);
        }
        ui.begin_window_fullscreen("##pal5_start_menu", 128);
        self.render_menu(&ui, delta_sec);
        ui.end_window_fullscreen();
        self.ui.ui().set_mouse_cursor(None);
    }
}

#[cfg(all(test, windows))]
fn verify_installed_menu_uploads(vfs: &MiniFs, factory: Rc<dyn ComponentFactory>) {
    let standard = load_layout(vfs, layout::LayoutVariant::Standard.path()).unwrap();
    let widescreen = load_layout(vfs, layout::LayoutVariant::Widescreen.path()).unwrap();
    let uvlist = UvListFile::read(&vfs.read_to_end("/Config/uvlist.tb").unwrap()).unwrap();
    let flash = FlashTimeline::load(vfs).unwrap();
    let cache = Rc::new(RefCell::new(ImguiTextureCache::new(factory)));
    let (logo, sprites, _textures, masks) =
        load_assets(vfs, &uvlist, &cache, [&standard, &widescreen], Some(&flash));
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
}

#[cfg(test)]
mod tests {
    use super::*;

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
