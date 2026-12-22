use std::collections::HashMap;

use anyhow::{Context, Result, ensure};
use common::store_ext::StoreExt2;
use crosscom::ComRc;
use imgui::{Key, Ui};
use radiance_scripting::{
    TextureResolver, comdef::services::ISprite, services::sprite::SpriteUploader,
};
use serde::{Deserialize, Serialize};

use super::{
    G_STORY, comdef::IPal3UiAtlas, encampment::language_entry, loaders::stats::StatsData,
    states::persistent_state::PersistentState,
};
use crate::GameType;

const GROUPS: usize = 5;
const SLOTS: usize = 10;

#[derive(Clone, Copy, Default, Serialize, Deserialize)]
struct Record {
    item: Option<u32>,
    donated: bool,
    composed: bool,
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub(crate) struct History([[Record; SLOTS]; GROUPS]);

impl History {
    pub(crate) fn completed_title(&self) -> bool {
        self.0[1..].iter().flatten().all(|record| record.composed)
    }

    fn register(&mut self, group: usize, item: u32) {
        let rows = &mut self.0[group];
        if !rows.iter().any(|row| row.item == Some(item))
            && let Some(row) = rows.iter_mut().find(|row| row.item.is_none())
        {
            row.item = Some(item);
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
    Donate,
    Compose,
}

struct Dialogue {
    text: String,
    yes: String,
    no: String,
}

struct RoleConfig {
    donate_favor: i32,
    compose_favor: i32,
    greeting: String,
    donate: Dialogue,
    compose: Dialogue,
    no_source: String,
    no_favor: String,
    composed: String,
    portraits: [String; 6],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Portrait {
    Greeting,
    Donate,
    MissingMaterial,
    LowFavor,
    Compose,
    Composed,
}

impl RoleConfig {
    fn load_all(vfs: &mini_fs::MiniFs) -> Result<[Self; 4]> {
        let text = vfs
            .read_to_end_from_gbk("/basedata/basedata/datascript/CompDonate.txt")
            .map_err(|error| anyhow::anyhow!("{error}"))?;
        Self::parse_all(&text)
    }

    fn parse_all(text: &str) -> Result<[Self; 4]> {
        let section = |name| -> Result<_> {
            let mut lines = text.lines();
            lines
                .find(|line| {
                    let line = line.trim();
                    line.eq_ignore_ascii_case(name)
                        || line.split_once(',').is_some_and(|(begin, section)| {
                            begin.trim().eq_ignore_ascii_case("Begin")
                                && section.trim().eq_ignore_ascii_case(name)
                        })
                })
                .with_context(|| format!("missing Compose/Donate section {name}"))?;
            let section = lines
                .take_while(|line| {
                    let line = line.trim().to_ascii_lowercase();
                    !line.starts_with("begin,") && line != "end"
                })
                .collect::<Vec<_>>()
                .join("\n");
            let field = |key: &str| -> Result<String> {
                Ok(language_entry(&section, key)
                    .with_context(|| format!("missing Compose/Donate {name}/{key}"))?
                    .trim()
                    .replace("\\n", "\n"))
            };
            let prompt = |key: &str| -> Result<Dialogue> {
                Ok(Dialogue {
                    text: field(key)?,
                    yes: field(&format!("{key}_YES"))?,
                    no: field(&format!("{key}_NO"))?,
                })
            };
            Ok(Self {
                donate_favor: field("ADDINTIMACY_DONATE")?.parse()?,
                compose_favor: field("ADDINTIMACY_COMPOSE")?.parse()?,
                greeting: field("LANG1")?,
                donate: prompt("HASKEY")?,
                compose: prompt("CANCOMPOSE")?,
                no_source: field("NOSOURCE")?,
                no_favor: field("NOINTIMACY")?,
                composed: field("COMPOSED")?,
                portraits: [
                    field("NONE_PIC")?,
                    field("HASKEY_PIC")?,
                    field("NOSOURCE_PIC")?,
                    field("NOINTIMACY_PIC")?,
                    field("CANCOMPOSE_PIC")?,
                    field("COMPOSED_PIC")?,
                ]
                .map(|path| path.replace('\\', "/")),
            })
        };
        Ok([
            section("sec1")?,
            section("sec2")?,
            section("sec3")?,
            section("sec4")?,
        ])
    }
}

#[derive(Clone, Copy)]
struct Selection {
    group: usize,
    slot: usize,
}

impl Selection {
    fn recipe<'a>(
        self,
        state: &PersistentState,
        data: &'a StatsData,
    ) -> Option<(Record, &'a fileformats::pal3::gdb::ItemDefinition)> {
        let row = state.compose_donate().0[self.group][self.slot];
        Some((row, data.item(row.item?)?))
    }

    fn available(self, state: &PersistentState, data: &StatsData) -> Option<Action> {
        if data.game() != GameType::PAL3A || !state.party().contains(self.group as i32) {
            return None;
        }
        let (row, key) = self.recipe(state, data)?;
        let recipe = key.compose_donate?;
        if recipe.group as usize != self.group || state.inventory().quantity(key.id) <= 0 {
            return None;
        }
        if !row.donated {
            return Some(Action::Donate);
        }
        (state.inventory().quantity(recipe.material) > 0
            && (state.favor(self.group as i32) as u32) >= recipe.required_favor
            && (!row.composed || self.group >= 3))
            .then_some(Action::Compose)
    }

    fn confirm(
        self,
        action: Action,
        state: &mut PersistentState,
        data: &StatsData,
        config: &RoleConfig,
    ) -> Result<()> {
        ensure!(
            self.available(state, data) == Some(action),
            "recipe action no longer available"
        );
        let (_, key) = self
            .recipe(state, data)
            .context("missing registered recipe")?;
        let recipe = key.compose_donate.context("missing recipe metadata")?;
        let favor = match action {
            Action::Donate => {
                state.compose_donate_mut().0[self.group][self.slot].donated = true;
                config.donate_favor
            }
            Action::Compose => {
                ensure!(
                    data.item(recipe.material).is_some() && data.item(recipe.output).is_some(),
                    "invalid material or output for recipe {}",
                    key.id
                );
                let bag = state.inventory_mut();
                bag.remove_one(recipe.material);
                bag.add_stack(recipe.output, 1);
                state.compose_donate_mut().0[self.group][self.slot].composed = true;
                config.compose_favor
            }
        };
        state.add_favor(self.group as i32, favor);
        Ok(())
    }
}

pub(crate) struct Session {
    config: [RoleConfig; 4],
    group: usize,
    selection: Option<Selection>,
    pending: Option<(Selection, Action)>,
    result: Option<(String, Portrait)>,
    strip: Option<ComRc<ISprite>>,
    exit: [Option<ComRc<ISprite>>; 3],
    exit_pressed: bool,
    portraits: HashMap<String, Option<ComRc<ISprite>>>,
}

pub(crate) const GREETING_CUE: &str = "wa016";

#[derive(Default)]
pub(crate) struct Frame {
    pub(crate) close: bool,
    pub(crate) cue: Option<&'static str>,
}

impl Session {
    pub(crate) fn eligible(state: &PersistentState) -> bool {
        state.app_name() == GameType::PAL3A.app_name()
            && state
                .get_global(G_STORY)
                .is_some_and(|story| story >= 60100)
            && state.party().members().any(|role| role != 0)
    }

    pub(crate) fn open(
        vfs: &mini_fs::MiniFs,
        data: &StatsData,
        state: &mut PersistentState,
    ) -> Result<Self> {
        let config = RoleConfig::load_all(vfs)?;
        let group = state
            .party()
            .members()
            .find(|&role| role != 0)
            .context("no Compose/Donate companion")? as usize;
        // The native list registers keys in bag order when their companion's tab is visited.
        let mut session = Self {
            config,
            group,
            selection: None,
            pending: None,
            result: None,
            strip: None,
            exit: Default::default(),
            exit_pressed: false,
            portraits: HashMap::new(),
        };
        session.select_group(group, data, state);
        Ok(session)
    }

    fn select_group(&mut self, group: usize, data: &StatsData, state: &mut PersistentState) {
        let keys = state
            .inventory()
            .stacks()
            .iter()
            .filter_map(|stack| {
                let recipe = data.item(stack.id)?.compose_donate?;
                (recipe.group as usize == group).then_some(stack.id)
            })
            .collect::<Vec<_>>();
        for key in keys {
            state.compose_donate_mut().register(group, key);
        }
        self.group = group;
        self.selection = None;
    }

    pub(crate) fn load_art(
        &mut self,
        vfs: &mini_fs::MiniFs,
        atlas: &IPal3UiAtlas,
        uploader: Option<&SpriteUploader>,
    ) {
        let sprite = |name| {
            let path = format!("ui/subgame/zshc/{name}.tga");
            let sprite = atlas.sprite(&path);
            if sprite.is_none() {
                log::warn!("Missing PAL3A Compose/Donate atlas sprite {path}");
            }
            sprite
        };
        self.strip = sprite("hcdb");
        self.exit = ["sub_exit0", "sub_exit1", "sub_exit2"].map(sprite);
        if let Some(uploader) = uploader {
            for name in self.config.iter().flat_map(|role| &role.portraits) {
                if self.portraits.contains_key(name) {
                    continue;
                }
                let path = format!("/basedata/basedata/{name}");
                let loaded = (|| -> Result<_> {
                    let bytes = vfs.read_to_end(&path)?;
                    let rgba =
                        image::load_from_memory_with_format(&bytes, image::ImageFormat::Tga)?
                            .to_rgba8();
                    let (w, h) = rgba.dimensions();
                    uploader
                        .upload(rgba.into_raw(), w, h)
                        .context("invalid sprite dimensions")
                })();
                let sprite = match loaded {
                    Ok(sprite) => Some(sprite),
                    Err(error) => {
                        log::warn!("Cannot load PAL3A Compose/Donate portrait {path}: {error:#}");
                        None
                    }
                };
                self.portraits.insert(name.clone(), sprite);
            }
        }
    }

    fn portrait(&self, data: &StatsData, state: &PersistentState) -> Portrait {
        if let Some((_, portrait)) = &self.result {
            return *portrait;
        }
        let Some(selection) = self
            .selection
            .or(self.pending.map(|(selection, _)| selection))
        else {
            return Portrait::Greeting;
        };
        match selection.available(state, data) {
            Some(Action::Donate) => Portrait::Donate,
            Some(Action::Compose) => Portrait::Compose,
            None => self.unavailable_portrait(selection, data, state),
        }
    }

    fn unavailable_portrait(
        &self,
        selection: Selection,
        data: &StatsData,
        state: &PersistentState,
    ) -> Portrait {
        let Some((row, key)) = selection.recipe(state, data) else {
            return Portrait::Greeting;
        };
        let has_material = key
            .compose_donate
            .is_some_and(|r| state.inventory().quantity(r.material) > 0);
        if row.composed && (self.group <= 2 || !has_material) {
            Portrait::Composed
        } else if has_material {
            Portrait::LowFavor
        } else {
            Portrait::MissingMaterial
        }
    }

    pub(crate) fn draw_art(
        &mut self,
        ui: &Ui,
        data: &StatsData,
        state: &PersistentState,
        textures: &mut dyn TextureResolver,
    ) -> bool {
        let [w, h] = ui.io().display_size;
        let scale = (w / 800.).min(h / 600.);
        if scale <= 0. {
            return false;
        }
        let origin = [(w - 800. * scale) * 0.5, (h - 600. * scale) * 0.5];
        let pos = |x, y| [origin[0] + x * scale, origin[1] + y * scale];
        let draw = ui.get_background_draw_list();
        let mut sprite = |art: Option<&ComRc<ISprite>>, left, top, right, bottom| {
            let Some(art) = art else { return false };
            let Some(id) = textures.resolve(i64::from(art.com_id())) else {
                return false;
            };
            draw.add_image(id, pos(left, top), pos(right, bottom))
                .uv_min([art.u0(), art.v0()])
                .uv_max([art.u1(), art.v1()])
                .build();
            true
        };
        sprite(self.strip.as_ref(), 0., 0., 800., 58.);
        let portrait = self.portrait(data, state);
        let name = &self.config[self.group - 1].portraits[portrait as usize];
        sprite(
            self.portraits.get(name).and_then(Option::as_ref),
            640.,
            140.,
            800.,
            460.,
        );
        let [left, top] = pos(740., 0.);
        let [right, bottom] = pos(800., 62.);
        let [x, y] = ui.io().mouse_pos;
        let hovered = self.pending.is_none()
            && self.result.is_none()
            && (left..right).contains(&x)
            && (top..bottom).contains(&y);
        let left_button = imgui::MouseButton::Left;
        if ui.is_mouse_clicked(left_button) {
            self.exit_pressed = hovered;
        }
        let index = if hovered && self.exit_pressed && ui.is_mouse_down(left_button) {
            2
        } else {
            usize::from(hovered)
        };
        let drawn = sprite(
            self.exit[index].as_ref().or(self.exit[0].as_ref()),
            740.,
            0.,
            800.,
            62.,
        );
        if ui.is_mouse_down(left_button) {
            self.exit_pressed &= drawn;
            false
        } else {
            std::mem::take(&mut self.exit_pressed)
                && drawn
                && hovered
                && ui.is_mouse_released(left_button)
        }
    }

    pub(crate) fn update(
        &mut self,
        ui: &Ui,
        data: &StatsData,
        state: &mut PersistentState,
    ) -> Frame {
        let mut frame = Frame::default();
        let [w, h] = ui.io().display_size;
        let scale = (w / 800.).min(h / 600.).min(1.0);
        ui.window("合成 / 赠送")
            .position([w * 0.5, h * 0.5], imgui::Condition::Always)
            .position_pivot([0.5, 0.5])
            .size([480. * scale, 420. * scale], imgui::Condition::Always)
            .resizable(false)
            .build(|| {
                let escape = ui.is_key_pressed_no_repeat(Key::Escape);
                if let Some((result, _)) = &self.result {
                    ui.text_wrapped(result);
                    if ui.button("确定") || escape || ui.is_key_pressed_no_repeat(Key::Enter) {
                        self.result = None;
                    }
                    return;
                }
                let config = &self.config[self.group - 1];
                if let Some((selection, action)) = self.pending {
                    if let Some((_, key)) = selection.recipe(state, data) {
                        let prompt = match action {
                            Action::Donate => &config.donate,
                            Action::Compose => &config.compose,
                        };
                        ui.text_wrapped(recipe_text(&prompt.text, key, data));
                        if ui.button(&prompt.yes)
                            || ui.is_key_pressed_no_repeat(Key::Enter)
                            || ui.is_key_pressed_no_repeat(Key::Space)
                        {
                            match selection.confirm(action, state, data, config) {
                                Ok(()) => {
                                    frame.cue = Some("wa010");
                                    if action == Action::Compose {
                                        self.result = Some((
                                            recipe_text(&config.composed, key, data),
                                            Portrait::Composed,
                                        ));
                                    }
                                }
                                Err(error) => {
                                    log::warn!("PAL3A Compose/Donate: {error:#}");
                                    self.result = Some(("无法完成操作".into(), Portrait::Greeting));
                                }
                            }
                            self.pending = None;
                        } else {
                            ui.same_line();
                            if ui.button(&prompt.no) || escape {
                                self.pending = None;
                            }
                        }
                    } else {
                        log::warn!("PAL3A Compose/Donate: selected recipe disappeared");
                        self.pending = None;
                    }
                    return;
                }
                for (index, label) in ["温慧", "王蓬絮", "星璇", "雷元戈"].into_iter().enumerate()
                {
                    let group = index + 1;
                    if state.party().contains(group as i32) {
                        if ui.small_button(label) {
                            if self.group != group {
                                frame.cue = Some(GREETING_CUE);
                            }
                            self.select_group(group, data, state);
                        }
                        ui.same_line();
                    }
                }
                frame.close = ui.small_button("离开") || escape;
                if frame.close {
                    return;
                }
                let config = &self.config[self.group - 1];
                ui.text(format!("好感度：{}", state.favor(self.group as i32)));
                ui.text_wrapped(&config.greeting);
                for (slot, row) in state.compose_donate().0[self.group].iter().enumerate() {
                    let Some(key) = row.item.and_then(|id| data.item(id)) else {
                        continue;
                    };
                    if state.inventory().quantity(key.id) <= 0 {
                        continue;
                    }
                    let label = format!(
                        "{}{}##{slot}",
                        key.name,
                        if row.composed { "（已合成）" } else { "" }
                    );
                    if ui
                        .selectable_config(label)
                        .selected(self.selection.is_some_and(|s| s.slot == slot))
                        .build()
                    {
                        frame.cue = Some("wa001");
                        self.selection = Some(Selection {
                            group: self.group,
                            slot,
                        });
                    }
                }
                if let Some(selection) = self.selection
                    && let Some((_, key)) = selection.recipe(state, data)
                {
                    if let Some(action) = selection.available(state, data) {
                        let label = match action {
                            Action::Donate => "赠送",
                            Action::Compose => "合成",
                        };
                        if ui.button(label) {
                            self.pending = Some((selection, action));
                            frame.cue = Some(GREETING_CUE);
                        }
                    } else {
                        let dialogue = match self.unavailable_portrait(selection, data, state) {
                            Portrait::Composed => &config.composed,
                            Portrait::LowFavor => &config.no_favor,
                            _ => &config.no_source,
                        };
                        ui.text_wrapped(recipe_text(dialogue, key, data));
                    }
                }
            });
        frame
    }
}

fn recipe_text(
    text: &str,
    key: &fileformats::pal3::gdb::ItemDefinition,
    data: &StatsData,
) -> String {
    let Some(recipe) = key.compose_donate else {
        return text.into();
    };
    let name = |id| data.item(id).map_or("?", |item| item.name.as_str());
    text.replace("\\k", &key.name)
        .replace("\\m", name(recipe.material))
        .replace("\\c", name(recipe.output))
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::GenericImageView;

    #[test]
    #[ignore = "requires PAL3A_ASSET_PATH"]
    fn shipped_compose_donate_art_resolves() {
        let vfs = packfs::init_virtual_fs(std::env::var("PAL3A_ASSET_PATH").unwrap(), None);
        let manifest = vfs
            .read_to_end("/basedata/basedata/ui/UIArtist.plug")
            .unwrap();
        let atlas = crate::openpal3::loaders::pos::parse(&manifest);
        for (name, width, height) in [
            ("hcdb", 800, 58),
            ("sub_exit0", 60, 64),
            ("sub_exit1", 60, 64),
            ("sub_exit2", 60, 64),
        ] {
            let entry = atlas.get(&format!("ui/subgame/zshc/{name}.tga")).unwrap();
            assert_eq!((entry.w, entry.h), (width, height));
            let page = format!("/basedata/basedata/ui/UILib/{}", entry.lib);
            assert!(vfs.read_to_end(&page).or_else(|_| vfs.read_to_end(
                std::path::Path::new(&page).with_extension("dds"),
            )).is_ok(), "{page}");
        }
        let config = RoleConfig::load_all(&vfs).unwrap();
        assert!(
            config[0].portraits[Portrait::LowFavor as usize]
                .eq_ignore_ascii_case("role/102/102E.tga")
        );
        for name in config.iter().flat_map(|role| &role.portraits) {
            let bytes = vfs
                .read_to_end(format!("/basedata/basedata/{name}"))
                .unwrap();
            let portrait =
                image::load_from_memory_with_format(&bytes, image::ImageFormat::Tga).unwrap();
            assert_eq!((portrait.width(), portrait.height()), (256, 512), "{name}");
        }
    }

    #[test]
    #[ignore = "requires PAL3A_ASSET_PATH"]
    fn shipped_compose_donate_title_requires_all_confirmed_recipes_across_saves() {
        let vfs = packfs::init_virtual_fs(std::env::var("PAL3A_ASSET_PATH").unwrap(), None);
        let base = "/basedata/basedata";
        let bytes = vfs
            .read_to_end(format!("{base}/cbdata/PAL3A_Softstar.gdb"))
            .unwrap();
        let combat = vfs
            .read_to_end_from_gbk(format!("{base}/datascript/combat.ini"))
            .unwrap();
        let mut data = StatsData::load_for_game(&bytes, &combat, GameType::PAL3A).unwrap();
        let names = vfs
            .read_to_end_from_gbk(format!("{base}/datascript/NameSys.txt"))
            .unwrap();
        data.load_status_title_thresholds(&names).unwrap();
        let mut state = PersistentState::new(GameType::PAL3A.app_name().into());
        state.set_global(G_STORY, 60100);
        let mut counts = [0; GROUPS];
        for item in data.items().filter(|item| item.compose_donate.is_some()) {
            let recipe = item.compose_donate.unwrap();
            counts[recipe.group as usize] += 1;
            state.inventory_mut().add_stack(item.id, 1);
            state.inventory_mut().add_stack(recipe.output, 1);
        }
        assert_eq!(counts, [0, 10, 10, 10, 10]);
        for group in 1..GROUPS {
            state.party_mut().set_in_team(group as i32, true);
        }

        let mut imgui = imgui::Context::create();
        imgui.set_ini_filename(None);
        imgui.io_mut().display_size = [800., 600.];
        imgui.fonts().build_rgba32_texture();
        let mut session = Session::open(&vfs, &data, &mut state).unwrap();
        for group in 1..GROUPS {
            session.select_group(group, &data, &mut state);
            assert_eq!(session.portrait(&data, &state), Portrait::Greeting);
            for slot in 0..SLOTS {
                let selection = Selection { group, slot };
                let (_, key) = selection.recipe(&state, &data).unwrap();
                let recipe = key.compose_donate.unwrap();
                assert!(
                    selection
                        .confirm(
                            Action::Compose,
                            &mut state,
                            &data,
                            &session.config[group - 1]
                        )
                        .is_err()
                );
                let old_favor = state.favor(group as i32);
                if group == 1 && slot == 0 {
                    session.selection = Some(selection);
                    assert_eq!(session.portrait(&data, &state), Portrait::Donate);
                    session.pending = Some((selection, Action::Donate));
                    imgui.io_mut().add_key_event(Key::Enter, true);
                    let frame = session.update(imgui.frame(), &data, &mut state);
                    imgui.render();
                    assert!(!frame.close);
                    assert_eq!(frame.cue, Some("wa010"));
                    imgui.io_mut().add_key_event(Key::Enter, false);
                    let idle = session.update(imgui.frame(), &data, &mut state);
                    imgui.render();
                    assert_eq!(idle.cue, None);
                    assert_eq!(session.portrait(&data, &state), Portrait::MissingMaterial);
                } else {
                    selection
                        .confirm(
                            Action::Donate,
                            &mut state,
                            &data,
                            &session.config[group - 1],
                        )
                        .unwrap();
                }
                assert_eq!(state.favor(group as i32), old_favor + 5);
                assert_eq!(state.inventory().quantity(key.id), 1);
                assert_eq!(selection.available(&state, &data), None);
                assert_eq!(state.inventory().quantity(recipe.output), 1);
            }
        }
        state.award_status_titles(&data);
        assert_eq!(state.inventory().quantity(6622), 0);

        let reload = |state: &PersistentState| -> PersistentState {
            serde_json::from_slice(&serde_json::to_vec(state).unwrap()).unwrap()
        };
        state = reload(&state);
        for group in 1..GROUPS {
            for slot in 0..SLOTS {
                let selection = Selection { group, slot };
                let (_, key) = selection.recipe(&state, &data).unwrap();
                let recipe = key.compose_donate.unwrap();
                assert!(state.compose_donate().0[group][slot].donated);
                let current = state.favor(group as i32);
                if recipe.required_favor > 0 {
                    state.add_favor(group as i32, recipe.required_favor as i32 - 1 - current);
                    state.inventory_mut().add_stack(recipe.material, 2);
                    assert_eq!(selection.available(&state, &data), None);
                    state.add_favor(group as i32, 1);
                } else {
                    state.inventory_mut().add_stack(recipe.material, 2);
                }
                assert_eq!(selection.available(&state, &data), Some(Action::Compose));
                let materials = state.inventory().quantity(recipe.material);
                if group == 4 && slot == 9 {
                    session.pending = Some((selection, Action::Compose));
                    imgui.io_mut().add_key_event(Key::Escape, true);
                    let cancelled = session.update(imgui.frame(), &data, &mut state);
                    imgui.render();
                    assert!(!cancelled.close);
                    assert_eq!(cancelled.cue, None);
                    assert!(session.pending.is_none());
                    assert_eq!(state.inventory().quantity(recipe.material), materials);

                    state = reload(&state);
                    state.award_status_titles(&data);
                    assert_eq!(state.inventory().quantity(6622), 0);
                    session.pending = Some((selection, Action::Compose));
                    imgui.io_mut().add_key_event(Key::Escape, false);
                    imgui.io_mut().add_key_event(Key::Enter, true);
                    let confirmed = session.update(imgui.frame(), &data, &mut state);
                    imgui.render();
                    assert!(!confirmed.close);
                    assert_eq!(confirmed.cue, Some("wa010"));
                    assert_eq!(session.portrait(&data, &state), Portrait::Composed);
                    let result = session.update(imgui.frame(), &data, &mut state);
                    imgui.render();
                    assert_eq!(result.cue, None);
                } else {
                    selection
                        .confirm(
                            Action::Compose,
                            &mut state,
                            &data,
                            &session.config[group - 1],
                        )
                        .unwrap();
                }
                assert_eq!(state.inventory().quantity(recipe.material), materials - 1);
                assert_eq!(state.inventory().quantity(recipe.output), 2);
                assert_eq!(
                    selection.available(&state, &data),
                    (group >= 3).then_some(Action::Compose)
                );
            }
        }
        assert_eq!(state.inventory().quantity(6622), 0);
        state = reload(&state);
        state.award_status_titles(&data);
        assert_eq!(state.inventory().quantity(6622), 1);
        state = reload(&state);
        state.award_status_titles(&data);
        assert_eq!(state.inventory().quantity(6622), 1);
    }
}
