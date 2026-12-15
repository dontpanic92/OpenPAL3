use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::Rc,
};

use crosscom::ComRc;

use super::{
    comdef::{IPal4MenuState, IPal4MenuStateImpl},
    gameplay::{EquipmentType, GameplayCatalog},
    session::Pal4Session,
};

pub struct Pal4MenuState {
    session: Rc<RefCell<Pal4Session>>,
    catalog: Rc<GameplayCatalog>,
    available: Cell<bool>,
    descriptions: HashMap<i32, String>,
    effects: HashMap<i32, String>,
    preview: RefCell<Option<super::menu_preview::Pal4MenuPreview>>,
    slots: RefCell<ComRc<super::comdef::IPal4SaveSlots>>,
    thumbnail_uploader: RefCell<Option<radiance_scripting::services::sprite::SpriteUploader>>,
    loader: RefCell<Option<Rc<super::asset_loader::AssetLoader>>>,
    mission_pictures:
        RefCell<HashMap<String, Option<ComRc<radiance_scripting::comdef::services::ISprite>>>>,
    minimap_textures:
        RefCell<HashMap<String, Option<ComRc<radiance_scripting::comdef::services::ISprite>>>>,
    scratch: RefCell<String>,
    audio_mix: std::sync::Arc<crate::audio_mix::AudioMix>,
    persist_audio: Cell<bool>,
    pending_leader: Cell<Option<usize>>,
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
    pub fn create(session: Rc<RefCell<Pal4Session>>) -> ComRc<IPal4MenuState> {
        Self::create_internal(
            session,
            std::sync::Arc::new(crate::audio_mix::AudioMix::default()),
            false,
        )
    }

    fn create_internal(
        session: Rc<RefCell<Pal4Session>>,
        audio_mix: std::sync::Arc<crate::audio_mix::AudioMix>,
        persist_audio: bool,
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
            session,
            catalog,
            descriptions,
            effects,
            preview: RefCell::new(None),
            available: Cell::new(false),
            slots: RefCell::new(super::save_slots::Pal4SaveSlots::empty()),
            thumbnail_uploader: RefCell::new(None),
            loader: RefCell::new(None),
            mission_pictures: RefCell::new(HashMap::new()),
            minimap_textures: RefCell::new(HashMap::new()),
            scratch: RefCell::new(String::new()),
            audio_mix,
            persist_audio: Cell::new(persist_audio),
            pending_leader: Cell::new(None),
        })
    }

    pub(crate) fn create_with_audio(
        session: Rc<RefCell<Pal4Session>>,
        audio_mix: std::sync::Arc<crate::audio_mix::AudioMix>,
    ) -> ComRc<IPal4MenuState> {
        Self::create_internal(session, audio_mix, true)
    }

    pub fn set_available(&self, available: bool) {
        self.available.set(available);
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

    pub(crate) fn update_preview(&self, tab: Option<i32>) {
        if let Some(preview) = self.preview.borrow_mut().as_mut() {
            preview.update(tab);
        }
    }

    fn action_allowed(&self, tab: i32) -> bool {
        let session = self.session.borrow();
        session.menu_tab() == Some(tab)
            && session.state().menu_enabled(tab)
            && (self.available.get() || session.menu_forced())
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
            let mut ids: Vec<_> = session
                .state()
                .inventory_iter()
                .filter_map(|(&id, &quantity)| (quantity > 0).then_some(id))
                .collect();
            ids.sort_unstable();
            ids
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
        let app_name = self.session.borrow().app_name().to_owned();
        *self.slots.borrow_mut() = super::save_slots::Pal4SaveSlots::snapshot(
            &app_name,
            Some(&self.catalog),
            self.thumbnail_uploader.borrow().as_ref(),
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
        if !self.action_allowed(6) || self.portable_save_active() {
            return false;
        }
        if music {
            self.audio_mix.set_music(volume)
        } else {
            self.audio_mix.set_sound(volume)
        }
    }

    fn save_audio_settings(&self) -> bool {
        if !self.persist_audio.get() || !self.action_allowed(6) || self.portable_save_active() {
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
            .map_or(0, |recipe| recipe.price)
    }

    fn prescription_product(&self, id: i32) -> i32 {
        self.catalog
            .prescriptions
            .get(&id)
            .map_or(0, |recipe| recipe.product_id)
    }

    fn can_forge(&self, id: i32) -> bool {
        if !self.action_allowed(4) {
            return false;
        }
        self.session
            .borrow()
            .state()
            .can_forge_founding(id, &self.catalog)
    }

    fn forge(&self, id: i32) -> bool {
        if !self.action_allowed(4) {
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
        if !self.action_allowed(4) {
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
        if !self.action_allowed(4) {
            return false;
        }
        self.session
            .borrow_mut()
            .state_mut()
            .apply_smith_to_equipped(role, slot, prescription_id, &self.catalog)
    }

    fn preview_texture(&self, id: i32, width: f32, height: f32, yaw: f32) -> i32 {
        let tab = self.active_tab();
        if !(1..=2).contains(&tab) || !self.action_allowed(tab) {
            return 0;
        }
        self.preview
            .borrow_mut()
            .as_mut()
            .map_or(0, |preview| preview.request(tab, id, width, height, yaw))
    }
    fn leader(&self) -> i32 {
        self.session.borrow().state().leader() as i32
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
        use common::store_ext::StoreExt2;
        let (scene, block) = {
            let session = self.session.borrow();
            (
                session.state().scene_name().to_string(),
                session.state().block_name().to_string(),
            )
        };
        if scene.is_empty() || block.is_empty() {
            return None;
        }
        if self.loader.borrow().is_none() || self.thumbnail_uploader.borrow().is_none() {
            return None;
        }
        let key = format!("{scene}/{block}");
        if let Some(cached) = self.minimap_textures.borrow().get(&key) {
            return cached.clone();
        }
        let sprite = (|| {
            let loader = self.loader.borrow();
            let loader = loader.as_ref()?;
            let uploader = self.thumbnail_uploader.borrow();
            let uploader = uploader.as_ref()?;
            let vfs = loader.vfs();
            let bytes = vfs
                .read_to_end(&format!(
                    "/gamedata/scenedata/{scene}/{block}/MiniMap_0.png"
                ))
                .or_else(|_| {
                    vfs.read_to_end(&format!(
                        "/gamedata/scenedata/{}/{block}/MiniMap_0.png",
                        scene.to_ascii_lowercase()
                    ))
                })
                .ok()?;
            let mut rgba = image::load_from_memory(&bytes).ok()?.to_rgba8();
            // PAL4 MiniMap_0.png stores alpha=0 (fog-of-war mask) in the raw asset.
            if rgba.pixels().all(|p| p[3] == 0) {
                for px in rgba.pixels_mut() {
                    if px[0] > 4 || px[1] > 4 || px[2] > 4 {
                        px[3] = 200;
                    }
                }
            }
            let (width, height) = rgba.dimensions();
            uploader.upload(rgba.into_raw(), width, height)
        })();
        self.minimap_textures
            .borrow_mut()
            .insert(key, sprite.clone());
        sprite
    }
    fn available(&self) -> bool {
        self.available.get()
    }
    fn active_tab(&self) -> i32 {
        self.session.borrow().menu_tab().unwrap_or(-1)
    }
    fn tab_enabled(&self, tab: i32) -> bool {
        matches!(tab, 0..=6) && self.session.borrow().state().menu_enabled(tab)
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
        self.can_equip(role, id)
            && self
                .session
                .borrow_mut()
                .state_mut()
                .equip_from_inventory(role as usize, id, &self.catalog)
                .is_ok()
    }
    fn can_use(&self, role: i32, id: i32) -> bool {
        if !(0..super::states::persistent_state::PLAYER_COUNT as i32).contains(&role)
            || !self.action_allowed(1)
        {
            return false;
        }
        let session = self.session.borrow();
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
        }
        used
    }
    fn item_target(&self, id: i32) -> i32 {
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
        self.can_discard(id)
            && self
                .session
                .borrow_mut()
                .state_mut()
                .discard_item(id, &self.catalog)
                .is_ok()
    }
    fn unequip(&self, role: i32, position: i32) -> bool {
        self.action_allowed(2)
            && self.member_present(role)
            && self
                .session
                .borrow_mut()
                .state_mut()
                .unequip_to_inventory(role as usize, position, &self.catalog)
                .is_ok()
    }
}

fn clean_description(text: &str) -> String {
    text.chars().filter(|&c| c != '$' && c != '\r').collect()
}
