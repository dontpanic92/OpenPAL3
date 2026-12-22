use anyhow::{Context, Result, ensure};
use common::store_ext::StoreExt2;
use imgui::{Key, Ui};
use serde::{Deserialize, Serialize};

use super::{
    G_STORY, encampment::language_entry, loaders::stats::StatsData,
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
    result: Option<String>,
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

    pub(crate) fn update(
        &mut self,
        ui: &Ui,
        data: &StatsData,
        state: &mut PersistentState,
    ) -> bool {
        let mut close = false;
        ui.window("合成 / 赠送")
            .position(
                [ui.io().display_size[0] * 0.5, ui.io().display_size[1] * 0.5],
                imgui::Condition::Always,
            )
            .position_pivot([0.5, 0.5])
            .size([480., 420.], imgui::Condition::FirstUseEver)
            .build(|| {
                let escape = ui.is_key_pressed_no_repeat(Key::Escape);
                if let Some(result) = &self.result {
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
                                Ok(()) if action == Action::Compose => {
                                    self.result = Some(recipe_text(&config.composed, key, data));
                                }
                                Ok(()) => (),
                                Err(error) => {
                                    log::warn!("PAL3A Compose/Donate: {error:#}");
                                    self.result = Some("无法完成操作".into());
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
                            self.select_group(group, data, state);
                        }
                        ui.same_line();
                    }
                }
                close = ui.small_button("离开") || escape;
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
                        self.selection = Some(Selection {
                            group: self.group,
                            slot,
                        });
                    }
                }
                if let Some(selection) = self.selection
                    && let Some((row, key)) = selection.recipe(state, data)
                {
                    if let Some(action) = selection.available(state, data) {
                        let label = match action {
                            Action::Donate => "赠送",
                            Action::Compose => "合成",
                        };
                        if ui.button(label) {
                            self.pending = Some((selection, action));
                        }
                    } else {
                        let dialogue = if row.composed
                            && (self.group <= 2
                                || key
                                    .compose_donate
                                    .is_some_and(|r| state.inventory().quantity(r.material) <= 0))
                        {
                            &config.composed
                        } else if key
                            .compose_donate
                            .is_some_and(|r| state.inventory().quantity(r.material) > 0)
                        {
                            &config.no_favor
                        } else {
                            &config.no_source
                        };
                        ui.text_wrapped(recipe_text(dialogue, key, data));
                    }
                }
            });
        close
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

        let mut session = Session::open(&vfs, &data, &mut state).unwrap();
        for group in 1..GROUPS {
            session.select_group(group, &data, &mut state);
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
                selection
                    .confirm(
                        Action::Donate,
                        &mut state,
                        &data,
                        &session.config[group - 1],
                    )
                    .unwrap();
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
                    let mut imgui = imgui::Context::create();
                    imgui.set_ini_filename(None);
                    imgui.io_mut().display_size = [800., 600.];
                    imgui.fonts().build_rgba32_texture();
                    session.pending = Some((selection, Action::Compose));
                    imgui.io_mut().add_key_event(Key::Escape, true);
                    assert!(!session.update(imgui.frame(), &data, &mut state));
                    imgui.render();
                    assert!(session.pending.is_none());
                    assert_eq!(state.inventory().quantity(recipe.material), materials);

                    state = reload(&state);
                    state.award_status_titles(&data);
                    assert_eq!(state.inventory().quantity(6622), 0);
                    session.pending = Some((selection, Action::Compose));
                    imgui.io_mut().add_key_event(Key::Escape, false);
                    imgui.io_mut().add_key_event(Key::Enter, true);
                    assert!(!session.update(imgui.frame(), &data, &mut state));
                    imgui.render();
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
