use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::{Rc, Weak},
};

use crosscom::ComRc;
use radiance_scripting::comdef::services::ISprite;

use super::{
    comdef::{
        IPal4ForgingMenu, IPal4GameHud, IPal4HelpWindow, IPal4ItemActions, IPal4MagicMenu,
        IPal4MenuShell, IPal4MenuState, IPal4MenuStateImpl, IPal4MissionMenu, IPal4SystemMenu,
    },
    forging_menu::Pal4ForgingMenu,
    game_hud::Pal4GameHud,
    gameplay::{EquipmentType, GameplayCatalog},
    help_window::Pal4HelpWindow,
    item_actions::Pal4ItemActions,
    magic_menu::Pal4MagicMenu,
    menu_shell::Pal4MenuShell,
    mission_menu::Pal4MissionMenu,
    random::Pal4CrtRandom,
    scene::{FieldReveal, Pal4Scene},
    session::{MinimapUpdate, Pal4Session},
    states::persistent_state::{MinimapMask, MinimapSnapshot},
    system_menu::Pal4SystemMenu,
};

pub struct Pal4MenuState {
    #[cfg(feature = "agent")]
    pub(super) ui_inspection: RefCell<Option<super::agent_ui_inspection::AgentUiInspection>>,
    session: Rc<RefCell<Pal4Session>>,
    catalog: Rc<GameplayCatalog>,
    random: Rc<Pal4CrtRandom>,
    available: Cell<bool>,
    shop_smith: bool,
    descriptions: HashMap<i32, String>,
    effects: HashMap<i32, String>,
    preview: RefCell<Option<super::menu_preview::Pal4MenuPreview>>,
    slots: RefCell<ComRc<super::comdef::IPal4SaveSlots>>,
    thumbnail_uploader: RefCell<Option<radiance_scripting::services::sprite::SpriteUploader>>,
    loader: RefCell<Option<Rc<super::asset_loader::AssetLoader>>>,
    mission_pictures:
        RefCell<HashMap<String, Option<ComRc<radiance_scripting::comdef::services::ISprite>>>>,
    minimap_actor_icon:
        RefCell<Option<Option<ComRc<radiance_scripting::comdef::services::ISprite>>>>,
    minimap_scene: RefCell<Weak<RefCell<Pal4Scene>>>,
    minimap_icon_sprites: RefCell<HashMap<&'static str, Option<ComRc<ISprite>>>>,
    minimap_crop_size: Cell<u32>,
    pub(super) leap_hud: Cell<super::leap_hud::LeapHudState>,
    scratch: RefCell<String>,
    audio_mix: std::sync::Arc<radiance::audio::AudioMix>,
    persist_audio: Cell<bool>,
    pending_leader: Cell<Option<usize>>,
}

pub(super) struct MiniMapBlock {
    layers: Vec<Option<MiniMapLayer>>,
    level: Cell<usize>,
}

impl MiniMapBlock {
    pub(super) fn load(vfs: &mini_fs::MiniFs, scene: &str, block: &str) -> Option<Self> {
        use common::store_ext::StoreExt2;

        let scene_lower = scene.to_ascii_lowercase();
        let read = |file: &str| {
            vfs.read_to_end(&format!("/gamedata/scenedata/{scene}/{block}/{file}"))
                .or_else(|_| {
                    vfs.read_to_end(&format!("/gamedata/scenedata/{scene_lower}/{block}/{file}"))
                })
        };
        let def = read("MiniMap.df").ok();
        let records = def
            .as_deref()
            .and_then(minimap_def_records)
            .map_or_else(|| vec![None], Iterator::collect);
        let layers = records
            .into_iter()
            .enumerate()
            .map(|(index, def)| {
                if index != 0 && def.is_none() {
                    return None;
                }
                let name = format!("MiniMap_{index}.png");
                let bytes = read(&name).ok()?;
                let pixels = image::load_from_memory(&bytes)
                    .map_err(|error| log::warn!("PAL4 minimap {scene}/{block}/{name}: {error}"))
                    .ok()?
                    .to_rgba8();
                Some(MiniMapLayer {
                    pixels: RefCell::new(pixels),
                    def,
                    view: RefCell::new(None),
                })
            })
            .collect::<Vec<_>>();
        layers.first()?.as_ref()?;
        Some(Self {
            layers,
            level: Cell::new(0),
        })
    }

    pub(super) fn snapshot(&self, exploring: bool) -> MinimapSnapshot {
        let masks = if exploring {
            self.layers
                .iter()
                .map(|layer| {
                    let layer = layer.as_ref().filter(|layer| layer.def.is_some())?;
                    let pixels = layer.pixels.borrow();
                    Some(MinimapMask {
                        dimensions: pixels.dimensions(),
                        centers: pixels
                            .pixels()
                            .enumerate()
                            .filter_map(|(idx, pixel)| (pixel[3] >= 254).then_some(idx))
                            .collect(),
                    })
                })
                .collect()
        } else {
            Vec::new()
        };
        MinimapSnapshot {
            level: self.level.get(),
            masks,
        }
    }

    pub(super) fn restore(&self, key: &str, snapshot: &MinimapSnapshot, exploring: bool) {
        if exploring {
            if snapshot.masks.len() != self.layers.len() {
                if !snapshot.masks.is_empty() {
                    log::warn!("PAL4 minimap {key}: saved layer count does not match");
                }
                return;
            }
            for (index, (mask, layer)) in snapshot.masks.iter().zip(&self.layers).enumerate() {
                let layer = layer.as_ref().filter(|layer| layer.def.is_some());
                let (Some(mask), Some(layer)) = (mask, layer) else {
                    if mask.is_some() != layer.is_some() {
                        log::warn!("PAL4 minimap {key}: saved layer {index} availability changed");
                    }
                    continue;
                };
                let mut pixels = layer.pixels.borrow_mut();
                let width = pixels.width() as usize;
                if mask.dimensions != pixels.dimensions()
                    || mask
                        .centers
                        .iter()
                        .any(|&center| center >= pixels.as_raw().len() / 4)
                {
                    log::warn!("PAL4 minimap {key}: invalid saved mask for layer {index}");
                    continue;
                }
                for &center in &mask.centers {
                    reveal_minimap(
                        &mut pixels,
                        ((center % width) as u32, (center / width) as u32),
                    );
                }
            }
        }
        if let Ok(level) = i32::try_from(snapshot.level) {
            self.select(level);
        } else {
            log::warn!("PAL4 minimap {key}: invalid saved layer {}", snapshot.level);
        }
    }

    fn select(&self, level: i32) {
        if let Some(index) = self.available_layer_index(level) {
            self.level.set(index);
        } else if level != -1 {
            log::warn!("PAL4 minimap layer {level} is unavailable");
        }
    }

    pub(super) fn available_layer_index(&self, level: i32) -> Option<usize> {
        let index = usize::try_from(level).ok()?;
        self.layers.get(index)?.as_ref()?;
        Some(index)
    }

    fn active_layer(&self) -> Option<&MiniMapLayer> {
        self.layers.get(self.level.get())?.as_ref()
    }
}

struct MiniMapLayer {
    pixels: RefCell<image::RgbaImage>,
    def: Option<MiniMapDef>,
    view: RefCell<Option<MiniMapView>>,
}

struct MiniMapView {
    center: Option<(u32, u32)>,
    crop_size: u32,
    exploring: bool,
    revealed_center: bool,
    sprite: ComRc<radiance_scripting::comdef::services::ISprite>,
}

const MINIMAP_VIEW: u32 = 173;
pub(super) const MINIMAP_ICON_SIZE: f32 = 16.;
const FULL_MINIMAP_VIEW: [f32; 9] = [0., 0., 1., 1., 0., 0., 1., 1., 0.];

fn reveal_minimap(pixels: &mut image::RgbaImage, (cx, cy): (u32, u32)) {
    for y in cy.saturating_sub(30)..(cy + 30).min(pixels.height()) {
        for x in cx.saturating_sub(30)..(cx + 30).min(pixels.width()) {
            let dx = x.abs_diff(cx);
            let dy = y.abs_diff(cy);
            let distance = ((dx * dx + dy * dy) as f32).sqrt();
            if distance <= 30. {
                let alpha = if distance <= 20. {
                    253
                } else {
                    ((1. - f64::from(distance - 20.) * f64::from(0.1_f32)) * 253.) as u8
                };
                let pixel = pixels.get_pixel_mut(x, y);
                pixel[3] = pixel[3].max(alpha);
            }
        }
    }
    pixels.get_pixel_mut(cx, cy)[3] = 254;
}

fn crop_minimap(
    pixels: &image::RgbaImage,
    (cx, cy): (u32, u32),
    exploring: bool,
    size: u32,
) -> Vec<u8> {
    let half = i64::from(size / 2);
    let (left, top) = (i64::from(cx) - half, i64::from(cy) - half);
    let width = i64::from(pixels.width());
    let height = i64::from(pixels.height());
    let mut crop = Vec::with_capacity(size as usize * size as usize * 4);
    for y in top..top + i64::from(size) {
        for x in left..left + i64::from(size) {
            let mut rgb = [0; 3];
            if (0..width).contains(&x) && (0..height).contains(&y) {
                let [r, g, b, alpha] = pixels.get_pixel(x as u32, y as u32).0;
                rgb = if exploring {
                    [r, g, b].map(|c| ((u16::from(c) * u16::from(alpha) + 127) / 255) as u8)
                } else {
                    [r, g, b]
                };
            }
            crop.extend_from_slice(&[rgb[0], rgb[1], rgb[2], 255]);
        }
    }
    crop
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MiniMapDef {
    pub scale: f32,
    pub max_x: f32,
    pub max_y: f32,
    pub max_z: f32,
    pub min_x: f32,
    pub min_y: f32,
    pub min_z: f32,
}

/// Parses PAL4's binary `MiniMap.df` (layer count + layer 0 scale & sup/inf bounds).
pub fn parse_minimap_df(bytes: &[u8]) -> Option<MiniMapDef> {
    minimap_def_records(bytes)?.next().flatten()
}

fn minimap_def_records(bytes: &[u8]) -> Option<impl Iterator<Item = Option<MiniMapDef>> + '_> {
    let count = u32::from_le_bytes(bytes.get(..4)?.try_into().ok()?) as usize;
    let records = bytes.get(4..)?.chunks_exact(28);
    if count == 0 || count > records.len() {
        return None;
    }
    Some(records.take(count).map(|record| {
        let scale = i32::from_le_bytes(record[..4].try_into().ok()?);
        let f = |off: usize| f32::from_le_bytes(record[off..off + 4].try_into().unwrap());
        (scale > 0).then(|| MiniMapDef {
            scale: scale as f32,
            max_x: f(4),
            max_y: f(8),
            max_z: f(12),
            min_x: f(16),
            min_y: f(20),
            min_z: f(24),
        })
    }))
}

fn minimap_texel(def: &MiniMapDef, width: u32, height: u32, x: f32, z: f32) -> Option<(u32, u32)> {
    let px = (x - def.min_x) / def.scale;
    let py = (z - def.min_z) / def.scale;
    ((0.0..width as f32).contains(&px) && (0.0..height as f32).contains(&py))
        .then(|| (px as u32, py as u32))
}

fn minimap_icon_rect(
    def: &MiniMapDef,
    center: (u32, u32),
    (x, z): (f32, f32),
    size: u32,
) -> [f32; 4] {
    let half_icon = MINIMAP_ICON_SIZE / 2.;
    let left =
        ((x - def.min_x) / def.scale).trunc() - center.0 as f32 + (size / 2) as f32 - half_icon;
    let top =
        ((z - def.min_z) / def.scale).trunc() - center.1 as f32 + (size / 2) as f32 - half_icon;
    [left, top, left + MINIMAP_ICON_SIZE, top + MINIMAP_ICON_SIZE]
}

fn authored_minimap_icon_alpha([l, t, r, b]: [f32; 4], size: u32) -> Option<u8> {
    let edge = l.min(t).min(size as f32 - r).min(size as f32 - b);
    if edge < 0. {
        return None;
    }
    Some((255. * (edge / MINIMAP_ICON_SIZE).min(1.)) as u8)
}

fn authored_minimap_hit<'a>(
    icons: &'a super::scene::AuthoredMinimapIcons,
    def: &MiniMapDef,
    center: (u32, u32),
    size: u32,
    [x, y]: [f32; 2],
) -> Option<&'a [u8]> {
    icons.iter().find_map(|(name, &(_, pos))| {
        let [l, t, r, b] = minimap_icon_rect(def, center, pos, size);
        ((l..=r).contains(&x) && (t..=b).contains(&y)).then_some(name.as_slice())
    })
}

pub(super) enum MinimapHover {
    Miss,
    Unlabeled,
    Label(String),
}

/// Native `palColorMiniMapManager` (`0x40c388`, `0x40df3b`) world-to-viewport crop:
/// returns `[dx0, dy0, dx1, dy1, u0, v0, u1, v1, has_actor]`.
pub fn compute_minimap_viewport(
    def: Option<&MiniMapDef>,
    tex_w: u32,
    tex_h: u32,
    world_x: f32,
    world_z: f32,
    view_w: f32,
    view_h: f32,
) -> [f32; 9] {
    if tex_w == 0 || tex_h == 0 || view_w <= 0.0 || view_h <= 0.0 {
        return [0.0, 0.0, 1.0, 1.0, 0.0, 0.0, 1.0, 1.0, 0.0];
    }
    let Some((px, py)) = def.and_then(|def| minimap_texel(def, tex_w, tex_h, world_x, world_z))
    else {
        return [0.0, 0.0, 1.0, 1.0, 0.0, 0.0, 1.0, 1.0, 0.0];
    };
    let w = tex_w as f32;
    let h = tex_h as f32;
    let vx0 = px as f32 - view_w * 0.5;
    let vy0 = py as f32 - view_h * 0.5;
    let sx0 = vx0.clamp(0.0, w);
    let sy0 = vy0.clamp(0.0, h);
    let sx1 = (vx0 + view_w).clamp(0.0, w);
    let sy1 = (vy0 + view_h).clamp(0.0, h);
    [
        (sx0 - vx0) / view_w,
        (sy0 - vy0) / view_h,
        (sx1 - vx0) / view_w,
        (sy1 - vy0) / view_h,
        sx0 / w,
        sy0 / h,
        sx1 / w,
        sy1 / h,
        1.0,
    ]
}

ComObject_Pal4MenuState!(super::Pal4MenuState);

fn member_stat_name(field: i32) -> Option<&'static str> {
    match field {
        5..=9 => Some(
            [
                "CA_PHYSICAL",
                "CA_TOUGHNESS",
                "CA_SPEED",
                "CA_LUCKY",
                "CA_WILL",
            ][(field - 5) as usize],
        ),
        11..=15 => Some(
            [
                "EFE_WATER",
                "EFE_FIRE",
                "EFE_THUNDER",
                "EFE_AIR",
                "EFE_EARTH",
            ][(field - 11) as usize],
        ),
        _ => None,
    }
}

impl Pal4MenuState {
    pub(super) fn mission_menu_rows(&self, story: bool) -> Vec<(u64, &str)> {
        let session = self.session.borrow();
        let globals = session.state().script_globals();
        if story {
            self.catalog
                .unlocked_stories(globals)
                .into_iter()
                .map(|entry| ((1 << 63) | entry.id as u32 as u64, entry.name.as_str()))
                .collect()
        } else {
            self.catalog
                .active_missions(globals)
                .into_iter()
                .map(|entry| {
                    (
                        (entry.trunk as u64) << 32 | entry.quest_id as u32 as u64,
                        entry.name.as_str(),
                    )
                })
                .collect()
        }
    }

    pub(super) fn equipped_handles(&self, role: i32) -> [Option<u64>; 6] {
        self.session
            .borrow()
            .state()
            .player(role as usize)
            .map_or([None; 6], |player| player.equipment_instances)
    }

    pub fn create(session: Rc<RefCell<Pal4Session>>) -> ComRc<IPal4MenuState> {
        Self::create_internal(
            session,
            Rc::new(Pal4CrtRandom::new()),
            std::sync::Arc::new(radiance::audio::AudioMix::default()),
            false,
            false,
        )
    }

    fn create_internal(
        session: Rc<RefCell<Pal4Session>>,
        random: Rc<Pal4CrtRandom>,
        audio_mix: std::sync::Arc<radiance::audio::AudioMix>,
        persist_audio: bool,
        shop_smith: bool,
    ) -> ComRc<IPal4MenuState> {
        let catalog = session.borrow().catalog();
        let descriptions = catalog
            .properties
            .iter()
            .map(|(&id, item)| (id, clean_description(&item.description)))
            .chain(
                catalog
                    .equipment
                    .iter()
                    .map(|(&id, item)| (id, clean_description(&item.description))),
            )
            .collect();
        let effects = catalog
            .properties
            .iter()
            .map(|(&id, item)| (id, clean_description(&item.detail)))
            .chain(
                catalog
                    .equipment
                    .iter()
                    .map(|(&id, item)| (id, catalog.format_equipment_effect(item))),
            )
            .collect();
        ComRc::from_object(Self {
            #[cfg(feature = "agent")]
            ui_inspection: RefCell::new(None),
            session,
            catalog,
            random,
            descriptions,
            effects,
            preview: RefCell::new(None),
            available: Cell::new(false),
            shop_smith,
            slots: RefCell::new(super::save_slots::Pal4SaveSlots::empty()),
            thumbnail_uploader: RefCell::new(None),
            loader: RefCell::new(None),
            mission_pictures: RefCell::new(HashMap::new()),
            minimap_actor_icon: RefCell::new(None),
            minimap_scene: RefCell::new(Weak::new()),
            minimap_icon_sprites: RefCell::new(HashMap::new()),
            minimap_crop_size: Cell::new(MINIMAP_VIEW),
            leap_hud: Cell::default(),
            scratch: RefCell::new(String::new()),
            audio_mix,
            persist_audio: Cell::new(persist_audio),
            pending_leader: Cell::new(None),
        })
    }

    pub(crate) fn create_with_audio(
        session: Rc<RefCell<Pal4Session>>,
        random: Rc<Pal4CrtRandom>,
        audio_mix: std::sync::Arc<radiance::audio::AudioMix>,
    ) -> ComRc<IPal4MenuState> {
        Self::create_internal(session, random, audio_mix, true, false)
    }

    pub(super) fn create_for_shop_smith(
        session: Rc<RefCell<Pal4Session>>,
        random: Rc<Pal4CrtRandom>,
        audio_mix: std::sync::Arc<radiance::audio::AudioMix>,
    ) -> ComRc<IPal4MenuState> {
        Self::create_internal(session, random, audio_mix, false, true)
    }

    pub fn set_available(&self, available: bool) {
        self.available.set(available);
    }

    #[cfg(test)]
    pub(super) fn install_test_save_slots(&self, slots: ComRc<super::comdef::IPal4SaveSlots>) {
        *self.slots.borrow_mut() = slots;
    }

    pub(super) fn ui_timer_displayed(&self) -> Option<i32> {
        self.session.borrow().ui_timer_displayed()
    }

    pub(super) fn minimap_surface_visible(&self, user_visible: bool) -> bool {
        self.session.borrow().minimap_surface_visible(user_visible)
    }

    pub fn set_leader_world_pos(&self, x: f32, z: f32) {
        let requests = self.session.borrow().take_minimap_updates();
        let uploader = self.thumbnail_uploader.borrow();
        let Some(uploader) = uploader.as_ref() else {
            return;
        };
        let exploring = self.session.borrow().minimap_exploring();
        if let Some(block) = self.load_minimap_block() {
            Self::update_minimap_block(
                &block,
                requests,
                x,
                z,
                exploring,
                self.minimap_crop_size.get(),
                uploader,
            );
        }
    }

    fn update_minimap_block(
        block: &MiniMapBlock,
        updates: Vec<MinimapUpdate>,
        x: f32,
        z: f32,
        exploring: bool,
        crop_size: u32,
        uploader: &radiance_scripting::services::sprite::SpriteUploader,
    ) {
        for update in updates {
            let (x, z, exploring) = match update {
                MinimapUpdate::SelectLevel {
                    level,
                    x,
                    z,
                    exploring,
                } => {
                    block.select(level);
                    (x, z, exploring)
                }
                MinimapUpdate::MechanismPosition { x, z, exploring } => (x, z, exploring),
            };
            if let Some(layer) = block.active_layer() {
                Self::update_minimap_layer(layer, x, z, exploring, crop_size, uploader);
            }
        }
        if let Some(layer) = block.active_layer() {
            Self::update_minimap_layer(layer, x, z, exploring, crop_size, uploader);
        }
    }

    fn update_minimap_layer(
        asset: &MiniMapLayer,
        x: f32,
        z: f32,
        exploring: bool,
        crop_size: u32,
        uploader: &radiance_scripting::services::sprite::SpriteUploader,
    ) {
        let exploring = asset.def.is_some() && exploring;
        let mut pixels = asset.pixels.borrow_mut();
        let mut view = asset.view.borrow_mut();
        let valid_center = asset
            .def
            .and_then(|def| minimap_texel(&def, pixels.width(), pixels.height(), x, z));
        let center = valid_center.or_else(|| view.as_ref().and_then(|view| view.center));
        if asset.def.is_some() && center.is_none() {
            return;
        }
        let revealed_center = view
            .as_ref()
            .is_some_and(|view| view.center == center && view.revealed_center);
        let reveal = exploring && valid_center.is_some() && !revealed_center;
        if !reveal
            && view.as_ref().is_some_and(|view| {
                view.center == center
                    && view.exploring == exploring
                    && (center.is_none() || view.crop_size == crop_size)
            })
        {
            return;
        }
        let (rgba, width, height) = if let Some(center) = center {
            if reveal {
                reveal_minimap(&mut pixels, center);
            }
            (
                crop_minimap(&pixels, center, exploring, crop_size),
                crop_size,
                crop_size,
            )
        } else {
            let mut rgba = pixels.clone();
            if rgba.pixels().all(|pixel| pixel[3] == 0) {
                for pixel in rgba.pixels_mut() {
                    if pixel.0[..3].iter().any(|&channel| channel > 4) {
                        pixel[3] = 200;
                    }
                }
            }
            (rgba.into_raw(), pixels.width(), pixels.height())
        };
        if let Some(sprite) = uploader.upload(rgba, width, height) {
            *view = Some(MiniMapView {
                center,
                crop_size,
                exploring,
                revealed_center: revealed_center || reveal,
                sprite,
            });
        }
    }

    pub(super) fn prepare_minimap_crop(&self, size: u32) {
        if size == 0 {
            return;
        }
        self.minimap_crop_size.set(size);
        let uploader = self.thumbnail_uploader.borrow();
        let Some((uploader, block)) = uploader.as_ref().zip(self.load_minimap_block()) else {
            return;
        };
        let Some(layer) = block.active_layer() else {
            return;
        };
        let mode = layer.view.borrow().as_ref().and_then(|view| {
            (view.center.is_some() && view.crop_size != size).then_some(view.exploring)
        });
        if let Some(exploring) = mode {
            Self::update_minimap_layer(layer, f32::NAN, f32::NAN, exploring, size, uploader);
        }
    }

    fn load_minimap_block(&self) -> Option<Rc<MiniMapBlock>> {
        let loader = self.loader.borrow();
        self.session.borrow().minimap_block(loader.as_ref()?.vfs())
    }

    pub(crate) fn set_preview(&self, preview: super::menu_preview::Pal4MenuPreview) {
        *self.preview.borrow_mut() = Some(preview);
    }

    pub(crate) fn set_thumbnail_uploader(
        &self,
        uploader: radiance_scripting::services::sprite::SpriteUploader,
    ) {
        *self.thumbnail_uploader.borrow_mut() = Some(uploader);
    }

    pub(crate) fn set_loader(&self, loader: Rc<super::asset_loader::AssetLoader>) {
        *self.loader.borrow_mut() = Some(loader);
    }

    pub(crate) fn take_pending_leader(&self) -> Option<usize> {
        self.pending_leader.take()
    }

    pub(super) fn request_field_skill(&self) {
        self.session.borrow().request_field_skill();
    }

    pub(super) fn attach_portrait_field_actions(&self, actions: Weak<Cell<bool>>) {
        self.session
            .borrow_mut()
            .attach_portrait_field_actions(actions);
    }

    pub(super) fn request_field_signpost(&self) {
        self.session.borrow().request_field_signpost();
    }

    pub(super) fn bind_minimap_scene(&self, scene: Weak<RefCell<Pal4Scene>>) {
        *self.minimap_scene.borrow_mut() = scene;
    }

    pub(super) fn field_reveal_minimap_icons(
        &self,
        reveal: FieldReveal,
    ) -> Option<(ComRc<ISprite>, Vec<[f32; 4]>)> {
        let scene = self.minimap_scene.borrow().upgrade()?;
        let scene = scene.borrow();
        let mut icons = scene.field_minimap_icons(reveal.group()).peekable();
        icons.peek()?;
        let block = self.load_minimap_block()?;
        let layer = block.active_layer()?;
        let def = layer.def?;
        let view = layer.view.borrow();
        let center = view.as_ref()?.center?;
        let size = view.as_ref()?.crop_size;
        let rects = icons
            .map(|pos| minimap_icon_rect(&def, center, pos, size))
            .filter(|[l, t, r, b]| *l < size as f32 && *t < size as f32 && *r > 0. && *b > 0.)
            .collect::<Vec<_>>();
        if rects.is_empty() {
            return None;
        }
        let name = match reveal {
            FieldReveal::Ore => "Ore.png",
            FieldReveal::Treasure => "Treasure.png",
        };
        Some((self.minimap_icon_sprite(name)?, rects))
    }

    pub(super) fn authored_minimap_icon_draws(&self) -> Vec<(ComRc<ISprite>, [f32; 4], u8)> {
        let Some(scene) = self.minimap_scene.borrow().upgrade() else {
            return Vec::new();
        };
        let Some(block) = self.load_minimap_block() else {
            return Vec::new();
        };
        let Some(layer) = block.active_layer() else {
            return Vec::new();
        };
        let view = layer.view.borrow();
        let Some((def, center, size)) = view
            .as_ref()
            .and_then(|view| Some((layer.def?, view.center?, view.crop_size)))
        else {
            return Vec::new();
        };
        scene
            .borrow()
            .authored_minimap_icons()
            .values()
            .filter_map(|&(name, pos)| {
                let rect = minimap_icon_rect(&def, center, pos, size);
                let alpha = authored_minimap_icon_alpha(rect, size)?;
                if alpha == 0 {
                    return None;
                }
                Some((self.minimap_icon_sprite(name)?, rect, alpha))
            })
            .collect()
    }

    pub(super) fn minimap_hover(&self, point: [f32; 2]) -> MinimapHover {
        let hit = || {
            let scene = self.minimap_scene.borrow().upgrade()?;
            let block = self.load_minimap_block()?;
            let layer = block.active_layer()?;
            let view = layer.view.borrow();
            let view = view.as_ref()?;
            let scene = scene.borrow();
            let icons = scene.authored_minimap_icons();
            let key =
                authored_minimap_hit(&icons, &layer.def?, view.center?, view.crop_size, point)?;
            Some(scene.authored_minimap_hint_id(key))
        };
        let Some(id) = hit() else {
            return MinimapHover::Miss;
        };
        let catalog = self.session.borrow().catalog();
        id.and_then(|id| catalog.help_categories.iter().find(|row| row.id == id))
            .map_or(MinimapHover::Unlabeled, |row| {
                MinimapHover::Label(row.name.clone())
            })
    }

    fn minimap_icon_sprite(&self, name: &'static str) -> Option<ComRc<ISprite>> {
        let mut cached = self.minimap_icon_sprites.borrow_mut();
        if let Some(sprite) = cached.get(name) {
            sprite.clone()
        } else {
            let loader = self.loader.borrow();
            let uploader = self.thumbnail_uploader.borrow();
            let (loader, uploader) = (loader.as_ref()?, uploader.as_ref()?);
            let sprite = (|| -> anyhow::Result<_> {
                use common::store_ext::StoreExt2;
                let vfs = loader.vfs();
                let bytes = vfs
                    .read_to_end(&format!("/gamedata/ui/minimapIcon/{name}"))
                    .or_else(|_| vfs.read_to_end(&format!("/gamedata/ui/minimapicon/{name}")))?;
                let image = image::load_from_memory(&bytes)?.to_rgba8();
                let (width, height) = image.dimensions();
                uploader
                    .upload(image.into_raw(), width, height)
                    .ok_or_else(|| anyhow::anyhow!("sprite upload failed"))
            })()
            .map_err(|err| log::warn!("PAL4 minimap {name}: {err:#}"))
            .ok();
            cached.insert(name, sprite.clone());
            sprite
        }
    }

    pub(super) fn update_preview(&self, source: Option<super::menu_preview::PreviewSource>) {
        if let Some(preview) = self.preview.borrow_mut().as_mut() {
            preview.update(source);
        }
    }

    pub(super) fn request_preview(
        &self,
        source: super::menu_preview::PreviewSource,
        id: i32,
        width: f32,
        height: f32,
        yaw: f32,
    ) -> i32 {
        self.preview
            .borrow_mut()
            .as_mut()
            .map_or(0, |preview| preview.request(source, id, width, height, yaw))
    }

    fn action_allowed(&self, tab: i32) -> bool {
        let session = self.session.borrow();
        session.menu_tab() == Some(tab)
            && (session.open_menu_grant_allows(tab) || (tab == 6 && session.field_save_active()))
            && (self.available.get() || session.menu_forced())
    }

    fn smith_action_allowed(&self) -> bool {
        self.shop_smith || self.action_allowed(4)
    }

    fn inventory_ids(&self, tab: i32, category: i32) -> Vec<i32> {
        let session = self.session.borrow();
        if category == -1 {
            return session
                .state()
                .recent_inventory_ids(tab == 2)
                .into_iter()
                .filter(|id| {
                    if tab == 1 {
                        self.catalog.properties.contains_key(id)
                    } else {
                        tab == 2 && self.catalog.equipment.contains_key(id)
                    }
                })
                .collect();
        }
        let mut ids: Vec<_> = if tab == 1 {
            session.state().property_inventory_ids().collect()
        } else {
            session.state().equipment_inventory_ids()
        };
        ids.retain(|id| {
            let kind = if tab == 1 {
                self.catalog.properties.get(id).map(|item| item.category)
            } else if tab == 2 {
                self.catalog.equipment.get(id).map(|item| match item.kind {
                    EquipmentType::Sword | EquipmentType::DualSwords | EquipmentType::Zither => 0,
                    EquipmentType::Head => 1,
                    EquipmentType::Body => 2,
                    EquipmentType::Feet => 3,
                    EquipmentType::Accessory => 4,
                })
            } else {
                None
            };
            kind == Some(category)
        });
        if tab == 1 {
            let cached = session.state().cached_property(category);
            if let Some(index) = ids.iter().position(|&id| id == cached) {
                ids[..=index].rotate_right(1);
            }
        }
        ids
    }
}

impl IPal4MenuStateImpl for Pal4MenuState {
    fn refresh_slots(&self) {
        let session = self.session.borrow();
        *self.slots.borrow_mut() = super::save_slots::Pal4SaveSlots::snapshot(
            session.app_name(),
            Some(&self.catalog),
            self.thumbnail_uploader.borrow().as_ref(),
            session.save_browser.clone(),
        );
    }

    fn save_slots(&self) -> ComRc<super::comdef::IPal4SaveSlots> {
        self.slots.borrow().clone()
    }

    fn slot_state(&self, slot: i32) -> i32 {
        self.slots.borrow().status(slot)
    }

    fn slot_summary(&self, slot: i32) -> &str {
        *self.scratch.borrow_mut() = self.slots.borrow().summary(slot).to_owned();
        // The COM adapter copies this string before the next accessor call.
        unsafe { (*self.scratch.as_ptr()).as_str() }
    }

    fn system_action(&self, action: i32, slot: i32) -> bool {
        use super::{session::SystemAction, states::persistent_state::Pal4PersistentState};
        if !self.available.get() || !self.action_allowed(6) {
            return false;
        }
        let valid_slot = (1..=Pal4PersistentState::SLOT_COUNT).contains(&slot);
        let action = match action {
            0 if valid_slot => SystemAction::Save(slot),
            1 if valid_slot && self.slot_state(slot) == 1 => SystemAction::Load(slot),
            2 => SystemAction::Title,
            3 => SystemAction::Exit,
            _ => return false,
        };
        self.session.borrow().request_system_action(action)
    }

    fn system_busy(&self) -> bool {
        self.session.borrow().system_busy()
    }

    fn system_message(&self) -> &str {
        *self.scratch.borrow_mut() = self.session.borrow().system_message().to_owned();
        unsafe { (*self.scratch.as_ptr()).as_str() }
    }

    fn audio_volume(&self, music: bool) -> f32 {
        if music {
            self.audio_mix.music()
        } else {
            self.audio_mix.sound()
        }
    }

    fn set_audio_volume(&self, music: bool, volume: f32) -> bool {
        if !self.action_allowed(6) || self.session.borrow().standalone_save_active() {
            return false;
        }
        if music {
            self.audio_mix.set_music(volume)
        } else {
            self.audio_mix.set_sound(volume)
        }
    }

    fn save_audio_settings(&self) -> bool {
        if !self.persist_audio.get()
            || !self.action_allowed(6)
            || self.session.borrow().standalone_save_active()
        {
            return false;
        }
        let mut config = crate::config::YaobowConfig::load();
        config.audio.music_volume = self.audio_mix.music();
        config.audio.sound_volume = self.audio_mix.sound();
        match config.save() {
            Ok(()) => true,
            Err(error) => {
                log::error!("Cannot save PAL4 audio settings: {error}");
                false
            }
        }
    }

    fn portable_save_active(&self) -> bool {
        self.session.borrow().portable_save_active()
    }

    fn field_save_active(&self) -> bool {
        self.session.borrow().field_save_active()
    }

    fn magic_elements_granted(&self) -> bool {
        self.session.borrow().state().magic_elements_granted()
    }

    fn magic_learn_granted(&self) -> bool {
        self.session.borrow().state().magic_learn_granted()
    }

    fn magic_count(&self, element: i32) -> i32 {
        let Ok(element) = usize::try_from(element) else {
            return 0;
        };
        self.catalog.player_magics_for_element(element).len() as i32
    }

    fn magic_id(&self, element: i32, index: i32) -> i32 {
        let (Ok(element), Ok(index)) = (usize::try_from(element), usize::try_from(index)) else {
            return 0;
        };
        self.catalog
            .player_magics_for_element(element)
            .get(index)
            .map_or(0, |magic| magic.id)
    }

    fn magic_name(&self, id: i32) -> &str {
        self.catalog
            .magics
            .get(&id)
            .map_or("", |magic| magic.name.as_str())
    }

    fn magic_description(&self, id: i32) -> &str {
        self.catalog
            .magics
            .get(&id)
            .map_or("", |magic| magic.description.as_str())
    }

    fn magic_effect(&self, id: i32) -> &str {
        self.catalog
            .magics
            .get(&id)
            .map_or("", |magic| magic.prop.as_str())
    }

    fn magic_need_point(&self, id: i32) -> i32 {
        self.catalog
            .magics
            .get(&id)
            .map_or(0, |magic| magic.need_point)
    }

    fn magic_need_total_point(&self, id: i32) -> i32 {
        self.catalog
            .magics
            .get(&id)
            .map_or(0, |magic| magic.need_total_used_point)
    }

    fn magic_total_points(&self, role: i32) -> i32 {
        let Ok(role) = usize::try_from(role) else {
            return 0;
        };
        self.session.borrow().state().magic_total_points(role)
    }

    fn magic_element_used_points(&self, role: i32, element: i32) -> i32 {
        let (Ok(role), Ok(element)) = (usize::try_from(role), usize::try_from(element)) else {
            return 0;
        };
        self.session
            .borrow()
            .state()
            .magic_element_used_points(role, element)
    }

    fn magic_remaining_points(&self, role: i32) -> i32 {
        let Ok(role) = usize::try_from(role) else {
            return 0;
        };
        self.session.borrow().state().magic_remaining_points(role)
    }

    fn magic_learned(&self, role: i32, id: i32) -> bool {
        let Ok(role) = usize::try_from(role) else {
            return false;
        };
        self.session.borrow().state().magic_is_learned(role, id)
    }

    fn can_learn_magic(&self, role: i32, id: i32) -> bool {
        let Ok(role) = usize::try_from(role) else {
            return false;
        };
        if !self.action_allowed(3) {
            return false;
        }
        let session = self.session.borrow();
        session.state().magic_elements_granted()
            && session.state().can_learn_magic(role, id, &self.catalog)
    }

    fn learn_magic(&self, role: i32, id: i32) -> bool {
        let Ok(role) = usize::try_from(role) else {
            return false;
        };
        if !self.action_allowed(3) {
            return false;
        }
        let mut session = self.session.borrow_mut();
        if !session.state().magic_elements_granted() {
            return false;
        }
        session.state_mut().learn_magic(role, id, &self.catalog)
    }

    fn stunt_count(&self, role: i32) -> i32 {
        let Ok(role) = usize::try_from(role) else {
            return 0;
        };
        self.session
            .borrow()
            .state()
            .role_stunts(role, &self.catalog)
            .len() as i32
    }

    fn stunt_id(&self, role: i32, index: i32) -> i32 {
        let (Ok(role), Ok(index)) = (usize::try_from(role), usize::try_from(index)) else {
            return 0;
        };
        self.session
            .borrow()
            .state()
            .role_stunts(role, &self.catalog)
            .get(index)
            .copied()
            .unwrap_or(0)
    }

    fn stunt_name(&self, id: i32) -> &str {
        self.catalog
            .stunts
            .get(&id)
            .map_or("", |stunt| stunt.name.as_str())
    }

    fn stunt_description(&self, id: i32) -> &str {
        self.catalog
            .stunts
            .get(&id)
            .map_or("", |stunt| stunt.description.as_str())
    }

    fn stunt_effect(&self, id: i32) -> &str {
        self.catalog
            .stunts
            .get(&id)
            .map_or("", |stunt| stunt.prop.as_str())
    }

    fn mission_count(&self) -> i32 {
        let session = self.session.borrow();
        self.catalog
            .active_missions(session.state().script_globals())
            .len() as i32
    }

    fn mission_name(&self, index: i32) -> &str {
        let Ok(index) = usize::try_from(index) else {
            return "";
        };
        let session = self.session.borrow();
        self.catalog
            .active_missions(session.state().script_globals())
            .get(index)
            .map_or("", |mission| mission.name.as_str())
    }

    fn mission_description(&self, index: i32) -> &str {
        let Ok(index) = usize::try_from(index) else {
            return "";
        };
        let session = self.session.borrow();
        self.catalog
            .active_missions(session.state().script_globals())
            .get(index)
            .map_or("", |mission| mission.description.as_str())
    }

    fn mission_picture(
        &self,
        index: i32,
    ) -> Option<ComRc<radiance_scripting::comdef::services::ISprite>> {
        use common::store_ext::StoreExt2;
        let index = usize::try_from(index).ok()?;
        let picture = {
            let session = self.session.borrow();
            self.catalog
                .active_missions(session.state().script_globals())
                .get(index)
                .map(|mission| mission.picture.clone())
                .unwrap_or_default()
        };
        if picture.is_empty() {
            return None;
        }
        if self.loader.borrow().is_none() || self.thumbnail_uploader.borrow().is_none() {
            return None;
        }
        if let Some(cached) = self.mission_pictures.borrow().get(&picture) {
            return cached.clone();
        }
        let sprite = (|| {
            let loader = self.loader.borrow();
            let loader = loader.as_ref()?;
            let uploader = self.thumbnail_uploader.borrow();
            let uploader = uploader.as_ref()?;
            let bytes = loader
                .vfs()
                .read_to_end(&format!("/gamedata/ui/quest/{picture}.png"))
                .ok()?;
            let rgba = image::load_from_memory(&bytes).ok()?.to_rgba8();
            let (width, height) = rgba.dimensions();
            uploader.upload(rgba.into_raw(), width, height)
        })();
        self.mission_pictures
            .borrow_mut()
            .insert(picture, sprite.clone());
        sprite
    }

    fn story_count(&self) -> i32 {
        let session = self.session.borrow();
        self.catalog
            .unlocked_stories(session.state().script_globals())
            .len() as i32
    }

    fn story_name(&self, index: i32) -> &str {
        let Ok(index) = usize::try_from(index) else {
            return "";
        };
        let session = self.session.borrow();
        self.catalog
            .unlocked_stories(session.state().script_globals())
            .get(index)
            .map_or("", |story| story.name.as_str())
    }

    fn story_memo(&self, index: i32) -> &str {
        let Ok(index) = usize::try_from(index) else {
            return "";
        };
        let session = self.session.borrow();
        self.catalog
            .unlocked_stories(session.state().script_globals())
            .get(index)
            .map_or("", |story| story.memo.as_str())
    }

    fn smith_mode_granted(&self, mode: i32) -> bool {
        let Ok(mode) = usize::try_from(mode) else {
            return false;
        };
        self.session.borrow().state().smith_mode_granted(mode)
    }

    fn prescription_count(&self, mode: i32) -> i32 {
        self.session
            .borrow()
            .state()
            .unlocked_prescriptions_for_mode(mode, &self.catalog)
            .len() as i32
    }

    fn prescription_id(&self, mode: i32, index: i32) -> i32 {
        let Ok(index) = usize::try_from(index) else {
            return 0;
        };
        self.session
            .borrow()
            .state()
            .unlocked_prescriptions_for_mode(mode, &self.catalog)
            .get(index)
            .copied()
            .unwrap_or(0)
    }

    fn prescription_name(&self, id: i32) -> &str {
        self.catalog
            .prescriptions
            .get(&id)
            .map_or("", |recipe| recipe.name.as_str())
    }

    fn prescription_description(&self, id: i32) -> &str {
        self.catalog
            .prescriptions
            .get(&id)
            .map_or("", |recipe| recipe.description.as_str())
    }

    fn prescription_effect(&self, id: i32) -> &str {
        self.catalog
            .prescriptions
            .get(&id)
            .map_or("", |recipe| recipe.property.as_str())
    }

    fn prescription_price(&self, id: i32) -> i32 {
        self.catalog
            .prescriptions
            .get(&id)
            .map_or(0, |recipe| if recipe.kind == 1 { 0 } else { recipe.price })
    }

    fn prescription_product(&self, id: i32) -> i32 {
        self.catalog
            .prescriptions
            .get(&id)
            .map_or(0, |recipe| recipe.product_id)
    }

    fn prescription_need_potential(&self, id: i32) -> i32 {
        self.catalog
            .prescriptions
            .get(&id)
            .map_or(0, |recipe| recipe.need_potential)
    }

    fn equipment_kind(&self, id: i32) -> i32 {
        self.catalog
            .equipment
            .get(&id)
            .map_or(-1, |equip| match equip.kind {
                EquipmentType::Sword => 0,
                EquipmentType::DualSwords => 1,
                EquipmentType::Zither => 2,
                EquipmentType::Head => 3,
                EquipmentType::Body => 4,
                EquipmentType::Feet => 5,
                EquipmentType::Accessory => 6,
            })
    }

    fn can_forge(&self, id: i32) -> bool {
        if !self.smith_action_allowed() {
            return false;
        }
        self.session
            .borrow()
            .state()
            .can_forge_founding(id, &self.catalog)
    }

    fn forge(&self, id: i32) -> bool {
        if !self.smith_action_allowed() {
            return false;
        }
        self.session
            .borrow_mut()
            .state_mut()
            .forge_founding(id, &self.catalog)
    }

    fn equipped_potential_remaining(&self, role: i32, slot: i32) -> i32 {
        let (Ok(role), Ok(slot)) = (usize::try_from(role), usize::try_from(slot)) else {
            return 0;
        };
        self.session
            .borrow()
            .state()
            .equipped_potential_remaining(role, slot, &self.catalog)
    }

    fn equipped_forged_count(&self, role: i32, slot: i32) -> i32 {
        let (Ok(role), Ok(slot)) = (usize::try_from(role), usize::try_from(slot)) else {
            return 0;
        };
        self.session
            .borrow()
            .state()
            .equipped_forged_count(role, slot)
    }

    fn can_apply_smith(&self, role: i32, slot: i32, prescription_id: i32) -> bool {
        let (Ok(role), Ok(slot)) = (usize::try_from(role), usize::try_from(slot)) else {
            return false;
        };
        if !self.smith_action_allowed() {
            return false;
        }
        self.session.borrow().state().can_apply_smith_to_equipped(
            role,
            slot,
            prescription_id,
            &self.catalog,
        )
    }

    fn apply_smith(&self, role: i32, slot: i32, prescription_id: i32) -> bool {
        let (Ok(role), Ok(slot)) = (usize::try_from(role), usize::try_from(slot)) else {
            return false;
        };
        if !self.smith_action_allowed() {
            return false;
        }
        self.session
            .borrow_mut()
            .state_mut()
            .apply_smith_to_equipped(role, slot, prescription_id, &self.catalog, &self.random)
    }

    fn set_help_open(&self, open: bool) {
        if open && let Some(loader) = self.loader.borrow().as_ref() {
            loader.open_help();
        }
        self.session.borrow().set_help_open(open);
    }

    fn help_category_count(&self) -> i32 {
        let session = self.session.borrow();
        self.catalog
            .visible_help_categories(session.state().script_globals())
            .len() as i32
    }

    fn help_category_id(&self, index: i32) -> i32 {
        let Ok(index) = usize::try_from(index) else {
            return -1;
        };
        let session = self.session.borrow();
        self.catalog
            .visible_help_categories(session.state().script_globals())
            .get(index)
            .map_or(-1, |cat| cat.id)
    }

    fn help_category_name(&self, index: i32) -> &str {
        let Ok(index) = usize::try_from(index) else {
            return "";
        };
        let session = self.session.borrow();
        self.catalog
            .visible_help_categories(session.state().script_globals())
            .get(index)
            .map_or("", |cat| cat.name.as_str())
    }

    fn help_category_unread(&self, index: i32) -> bool {
        let Ok(index) = usize::try_from(index) else {
            return false;
        };
        let session = self.session.borrow();
        let globals = session.state().script_globals();
        let Some(cat) = self
            .catalog
            .visible_help_categories(globals)
            .get(index)
            .copied()
        else {
            return false;
        };
        self.catalog
            .visible_help_tips(cat.id, globals)
            .into_iter()
            .any(|tip| !session.state().is_help_tip_read(tip.id))
    }

    fn help_tip_count(&self, category: i32) -> i32 {
        let session = self.session.borrow();
        self.catalog
            .visible_help_tips(category, session.state().script_globals())
            .len() as i32
    }

    fn help_tip_id(&self, category: i32, index: i32) -> i32 {
        let Ok(index) = usize::try_from(index) else {
            return -1;
        };
        let session = self.session.borrow();
        self.catalog
            .visible_help_tips(category, session.state().script_globals())
            .get(index)
            .map_or(-1, |tip| tip.id)
    }

    fn help_tip_title(&self, category: i32, index: i32) -> &str {
        let Ok(index) = usize::try_from(index) else {
            return "";
        };
        let session = self.session.borrow();
        self.catalog
            .visible_help_tips(category, session.state().script_globals())
            .get(index)
            .map_or("", |tip| tip.title.as_str())
    }

    fn help_tip_body(&self, category: i32, index: i32) -> &str {
        let Ok(index) = usize::try_from(index) else {
            return "";
        };
        let session = self.session.borrow();
        self.catalog
            .visible_help_tips(category, session.state().script_globals())
            .get(index)
            .map_or("", |tip| tip.body.as_str())
    }

    fn help_tip_unread(&self, category: i32, index: i32) -> bool {
        let Ok(index) = usize::try_from(index) else {
            return false;
        };
        let session = self.session.borrow();
        let globals = session.state().script_globals();
        self.catalog
            .visible_help_tips(category, globals)
            .get(index)
            .is_some_and(|tip| !session.state().is_help_tip_read(tip.id))
    }

    fn mark_help_tip_read(&self, id: i32) {
        self.session.borrow_mut().state_mut().mark_help_tip_read(id);
    }
    fn create_help_window(
        &self,
        input: ComRc<radiance_scripting::comdef::services::IInputService>,
    ) -> ComRc<IPal4HelpWindow> {
        Pal4HelpWindow::create(ComRc::from_self(self), input)
    }

    fn create_mission_menu(
        &self,
        input: ComRc<radiance_scripting::comdef::services::IInputService>,
    ) -> ComRc<IPal4MissionMenu> {
        Pal4MissionMenu::create(ComRc::from_self(self), input)
    }

    fn create_magic_menu(
        &self,
        input: ComRc<radiance_scripting::comdef::services::IInputService>,
    ) -> ComRc<IPal4MagicMenu> {
        Pal4MagicMenu::create(ComRc::from_self(self), input)
    }

    fn create_system_menu(
        &self,
        input: ComRc<radiance_scripting::comdef::services::IInputService>,
    ) -> ComRc<IPal4SystemMenu> {
        Pal4SystemMenu::create(ComRc::from_self(self), input)
    }

    fn create_item_actions(
        &self,
        input: ComRc<radiance_scripting::comdef::services::IInputService>,
    ) -> ComRc<IPal4ItemActions> {
        Pal4ItemActions::create(ComRc::from_self(self), input)
    }

    fn create_forging_menu(
        &self,
        input: ComRc<radiance_scripting::comdef::services::IInputService>,
    ) -> ComRc<IPal4ForgingMenu> {
        Pal4ForgingMenu::create(ComRc::from_self(self), input)
    }

    fn create_game_hud(&self) -> ComRc<IPal4GameHud> {
        Pal4GameHud::create(ComRc::from_self(self))
    }

    fn create_menu_shell(&self) -> ComRc<IPal4MenuShell> {
        Pal4MenuShell::create(ComRc::from_self(self))
    }

    fn gameplay_setting(&self, kind: i32) -> i32 {
        self.session.borrow().state().gameplay_setting(kind)
    }

    fn set_gameplay_setting(&self, kind: i32, value: i32) {
        self.session
            .borrow_mut()
            .state_mut()
            .set_gameplay_setting(kind, value);
    }

    fn game_stat_text(&self, index: i32) -> &str {
        // Native `SystemSetting` `SettingWindow2` (`0x0047fde9..0x00480690`)
        // formats `StaticInfo1..12` from `Pal4db.db` `GameString[156..167]`.
        const FALLBACKS: [&str; 12] = [
            "剧情的完成度    %.2f%%",
            "击倒怪物种类    %.2f%%",
            "装备收集比率    %.2f%%",
            "道具收集比率    %.2f%%",
            "开启宝箱比率    %.2f%%",
            "战斗胜利比率    %.2f%%",
            "战斗逃跑比率    %.2f%%",
            "获得特等战斗评分    %d次",
            "获得一等战斗评分    %d次",
            "获得二等战斗评分    %d次",
            "获得三等战斗评分    %d次",
            "获得四等战斗评分    %d次",
        ];
        let Ok(idx) = usize::try_from(index) else {
            return "";
        };
        let Some(&fallback) = FALLBACKS.get(idx) else {
            return "";
        };
        let template = self
            .catalog
            .game_strings
            .get(&(156 + index))
            .map(String::as_str)
            .unwrap_or(fallback);
        let session = self.session.borrow();
        let state = session.state();
        let formatted = if idx < 7 {
            let pct = match idx {
                0 => (state.quest_percentage() as f32).clamp(0.0, 100.0),
                1 => {
                    if self.catalog.monster_species_count == 0 {
                        0.0
                    } else {
                        (state.defeated_monster_count() as f32
                            / self.catalog.monster_species_count as f32
                            * 100.0)
                            .clamp(0.0, 100.0)
                    }
                }
                2 => {
                    if self.catalog.equipment.is_empty() {
                        0.0
                    } else {
                        (state.collected_equipment_count(&self.catalog) as f32
                            / self.catalog.equipment.len() as f32
                            * 100.0)
                            .clamp(0.0, 100.0)
                    }
                }
                3 => {
                    if self.catalog.properties.is_empty() {
                        0.0
                    } else {
                        (state.collected_property_count(&self.catalog) as f32
                            / self.catalog.properties.len() as f32
                            * 100.0)
                            .clamp(0.0, 100.0)
                    }
                }
                4 => {
                    // Native `0x005cd470` multiplies opened chest count by 1.0/123.0 (`0x84a4bc`).
                    (state.opened_chest_count() as f32 / 123.0 * 100.0).clamp(0.0, 100.0)
                }
                5 | 6 => {
                    let wins = state.battle_wins().max(0) as f32;
                    let flees = state.battle_flees().max(0) as f32;
                    let total = wins + flees;
                    if total <= 0.0 {
                        0.0
                    } else {
                        let num = if idx == 5 { wins } else { flees };
                        (num / total * 100.0).clamp(0.0, 100.0)
                    }
                }
                _ => 0.0,
            };
            template.replacen("%.2f%%", &format!("{pct:.2}%"), 1)
        } else {
            let count = state.battle_grade_count(idx - 7);
            template.replacen("%d", &count.to_string(), 1)
        };
        *self.scratch.borrow_mut() = formatted;
        unsafe { (*self.scratch.as_ptr()).as_str() }
    }

    fn preview_texture(&self, id: i32, width: f32, height: f32, yaw: f32) -> i32 {
        let tab = self.active_tab();
        if !matches!(tab, 1 | 2 | 4) || !self.action_allowed(tab) {
            return 0;
        }
        self.request_preview(
            super::menu_preview::PreviewSource::MenuTab(tab),
            id,
            width,
            height,
            yaw,
        )
    }
    fn leader(&self) -> i32 {
        self.session.borrow().state().leader() as i32
    }
    fn field_locomotion_mode(&self) -> i32 {
        self.session.borrow().effective_field_locomotion() as i32
    }
    fn cycle_field_locomotion(&self) {
        let session = self.session.borrow();
        if self.available.get() && !session.player_input_blocked() {
            session.cycle_field_locomotion();
        }
    }
    fn set_leader(&self, role: i32) -> bool {
        let Ok(role_idx) = usize::try_from(role) else {
            return false;
        };
        if role_idx >= super::states::persistent_state::PLAYER_COUNT || !self.member_present(role) {
            return false;
        }
        let mut session = self.session.borrow_mut();
        if session.state().leader() == role_idx {
            return false;
        }
        session.state_mut().set_leader(role_idx);
        self.pending_leader.set(Some(role_idx));
        true
    }
    fn scene_display_name(&self) -> &str {
        let (scene, block) = {
            let session = self.session.borrow();
            (
                session.state().scene_name().to_string(),
                session.state().block_name().to_string(),
            )
        };
        let label = self
            .catalog
            .scene_names
            .get(&(scene.clone(), block.clone()))
            .or_else(|| {
                self.catalog.scene_names.iter().find_map(|((s, b), name)| {
                    (s.eq_ignore_ascii_case(&scene) && b.eq_ignore_ascii_case(&block))
                        .then_some(name)
                })
            })
            .cloned()
            .unwrap_or(scene);
        *self.scratch.borrow_mut() = label;
        unsafe { (*self.scratch.as_ptr()).as_str() }
    }
    fn minimap_texture(&self) -> Option<ComRc<radiance_scripting::comdef::services::ISprite>> {
        let block = self.load_minimap_block()?;
        let asset = block.active_layer()?;
        asset.view.borrow().as_ref().map(|view| view.sprite.clone())
    }
    fn minimap_actor_icon(&self) -> Option<ComRc<radiance_scripting::comdef::services::ISprite>> {
        use common::store_ext::StoreExt2;
        if self.loader.borrow().is_none() || self.thumbnail_uploader.borrow().is_none() {
            return None;
        }
        if let Some(cached) = self.minimap_actor_icon.borrow().as_ref() {
            return cached.clone();
        }
        let sprite = (|| {
            let loader = self.loader.borrow();
            let loader = loader.as_ref()?;
            let uploader = self.thumbnail_uploader.borrow();
            let uploader = uploader.as_ref()?;
            let vfs = loader.vfs();
            let bytes = vfs
                .read_to_end("/gamedata/ui/minimapIcon/actor.png")
                .or_else(|_| vfs.read_to_end("/gamedata/ui/minimapicon/actor.png"))
                .ok()?;
            let rgba = image::load_from_memory(&bytes).ok()?.to_rgba8();
            let (width, height) = rgba.dimensions();
            uploader.upload(rgba.into_raw(), width, height)
        })();
        *self.minimap_actor_icon.borrow_mut() = Some(sprite.clone());
        sprite
    }
    fn minimap_viewport(&self, field: i32) -> f32 {
        let idx = match usize::try_from(field) {
            Ok(i) if i < 9 => i,
            _ => return 0.0,
        };
        if idx == 8 {
            let has_actor = self.load_minimap_block().is_some_and(|block| {
                block.active_layer().is_some_and(|asset| {
                    asset
                        .view
                        .borrow()
                        .as_ref()
                        .is_some_and(|view| view.center.is_some())
                })
            });
            return if has_actor { 1.0 } else { 0.0 };
        }
        FULL_MINIMAP_VIEW[idx]
    }
    fn available(&self) -> bool {
        self.available.get()
    }
    fn active_tab(&self) -> i32 {
        self.session.borrow().menu_tab().unwrap_or(-1)
    }
    fn tab_enabled(&self, tab: i32) -> bool {
        let session = self.session.borrow();
        session.menu_entry_allowed(tab, session.menu_forced())
    }
    fn open(&self, tab: i32) -> bool {
        let session = self.session.borrow();
        if !self.available.get() && session.menu_tab().is_none() {
            return false;
        }
        session.request_menu(tab, session.menu_forced())
    }
    fn close(&self) {
        self.session.borrow_mut().close_menu();
    }
    fn member_present(&self, role: i32) -> bool {
        self.session
            .borrow()
            .state()
            .player(role as usize)
            .is_some_and(|player| player.in_team)
    }
    fn member_name(&self, role: i32) -> &str {
        self.catalog
            .roles
            .get(&(role as usize))
            .map_or("", |role| role.name.as_str())
    }
    fn member_value(&self, role: i32, field: i32) -> i32 {
        let session = self.session.borrow();
        let Some(player) = session.state().player(role as usize) else {
            return 0;
        };
        match field {
            0 => player.level,
            1 => player.hp,
            2 => player.max_hp,
            3 => player.mp,
            4 => player.max_mp,
            5..=9 | 11..=15 => player
                .effective_stats
                .integer(member_stat_name(field).unwrap()),
            10 => player.experience,
            16 => player.rage,
            17 => super::states::persistent_state::PlayerState::MAX_RAGE,
            _ => 0,
        }
    }
    fn money(&self) -> i32 {
        self.session.borrow().state().money()
    }
    fn play_seconds(&self, current_session: bool) -> i32 {
        self.session.borrow().play_seconds(current_session)
    }
    fn inventory_count(&self, tab: i32, category: i32) -> i32 {
        self.inventory_ids(tab, category).len() as i32
    }
    fn inventory_item(&self, tab: i32, category: i32, index: i32) -> i32 {
        self.inventory_ids(tab, category)
            .get(index as usize)
            .copied()
            .unwrap_or(0)
    }
    fn equipment_item(&self, role: i32, category: i32, index: i32) -> i32 {
        if !(0..super::states::persistent_state::PLAYER_COUNT as i32).contains(&role) {
            return 0;
        }
        let mut ids: Vec<_> = self
            .inventory_ids(2, category)
            .into_iter()
            .enumerate()
            .collect();
        ids.sort_by_key(|(recency, id)| {
            let limit = self.catalog.equipment[id].level_limits[role as usize];
            // New appends compatible handles oldest first, but prepends incompatible ones.
            let tie = if category == -1 && limit > 0 {
                std::cmp::Reverse(*recency)
            } else {
                std::cmp::Reverse(0)
            };
            (limit <= 0, limit.max(0), tie)
        });
        ids.get(index as usize).map_or(0, |(_, id)| *id)
    }
    fn item_quantity(&self, id: i32) -> i32 {
        self.session.borrow().state().equipment_count(id)
    }
    fn item_name(&self, id: i32) -> &str {
        self.catalog
            .properties
            .get(&id)
            .map(|item| item.name.as_str())
            .or_else(|| {
                self.catalog
                    .equipment
                    .get(&id)
                    .map(|item| item.name.as_str())
            })
            .unwrap_or("")
    }
    fn item_description(&self, id: i32) -> &str {
        self.descriptions.get(&id).map_or("", String::as_str)
    }
    fn item_effect(&self, id: i32) -> &str {
        if let Some(equip) = self.catalog.equipment.get(&id) {
            let session = self.session.borrow();
            if let Some(forged) = session.state().backpack_forged_instance(id) {
                let extra_ling = forged
                    .magic_prescription
                    .and_then(|rx_id| self.catalog.prescriptions.get(&rx_id))
                    .map(|rx| {
                        if !rx.property.trim().is_empty() {
                            rx.property.trim()
                        } else {
                            rx.name.trim()
                        }
                    });
                let formatted = self.catalog.format_equipment_effect_for(
                    equip,
                    Some(&forged.bonus_stats),
                    extra_ling,
                );
                drop(session);
                *self.scratch.borrow_mut() = formatted;
                return unsafe { (*self.scratch.as_ptr()).as_str() };
            }
        }
        self.effects.get(&id).map_or("", String::as_str)
    }
    fn equipped_item_effect(&self, role: i32, position: i32) -> &str {
        let (Ok(role), Ok(slot)) = (usize::try_from(role), usize::try_from(position)) else {
            return "";
        };
        let session = self.session.borrow();
        let state = session.state();
        let Some(item_id) = state.equipped_item_at(role, slot) else {
            return "";
        };
        let Some(equip) = self.catalog.equipment.get(&item_id) else {
            return "";
        };
        let forged = state.equipped_forged_instance(role, slot);
        let extra_ling = forged
            .and_then(|f| f.magic_prescription)
            .and_then(|rx_id| self.catalog.prescriptions.get(&rx_id))
            .map(|rx| {
                if !rx.property.trim().is_empty() {
                    rx.property.trim()
                } else {
                    rx.name.trim()
                }
            });
        let formatted = self.catalog.format_equipment_effect_for(
            equip,
            forged.map(|f| &f.bonus_stats),
            extra_ling,
        );
        *self.scratch.borrow_mut() = formatted;
        unsafe { (*self.scratch.as_ptr()).as_str() }
    }
    fn item_price(&self, id: i32) -> i32 {
        self.catalog
            .properties
            .get(&id)
            .map(|item| item.price)
            .or_else(|| self.catalog.equipment.get(&id).map(|item| item.price))
            .unwrap_or(0)
    }
    fn equipment_level_limit(&self, role: i32, id: i32) -> i32 {
        self.catalog
            .equipment
            .get(&id)
            .and_then(|equipment| equipment.level_limits.get(role as usize))
            .copied()
            .unwrap_or(0)
    }
    fn equipment_comparison_delta(&self, role: i32, id: i32, field: i32) -> i32 {
        let Some(name) = member_stat_name(field) else {
            return 0;
        };
        let Ok(role) = usize::try_from(role) else {
            return 0;
        };
        self.session
            .borrow()
            .state()
            .compare_equipment_stat(role, id, name, &self.catalog)
    }
    fn equipped_item(&self, role: i32, position: i32) -> i32 {
        let session = self.session.borrow();
        let Some(player) = session.state().player(role as usize) else {
            return 0;
        };
        let e = &player.equipment;
        match position {
            0 => e.weapon,
            1 => e.head,
            2 => e.body,
            3 => e.feet,
            4 => e.accessories[0],
            5 => e.accessories[1],
            _ => None,
        }
        .unwrap_or(0)
    }
    fn can_equip(&self, role: i32, id: i32) -> bool {
        if !self.action_allowed(2) || !self.member_present(role) {
            return false;
        }
        let session = self.session.borrow();
        self.catalog.can_equip(
            role as usize,
            session.state().player_level(role as usize),
            id,
        ) && session.state().has_equipment(id)
    }
    fn equip(&self, role: i32, id: i32) -> bool {
        if !self.can_equip(role, id) {
            return false;
        }
        let mut session = self.session.borrow_mut();
        let equipped = session
            .state_mut()
            .equip_from_inventory(role as usize, id, &self.catalog)
            .is_ok();
        if equipped {
            // Native EquipWindow equip callback `0x0044f9c1` plays `wa13.wav`.
            session.queue_ui_sound("WA13");
        }
        equipped
    }
    fn can_use(&self, role: i32, id: i32) -> bool {
        if !(0..super::states::persistent_state::PLAYER_COUNT as i32).contains(&role)
            || !self.action_allowed(1)
        {
            return false;
        }
        let session = self.session.borrow();
        if self.catalog.is_earth_ball_item(id) {
            let state = session.state();
            return self.available.get()
                && !session.menu_forced()
                && !session.system_busy()
                && !state.player_locked()
                && state.has_equipment(id)
                && self
                    .catalog
                    .scene_allows_earth_ball(state.scene_name(), state.block_name());
        }
        if self.catalog.is_portable_save_item(id) {
            return self.available.get()
                && !session.menu_forced()
                && !session.system_busy()
                && !session.state().player_locked()
                && session.state().menu_enabled(6)
                && session.state().has_equipment(id);
        }
        session
            .state()
            .can_use_property(role as usize, id, &self.catalog)
    }
    fn use_item(&self, role: i32, id: i32) -> bool {
        self.use_item_in_category(role, id, -1)
    }
    fn use_item_in_category(&self, role: i32, id: i32, category: i32) -> bool {
        if !self.can_use(role, id) {
            return false;
        }
        let mut session = self.session.borrow_mut();
        if self.catalog.is_earth_ball_item(id) {
            return session.request_earth_ball_in_category(category);
        }
        if self.catalog.is_portable_save_item(id) {
            if !session.request_portable_save_in_category(category) {
                return false;
            }
            // Native use spends the item when opening save UI, even if cancelled.
            session.state_mut().remove_equipment(id, 1);
            return true;
        }
        let used = session
            .state_mut()
            .use_property(role as usize, id, &self.catalog);
        if used {
            session.state_mut().record_property_use(category, id);
            // Native target-use callback `0x00472936` plays `WD001.WAV`.
            session.queue_ui_sound("WD001");
        }
        used
    }
    fn item_target(&self, id: i32) -> i32 {
        if self.catalog.is_earth_ball_item(id) || self.catalog.is_portable_save_item(id) {
            return 0;
        }
        self.catalog
            .properties
            .get(&id)
            .map_or(-1, |item| item.target)
    }
    fn can_target(&self, role: i32, id: i32) -> bool {
        self.action_allowed(1)
            && self
                .session
                .borrow()
                .state()
                .can_target_property(role as usize, id, &self.catalog)
    }
    fn can_discard(&self, id: i32) -> bool {
        let tab = if self.catalog.properties.contains_key(&id) {
            1
        } else {
            2
        };
        self.action_allowed(tab)
            && self
                .session
                .borrow()
                .state()
                .can_discard_item(id, &self.catalog)
    }
    fn discard(&self, id: i32) -> bool {
        if !self.can_discard(id) {
            return false;
        }
        let mut session = self.session.borrow_mut();
        let discarded = session.state_mut().discard_item(id, &self.catalog).is_ok();
        if discarded {
            // Native EquipWindow (`0x0044fbea`) & PropertyWindow (`0x0047342d`) discard play `wa07.wav`.
            session.queue_ui_sound("WA07");
        }
        discarded
    }
    fn unequip(&self, role: i32, position: i32) -> bool {
        if !self.action_allowed(2) || !self.member_present(role) {
            return false;
        }
        let mut session = self.session.borrow_mut();
        let unequipped = session
            .state_mut()
            .unequip_to_inventory(role as usize, position, &self.catalog)
            .is_ok();
        if unequipped {
            // Native EquipWindow unequip callback `0x00452536` plays `wa13.wav`.
            session.queue_ui_sound("WA13");
        }
        unequipped
    }
}

fn clean_description(text: &str) -> String {
    text.chars().filter(|&c| c != '$' && c != '\r').collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn minimap_reveals_accepted_intermediate_obstacle_positions() {
        use crate::openpal4::platforms::tests::UnrenderedFactory;
        use radiance::math::Vec3;
        use radiance_scripting::services::{
            sprite::SpriteUploader, texture_cache::ImguiTextureCache,
        };

        let cache = ImguiTextureCache::new(Rc::new(UnrenderedFactory(false)));
        let uploader = SpriteUploader::new(&cache);
        let block = MiniMapBlock {
            layers: vec![Some(MiniMapLayer {
                pixels: RefCell::new(image::RgbaImage::from_pixel(
                    120,
                    80,
                    image::Rgba([1, 2, 3, 0]),
                )),
                def: Some(MiniMapDef {
                    scale: 1.,
                    min_x: 0.,
                    min_y: 0.,
                    min_z: 0.,
                    max_x: 120.,
                    max_y: 80.,
                    max_z: 80.,
                }),
                view: RefCell::new(None),
            })],
            level: Cell::new(0),
        };
        let session = Pal4Session::new();
        session.record_mechanism_minimap_position(Vec3::new(20., 0., 40.));
        session.set_minimap_expmode(1);
        session.record_mechanism_minimap_position(Vec3::new(60., 0., 40.));
        session.set_minimap_expmode(0);
        Pal4MenuState::update_minimap_block(
            &block,
            session.take_minimap_updates(),
            100.,
            40.,
            session.minimap_exploring(),
            MINIMAP_VIEW,
            &uploader,
        );
        let layer = block.active_layer().unwrap();
        let pixels = layer.pixels.borrow();
        assert_eq!(pixels.get_pixel(20, 40)[3], 254);
        assert_eq!(pixels.get_pixel(60, 40)[3], 0);
        assert_eq!(pixels.get_pixel(100, 40)[3], 254);
        assert_eq!(
            layer.view.borrow().as_ref().unwrap().center,
            Some((100, 40))
        );
    }

    #[test]
    fn minimap_level_refresh_keeps_the_call_time_position_and_mode() {
        use crate::openpal4::platforms::tests::UnrenderedFactory;
        use radiance::math::Vec3;
        use radiance_scripting::services::{
            sprite::SpriteUploader, texture_cache::ImguiTextureCache,
        };

        let cache = ImguiTextureCache::new(Rc::new(UnrenderedFactory(false)));
        let uploader = SpriteUploader::new(&cache);
        let layer = || {
            Some(MiniMapLayer {
                pixels: RefCell::new(image::RgbaImage::new(120, 80)),
                def: Some(MiniMapDef {
                    scale: 1.,
                    min_x: 0.,
                    min_y: 0.,
                    min_z: 0.,
                    max_x: 120.,
                    max_y: 0.,
                    max_z: 80.,
                }),
                view: RefCell::new(None),
            })
        };
        let block = MiniMapBlock {
            layers: vec![layer(), layer()],
            level: Cell::new(0),
        };
        let session = Pal4Session::new();
        session.request_minimap_level(1, Vec3::new(20., 0., 40.));
        session.set_minimap_expmode(1);
        session.request_minimap_level(0, Vec3::new(60., 0., 40.));
        session.set_minimap_expmode(0);
        Pal4MenuState::update_minimap_block(
            &block,
            session.take_minimap_updates(),
            100.,
            40.,
            session.minimap_exploring(),
            MINIMAP_VIEW,
            &uploader,
        );
        let alpha = |level: usize, x| {
            block.layers[level]
                .as_ref()
                .unwrap()
                .pixels
                .borrow()
                .get_pixel(x, 40)[3]
        };
        assert_eq!(block.level.get(), 0);
        assert_eq!(alpha(1, 20), 254);
        assert_eq!(alpha(1, 100), 0);
        assert_eq!(alpha(0, 60), 0);
        assert_eq!(alpha(0, 100), 254);
    }

    #[test]
    fn minimap_mode_redraws_the_held_crop_without_revealing_an_invalid_position() {
        use crate::openpal4::platforms::tests::UnrenderedFactory;
        use radiance_scripting::services::{
            sprite::SpriteUploader, texture_cache::ImguiTextureCache,
        };

        let cache = ImguiTextureCache::new(Rc::new(UnrenderedFactory(false)));
        let uploader = SpriteUploader::new(&cache);
        let layer = MiniMapLayer {
            pixels: RefCell::new(image::RgbaImage::from_pixel(
                80,
                80,
                image::Rgba([1, 2, 3, 0]),
            )),
            def: Some(MiniMapDef {
                scale: 1.,
                min_x: 0.,
                min_y: 0.,
                min_z: 0.,
                max_x: 80.,
                max_y: 0.,
                max_z: 80.,
            }),
            view: RefCell::new(None),
        };
        Pal4MenuState::update_minimap_layer(&layer, 40., 40., false, MINIMAP_VIEW, &uploader);
        let snapshot = || {
            let view = layer.view.borrow();
            let view = view.as_ref().unwrap();
            (view.center, view.exploring, view.sprite.com_id())
        };
        let (center, exploring, full_id) = snapshot();
        assert_eq!(center, Some((40, 40)));
        assert!(!exploring);

        Pal4MenuState::update_minimap_layer(&layer, 80., 40., true, MINIMAP_VIEW, &uploader);
        let (held_center, exploring, hidden_id) = snapshot();
        assert_eq!(held_center, center);
        assert!(exploring);
        assert_ne!(hidden_id, full_id);
        assert_eq!(layer.pixels.borrow().get_pixel(40, 40)[3], 0);

        Pal4MenuState::update_minimap_layer(&layer, f32::NAN, f32::NAN, true, 276, &uploader);
        let (resized_center, resized_exploring, resized_id) = snapshot();
        assert_eq!(resized_center, center);
        assert!(resized_exploring);
        assert_ne!(resized_id, hidden_id);
        assert_eq!(layer.view.borrow().as_ref().unwrap().crop_size, 276);
        assert_eq!(layer.pixels.borrow().get_pixel(40, 40)[3], 0);

        Pal4MenuState::update_minimap_layer(&layer, 40., 40., true, 276, &uploader);
        assert_ne!(snapshot().2, resized_id);
        assert_eq!(layer.pixels.borrow().get_pixel(40, 40)[3], 254);
    }

    #[test]
    fn minimap_level_uses_its_own_projection_and_keeps_each_reveal_mask() {
        let mut bytes = 2u32.to_le_bytes().to_vec();
        for (scale, min_x) in [(1i32, 0.0f32), (2, 20.0)] {
            bytes.extend_from_slice(&scale.to_le_bytes());
            for bound in [80.0f32, 0., 80., min_x, 0., 0.] {
                bytes.extend_from_slice(&bound.to_le_bytes());
            }
        }
        assert!(minimap_def_records(&bytes[..bytes.len() - 1]).is_none());
        let block = MiniMapBlock {
            layers: minimap_def_records(&bytes)
                .unwrap()
                .map(|def| {
                    Some(MiniMapLayer {
                        pixels: RefCell::new(image::RgbaImage::new(80, 80)),
                        def,
                        view: RefCell::new(None),
                    })
                })
                .collect(),
            level: Cell::new(0),
        };
        let reveal = || {
            let layer = block.active_layer().unwrap();
            let center = minimap_texel(&layer.def.unwrap(), 80, 80, 60., 60.).unwrap();
            reveal_minimap(&mut layer.pixels.borrow_mut(), center);
            center
        };
        assert_eq!(reveal(), (60, 60));
        block.select(1);
        {
            let pixels = block.active_layer().unwrap().pixels.borrow();
            assert_eq!(pixels.get_pixel(60, 60)[3], 0);
        }
        block.select(-1);
        block.select(2);
        assert_eq!(reveal(), (20, 30));
        block.select(0);
        let pixels = block.active_layer().unwrap().pixels.borrow();
        assert_eq!(pixels.get_pixel(60, 60)[3], 254);
        assert_eq!(pixels.get_pixel(20, 30)[3], 0);
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn authored_q14_minimap_layers_have_independent_projection_and_pixels() {
        use common::store_ext::StoreExt2;

        let root = std::env::var("PAL4_ASSET_ROOT").expect("set PAL4_ASSET_ROOT");
        let vfs = packfs::init_virtual_fs(&root, None);
        let read = |file: &str| {
            vfs.read_to_end(&format!("/gamedata/scenedata/Q14/Q14B/{file}"))
                .unwrap_or_else(|error| panic!("Q14B/{file}: {error}"))
        };
        let bytes = read("MiniMap.df");
        let projected = minimap_def_records(&bytes)
            .unwrap()
            .enumerate()
            .map(|(index, def)| {
                let image = image::load_from_memory(&read(&format!("MiniMap_{index}.png")))
                    .unwrap()
                    .to_rgba8();
                assert!(image.pixels().all(|pixel| pixel[3] == 0));
                minimap_texel(&def.unwrap(), image.width(), image.height(), 0., 0.).unwrap()
            })
            .collect::<Vec<_>>();
        assert_eq!(projected, [(124, 142), (124, 157), (129, 166)]);
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn authored_minimap_snapshots_round_trip_through_story_slots() {
        use super::super::states::persistent_state::Pal4PersistentState;

        let root = std::env::var("PAL4_ASSET_ROOT").unwrap();
        let vfs = packfs::init_virtual_fs(&root, None);
        let dir = std::env::temp_dir().join(format!(
            "pal4-minimap-story-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let app_name = dir.to_str().unwrap();
        let mut session = Pal4Session::from_state(Pal4PersistentState::new(app_name.into()));
        session
            .install_catalog(Rc::new(GameplayCatalog::load(&vfs).unwrap()))
            .unwrap();
        session.state_mut().set_scene("Q14".into(), "Q14B".into());
        let save = |session: &mut Pal4Session, slot| {
            session
                .try_save_runtime(slot, None, None, None, vec![])
                .unwrap();
        };
        save(&mut session, 0); // Save with no minimap record, as in older versions.

        let block = session.minimap_block(&vfs).unwrap();
        let pixel = |block: &MiniMapBlock, index: usize, x, y| {
            *block.layers[index]
                .as_ref()
                .unwrap()
                .pixels
                .borrow()
                .get_pixel(x, y)
        };
        let reveal = |block: &MiniMapBlock, index: usize, center| {
            reveal_minimap(
                &mut block.layers[index].as_ref().unwrap().pixels.borrow_mut(),
                center,
            );
        };
        reveal(&block, 0, (25, 30));
        reveal(&block, 2, (85, 90));
        block.select(2);
        let rim = pixel(&block, 0, 50, 30);
        assert!(rim[3] > 0 && rim[3] < 253);
        session.leave_minimap_block();
        session
            .state_mut()
            .set_scene_with_sub_block("Q14".into(), "Q14B".into(), "variant".into());
        let variant = session.minimap_block(&vfs).unwrap();
        assert_eq!(variant.level.get(), 0);
        assert_eq!(pixel(&variant, 0, 25, 30)[3], 0);
        session.leave_minimap_block();
        session.state_mut().set_scene("Q01".into(), "Q01".into());
        let other = session.minimap_block(&vfs).unwrap();
        reveal(&other, 0, (50, 50));
        save(&mut session, 1);

        session.load_slot(1).unwrap();
        let other = session.minimap_block(&vfs).unwrap();
        assert_eq!(pixel(&other, 0, 50, 50)[3], 254);
        session.leave_minimap_block();
        session.state_mut().set_scene("Q14".into(), "Q14B".into());
        let restored = session.minimap_block(&vfs).unwrap();
        assert_eq!(restored.level.get(), 2);
        assert_eq!(pixel(&restored, 0, 25, 30)[3], 254);
        assert_eq!(pixel(&restored, 0, 50, 30), rim);
        assert_eq!(pixel(&restored, 1, 25, 30)[3], 0);
        assert_eq!(pixel(&restored, 2, 85, 90)[3], 254);

        let mut incompatible = restored.snapshot(true);
        incompatible.masks[0].as_mut().unwrap().dimensions.0 += 1;
        incompatible.masks[2]
            .as_mut()
            .unwrap()
            .centers
            .push(usize::MAX);
        let fresh = MiniMapBlock::load(&vfs, "Q14", "Q14B").unwrap();
        fresh.restore("Q14/Q14B", &incompatible, true);
        assert_eq!(pixel(&fresh, 0, 25, 30)[3], 0);
        assert_eq!(pixel(&fresh, 2, 85, 90)[3], 0);

        session.set_minimap_expmode(1);
        save(&mut session, 2);
        session.load_slot(2).unwrap();
        let snapshot = &session.state().minimaps["q14/q14b"];
        assert_eq!(snapshot.level, 2);
        assert!(snapshot.masks.is_empty());
        let exploring = session.minimap_block(&vfs).unwrap();
        assert_eq!(
            exploring.level.get(),
            0,
            "exploration rejects a zero-layer snapshot"
        );
        assert_eq!(pixel(&exploring, 0, 25, 30)[3], 0);

        session.load_slot(2).unwrap();
        session.setup_field_minimap(&vfs);
        assert!(!session.minimap_exploring(), "Q14B is authored as full-map");
        let full = session.minimap_block(&vfs).unwrap();
        assert_eq!(full.level.get(), 2);
        assert_eq!(pixel(&full, 2, 85, 90)[3], 0);

        session.leave_minimap_block();
        session
            .state_mut()
            .set_scene_with_sub_block("M06".into(), "1".into(), "1a".into());
        session.setup_field_minimap(&vfs);
        assert!(
            session.minimap_exploring(),
            "M06 uses the gameplay variant's TYPE"
        );
        session.state_mut().set_scene("Q01".into(), "N01".into());
        session.setup_field_minimap(&vfs);
        assert!(
            !session.minimap_exploring(),
            "interiors do not reveal masks"
        );
        session
            .state_mut()
            .set_scene("Q01".into(), "missing".into());
        session.setup_field_minimap(&vfs);
        assert!(
            session.minimap_exploring(),
            "a missing row defaults to exploration"
        );

        session.load_slot(0).unwrap();
        assert!(session.state().minimaps.is_empty());
        let legacy = session.minimap_block(&vfs).unwrap();
        assert_eq!(legacy.level.get(), 0);
        assert_eq!(pixel(&legacy, 0, 25, 30)[3], 0);
        for index in 0..=2 {
            std::fs::remove_file(Pal4PersistentState::slot_path(app_name, index)).unwrap();
        }
        std::fs::remove_dir(dir.join("Save")).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn minimap_exploration_matches_the_retail_brush_and_preserves_rgb() {
        let mut pixels = image::RgbaImage::from_pixel(80, 80, image::Rgba([17, 37, 77, 0]));
        reveal_minimap(&mut pixels, (40, 40));
        for (distance, alpha) in [
            (0, 254),
            (1, 253),
            (20, 253),
            (21, 227),
            (25, 126),
            (29, 25),
            (30, 0),
        ] {
            assert_eq!(pixels.get_pixel(40 + distance, 40).0, [17, 37, 77, alpha]);
        }
        reveal_minimap(&mut pixels, (79, 79));
        assert_eq!(pixels.get_pixel(40, 40).0, [17, 37, 77, 254]);
        assert_eq!(pixels.get_pixel(79, 79).0, [17, 37, 77, 254]);

        let row = MINIMAP_VIEW as usize * 4;
        let center = (MINIMAP_VIEW as usize / 2) * (row + 4);
        let revealed = crop_minimap(&pixels, (40, 40), true, MINIMAP_VIEW);
        let full = crop_minimap(&pixels, (40, 40), false, MINIMAP_VIEW);
        assert_eq!(&revealed[center..center + 4], &[17, 37, 77, 255]);
        let hidden = center + 30 * 4;
        assert_eq!(&revealed[hidden..hidden + 4], &[0, 0, 0, 255]);
        assert_eq!(&full[hidden..hidden + 4], &[17, 37, 77, 255]);
        assert_eq!(&full[..4], &[0, 0, 0, 255], "out-of-bounds margin");

        reveal_minimap(&mut pixels, (65, 40));
        assert_eq!(pixels.get_pixel(40, 40)[3], 254, "keep the old center");
        assert_eq!(pixels.get_pixel(61, 40)[3], 253, "raise the overlap");
        assert_eq!(pixels.get_pixel(70, 40)[3], 253, "reveal new terrain");
    }

    #[test]
    fn treasure_reveal_projects_signed_texels_and_centers_the_icon_in_the_crop() {
        let def = MiniMapDef {
            scale: 10.,
            min_x: -50.,
            min_z: 20.,
            max_x: 500.,
            max_y: 0.,
            min_y: 0.,
            max_z: 500.,
        };
        let rect = minimap_icon_rect(&def, (85, 6), (-69., 139.), MINIMAP_VIEW);
        assert_eq!(rect, [-8., 83., 8., 99.]);
    }

    #[test]
    fn authored_minimap_icons_fade_only_when_fully_inside_the_crop() {
        for (rect, alpha) in [
            ([-1., 16., 15., 32.], None),
            ([158., 16., 174., 32.], None),
            ([0., 0., 16., 16.], Some(0)),
            ([8., 12., 24., 28.], Some(127)),
            ([16., 16., 32., 32.], Some(255)),
            ([150., 16., 166., 32.], Some(111)),
            ([157., 157., 173., 173.], Some(0)),
        ] {
            assert_eq!(authored_minimap_icon_alpha(rect, MINIMAP_VIEW), alpha);
        }
    }

    #[test]
    fn minimap_hover_uses_first_key_and_inclusive_edges_even_for_cropped_icons() {
        let def = MiniMapDef {
            scale: 1.,
            min_x: 0.,
            min_z: 0.,
            max_x: 300.,
            max_y: 0.,
            min_y: 0.,
            max_z: 300.,
        };
        let icons = super::super::scene::AuthoredMinimapIcons::from([
            (b"a".to_vec(), ("Inn.png", (18., 40.))),
            (b"Z".to_vec(), ("Grocer.PNG", (18., 40.))),
        ]);
        let center = (100, 100);
        let rect = minimap_icon_rect(&def, center, (18., 40.), MINIMAP_VIEW);
        assert_eq!(authored_minimap_icon_alpha(rect, MINIMAP_VIEW), None);
        let [_, _, r, b] = rect;
        let hit = |def, x, y| authored_minimap_hit(&icons, def, center, MINIMAP_VIEW, [x, y]);
        assert_eq!(hit(&def, r, b), Some(b"Z".as_slice()));
        assert_eq!(hit(&def, r + 1., b), None);
        assert_eq!(hit(&MiniMapDef { min_z: 20., ..def }, r, b), None);
    }

    #[test]
    fn parse_minimap_df_and_compute_centered_and_clamped_viewports() {
        let mut bytes = Vec::with_capacity(32);
        bytes.extend_from_slice(&1i32.to_le_bytes());
        bytes.extend_from_slice(&18i32.to_le_bytes());
        for v in [10267.35f32, 2766.6, 1962.66, -13456.12, -6819.75, -5229.05] {
            bytes.extend_from_slice(&v.to_le_bytes());
        }
        let def = parse_minimap_df(&bytes).expect("valid MiniMap.df");
        assert_eq!(def.scale, 18.0);
        assert!((def.min_x - (-13456.12)).abs() < 0.01);
        assert!((def.min_z - (-5229.05)).abs() < 0.01);

        // Interior Q01 point (-579, -421) -> px ≈ 715.4, py ≈ 267.1 (176x176 fits inside 1317x399)
        let vp = compute_minimap_viewport(Some(&def), 1317, 399, -579.0, -421.0, 176.0, 176.0);
        assert_eq!(vp[8], 1.0);
        assert!((vp[0] - 0.0).abs() < 1e-5 && (vp[2] - 1.0).abs() < 1e-5);
        assert!((vp[1] - 0.0).abs() < 1e-5 && (vp[3] - 1.0).abs() < 1e-5);
        let center_u = (vp[4] + vp[6]) * 0.5 * 1317.0;
        let center_v = (vp[5] + vp[7]) * 0.5 * 399.0;
        assert!((center_u - 715.0).abs() < 1e-4);
        assert!((center_v - 267.0).abs() < 1e-4);

        // Near top-left corner (px = 20, py = 20): left/top margin is transparent, player stays centered.
        let near_edge = compute_minimap_viewport(
            Some(&def),
            1317,
            399,
            def.min_x + 20.0 * 18.0,
            def.min_z + 20.0 * 18.0,
            176.0,
            176.0,
        );
        assert_eq!(near_edge[8], 1.0);
        assert!((near_edge[0] - (68.0 / 176.0)).abs() < 1e-4);
        assert!((near_edge[1] - (68.0 / 176.0)).abs() < 1e-4);
        assert!((near_edge[2] - 1.0).abs() < 1e-4);
        assert_eq!(near_edge[4], 0.0);
        assert_eq!(near_edge[5], 0.0);

        // Missing MiniMap.df falls back to full texture with no actor arrow.
        let fallback = compute_minimap_viewport(None, 1317, 399, 0.0, 0.0, 176.0, 176.0);
        assert_eq!(fallback, [0.0, 0.0, 1.0, 1.0, 0.0, 0.0, 1.0, 1.0, 0.0]);

        let unit_def = MiniMapDef {
            scale: 1.0,
            min_x: 0.0,
            min_z: 0.0,
            ..def
        };
        let viewport = |x, z| compute_minimap_viewport(Some(&unit_def), 32, 32, x, z, 16.0, 16.0);
        assert_eq!(viewport(31.99, 31.99), viewport(31.0, 31.0));
        assert_eq!(viewport(31.99, 31.99)[8], 1.0);
        assert_eq!(viewport(32.0, 31.99), fallback);
        assert_eq!(viewport(31.99, 32.0), fallback);
        assert_eq!(viewport(-0.01, 0.0), fallback);
    }

    #[test]
    fn unequipped_forged_item_effect_reflects_forged_bonus_and_magic() {
        use crate::openpal4::gameplay::{
            CharacterStats, EquipmentDefinition, EquipmentType, GameplayCatalog,
            PrescriptionDefinition,
        };

        let mut catalog = GameplayCatalog::default();
        catalog.game_strings.insert(0x0c, "武".into());
        let mut base = CharacterStats::default();
        base.integers.insert("CA_PHYSICAL".into(), 10);
        catalog.equipment.insert(
            3501,
            EquipmentDefinition {
                id: 3501,
                kind: EquipmentType::Body,
                name: "木甲".into(),
                description: String::new(),
                model: String::new(),
                texture: String::new(),
                level_limits: [1, 0, 0, 0],
                price: 100,
                skill_id: 0,
                forge_potential: 3,
                ling_info: "基础灵蕴".into(),
                stats: base,
            },
        );
        let mut bonus = CharacterStats::default();
        bonus.integers.insert("CA_PHYSICAL".into(), 15);
        catalog.prescriptions.insert(
            8100,
            PrescriptionDefinition {
                id: 8100,
                name: "真武".into(),
                description: String::new(),
                property: "武+15".into(),
                kind: 1,
                equip_types: [true; 7],
                product_id: 0,
                need_potential: 1,
                skill_id: 0,
                price: 0,
                materials: [(0, 0); 4],
                bonus_stats: bonus,
            },
        );
        catalog.prescriptions.insert(
            8101,
            PrescriptionDefinition {
                id: 8101,
                name: "武魂".into(),
                description: String::new(),
                property: "攻击力提升".into(),
                kind: 2,
                equip_types: [true; 7],
                product_id: 0,
                need_potential: 0,
                skill_id: 0,
                price: 0,
                materials: [(0, 0); 4],
                bonus_stats: CharacterStats::default(),
            },
        );

        let catalog = Rc::new(catalog);
        let mut session = Pal4Session::new();
        session
            .state_mut()
            .player_mut(0)
            .base_stats
            .integers
            .insert("CA_PHYSICAL".into(), 0);
        session.install_catalog(catalog.clone()).unwrap();
        {
            let st = session.state_mut();
            st.player_mut(0).in_team = true;
            st.player_mut(0).level = 5;
            st.grant_smith_system(true, true, true, true);
            st.add_prescription(8100);
            st.add_prescription(8101);
            st.add_equipment(3501, 1);
            st.equip_from_inventory(0, 3501, &catalog).unwrap();
            let random = Pal4CrtRandom::new();
            assert!(st.apply_smith_to_equipped(0, 2, 8100, &catalog, &random));
            assert!(st.apply_smith_to_equipped(0, 2, 8101, &catalog, &random));
            st.unequip_to_inventory(0, 2, &catalog).unwrap();
        }
        let session = Rc::new(RefCell::new(session));
        let menu = Pal4MenuState::create(session.clone());
        let effect = menu.item_effect(3501).to_string();
        assert_eq!(
            effect,
            "武+25 <br/><colour red=0 green=0 blue=0 alpha=255>(攻击力提升) </colour>"
        );

        // After discarding and re-adding a plain copy, item_effect falls back to base stats.
        {
            let mut s = session.borrow_mut();
            s.state_mut().discard_item(3501, &catalog).unwrap();
            s.state_mut().add_equipment(3501, 1);
        }
        let plain = menu.item_effect(3501).to_string();
        assert_eq!(
            plain,
            "武+10 <br/><colour red=0 green=0 blue=0 alpha=255>(基础灵蕴) </colour>"
        );
    }
}
