use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    path::PathBuf,
    rc::Rc,
    sync::Arc,
};

use crosscom::ComRc;
use fileformats::pal3::gdb::MagicDefinition;
use fileformats::pal3::scene_names::SceneNames;

use super::{
    G_STORY,
    comdef::{IPal3MenuState, IPal3MenuStateImpl},
    composition::{self, Blocked, RECIPES},
    loaders::stats::StatsData,
    states::{global_state::GlobalState, persistent_state::PersistentState},
};
use radiance::audio::AudioMix;

pub(crate) fn earth_pearl_proc(game: crate::GameType) -> u32 {
    if game == crate::GameType::PAL3A {
        1601
    } else {
        2101
    }
}

const PAL3A_M02_EARTH_PEARL_BLOCK: i32 = 0x29b94;

pub struct Pal3MenuState {
    state: Rc<RefCell<PersistentState>>,
    data: Option<Rc<StatsData>>,
    scene_names: Rc<SceneNames>,
    descriptions: HashMap<u32, String>,
    magic_descriptions: HashMap<u32, String>,
    adventure_rng: Rc<Cell<u32>>,
    pending_load: Cell<Option<i32>>,
    pending_return_to_menu: Cell<bool>,
    pending_sword_flight: Cell<bool>,
    earth_pearl_available: Cell<bool>,
    pending_earth_pearl: Cell<bool>,
    adventure_scene: Cell<bool>,
    bee_proc: Cell<Option<u32>>,
    pending_bee: Cell<bool>,
    mouse_available: Cell<bool>,
    pending_mouse: Cell<bool>,
    load_failed: Cell<bool>,
    audio_mix: Arc<AudioMix>,
    audio_persistence: AudioPersistence,
    preview: RefCell<Option<super::menu_preview::MenuPreview>>,
    effects: RefCell<super::menu_effects::ItemEffects>,
    sounds: RefCell<Vec<&'static str>>,
    menu_was_open: Cell<bool>,
    lineup_favor_choice: Cell<Option<i32>>,
    sword_purification: RefCell<Option<SwordPurification>>,
    sword_visuals: RefCell<Option<super::sword_visuals::SwordVisuals>>,
    thumbnail_uploader: RefCell<Option<radiance_scripting::services::sprite::SpriteUploader>>,
    camera_snapshot_provider: RefCell<
        Option<
            Rc<
                dyn Fn()
                    -> Option<crate::openpal3::scene::adventure_camera::AdventureCameraSnapshot>,
            >,
        >,
    >,
}

#[derive(Default)]
struct SwordPurification {
    element: i32,
    positive: bool,
    stock: Vec<(u32, i32)>,
    total: i32,
}

// Inventory filters 11/7/12/9/13 resolve to these GDB categories (0x40d17a..0x40d256).
const SWORD_STOCK_CATEGORIES: [u8; 5] = [7, 11, 8, 10, 9];

enum AudioPersistence {
    Disabled,
    UserConfig,
    Path(PathBuf),
}

ComObject_Pal3MenuState!(super::Pal3MenuState);

impl Pal3MenuState {
    pub fn create(
        state: Rc<RefCell<PersistentState>>,
        data: Option<Rc<StatsData>>,
    ) -> ComRc<IPal3MenuState> {
        Self::create_internal(
            state,
            data,
            Rc::default(),
            Arc::new(AudioMix::default()),
            AudioPersistence::Disabled,
            None,
        )
    }

    pub fn create_with_audio(
        state: Rc<RefCell<PersistentState>>,
        data: Option<Rc<StatsData>>,
        audio_mix: Arc<AudioMix>,
    ) -> ComRc<IPal3MenuState> {
        Self::create_internal(
            state,
            data,
            Rc::default(),
            audio_mix,
            AudioPersistence::Disabled,
            None,
        )
    }

    pub fn create_with_audio_config_path(
        state: Rc<RefCell<PersistentState>>,
        data: Option<Rc<StatsData>>,
        audio_mix: Arc<AudioMix>,
        config_path: PathBuf,
    ) -> ComRc<IPal3MenuState> {
        Self::create_internal(
            state,
            data,
            Rc::default(),
            audio_mix,
            AudioPersistence::Path(config_path),
            None,
        )
    }

    pub(crate) fn create_with_persisted_audio(
        state: Rc<RefCell<PersistentState>>,
        data: Option<Rc<StatsData>>,
        audio_mix: Arc<AudioMix>,
        scene_names: Rc<SceneNames>,
        adventure_rng: Rc<Cell<u32>>,
    ) -> ComRc<IPal3MenuState> {
        Self::create_internal(
            state,
            data,
            scene_names,
            audio_mix,
            AudioPersistence::UserConfig,
            Some(adventure_rng),
        )
    }

    fn create_internal(
        state: Rc<RefCell<PersistentState>>,
        data: Option<Rc<StatsData>>,
        scene_names: Rc<SceneNames>,
        audio_mix: Arc<AudioMix>,
        audio_persistence: AudioPersistence,
        adventure_rng: Option<Rc<Cell<u32>>>,
    ) -> ComRc<IPal3MenuState> {
        state.borrow_mut().set_thumbnail(None);
        let descriptions = data
            .iter()
            .flat_map(|data| data.items())
            .map(|item| (item.id, clean_description(&item.description)))
            .collect();
        let magic_descriptions = data
            .iter()
            .flat_map(|data| data.magics())
            .map(|magic| (magic.id, clean_description(&magic.description)))
            .collect();
        ComRc::from_object(Self {
            state,
            data,
            scene_names,
            descriptions,
            magic_descriptions,
            adventure_rng: adventure_rng.unwrap_or_else(|| Rc::new(Cell::new(6))),
            pending_load: Cell::new(None),
            pending_return_to_menu: Cell::new(false),
            pending_sword_flight: Cell::new(false),
            earth_pearl_available: Cell::new(false),
            pending_earth_pearl: Cell::new(false),
            adventure_scene: Cell::new(false),
            bee_proc: Cell::new(None),
            pending_bee: Cell::new(false),
            mouse_available: Cell::new(false),
            pending_mouse: Cell::new(false),
            load_failed: Cell::new(false),
            audio_mix,
            audio_persistence,
            preview: RefCell::new(None),
            effects: RefCell::new(super::menu_effects::ItemEffects::default()),
            sounds: RefCell::new(Vec::new()),
            menu_was_open: Cell::new(false),
            lineup_favor_choice: Cell::new(None),
            sword_purification: RefCell::new(None),
            sword_visuals: RefCell::new(None),
            thumbnail_uploader: RefCell::new(None),
            camera_snapshot_provider: RefCell::new(None),
        })
    }

    pub fn take_requested_load(&self) -> Option<i32> {
        self.pending_load.take()
    }

    pub(crate) fn take_sword_flight_request(&self) -> bool {
        self.pending_sword_flight.take()
    }

    fn spells(&self, role: i32, category: i32) -> impl Iterator<Item = &MagicDefinition> {
        self.data
            .iter()
            .flat_map(|data| data.magics())
            .filter(move |magic| {
                if !usize::try_from(role)
                    .ok()
                    .and_then(|role| magic.usable_by.get(role))
                    .copied()
                    .unwrap_or(false)
                {
                    return false;
                }
                if self.magic_level(role, magic.id as i32) <= 0 {
                    return false;
                }
                if category == 0 {
                    return magic.kind == 0;
                }
                if !matches!(magic.kind, 1..=3) {
                    return false;
                }
                let elements = magic.elements.iter().filter(|&&present| present).count();
                match category {
                    1..=5 => {
                        elements == 1 && magic.elements[[0, 1, 3, 2, 4][category as usize - 1]]
                    }
                    6 => elements > 1,
                    _ => false,
                }
            })
    }

    fn composition_products(&self, role: i32) -> impl Iterator<Item = i32> + '_ {
        let state = self.state.borrow();
        let enabled = self
            .data
            .as_ref()
            .is_some_and(|data| data.game() == crate::GameType::PAL3)
            && state.party().contains(role);
        super::composition::RECIPES
            .iter()
            .enumerate()
            .filter(move |&(index, _)| enabled && state.composition_skill(role, index as i32))
            .map(|(_, recipe)| recipe.product)
    }

    pub(crate) fn sword_purification_preview(&self) -> Option<String> {
        let data = self.data.as_ref()?;
        let pending = self.sword_purification.borrow();
        let purify = pending.as_ref()?;
        let state = self.state.borrow();
        let projection = state.stats().project_magic_sword(
            data,
            &purify.stock,
            state.sword_cultivation_count(),
            Self::completed_sword_elements(&state),
        );
        let element = ["水", "火", "雷", "风", "土"][purify.element as usize];
        let spell = if projection.spell_id == 2224 {
            "残影剑"
        } else {
            &data.magic(projection.spell_id)?.name
        };
        Some(format!(
            "      属性   {element}\n同步率 {}\n      攻     {}\n      武器技 {spell}",
            projection.charge_per_marker, projection.attack_bonus,
        ))
    }

    fn completed_sword_elements(state: &PersistentState) -> [bool; 5] {
        // GDB element order is water/fire/wind/thunder/earth.
        [0, 1, 3, 2, 4].map(|i| state.sword_cultivation(i, 0))
    }

    fn learned_recipe(&self, role: i32, product: i32) -> Result<usize, Blocked> {
        let index = composition::recipe_index(product).ok_or(Blocked::Unavailable)?;
        let state = self.state.borrow();
        if self
            .data
            .as_ref()
            .is_some_and(|data| data.game() == crate::GameType::PAL3)
            && state.party().contains(role)
            && state.composition_skill(role, index)
        {
            Ok(index as usize)
        } else {
            Err(Blocked::Unavailable)
        }
    }

    pub(crate) fn check_composition(&self, role: i32, product: i32) -> Result<(), Blocked> {
        let index = self.learned_recipe(role, product)?;
        RECIPES[index].check(self.state.borrow().inventory())
    }

    pub(crate) fn compose(&self, role: i32, product: i32) -> Result<composition::Outcome, Blocked> {
        let index = self.learned_recipe(role, product)?;
        let mut state = self.state.borrow_mut();
        let recipe = &RECIPES[index];
        recipe.check(state.inventory())?;
        let rate = &mut state.composition_rates[index][role as usize];
        *rate = (*rate + 0.01).min(1.0);
        let threshold = composition::roll_threshold(*rate);
        let success = threshold != 0
            && GlobalState::draw_adventure_rng(&self.adventure_rng) % 1024 < threshold;
        Ok(recipe.consume(state.inventory_mut(), success))
    }

    pub(crate) fn set_earth_pearl_context(
        &self,
        scene_type: u32,
        scene_name: &str,
        has_return_proc: bool,
    ) {
        let excluded = if self
            .data
            .as_ref()
            .is_some_and(|data| data.game() == crate::GameType::PAL3A)
        {
            ["M08", "M10", "M11", "M18"]
                .iter()
                .any(|name| scene_name.eq_ignore_ascii_case(name))
                || (scene_name.eq_ignore_ascii_case("M02")
                    && self.state.borrow().get_global(G_STORY) == Some(PAL3A_M02_EARTH_PEARL_BLOCK))
        } else {
            scene_name.eq_ignore_ascii_case("M22")
        };
        self.adventure_scene.set(scene_type == 2);
        self.earth_pearl_available
            .set(scene_type == 2 && !excluded && has_return_proc);
    }

    pub(crate) fn take_earth_pearl_request(&self) -> bool {
        self.pending_earth_pearl.take()
            && self.earth_pearl_available.get()
            && self.state.borrow().inventory().contains(6427)
    }

    pub(crate) fn set_bee_context(&self, scene_type: u32, proc_id: Option<u32>, has_model: bool) {
        self.bee_proc.set(if scene_type == 2 && has_model {
            proc_id
        } else {
            None
        });
    }

    pub(crate) fn take_bee_request(&self) -> Option<u32> {
        if !self.pending_bee.take() {
            return None;
        }
        let proc_id = self.bee_proc.get()?;
        let mut state = self.state.borrow_mut();
        state.consume_world_item(6401).then_some(proc_id)
    }

    pub(crate) fn set_treasure_mouse_context(&self, available: bool) {
        self.mouse_available.set(available);
    }

    pub(crate) fn take_treasure_mouse_request(&self) -> bool {
        self.pending_mouse.take()
            && self.mouse_available.get()
            && self.state.borrow_mut().consume_world_item(6407)
    }

    /// Install a provider that returns the live field camera view. It is
    /// queried once per save request (not every frame) to store the exact
    /// camera framing in the save file.
    pub(crate) fn install_camera_snapshot_provider(
        &self,
        provider: Rc<
            dyn Fn() -> Option<crate::openpal3::scene::adventure_camera::AdventureCameraSnapshot>,
        >,
    ) {
        *self.camera_snapshot_provider.borrow_mut() = Some(provider);
    }

    pub(crate) fn capture_save_camera_snapshot(&self) {
        if let Some(provider) = self.camera_snapshot_provider.borrow().as_ref() {
            let snapshot = provider();
            self.state.borrow_mut().set_camera_snapshot(snapshot);
        }
    }

    pub(crate) fn capture_save_thumbnail(
        &self,
        engine: &mut dyn radiance::rendering::RenderingEngine,
    ) {
        if !self.menu_was_open.get() {
            let png = engine
                .capture_last_frame()
                .and_then(super::save_slots::encode_thumbnail);
            self.state.borrow_mut().set_thumbnail(png);
        }
    }

    pub fn take_requested_return_to_menu(&self) -> bool {
        self.pending_return_to_menu.replace(false)
    }

    pub fn report_load_failed(&self) {
        self.load_failed.set(true);
    }

    pub(crate) fn install_preview(&self, preview: super::menu_preview::MenuPreview) {
        *self.preview.borrow_mut() = Some(preview);
    }

    pub(crate) fn install_thumbnail_uploader(
        &self,
        uploader: radiance_scripting::services::sprite::SpriteUploader,
    ) {
        *self.thumbnail_uploader.borrow_mut() = Some(uploader);
    }

    pub(crate) fn install_sword_visuals(
        &self,
        assets: &super::asset_manager::AssetManager,
        uploader: radiance_scripting::services::sprite::SpriteUploader,
    ) {
        if self
            .data
            .as_ref()
            .is_some_and(|data| data.game() == crate::GameType::PAL3)
        {
            match super::sword_visuals::SwordVisuals::load(assets, uploader) {
                Ok(visuals) => *self.sword_visuals.borrow_mut() = Some(visuals),
                Err(error) => log::warn!("PAL3 Sword visuals unavailable: {error}"),
            }
        }
    }

    pub(crate) fn render_preview(
        &self,
        open: bool,
        deal: bool,
        justice_book: bool,
        engine: &mut dyn radiance::rendering::RenderingEngine,
    ) {
        if open != self.menu_was_open.replace(open) || !open {
            let png = if open {
                engine
                    .capture_last_frame()
                    .and_then(super::save_slots::encode_thumbnail)
            } else {
                None
            };
            self.state.borrow_mut().set_thumbnail(png);
        }
        if !open {
            self.effects.borrow_mut().clear();
        }
        if let Some(preview) = self.preview.borrow_mut().as_mut() {
            if let Some(visuals) = self.sword_visuals.borrow().as_ref() {
                preview.set_sword_texture(visuals.image(), visuals.revision());
            }
            preview.render(open || deal, justice_book, engine);
        }
    }

    pub(crate) fn request_justice_book_clip(&self, clip: super::menu_preview::BookClip) {
        if clip != super::menu_preview::BookClip::Cover {
            self.sounds.borrow_mut().push("wa016");
        }
        if let Some(preview) = self.preview.borrow().as_ref() {
            preview.request_justice_book_clip(clip);
        }
    }

    pub(crate) fn justice_book_frame(&self) -> (i32, bool) {
        self.preview
            .borrow()
            .as_ref()
            .map_or((0, false), |preview| preview.justice_book_frame())
    }

    pub fn take_menu_sounds(&self) -> Vec<&'static str> {
        std::mem::take(&mut *self.sounds.borrow_mut())
    }

    pub(super) fn queue_menu_sound(&self, cue: &'static str) {
        self.sounds.borrow_mut().push(cue);
    }

    pub(crate) fn equip_stat_deltas(&self, role: i32, slot: i32, candidate: i32) -> [i32; 4] {
        let Some(data) = self.data.as_deref() else {
            return [0; 4];
        };
        let Ok(slot) = usize::try_from(slot) else {
            return [0; 4];
        };
        let state = self.state.borrow();
        let Some(current) = state.stats().attributes(role, data) else {
            return [0; 4];
        };
        let replacement = (candidate > 0).then_some(candidate as u32);
        let Some(projected) =
            state
                .stats()
                .attributes_with_equipment(role, slot, replacement, data)
        else {
            return [0; 4];
        };
        [
            projected.attack - current.attack,
            projected.defense - current.defense,
            projected.speed - current.speed,
            projected.luck - current.luck,
        ]
    }

    pub(crate) fn item_func_sort_key(&self, id: i32) -> (i32, i32) {
        let Some(item) = self.data.as_deref().and_then(|data| data.item(id as u32)) else {
            return (0, id);
        };
        let magnitude: i32 = item.amounts.iter().map(|&v| i32::from(v)).sum();
        (magnitude, id)
    }

    fn save_audio_settings(&self) -> bool {
        let (mut config, path) = match &self.audio_persistence {
            AudioPersistence::Disabled => return false,
            AudioPersistence::UserConfig => (crate::config::YaobowConfig::load(), None),
            AudioPersistence::Path(path) => (
                crate::config::YaobowConfig::load_from_path(path),
                Some(path.as_path()),
            ),
        };
        config.audio.music_volume = self.audio_mix.music();
        config.audio.sound_volume = self.audio_mix.sound();
        let result = match path {
            Some(path) => config.save_to_path(path),
            None => config.save(),
        };
        match result {
            Ok(()) => true,
            Err(error) => {
                log::error!("Cannot persist PAL3 audio volume: {error}");
                false
            }
        }
    }
    pub(super) fn formation_hits_stage(&self, mouse: [f32; 2]) -> bool {
        self.preview
            .borrow()
            .as_ref()
            .is_some_and(|preview| preview.formation_hits_stage(mouse))
    }

    pub(super) fn pick_formation(
        &self,
        mouse: [f32; 2],
    ) -> Option<super::menu_preview::LineupPick> {
        self.preview.borrow().as_ref()?.pick_formation(mouse)
    }

    pub(super) fn lineup_strategy(
        &self,
        role: i32,
    ) -> Option<super::combat::battle::PlayerAiStrategy> {
        let state = self.state.borrow();
        let party = state.party();
        party
            .contains(role)
            .then(|| party.strategies[role as usize])
    }

    pub(super) fn click_lineup_strategy(&self, role: i32, option: usize) {
        let changed = self
            .state
            .borrow_mut()
            .party_mut()
            .toggle_lineup_strategy(role, option);
        self.queue_menu_sound(if changed { "wa001" } else { "wa004" });
    }

    pub(super) fn lineup_favor_rows(&self) -> Option<[Option<i32>; 2]> {
        if !self.is_pal3a() {
            return None;
        }
        let state = self.state.borrow();
        let party = state.party();
        (party.contains(0) && party.formation_slot(0) == Some(6))
            .then(|| [1, 2].map(|role| party.contains(role).then(|| state.favor(role))))
    }

    pub(super) fn lineup_favor_choice(&self) -> Option<i32> {
        self.lineup_favor_choice.get()
    }

    pub(super) fn toggle_lineup_favor_choice(&self, role: i32) {
        self.lineup_favor_choice
            .set((self.lineup_favor_choice.get() != Some(role)).then_some(role));
        self.queue_menu_sound("wa001");
    }

    pub(super) fn shop_item_preview_texture(&self, id: i32, selling: bool, equipment: bool) -> i32 {
        self.preview.borrow().as_ref().map_or(0, |preview| {
            preview.request_shop_item(id, selling, equipment)
        })
    }

    fn formation_state(
        &self,
        pitch: f32,
        selected_role: Option<i32>,
    ) -> super::menu_preview::FormationPreviewState {
        let state = self.state.borrow();
        let party = state.party();
        let mut slots = [None; 5];
        for (idx, slot) in slots.iter_mut().enumerate() {
            let role = idx as i32;
            if party.contains(role) {
                *slot = party.formation_slot(role);
            }
        }
        super::menu_preview::FormationPreviewState {
            slots,
            pitch,
            selected_role,
        }
    }

    pub(super) fn prepare_formation(&self, pitch: f32) {
        if let Some(preview) = self.preview.borrow_mut().as_mut() {
            preview.prepare_formation(self.formation_state(pitch, None));
        }
    }

    pub(super) fn render_formation(
        &self,
        pitch: f32,
        selected_role: Option<i32>,
        dt: f32,
    ) -> Option<i32> {
        self.preview
            .borrow_mut()
            .as_mut()?
            .render_formation(self.formation_state(pitch, selected_role), dt)
    }
}

impl IPal3MenuStateImpl for Pal3MenuState {
    fn status_opened(&self) {
        if let Some(data) = &self.data {
            self.state.borrow_mut().award_status_titles(data);
        }
    }

    fn native_page_preview_texture(&self, page: i32) -> i32 {
        if page == 0 {
            let item_id = self.state.borrow().last_title_item_id();
            return self
                .preview
                .borrow()
                .as_ref()
                .map_or(0, |preview| preview.request_status_title(item_id));
        }
        if page == 4 || (400..405).contains(&page) {
            let pitch = super::menu_preview::LINEUP_INITIAL_PITCH;
            self.prepare_formation(pitch);
            return self.render_formation(pitch, None, 0.).unwrap_or(0);
        }
        self.preview
            .borrow()
            .as_ref()
            .map_or(0, |preview| preview.request_page(page))
    }

    fn item_preview_texture(&self, id: i32, equipment: bool) -> i32 {
        self.preview
            .borrow()
            .as_ref()
            .map_or(0, |preview| preview.request(id, equipment))
    }

    fn request_return_to_menu(&self) -> bool {
        if !self.available() {
            return false;
        }
        self.pending_load.set(None);
        self.pending_return_to_menu.set(true);
        true
    }

    fn can_equip_item(&self, role: i32, slot: i32, id: i32) -> bool {
        self.data
            .as_ref()
            .is_some_and(|data| self.state.borrow().can_equip_item(role, slot, id, data))
    }

    fn equip_item(&self, role: i32, slot: i32, id: i32) -> bool {
        self.data
            .as_ref()
            .is_some_and(|data| self.state.borrow_mut().equip_item(role, slot, id, data))
    }

    fn item_use_scope(&self, id: i32) -> i32 {
        if id == 6407
            && self
                .data
                .as_ref()
                .is_some_and(|data| data.game() == crate::GameType::PAL3A)
        {
            // PAL3A 0x496e76 rejects kind 5 in CanUseItem; 0x4977e8 is a no-op.
            return 0;
        }
        if matches!(id, 6401 | 6407 | 6427) {
            return self.data.as_ref().map_or(0, |data| {
                data.item(id as u32).map_or(0, |item| {
                    if item.category == 3
                        && item.use_kind == if id == 6407 { 5 } else { 3 }
                        && item.use_context & 2 != 0
                        && item.use_scope == 2
                    {
                        2
                    } else {
                        0
                    }
                })
            });
        }
        self.data
            .as_ref()
            .map_or(0, |data| self.state.borrow().item_use_scope(id, data))
    }

    fn can_use_item(&self, role: i32, id: i32) -> bool {
        if id == 6401 {
            return role == -1
                && self.item_use_scope(id) == 2
                && self.bee_proc.get().is_some()
                && !self.pending_bee.get()
                && !self.pending_earth_pearl.get()
                && !self.pending_mouse.get()
                && self.state.borrow().inventory().contains(6401);
        }
        if id == 6407 {
            return role == -1
                && self.item_use_scope(id) == 2
                && self.mouse_available.get()
                && !self.pending_mouse.get()
                && !self.pending_bee.get()
                && !self.pending_earth_pearl.get()
                && self.state.borrow().inventory().contains(6407);
        }
        if id == 6427 {
            return role == -1
                && self.item_use_scope(id) == 2
                && self.earth_pearl_available.get()
                && !self.pending_earth_pearl.get()
                && !self.pending_bee.get()
                && !self.pending_mouse.get()
                && self.state.borrow().inventory().contains(6427);
        }
        if id == 6405 {
            let available = if self
                .data
                .as_ref()
                .is_some_and(|data| data.game() == crate::GameType::PAL3A)
            {
                self.adventure_scene.get()
            } else {
                self.earth_pearl_available.get()
            };
            if !available {
                return false;
            }
        }
        self.data
            .as_ref()
            .is_some_and(|data| self.state.borrow().can_use_item(role, id, data))
    }

    fn use_item(&self, role: i32, id: i32) -> bool {
        if id == 6401 {
            if !self.can_use_item(role, id) {
                return false;
            }
            self.pending_bee.set(true);
            return true;
        }
        if id == 6407 {
            if !self.can_use_item(role, id) {
                return false;
            }
            self.pending_mouse.set(true);
            return true;
        }
        if id == 6427 {
            if !self.can_use_item(role, id) {
                return false;
            }
            // Dispatch after p7 returns. Native 0x49e5fd never consumes this item.
            self.pending_earth_pearl.set(true);
            return true;
        }
        let Some(data) = self.data.as_ref() else {
            return false;
        };
        let mut state = self.state.borrow_mut();
        let roles: Vec<_> = state
            .party()
            .members()
            .filter(|&member| {
                (role == -1 || member == role)
                    && state.can_use_item(if role == -1 { -1 } else { member }, id, data)
            })
            .collect();
        if !state.use_item(role, id, data) {
            return false;
        }
        if let Some(item) = data.item(id as u32) {
            for role in roles {
                if item.use_scope != 2 || state.stats().item_applies(role, item, data) {
                    self.effects.borrow_mut().spawn(role as usize, item);
                }
            }
        }
        true
    }

    fn play_item_menu_sound(&self, accepted: bool) {
        self.sounds
            .borrow_mut()
            .push(if accepted { "wa002" } else { "wa004" });
    }

    fn play_save_browser_sound(&self, cue: i32) {
        if let Some(cue) = super::ui::SaveBrowserSound::ALL.get(cue as usize) {
            self.sounds.borrow_mut().push(cue.asset());
        } else {
            log::warn!("Unknown PAL3 save browser sound cue {cue}");
        }
    }

    fn paint_item_effects(
        &self,
        ui: ComRc<radiance::comdef::IUiHost>,
        atlas: ComRc<super::comdef::IPal3UiAtlas>,
        role: i32,
        x: f32,
        y: f32,
        scale: f32,
    ) {
        self.effects
            .borrow_mut()
            .paint(ui, atlas, role as usize, x, y, scale);
    }

    fn item_target_hint(&self, id: i32) -> i32 {
        let Some(data) = self.data.as_ref() else {
            return -1;
        };
        let Some(item) = data.item(id as u32) else {
            return -1;
        };
        let state = self.state.borrow();
        let target = state.stats().item_target(state.party(), item, data);
        target
            .filter(|&role| {
                state.party().contains(role)
                    && self.can_use_item(if item.use_scope == 2 { -1 } else { role }, id)
                    && state.stats().item_applies(role, item, data)
            })
            .unwrap_or(-1)
    }

    fn item_target_mask(&self, id: i32, role: i32, activating: bool) -> i32 {
        let Some(data) = self.data.as_ref() else {
            return 0;
        };
        let Some(item) = data.item(id as u32) else {
            return 0;
        };
        let scope = self.item_use_scope(id);
        let state = self.state.borrow();
        if scope == 0 || !state.inventory().contains(id as u32) {
            return 0;
        }
        let applies = |role| {
            if matches!(id, 6401 | 6407 | 6427) {
                self.can_use_item(-1, id)
            } else {
                state.stats().item_applies(role, item, data)
            }
        };
        let bit = |role| {
            if state.party().contains(role) {
                1 << role
            } else {
                0
            }
        };
        // Native tool activation (0x4a1112) bypasses recommendation scoring,
        // including its no-potential gate for permanent/level-up items.
        if activating && item.category == 3 {
            return state.party().members().find(|&r| applies(r)).map_or(0, bit);
        }
        if state.party().contains(role) {
            if item.category == 3 {
                return if applies(role) { bit(role) } else { 0 };
            }
            if scope == 2 {
                return state
                    .party()
                    .members()
                    .filter(|&r| applies(r))
                    .fold(0, |mask, r| mask | bit(r));
            }
            if applies(role) {
                return bit(role);
            }
        }
        let Some(target) = state.stats().item_target(state.party(), item, data) else {
            return 0;
        };
        if !applies(target) {
            return 0;
        }
        if scope == 2 {
            // 0x49c9b0 tests the recommended role, not each displayed role.
            state.party().members().fold(0, |mask, r| mask | bit(r))
        } else {
            bit(target)
        }
    }

    fn music_volume(&self) -> f32 {
        self.audio_mix.music()
    }

    fn sound_volume(&self) -> f32 {
        self.audio_mix.sound()
    }

    fn set_music_volume(&self, volume: f32) -> bool {
        self.audio_mix.set_music(volume)
    }

    fn set_sound_volume(&self, volume: f32) -> bool {
        self.audio_mix.set_sound(volume)
    }

    fn save_audio_settings(&self) -> bool {
        Pal3MenuState::save_audio_settings(self)
    }

    fn save_slots(&self) -> ComRc<super::comdef::IPal3SaveSlots> {
        super::save_slots::Pal3SaveSlots::snapshot_with_thumbnails(
            self.state.borrow().app_name(),
            self.thumbnail_uploader.borrow().as_ref(),
            Some(&self.scene_names),
        )
    }

    fn save_slot(&self, slot: i32) -> bool {
        let count = super::save_slots::slot_count_for(self.state.borrow().app_name());
        if !self.available() || !(1..=count).contains(&slot) || (self.is_pal3a() && slot == count) {
            log::warn!("PAL3 adventure cannot write save slot {slot} in this menu");
            return false;
        }
        if self.state.borrow().scene_name().is_none()
            || self.state.borrow().sub_scene_name().is_none()
        {
            return false;
        }
        self.capture_save_camera_snapshot();
        let state = self.state.borrow();
        match state.try_save(slot) {
            Ok(()) => true,
            Err(error) => {
                log::error!("Cannot save slot {slot}: {error}");
                false
            }
        }
    }

    fn delete_save_slot(&self, slot: i32) -> bool {
        if !self.available() || !self.is_pal3a() {
            log::warn!("PAL3 adventure cannot delete save slot {slot} in this menu");
            return false;
        }
        match super::save_slots::delete_slot(self.state.borrow().app_name(), slot) {
            Ok(()) => true,
            Err(error) => {
                log::warn!("Failed to delete save slot {slot}: {error}");
                false
            }
        }
    }

    fn request_load(&self, slot: i32) -> bool {
        let count = super::save_slots::slot_count_for(self.state.borrow().app_name());
        if !self.available() || !(1..=count).contains(&slot) {
            return false;
        }
        if PersistentState::try_load(self.state.borrow().app_name(), slot).is_err() {
            return false;
        }
        self.pending_load.set(Some(slot));
        self.load_failed.set(false);
        true
    }

    fn take_load_failed(&self) -> bool {
        self.load_failed.replace(false)
    }

    fn available(&self) -> bool {
        self.data.is_some()
    }

    fn is_pal3a(&self) -> bool {
        self.data
            .as_ref()
            .is_some_and(|data| data.game() == crate::GameType::PAL3A)
    }

    fn menu_page_available(&self, page: i32) -> bool {
        self.data.as_ref().is_some_and(|data| {
            if data.game() == crate::GameType::PAL3A {
                matches!(page, 0..=5 | 7)
            } else {
                match page {
                    5 => self.state.borrow().menu_features().sword,
                    6 => self.state.borrow().menu_features().handbook,
                    _ => (0..=7).contains(&page),
                }
            }
        })
    }

    fn sword_skill_enabled(&self) -> bool {
        self.data
            .as_ref()
            .is_some_and(|data| data.game() == crate::GameType::PAL3)
            && self.state.borrow().sword_skill()
    }

    fn sword_page_enabled(&self, page: i32) -> bool {
        self.state.borrow().sword_page_enabled(page)
    }

    fn sword_skill_click(&self) -> bool {
        if !self.sword_skill_enabled() {
            return false;
        }
        let allowed = !self.adventure_scene.get()
            && !self
                .state
                .borrow()
                .scene_name()
                .is_some_and(|name| name.eq_ignore_ascii_case("Q14"));
        self.sounds
            .borrow_mut()
            .push(if allowed { "wa001" } else { "wa002" });
        if allowed {
            self.pending_sword_flight.set(true);
        }
        allowed
    }

    fn sword_skill_notice(&self) -> &str {
        if self.adventure_scene.get() {
            "迷宫中不可使用"
        } else if self
            .state
            .borrow()
            .scene_name()
            .is_some_and(|name| name.eq_ignore_ascii_case("Q14"))
        {
            "不可使用"
        } else {
            ""
        }
    }

    fn sword_cultivation(&self, element: i32, field: i32) -> bool {
        self.data
            .as_ref()
            .is_some_and(|data| data.game() == crate::GameType::PAL3)
            && self.state.borrow().sword_cultivation(element, field)
    }

    fn sword_purify_start(&self, element: i32, positive: bool) -> bool {
        if self.sword_purification.borrow().is_some()
            || !self
                .data
                .as_ref()
                .is_some_and(|data| data.game() == crate::GameType::PAL3)
            || !(0..5).contains(&element)
        {
            return false;
        }
        let mut state = self.state.borrow_mut();
        if state
            .stats()
            .character(0)
            .and_then(|role| role.equipment()[5])
            != Some(6603)
            || state.inventory().quantity(6408) == 0
            || state.sword_cultivation(element, 0)
            || state.sword_cultivation(element, if positive { 1 } else { 2 })
        {
            return false;
        }
        // Retail side selection writes the equipped element before purification.
        state.stats_mut().select_magic_sword_element(element);
        *self.sword_purification.borrow_mut() = Some(SwordPurification {
            element,
            positive,
            ..Default::default()
        });
        true
    }

    fn sword_purify_active(&self) -> bool {
        self.sword_purification.borrow().is_some()
    }

    fn sword_purify_result(&self, element: i32, positive: bool, result: i32) -> i32 {
        let mut pending = self.sword_purification.borrow_mut();
        let Some(purify) = pending.as_ref() else {
            return -1;
        };
        if purify.element != element || purify.positive != positive {
            return -1;
        }
        if !matches!(result, 0 | 1) {
            return -1;
        }
        let mut state = self.state.borrow_mut();
        if result == 0 {
            if state.inventory().quantity(6408) == 0 {
                return -1;
            }
            if purify.total > 0 {
                let Some(data) = self.data.as_ref() else {
                    return -1;
                };
                let count = state.sword_cultivation_count();
                let completed = Self::completed_sword_elements(&state);
                state
                    .stats_mut()
                    .cultivate_magic_sword(data, &purify.stock, count, completed);
            }
            state.consume_world_item(6408);
            state.record_sword_cultivation(element, positive);
            if let Some(visuals) = self.sword_visuals.borrow_mut().as_mut() {
                visuals.start(element, positive);
            }
            *pending = None;
        } else {
            state.fail_sword_cultivation(element);
        }
        result
    }

    fn sword_purify_cancel(&self) {
        if let Some(purify) = self.sword_purification.borrow_mut().take() {
            let mut state = self.state.borrow_mut();
            for (id, count) in purify.stock {
                state.inventory_mut().add_stack(id, count);
            }
        }
    }

    fn sword_purify_confirm(&self) -> bool {
        let purify = self.sword_purification.borrow();
        let Some(purify) = purify.as_ref() else {
            return false;
        };
        if purify.total <= 0 {
            return false;
        }
        self.state
            .borrow_mut()
            .confirm_sword_cultivation(purify.element);
        self.sounds.borrow_mut().push("wa003");
        true
    }

    fn sword_stock_count(&self, category: i32) -> i32 {
        let Some(data) = self.data.as_ref() else {
            return 0;
        };
        let Some(category) = SWORD_STOCK_CATEGORIES.get(category as usize) else {
            return 0;
        };
        self.state
            .borrow()
            .inventory()
            .stacks()
            .iter()
            .filter(|stack| {
                stack.count > 0
                    && data
                        .item(stack.id)
                        .is_some_and(|item| item.category == *category)
            })
            .count() as i32
    }

    fn sword_stock_item(&self, category: i32, index: i32) -> i32 {
        let Some(data) = self.data.as_ref() else {
            return 0;
        };
        let Some(category) = SWORD_STOCK_CATEGORIES.get(category as usize) else {
            return 0;
        };
        let Ok(index) = usize::try_from(index) else {
            return 0;
        };
        self.state
            .borrow()
            .inventory()
            .stacks()
            .iter()
            .filter(|stack| {
                stack.count > 0
                    && data
                        .item(stack.id)
                        .is_some_and(|item| item.category == *category)
            })
            .nth(index)
            .map_or(0, |stack| stack.id as i32)
    }

    fn sword_stock_quantity(&self, id: i32) -> i32 {
        let Ok(id) = u32::try_from(id) else {
            return 0;
        };
        self.sword_purification
            .borrow()
            .as_ref()
            .and_then(|purify| {
                purify
                    .stock
                    .iter()
                    .find(|(stock, _)| *stock == id)
                    .map(|(_, count)| *count)
            })
            .unwrap_or(0)
    }

    fn sword_stock_total(&self) -> i32 {
        self.sword_purification
            .borrow()
            .as_ref()
            .map_or(0, |purify| purify.total)
    }

    fn sword_stock_add(&self, id: i32) -> bool {
        let Ok(id) = u32::try_from(id) else {
            return false;
        };
        let Some(item) = self.data.as_ref().and_then(|data| data.item(id)) else {
            return false;
        };
        if !SWORD_STOCK_CATEGORIES.contains(&item.category) || item.sword_cost <= 0 {
            return false;
        }
        let mut purify = self.sword_purification.borrow_mut();
        let Some(purify) = purify.as_mut() else {
            return false;
        };
        if purify.total + item.sword_cost > 300 || purify.stock.len() >= 99 {
            return false;
        }
        let mut state = self.state.borrow_mut();
        if !state.consume_world_item(id) {
            return false;
        }
        if let Some((_, count)) = purify.stock.iter_mut().find(|(stock, _)| *stock == id) {
            *count += 1;
        } else {
            purify.stock.push((id, 1));
        }
        purify.total += item.sword_cost;
        true
    }

    fn sword_stock_remove(&self, id: i32) -> bool {
        let Ok(id) = u32::try_from(id) else {
            return false;
        };
        let Some(item) = self.data.as_ref().and_then(|data| data.item(id)) else {
            return false;
        };
        let mut purify = self.sword_purification.borrow_mut();
        let Some(purify) = purify.as_mut() else {
            return false;
        };
        let Some(index) = purify.stock.iter().position(|(stock, _)| *stock == id) else {
            return false;
        };
        purify.stock[index].1 -= 1;
        if purify.stock[index].1 == 0 {
            purify.stock.remove(index);
        }
        purify.total = (purify.total - item.sword_cost).max(0);
        self.state.borrow_mut().inventory_mut().add_stack(id, 1);
        true
    }

    fn sword_visual_texture(&self, active: bool, positive: bool, now: i32) -> i32 {
        self.sword_visuals
            .borrow_mut()
            .as_mut()
            .map_or(0, |visuals| visuals.update(active, positive, now))
    }

    fn sword_visual_particle(&self, index: i32, field: i32) -> i32 {
        self.sword_visuals
            .borrow()
            .as_ref()
            .map_or(0, |visuals| visuals.particle(index, field))
    }

    fn controlled_role(&self) -> i32 {
        self.state.borrow().role_controlled()
    }

    fn member_count(&self) -> i32 {
        self.state.borrow().party().members().count() as i32
    }

    fn member_role(&self, index: i32) -> i32 {
        self.state
            .borrow()
            .party()
            .members()
            .nth(index as usize)
            .unwrap_or(-1)
    }

    fn formation_slot(&self, role: i32) -> i32 {
        self.state
            .borrow()
            .party()
            .formation_slot(role)
            .map_or(0, i32::from)
    }

    fn set_formation_slot(&self, role: i32, slot: i32) -> bool {
        self.state
            .borrow_mut()
            .party_mut()
            .set_formation_slot(role, slot)
    }

    fn set_controlled_role(&self, role: i32) -> bool {
        // Retail field Lineup checks the current SCN category before changing leader
        // (PAL3 0x4860c5; PAL3A 0x483bce).
        if !self.adventure_scene.get() {
            return false;
        }
        let mut state = self.state.borrow_mut();
        if !state.party().contains(role) {
            return false;
        }
        state.set_role_controlled(role);
        true
    }

    fn money(&self) -> i32 {
        self.state.borrow().money()
    }

    fn play_seconds(&self) -> i32 {
        self.state.borrow().play_seconds()
    }

    fn role_value(&self, role: i32, field: i32) -> i32 {
        let Some(data) = self.data.as_deref() else {
            return 0;
        };
        let state = self.state.borrow();
        let Some(character) = state.stats().character(role) else {
            return 0;
        };
        let attributes = state.stats().attributes(role, data).unwrap();
        let current = character.current();
        match field {
            0 => character.level(),
            1 => character.experience(),
            2 if character.level() < 99 => data
                .experience_threshold(character.level() + 1)
                .saturating_sub(character.experience())
                .max(0),
            3 => current.hp,
            4 => current.qi,
            5 => current.mp,
            6 => attributes.hp,
            7 => attributes.qi,
            8 => attributes.mp,
            9 => attributes.attack,
            10 => attributes.defense,
            11 => attributes.speed,
            12 => attributes.luck,
            13..=17 => attributes.elements[(field - 13) as usize],
            _ => 0,
        }
    }

    fn equipment_item(&self, role: i32, slot: i32) -> i32 {
        self.state
            .borrow()
            .stats()
            .character(role)
            .and_then(|character| character.equipment().get(slot as usize))
            .copied()
            .flatten()
            .unwrap_or(0) as i32
    }

    fn inventory_count(&self) -> i32 {
        self.state.borrow().inventory().stacks().len() as i32
    }

    fn inventory_item(&self, index: i32) -> i32 {
        self.state
            .borrow()
            .inventory()
            .stacks()
            .get(index as usize)
            .map_or(0, |stack| stack.id as i32)
    }

    fn inventory_quantity(&self, index: i32) -> i32 {
        self.state
            .borrow()
            .inventory()
            .stacks()
            .get(index as usize)
            .map_or(0, |stack| stack.count)
    }

    fn item_name(&self, id: i32) -> &str {
        self.data
            .as_ref()
            .and_then(|data| data.item(id as u32))
            .map_or("", |item| item.name.as_str())
    }

    fn item_description(&self, id: i32) -> &str {
        self.descriptions
            .get(&(id as u32))
            .map_or("", String::as_str)
    }

    fn item_price(&self, id: i32) -> i32 {
        self.data
            .as_ref()
            .and_then(|data| data.item(id as u32))
            .map_or(0, |item| item.price)
    }

    fn item_category(&self, id: i32) -> i32 {
        self.data
            .as_ref()
            .and_then(|data| data.item(id as u32))
            .map_or(0, |item| item.category as i32)
    }

    fn magic_count(&self, role: i32, category: i32) -> i32 {
        if category == 7 {
            self.composition_products(role).count() as i32
        } else {
            self.spells(role, category).count() as i32
        }
    }

    fn magic_item(&self, role: i32, category: i32, index: i32) -> i32 {
        let Ok(index) = usize::try_from(index) else {
            return 0;
        };
        if category == 7 {
            self.composition_products(role).nth(index).unwrap_or(0)
        } else {
            self.spells(role, category)
                .nth(index)
                .map_or(0, |magic| magic.id as i32)
        }
    }

    fn composition_ingredient(&self, product: i32, slot: i32) -> i32 {
        use super::composition::{RECIPES, recipe_index};
        recipe_index(product)
            .and_then(|index| RECIPES[index as usize].ingredients.get(slot as usize))
            .copied()
            .unwrap_or(0)
    }

    fn composition_percent(&self, role: i32, product: i32) -> i32 {
        self.learned_recipe(role, product).map_or(0, |index| {
            composition::percent(self.state.borrow().composition_rates[index][role as usize])
        })
    }

    fn journal_count(&self) -> i32 {
        if self.is_pal3a() {
            self.state.borrow().task_journal().len() as i32
        } else {
            0
        }
    }

    fn journal_task(&self, index: i32) -> i32 {
        if !self.is_pal3a() {
            return 0;
        }
        self.state
            .borrow()
            .task_journal()
            .display_entry(index as usize)
            .map_or(0, |entry| entry.id as i32)
    }

    fn journal_title(&self, id: i32) -> &str {
        self.data
            .as_ref()
            .and_then(|data| data.task(id as u32))
            .map_or("", |task| task.title.as_str())
    }

    fn journal_description(&self, id: i32) -> &str {
        self.data
            .as_ref()
            .and_then(|data| data.task(id as u32))
            .map_or("", |task| task.description.as_str())
    }

    fn journal_kind(&self, index: i32) -> i32 {
        match self
            .state
            .borrow()
            .task_journal()
            .display_entry(index as usize)
        {
            Some(entry) if entry.group != 0 && entry.finished => 2,
            Some(entry) if entry.group != 0 => 1,
            _ => 0,
        }
    }

    fn magic_name(&self, id: i32) -> &str {
        self.data
            .as_ref()
            .and_then(|data| data.magic(id as u32))
            .map_or("", |magic| magic.name.as_str())
    }

    fn magic_description(&self, id: i32) -> &str {
        self.magic_descriptions
            .get(&(id as u32))
            .map_or("", String::as_str)
    }

    fn magic_level(&self, role: i32, id: i32) -> i32 {
        let Some(definition) = self.data.as_ref().and_then(|data| data.magic(id as u32)) else {
            return 0;
        };
        self.state
            .borrow()
            .magic()
            .progress(role, id as u32)
            .map_or(0, |progress| {
                if definition.kind == 0 {
                    1
                } else {
                    i32::from(progress.level.min(3)) + 1
                }
            })
    }

    fn field_magic_scope(&self, id: i32) -> i32 {
        self.data
            .as_ref()
            .and_then(|data| data.magic(id as u32))
            .map_or(0, PersistentState::field_magic_scope)
    }

    fn field_magic_targets(&self, caster: i32, id: i32) -> i32 {
        let Some(data) = self.data.as_deref() else {
            return 0;
        };
        data.magic(id as u32).map_or(0, |spell| {
            self.state.borrow().field_magic_targets(caster, spell, data)
        })
    }

    fn field_magic_target(&self, caster: i32, id: i32) -> i32 {
        self.data
            .as_ref()
            .and_then(|data| {
                self.state
                    .borrow()
                    .field_magic_target(caster, data.magic(id as u32)?, data)
            })
            .unwrap_or(-2)
    }

    fn cast_field_magic(&self, caster: i32, id: i32, target: i32) -> i32 {
        let Some(data) = self.data.as_deref() else {
            return 0;
        };
        let Some(spell) = data.magic(id as u32) else {
            return 0;
        };
        let mut state = self.state.borrow_mut();
        let level_before = state.magic().progress(caster, spell.id).map(|p| p.level);
        if !state.cast_field_magic(caster, target, spell, data, || {
            GlobalState::draw_adventure_rng(&self.adventure_rng)
        }) {
            return 0;
        }
        // Ordinary party recovery rechecks eligibility after settlement unless a rank-up
        // has dismissed targeting (PAL3 0x489a39..0x489b59, PAL3A 0x48679e..0x4868b9).
        if target == -1
            && spell.prerequisite == -1
            && spell.resource_amounts[0] > 0
            && state.magic().progress(caster, spell.id).map(|p| p.level) == level_before
            && state.field_magic_targets(caster, spell, data) != 0
        {
            2
        } else {
            1
        }
    }

    fn handbook_count(&self, category: i32) -> i32 {
        self.handbook_ids(category).len() as i32
    }

    fn handbook_id(&self, category: i32, index: i32) -> i32 {
        usize::try_from(index)
            .ok()
            .and_then(|index| self.handbook_ids(category).get(index).copied())
            .unwrap_or(0) as i32
    }

    fn handbook_name(&self, id: i32) -> &str {
        self.data
            .as_ref()
            .and_then(|data| data.combat_role(u32::try_from(id).ok()?))
            .map_or("", |role| role.name.as_str())
    }

    fn handbook_description(&self, id: i32) -> &str {
        self.data
            .as_ref()
            .and_then(|data| data.combat_role(u32::try_from(id).ok()?))
            .map_or("", |role| role.description.as_str())
    }

    fn handbook_attribute(&self, id: i32, index: i32) -> i32 {
        if index == 11 {
            return self
                .data
                .as_ref()
                .and_then(|data| data.combat_role(u32::try_from(id).ok()?))
                .map_or(0, |role| role.experience);
        }
        let pal3 = self
            .data
            .as_ref()
            .is_some_and(|data| data.game() == crate::GameType::PAL3);
        let attribute = match index {
            0 => 0,
            1 => 2,
            2 => 7,
            3 => 8,
            4 if pal3 => 10,
            5 if pal3 => 9,
            4 => 9,
            5 => 10,
            6 => 11,
            7 => 3,
            8 => 4,
            9 => 5,
            10 => 6,
            _ => return 0,
        };
        self.data
            .as_ref()
            .and_then(|data| data.combat_role(u32::try_from(id).ok()?))
            .map_or(0, |role| role.attributes[attribute])
    }

    fn handbook_spell(&self, id: i32, index: i32) -> i32 {
        let index = usize::try_from(index).ok().filter(|&index| index < 4);
        self.data
            .as_ref()
            .and_then(|data| data.combat_role(u32::try_from(id).ok()?))
            .and_then(|role| index.map(|index| role.spells[index]))
            .unwrap_or(0) as i32
    }

    fn handbook_preview_texture(&self, id: i32) -> i32 {
        if !self
            .state
            .borrow()
            .handbook_records()
            .contains(&u32::try_from(id).unwrap_or(0))
        {
            return 0;
        }
        self.preview
            .borrow()
            .as_ref()
            .map_or(0, |preview| preview.request_handbook(id))
    }

    fn handbook_turn(&self, direction: i32) -> i32 {
        if self.is_pal3a() {
            return 0;
        }
        self.preview
            .borrow()
            .as_ref()
            .map_or(0, |preview| preview.request_handbook_turn(direction))
    }
}

impl Pal3MenuState {
    fn handbook_ids(&self, category: i32) -> Vec<u32> {
        let kind = match category {
            0 => 4,
            1 => 3,
            2 => 5,
            3 => 2,
            4 => 1,
            5 => 6,
            _ => return Vec::new(),
        };
        let Some(data) = self.data.as_ref() else {
            return Vec::new();
        };
        self.state
            .borrow()
            .handbook_records()
            .iter()
            .copied()
            .filter(|id| data.combat_role(*id).is_some_and(|role| role.kind == kind))
            .collect()
    }
}

fn clean_description(text: &str) -> String {
    text.chars().filter(|&ch| ch != '$' && ch != '\r').collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::openpal3::{
        loaders::stats::{test_data, test_data_with_items, test_data_with_magic},
        states::stats::Resource,
    };
    use std::sync::atomic::{AtomicUsize, Ordering};

    static TEST_PATH_ID: AtomicUsize = AtomicUsize::new(0);

    #[test]
    fn native_inventory_arrows_distinguish_tools_recommendations_and_portrait_selection() {
        use fileformats::pal3::gdb::ItemDefinition;
        let medicine = ItemDefinition {
            id: 6201,
            category: 1,
            use_scope: 1,
            use_context: 2,
            amounts: [100, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
            ..Default::default()
        };
        let data = Rc::new(test_data_with_items(&[
            medicine.clone(),
            ItemDefinition {
                id: 6209,
                use_scope: 2,
                ..medicine.clone()
            },
            ItemDefinition {
                id: 6414,
                category: 3,
                use_kind: 12,
                ..medicine.clone()
            },
            ItemDefinition {
                id: 6426,
                category: 3,
                use_kind: 15,
                amounts: [0; 12],
                ..medicine.clone()
            },
            ItemDefinition {
                id: 6410,
                category: 3,
                use_kind: 8,
                ..medicine
            },
        ]));
        let state = Rc::new(RefCell::new(PersistentState::new("test".into())));
        {
            let mut state = state.borrow_mut();
            state.party_mut().set_in_team(1, true);
            state.stats_mut().fill_all_resources(&data);
            state.stats_mut().set_resource(0, Resource::Hp, 70, &data);
            state.stats_mut().set_resource(1, Resource::Hp, 1, &data);
            for id in [6201, 6209, 6414, 6426, 6410] {
                state.grant_world_item(id, &data);
            }
        }
        let ui = Pal3MenuState::create(state.clone(), Some(data.clone()));
        assert_eq!(ui.item_target_hint(6201), 1);
        assert_eq!(ui.item_target_mask(6201, -1, true), 2);
        assert_eq!(ui.item_target_mask(6414, -1, true), 1);
        assert_eq!(ui.item_target_mask(6414, -1, false), 2);
        assert_eq!(ui.item_target_mask(6201, 0, false), 1);
        assert_eq!(ui.item_target_mask(6209, -1, true), 3);
        state.borrow_mut().stats_mut().fill_all_resources(&data);
        state
            .borrow_mut()
            .stats_mut()
            .set_resource(0, Resource::Hp, 70, &data);
        assert_eq!(ui.item_target_mask(6209, -1, true), 3);
        assert_eq!(ui.item_target_mask(6209, 1, false), 1);
        assert_eq!(ui.item_target_mask(6201, 1, false), 1);
        assert_eq!(ui.item_target_mask(6414, 1, false), 0);
        state.borrow_mut().party_mut().set_in_team(0, false);
        assert_eq!(ui.item_target_mask(6426, -1, true), 2);
        assert_eq!(ui.item_target_mask(6426, -1, false), 0);
        assert_eq!(ui.item_target_mask(6410, -1, true), 0);
        assert_eq!(ui.item_target_mask(99999, -1, true), 0);
        state.borrow_mut().remove_item(6426, &data);
        assert_eq!(ui.item_target_mask(6426, -1, true), 0);
        assert_eq!(state.borrow().inventory().quantity(6410), 1);
    }

    #[test]
    fn terrain_poison_enables_matching_remedy_portrait_until_use() {
        use fileformats::pal3::gdb::ItemDefinition;
        use radiance::math::Vec3;

        let mut remedy = ItemDefinition {
            id: 6226,
            category: 1,
            use_scope: 1,
            use_context: 3,
            ..Default::default()
        };
        remedy.conditions[2] = 2;
        for game in [crate::GameType::PAL3, crate::GameType::PAL3A] {
            let data = Rc::new(test_data_with_items(&[remedy.clone()]).with_game_for_test(game));
            let mut state = PersistentState::new(game.app_name().into());
            state.party_mut().set_in_team(1, true);
            state.set_role_controlled(1);
            state.arm_field_poison(6, Vec3::new(0., 0., 0.));
            state.grant_world_item(6226, &data);
            state.grant_world_item(6226, &data);
            let state = Rc::new(RefCell::new(state));
            let ui = Pal3MenuState::create(state.clone(), Some(data));
            assert_eq!(ui.item_target_hint(6226), 1);
            assert_eq!(ui.item_target_mask(6226, -1, true), 1 << 1);
            assert!(!ui.use_item(0, 6226));
            assert!(ui.use_item(1, 6226));
            assert_eq!(ui.item_target_mask(6226, -1, true), 0);
            assert!(!state.borrow().has_field_poison());
            assert_eq!(state.borrow().inventory().quantity(6226), 1);
        }
    }

    #[test]
    fn native_skill_catalog_filters_roles_schools_and_remains_read_only() {
        let mut spells = vec![];
        for (id, kind, elements) in [
            (302, 3, [false, false, true, false, false]),
            (301, 2, [false, false, true, false, false]),
            (316, 2, [true, false, false, false, false]),
            (311, 2, [false, false, false, true, false]),
            (330, 1, [true, true, false, false, false]),
            (4101, 0, [false; 5]),
            (2209, 4, [false; 5]),
        ] {
            spells.push(MagicDefinition {
                id,
                kind,
                elements,
                name: format!("Name{id}"),
                description: "$Detail".into(),
                usable_by: [true, id != 301 && id != 4101, true, true, true],
                ..Default::default()
            });
        }
        let data = Rc::new(test_data_with_magic(&spells));
        let state = Rc::new(RefCell::new(PersistentState::new("test".into())));
        assert!(state.borrow_mut().magic_mut().learn(0, 4101, &data));
        let books: Vec<_> = (6409..=6413)
            .map(|id| fileformats::pal3::gdb::ItemDefinition {
                id,
                category: 3,
                use_kind: (id - 6402) as u8,
                use_scope: 1,
                use_context: 2,
                usable_by: [true; 5],
                ..Default::default()
            })
            .collect();
        let book_data = Rc::new(test_data_with_items(&books));
        for book in &books {
            state
                .borrow_mut()
                .grant_world_item(book.id as i32, &book_data);
        }
        let before = serde_json::to_string(&*state.borrow()).unwrap();
        let ui = Pal3MenuState::create(state.clone(), Some(data));
        assert_eq!(ui.magic_count(0, 4), 1);
        assert_eq!(ui.magic_item(0, 4, 0), 301);
        assert_eq!(ui.magic_item(0, 4, 1), 0);
        assert_eq!(ui.magic_count(1, 4), 0);
        assert_eq!(ui.magic_item(1, 4, 0), 0);
        assert_eq!(ui.magic_item(0, 1, 0), 0);
        assert_eq!(ui.magic_item(0, 3, 0), 0);
        assert_eq!(ui.magic_item(0, 6, 0), 0);
        assert_eq!(ui.magic_item(0, 0, 0), 4101);
        assert_eq!(ui.magic_count(1, 0), 0);
        assert_eq!(ui.magic_count(0, 7), 0);
        assert_eq!(ui.magic_name(301), "Name301");
        assert_eq!(ui.magic_description(301), "Detail");
        assert_eq!(ui.magic_level(0, 301), 1);
        assert_eq!(ui.magic_level(0, 302), 0);
        assert_eq!(ui.magic_level(0, 4101), 1);
        for (role, category, index) in [
            (-1, 4, 0),
            (5, 4, 0),
            (0, -1, 0),
            (0, 8, 0),
            (0, 4, -1),
            (0, 4, 2),
        ] {
            assert_eq!(ui.magic_item(role, category, index), 0);
        }
        assert_eq!(ui.magic_level(-1, 301), 0);
        assert_eq!(ui.magic_name(-1), "");
        let book_ui = Pal3MenuState::create(state.clone(), Some(book_data));
        for book in &books {
            assert!(!book_ui.can_use_item(0, book.id as i32));
            assert!(!book_ui.use_item(0, book.id as i32));
            assert_eq!(state.borrow().inventory().quantity(book.id), 1);
        }
        assert_eq!(serde_json::to_string(&*state.borrow()).unwrap(), before);
    }

    fn isolated_config_path(name: &str) -> PathBuf {
        let id = TEST_PATH_ID.fetch_add(1, Ordering::Relaxed);
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/test-data")
            .join(format!("pal3-audio-{name}-{}-{id}", std::process::id()))
            .join("yaobow.toml")
    }

    #[test]
    fn unavailable_service_never_requires_the_pal3_database() {
        let ui = Pal3MenuState::create(
            Rc::new(RefCell::new(PersistentState::new("test".into()))),
            None,
        );
        assert!(!ui.available());
        assert_eq!(ui.role_value(0, 6), 0);
        assert_eq!(ui.item_name(82201), "");
        assert_eq!(ui.item_description(82201), "");
        assert!(!ui.can_equip_item(0, 5, 82201));
        assert!(!ui.equip_item(0, 5, 82201));
        assert_eq!(ui.item_use_scope(6201), 0);
        assert!(!ui.can_use_item(0, 6201));
        assert!(!ui.use_item(0, 6201));
        assert_eq!(ui.music_volume(), 1.0);
        assert_eq!(ui.sound_volume(), 1.0);
        assert!(ui.set_music_volume(0.25));
        assert!(ui.set_sound_volume(2.0));
        assert_eq!(ui.music_volume(), 0.25);
        assert_eq!(ui.sound_volume(), 1.0);
        assert!(!ui.set_music_volume(f32::NAN));
        assert_eq!(ui.music_volume(), 0.25);
        assert!(!ui.save_audio_settings());
    }

    fn earth_pearl_data() -> Rc<StatsData> {
        Rc::new(test_data_with_items(&[
            fileformats::pal3::gdb::ItemDefinition {
                id: 6427,
                category: 3,
                use_kind: 3,
                use_scope: 2,
                use_context: 2,
                ..Default::default()
            },
        ]))
    }

    #[test]
    fn mouse_search_consumes_only_on_dispatch_and_drops_stale_requests() {
        let data = Rc::new(test_data_with_items(&[
            fileformats::pal3::gdb::ItemDefinition {
                id: 6407,
                category: 3,
                use_kind: 5,
                use_scope: 2,
                use_context: 2,
                ..Default::default()
            },
        ]));
        let state = Rc::new(RefCell::new(PersistentState::new("test".into())));
        state.borrow_mut().grant_world_item(6407, &data);
        state.borrow_mut().grant_world_item(6407, &data);
        let ui = Pal3MenuState::create(state.clone(), Some(data.clone()));
        let menu = ui.inner::<Pal3MenuState>();
        assert!(!ui.use_item(-1, 6407));
        menu.set_treasure_mouse_context(true);
        assert!(!ui.use_item(0, 6407));
        assert!(ui.use_item(-1, 6407));
        assert!(!ui.use_item(-1, 6407));
        assert_eq!(state.borrow().inventory().quantity(6407), 2);
        menu.set_treasure_mouse_context(false);
        assert!(!menu.take_treasure_mouse_request());
        assert_eq!(state.borrow().inventory().quantity(6407), 2);
        menu.set_treasure_mouse_context(true);
        assert!(ui.use_item(-1, 6407));
        let stats_before = serde_json::to_value(state.borrow().stats()).unwrap();
        assert!(menu.take_treasure_mouse_request());
        assert!(!menu.take_treasure_mouse_request());
        assert_eq!(state.borrow().inventory().quantity(6407), 1);
        assert_eq!(
            serde_json::to_value(state.borrow().stats()).unwrap(),
            stats_before
        );
        let restored: PersistentState =
            serde_json::from_str(&serde_json::to_string(&*state.borrow()).unwrap()).unwrap();
        assert_eq!(restored.inventory().quantity(6407), 1);
        assert!(ui.use_item(-1, 6407));
        state.borrow_mut().remove_item(6407, &data);
        assert!(!menu.take_treasure_mouse_request());
    }

    #[test]
    fn bee_requires_a_usable_scene_route_and_consumes_only_when_dispatched() {
        let data = Rc::new(test_data_with_items(&[
            fileformats::pal3::gdb::ItemDefinition {
                id: 6401,
                category: 3,
                use_kind: 3,
                use_scope: 2,
                use_context: 2,
                ..Default::default()
            },
            fileformats::pal3::gdb::ItemDefinition {
                id: 6427,
                category: 3,
                use_kind: 3,
                use_scope: 2,
                use_context: 2,
                ..Default::default()
            },
        ]));
        let state = Rc::new(RefCell::new(PersistentState::new("test".into())));
        let ui = Pal3MenuState::create(state.clone(), Some(data.clone()));
        let menu = ui.inner::<Pal3MenuState>();
        menu.set_bee_context(2, Some(2102), true);
        assert!(!ui.use_item(-1, 6401));
        state.borrow_mut().grant_world_item(6401, &data);
        state.borrow_mut().grant_world_item(6427, &data);
        for (category, proc, model) in [
            (1, Some(2102), true),
            (2, None, true),
            (2, Some(2102), false),
        ] {
            menu.set_bee_context(category, proc, model);
            assert!(!ui.use_item(-1, 6401));
            assert_eq!(menu.take_bee_request(), None);
            assert_eq!(state.borrow().inventory().quantity(6401), 1);
        }
        menu.set_bee_context(2, Some(2102), true);
        menu.set_earth_pearl_context(2, "m01", true);
        assert!(!ui.use_item(0, 6401));
        assert!(ui.use_item(-1, 6401));
        assert!(!ui.use_item(-1, 6401));
        assert!(!ui.use_item(-1, 6427));
        assert_eq!(state.borrow().inventory().quantity(6401), 1);
        let before = state.borrow().stats().clone();
        assert_eq!(menu.take_bee_request(), Some(2102));
        assert_eq!(menu.take_bee_request(), None);
        assert!(!state.borrow().inventory().contains(6401));
        assert_eq!(
            serde_json::to_value(state.borrow().stats()).unwrap(),
            serde_json::to_value(&before).unwrap()
        );
        let restored: PersistentState =
            serde_json::from_str(&serde_json::to_string(&*state.borrow()).unwrap()).unwrap();
        assert!(!restored.inventory().contains(6401));
        assert!(restored.inventory().contains(6427));

        state.borrow_mut().grant_world_item(6401, &data);
        assert!(ui.use_item(-1, 6401));
        menu.set_bee_context(2, None, true);
        assert_eq!(menu.take_bee_request(), None);
        assert_eq!(state.borrow().inventory().quantity(6401), 1);
        menu.set_bee_context(2, Some(2102), true);
        assert_eq!(menu.take_bee_request(), None);
        assert!(ui.use_item(-1, 6401));
        state.borrow_mut().remove_item(6401, &data);
        assert_eq!(menu.take_bee_request(), None);
    }

    #[test]
    fn earth_pearl_requires_native_maze_context_and_queues_a_reusable_action() {
        let data = earth_pearl_data();
        let state = Rc::new(RefCell::new(PersistentState::new("test".into())));
        let ui = Pal3MenuState::create(state.clone(), Some(data.clone()));
        let menu = ui.inner::<Pal3MenuState>();
        menu.set_earth_pearl_context(2, "m01", true);
        assert_eq!(ui.item_use_scope(6427), 2);
        assert!(!ui.use_item(-1, 6427));
        state.borrow_mut().grant_world_item(6427, &data);

        for (kind, scene, has_proc) in [
            (0, "q01", true),
            (1, "m02", true),
            (2, "M22", true),
            (2, "m22", true),
            (2, "m01", false),
        ] {
            menu.set_earth_pearl_context(kind, scene, has_proc);
            assert!(!ui.can_use_item(-1, 6427));
            assert!(!ui.use_item(-1, 6427));
            assert!(!menu.take_earth_pearl_request());
            assert_eq!(state.borrow().inventory().quantity(6427), 1);
        }

        menu.set_earth_pearl_context(2, "m01", true);
        assert!(!ui.use_item(0, 6427));
        for _ in 0..2 {
            assert!(ui.can_use_item(-1, 6427));
            assert!(ui.use_item(-1, 6427));
            assert!(!ui.use_item(-1, 6427), "one outstanding request per frame");
            assert_eq!(state.borrow().inventory().quantity(6427), 1);
            assert!(menu.take_earth_pearl_request());
            assert!(!menu.take_earth_pearl_request());
            assert_eq!(state.borrow().inventory().quantity(6427), 1);
        }
    }

    #[test]
    fn pal3a_earth_pearl_and_extreme_sight_use_title_specific_scene_gates() {
        use fileformats::pal3::gdb::ItemDefinition;
        let data = Rc::new(
            test_data_with_items(&[
                ItemDefinition {
                    id: 6427,
                    category: 3,
                    use_kind: 3,
                    use_scope: 2,
                    use_context: 2,
                    ..Default::default()
                },
                ItemDefinition {
                    id: 6405,
                    category: 3,
                    use_kind: 4,
                    use_scope: 2,
                    use_context: 2,
                    ..Default::default()
                },
            ])
            .with_game_for_test(crate::GameType::PAL3A),
        );
        let state = Rc::new(RefCell::new(PersistentState::new("OpenPAL3A".into())));
        let ui = Pal3MenuState::create(state.clone(), Some(data.clone()));
        let menu = ui.inner::<Pal3MenuState>();
        assert_eq!(earth_pearl_proc(crate::GameType::PAL3A), 1601);
        state.borrow_mut().grant_world_item(6427, &data);
        state.borrow_mut().grant_world_item(6405, &data);
        for scene in ["M08", "M10", "M11", "M18"] {
            menu.set_earth_pearl_context(2, scene, true);
            assert!(!ui.can_use_item(-1, 6427), "{scene}");
            assert!(ui.can_use_item(-1, 6405), "{scene}");
        }
        menu.set_earth_pearl_context(2, "M02", true);
        assert!(ui.can_use_item(-1, 6427));
        state
            .borrow_mut()
            .set_global(G_STORY, PAL3A_M02_EARTH_PEARL_BLOCK);
        menu.set_earth_pearl_context(2, "M02", true);
        assert!(!ui.can_use_item(-1, 6427));
        assert!(ui.can_use_item(-1, 6405));
        state
            .borrow_mut()
            .set_global(G_STORY, PAL3A_M02_EARTH_PEARL_BLOCK - 1);
        menu.set_earth_pearl_context(2, "M02", true);
        assert!(ui.can_use_item(-1, 6427));
        menu.set_earth_pearl_context(2, "M22", false);
        assert!(!ui.can_use_item(-1, 6427));
        assert!(ui.can_use_item(-1, 6405));
        assert!(ui.use_item(-1, 6405));
        assert!(state.borrow().encounter_helpers().extreme_sight);
        assert!(!state.borrow().inventory().contains(6405));
        menu.set_earth_pearl_context(2, "M22", true);
        assert!(ui.use_item(-1, 6427));
        assert!(menu.take_earth_pearl_request());
        assert!(state.borrow().inventory().contains(6427));
    }

    #[test]
    #[ignore = "requires PAL3A_ASSET_PATH"]
    fn shipped_pal3a_earth_pearl_m02_story_global_is_named() {
        use common::store_ext::StoreExt2;
        let vfs = packfs::init_virtual_fs(std::env::var("PAL3A_ASSET_PATH").unwrap(), None);
        let scs = vfs.read_to_end("/basedata/basedata/init.scs").unwrap();
        assert!(scs[7..].starts_with(b"g_story"));
        assert_eq!(G_STORY, -32768);
    }

    #[test]
    fn pal3a_bee_uses_native_scene_proc_and_treasure_mouse_remains_unavailable() {
        use fileformats::pal3::gdb::ItemDefinition;
        let data = Rc::new(
            test_data_with_items(&[
                ItemDefinition {
                    id: 6401,
                    category: 3,
                    use_kind: 3,
                    use_scope: 2,
                    use_context: 2,
                    ..Default::default()
                },
                ItemDefinition {
                    id: 6407,
                    category: 3,
                    use_kind: 5,
                    use_scope: 2,
                    use_context: 2,
                    ..Default::default()
                },
            ])
            .with_game_for_test(crate::GameType::PAL3A),
        );
        let state = Rc::new(RefCell::new(PersistentState::new("OpenPAL3A".into())));
        let ui = Pal3MenuState::create(state.clone(), Some(data.clone()));
        let menu = ui.inner::<Pal3MenuState>();
        state.borrow_mut().grant_world_item(6401, &data);
        state.borrow_mut().grant_world_item(6407, &data);
        menu.set_bee_context(2, Some(2102), true);
        assert!(ui.use_item(-1, 6401));
        assert_eq!(menu.take_bee_request(), Some(2102));
        assert!(!state.borrow().inventory().contains(6401));
        menu.set_treasure_mouse_context(true);
        assert_eq!(ui.item_use_scope(6407), 0);
        assert!(!ui.use_item(-1, 6407));
        assert!(!menu.take_treasure_mouse_request());
        assert_eq!(state.borrow().inventory().quantity(6407), 1);
    }

    #[test]
    fn earth_pearl_drops_stale_requests_without_touching_the_bag_or_links() {
        let data = earth_pearl_data();
        let state = Rc::new(RefCell::new(PersistentState::new("test".into())));
        let ui = Pal3MenuState::create(state.clone(), Some(data.clone()));
        let menu = ui.inner::<Pal3MenuState>();
        state.borrow_mut().add_item(6123, 1, &data);
        let before = state.borrow().inventory().clone();
        menu.set_earth_pearl_context(2, "m01", true);
        assert!(ui.use_item(-1, 6427));
        menu.set_earth_pearl_context(2, "m22", true);
        assert!(!menu.take_earth_pearl_request());
        assert_eq!(*state.borrow().inventory(), before);
        menu.set_earth_pearl_context(2, "m01", true);
        assert!(
            !menu.take_earth_pearl_request(),
            "stale requests do not retry"
        );
        assert!(ui.use_item(-1, 6427));
        state.borrow_mut().remove_item(6427, &data);
        let after_removal = state.borrow().inventory().clone();
        assert!(!menu.take_earth_pearl_request());
        assert_eq!(*state.borrow().inventory(), after_removal);
    }

    #[test]
    fn injected_audio_mix_is_live_and_never_persists_user_config() {
        let mix = Arc::new(AudioMix::new(0.2, 0.8));
        let ui = Pal3MenuState::create_with_audio(
            Rc::new(RefCell::new(PersistentState::new("test".into()))),
            None,
            mix.clone(),
        );
        assert_eq!(ui.music_volume(), 0.2);
        assert_eq!(ui.sound_volume(), 0.8);
        assert!(ui.set_music_volume(0.4));
        assert!(ui.set_sound_volume(0.6));
        assert_eq!(mix.music(), 0.4);
        assert_eq!(mix.sound(), 0.6);
        assert!(!ui.save_audio_settings());
    }

    #[test]
    fn isolated_audio_config_path_preserves_other_settings_and_both_channels() {
        let path = isolated_config_path("success");
        let root = path.parent().unwrap();
        let _ = std::fs::remove_dir_all(root);

        let mut config = crate::config::YaobowConfig::default();
        config.audio.master_volume = 0.45;
        config.set_asset_path(crate::GameType::PAL4, "pal4-assets".into());
        config.set_theme("yaobow", "yaobow".into());
        config.save_to_path(&path).unwrap();

        let mix = Arc::new(AudioMix::new(0.3, 0.7));
        let ui = Pal3MenuState::create_with_audio_config_path(
            Rc::new(RefCell::new(PersistentState::new("test".into()))),
            None,
            mix,
            path.clone(),
        );
        assert!(ui.save_audio_settings());

        let saved = crate::config::YaobowConfig::load_from_path(&path);
        assert_eq!(saved.music_volume(), 0.3);
        assert_eq!(saved.sound_volume(), 0.7);
        assert_eq!(saved.master_volume(), 0.45);
        assert_eq!(saved.asset_path_for(crate::GameType::PAL4), "pal4-assets");
        assert_eq!(saved.theme_for("yaobow"), "yaobow");

        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn isolated_audio_config_path_reports_write_failure() {
        let path = isolated_config_path("failure");
        let root = path.parent().unwrap();
        let _ = std::fs::remove_dir_all(root);
        std::fs::create_dir_all(root).unwrap();
        let blocker = root.join("not-a-directory");
        std::fs::write(&blocker, b"block config directory creation").unwrap();

        let ui = Pal3MenuState::create_with_audio_config_path(
            Rc::new(RefCell::new(PersistentState::new("test".into()))),
            None,
            Arc::new(AudioMix::new(0.3, 0.7)),
            blocker.join("yaobow.toml"),
        );
        assert!(!ui.save_audio_settings());

        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn description_is_plain_text_and_leaves_wrapping_to_the_menu() {
        assert_eq!(clean_description("$test\r\n$next"), "test\nnext");
        let text = format!("{}abc", "水".repeat(32));
        assert_eq!(clean_description(&text), text);
        assert_eq!(clean_description(""), "");
    }

    #[test]
    fn pal3a_handbook_filters_unlocked_gdb_roles_by_native_category() {
        use fileformats::pal3::gdb::RoleDefinition;
        let data = Rc::new(
            crate::openpal3::loaders::stats::test_data_with_combat_for_game(
                crate::GameType::PAL3A,
                &[RoleDefinition {
                    id: 701,
                    kind: 4,
                    name: "God".into(),
                    description: "record".into(),
                    attributes: [10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21],
                    experience: 99,
                    spells: [100, 0, 101, 0],
                    ..Default::default()
                }],
                &[],
                &[],
            ),
        );
        let state = Rc::new(RefCell::new(PersistentState::new("test".into())));
        let ui = Pal3MenuState::create(state.clone(), Some(data));
        assert_eq!(ui.handbook_count(0), 0);
        assert!(state.borrow_mut().unlock_handbook(701));
        assert!(!state.borrow_mut().unlock_handbook(701));
        assert_eq!(ui.handbook_count(0), 1);
        assert_eq!(ui.handbook_count(1), 0);
        assert_eq!(ui.handbook_id(0, 0), 701);
        assert_eq!(ui.handbook_name(701), "God");
        assert_eq!(ui.handbook_description(701), "record");
        assert_eq!(
            (0..12)
                .map(|i| ui.handbook_attribute(701, i))
                .collect::<Vec<_>>(),
            [10, 12, 17, 18, 19, 20, 21, 13, 14, 15, 16, 99]
        );
        assert_eq!(
            (0..4)
                .map(|i| ui.handbook_spell(701, i))
                .collect::<Vec<_>>(),
            [100, 0, 101, 0]
        );
        assert_eq!(ui.handbook_attribute(701, -1), 0);
        assert_eq!(ui.handbook_spell(701, 4), 0);
        let restored: PersistentState =
            serde_json::from_str(&serde_json::to_string(&*state.borrow()).unwrap()).unwrap();
        assert_eq!(restored.handbook_records(), &[701]);
    }

    #[test]
    #[ignore = "requires PAL3A_ASSET_PATH"]
    fn shipped_pal3a_handbook_gdb_records_match_native_categories() {
        use crate::openpal3::asset_manager::AssetManager;
        let vfs = Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3A_ASSET_PATH").unwrap(),
            None,
        ));
        let assets = AssetManager::new_for_game(
            crate::openpal3::scene::alpha_test_factory(),
            vfs,
            crate::GameType::PAL3A,
        );
        let data = assets.stats_data();
        for (id, kind, category) in [
            (710, 1, 4),
            (701, 2, 3),
            (706, 3, 1),
            (717, 4, 0),
            (7804, 5, 2),
            (708, 6, 5),
        ] {
            let role = data.combat_role(id).unwrap();
            assert_eq!(role.kind, kind);
            assert!(!role.name.is_empty());
            assert!(!role.description.is_empty());
            let state = Rc::new(RefCell::new(PersistentState::new("test".into())));
            state.borrow_mut().unlock_handbook(id);
            let ui = Pal3MenuState::create(state, Some(data.clone()));
            assert_eq!(ui.handbook_count(category), 1);
            assert_eq!(ui.handbook_id(category, 0), id as i32);
        }
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH"]
    fn shipped_pal3_handbook_gdb_records_match_native_categories() {
        use crate::openpal3::asset_manager::AssetManager;
        let vfs = Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3_ASSET_PATH").unwrap(),
            None,
        ));
        let assets = AssetManager::new_for_game(
            crate::openpal3::scene::alpha_test_factory(),
            vfs,
            crate::GameType::PAL3,
        );
        let data = assets.stats_data();
        for (id, kind, category) in [(701, 1, 4), (708, 6, 5)] {
            let role = data.combat_role(id).unwrap();
            assert_eq!(role.kind, kind);
            assert!(!role.name.is_empty());
            let state = Rc::new(RefCell::new(PersistentState::new("test".into())));
            state.borrow_mut().unlock_handbook(id);
            let ui = Pal3MenuState::create(state, Some(data.clone()));
            assert_eq!(ui.handbook_count(category), 1);
            assert_eq!(ui.handbook_id(category, 0), id as i32);
        }
    }

    #[test]
    fn service_reads_live_membership_resources_equipment_and_bag_without_mutating() {
        let data = Rc::new(test_data());
        let state = Rc::new(RefCell::new(PersistentState::new("test".into())));
        let ui = Pal3MenuState::create(state.clone(), Some(data.clone()));
        assert_eq!(ui.member_count(), 1);
        assert_eq!(ui.member_role(0), 0);
        assert_eq!(ui.member_role(-1), -1);
        {
            let mut state = state.borrow_mut();
            state.party_mut().set_in_team(3, true);
            state.set_role_controlled(3);
            state.add_money(321);
            state.stats_mut().set_resource(3, Resource::Hp, 7, &data);
            state.add_item(42, -2, &data);
            state.add_item(6008, 0, &data);
        }
        let before = serde_json::to_string(&*state.borrow()).unwrap();
        assert_eq!(ui.member_count(), 2);
        assert_eq!(ui.member_role(1), 3);
        assert_eq!(ui.controlled_role(), 3);
        assert_eq!(ui.money(), 321);
        assert_eq!(ui.role_value(3, 3), 7);
        assert_eq!(
            ui.role_value(3, 6),
            state.borrow().stats().attributes(3, &data).unwrap().hp
        );
        assert_eq!(ui.equipment_item(1, 5), 82201);
        assert_eq!(ui.inventory_count(), 2);
        assert_eq!(ui.inventory_item(0), 42);
        assert_eq!(ui.inventory_quantity(0), -2);
        assert_eq!(ui.inventory_item(1), 6008);
        assert_eq!(ui.inventory_quantity(1), 0);
        assert_eq!(serde_json::to_string(&*state.borrow()).unwrap(), before);
    }

    #[test]
    fn formation_slots_are_editable_but_leader_changes_require_a_maze_in_both_titles() {
        for game in [crate::GameType::PAL3, crate::GameType::PAL3A] {
            let data = Rc::new(test_data().with_game_for_test(game));
            let state = Rc::new(RefCell::new(PersistentState::new(game.app_name().into())));
            state.borrow_mut().party_mut().set_in_team(1, true);
            let ui = Pal3MenuState::create(state.clone(), Some(data));
            let host = ui.inner::<Pal3MenuState>();
            assert_eq!(ui.controlled_role(), 0);
            assert_eq!(ui.formation_slot(0), 3);
            assert_eq!(ui.formation_slot(1), 1);
            assert!(!ui.set_formation_slot(2, 6));
            assert!(!ui.set_formation_slot(0, 7));
            assert!(!ui.set_controlled_role(1));
            host.set_earth_pearl_context(1, "Q01", true);
            assert!(!ui.set_controlled_role(1));
            assert_eq!(ui.controlled_role(), 0);
            assert!(ui.set_formation_slot(0, 1));
            assert_eq!(ui.formation_slot(0), 1);
            assert_eq!(ui.formation_slot(1), 3);
            // Eligibility comes from SCN category, not Earth Pearl availability.
            host.set_earth_pearl_context(2, "M22", false);
            assert!(!ui.set_controlled_role(2));
            assert!(ui.set_controlled_role(1));
            assert_eq!(ui.controlled_role(), 1);
            assert_eq!(state.borrow().role_controlled(), 1);
            assert!(ui.set_controlled_role(1));
            assert!(!ui.set_controlled_role(-1));
            host.set_earth_pearl_context(0, "", false);
            assert!(!ui.set_controlled_role(0));
            let restored: PersistentState =
                serde_json::from_value(serde_json::to_value(&*state.borrow()).unwrap()).unwrap();
            assert_eq!(restored.role_controlled(), 1);
            assert_eq!(restored.party().formation_slot(0), Some(1));
            assert_eq!(restored.party().formation_slot(1), Some(3));
        }
    }

    #[test]
    fn invalid_indices_and_missing_metadata_are_safe() {
        let ui = Pal3MenuState::create(
            Rc::new(RefCell::new(PersistentState::new("test".into()))),
            Some(Rc::new(test_data())),
        );
        for index in [-1, 5, i32::MAX] {
            assert_eq!(ui.member_role(index), -1);
            assert_eq!(ui.role_value(index, 6), 0);
            assert_eq!(ui.equipment_item(index, 5), 0);
            assert_eq!(ui.inventory_item(index), 0);
            assert_eq!(ui.inventory_quantity(index), 0);
        }
        assert_eq!(ui.role_value(0, -1), 0);
        assert_eq!(ui.role_value(0, 18), 0);
        assert_eq!(ui.equipment_item(0, -1), 0);
        assert_eq!(ui.item_name(-1), "");
        assert_eq!(ui.item_description(-1), "");
        assert_eq!(ui.item_price(-1), 0);
    }
}
