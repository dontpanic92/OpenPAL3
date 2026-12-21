use std::collections::BTreeMap;

use common::store_ext::StoreExt2;

use super::{loaders::stats::StatsData, states::inventory::InventoryState};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Recipe {
    pub ingredient: u32,
    pub input: u32,
    pub output: u32,
}

impl Recipe {
    pub(crate) fn available(self, inventory: &InventoryState) -> bool {
        inventory.quantity(self.ingredient) > 0
            && inventory.quantity(self.input) > i32::from(self.ingredient == self.input)
    }

    fn refund(self, inventory: &mut InventoryState) {
        inventory.restore_one(self.ingredient);
        inventory.restore_one(self.input);
    }
}

pub(crate) fn recipes(data: &StatsData, inventory: &InventoryState) -> Vec<Recipe> {
    inventory
        .stacks()
        .iter()
        .filter_map(|stack| {
            let item = data.item(stack.id)?;
            if item.category != 12 || item.smelt_input == 0 || item.smelt_output == 0 {
                return None;
            }
            data.item(item.smelt_input)?;
            data.item(item.smelt_output)?;
            let recipe = Recipe {
                ingredient: item.id,
                input: item.smelt_input,
                output: item.smelt_output,
            };
            recipe.available(inventory).then_some(recipe)
        })
        .collect()
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) enum Phase {
    #[default]
    Closed,
    Parent,
    Intro,
    Browse,
    Prompt(Recipe),
    Cancelled,
    Heating {
        recipe: Recipe,
        elapsed: f32,
    },
    Result {
        recipe: Recipe,
        acknowledged: bool,
    },
    Leaving,
}

impl Phase {
    pub(crate) fn list_enabled(self) -> bool {
        matches!(
            self,
            Self::Browse | Self::Intro | Self::Cancelled | Self::Result { .. }
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Action {
    OpenList,
    Chat,
    Select(Recipe),
    Stage,
    Cancel,
    Acknowledge,
    Exit,
}

#[derive(Default)]
pub(crate) struct Smelting {
    pub phase: Phase,
    pub selected: Option<Recipe>,
    pub rows: Vec<Recipe>,
    continuation: Option<u32>,
    text: Option<BTreeMap<u16, String>>,
}

impl Smelting {
    pub(crate) fn open(&mut self, vfs: &mini_fs::MiniFs, continuation: Option<u32>) {
        debug_assert_eq!(self.phase, Phase::Closed);
        self.phase = Phase::Parent;
        if self.text.is_none() {
            self.text = Some(
                match vfs.read_to_end_from_gbk("/basedata/basedata/AssisLang.lang") {
                    Ok(text) => parse_text(&text),
                    Err(error) => {
                        log::warn!("Cannot load PAL3 smelting dialogue: {error}");
                        BTreeMap::new()
                    }
                },
            );
        }
        self.continuation = continuation.filter(|&proc| proc != 0);
    }

    pub(crate) fn text(&self, id: u16, fallback: &'static str) -> &str {
        self.text
            .as_ref()
            .and_then(|table| table.get(&id))
            .map_or(fallback, String::as_str)
    }

    pub(crate) fn can_chat(&self) -> bool {
        self.continuation.is_some()
    }

    pub(crate) fn close(&mut self, inventory: &mut InventoryState) {
        if let Phase::Prompt(recipe) | Phase::Heating { recipe, .. } = self.phase {
            recipe.refund(inventory);
        }
        self.phase = Phase::Closed;
        self.continuation = None;
        self.selected = None;
        self.rows.clear();
    }

    pub(crate) fn apply(
        &mut self,
        action: Action,
        data: &StatsData,
        inventory: &mut InventoryState,
    ) -> Option<u32> {
        match (self.phase, action) {
            (Phase::Parent, Action::OpenList) => {
                self.rows = recipes(data, inventory);
                self.selected = None;
                self.phase = if self.rows.is_empty() {
                    Phase::Browse
                } else {
                    Phase::Intro
                };
            }
            (Phase::Parent, Action::Chat) => {
                let proc = self.continuation.take()?;
                self.close(inventory);
                return Some(proc);
            }
            (Phase::Parent, Action::Exit) => self.close(inventory),
            (phase, Action::Select(recipe)) if phase.list_enabled() => {
                if self.rows.contains(&recipe) && recipe.available(inventory) {
                    self.selected = Some(recipe);
                    self.phase = Phase::Browse;
                }
            }
            (phase, Action::Stage) if phase.list_enabled() => {
                let recipe = self.selected?;
                if !self.rows.contains(&recipe) || !recipe.available(inventory) {
                    log::warn!(
                        "Cannot stage PAL3 smelting recipe: inputs unavailable for {}",
                        recipe.output
                    );
                    return None;
                }
                inventory.remove_one(recipe.ingredient);
                inventory.remove_one(recipe.input);
                self.phase = Phase::Prompt(recipe);
            }
            (Phase::Prompt(recipe), Action::Cancel) => {
                recipe.refund(inventory);
                self.phase = Phase::Cancelled;
            }
            (Phase::Prompt(recipe), Action::Acknowledge) => {
                self.phase = Phase::Heating {
                    recipe,
                    elapsed: 0.,
                };
            }
            (Phase::Intro | Phase::Cancelled, Action::Acknowledge | Action::Cancel) => {
                self.phase = Phase::Browse;
            }
            (Phase::Result { recipe, .. }, Action::Acknowledge) => {
                self.phase = Phase::Result {
                    recipe,
                    acknowledged: true,
                };
            }
            (phase, Action::Exit) if phase.list_enabled() => {
                self.phase = Phase::Leaving;
            }
            (Phase::Leaving, Action::Acknowledge | Action::Exit) => {
                self.rows.clear();
                self.selected = None;
                self.phase = Phase::Parent;
            }
            _ => {}
        }
        None
    }

    pub(crate) fn advance(&mut self, dt: f32, inventory: &mut InventoryState) {
        let Phase::Heating { recipe, elapsed } = &mut self.phase else {
            return;
        };
        if !dt.is_finite() || dt <= 0. {
            return;
        }
        *elapsed += dt;
        if *elapsed > 5. {
            let recipe = *recipe;
            inventory.add_stack(recipe.output, 1);
            self.selected = None;
            self.phase = Phase::Result {
                recipe,
                acknowledged: false,
            };
        }
    }
}

fn parse_text(text: &str) -> BTreeMap<u16, String> {
    text.lines()
        .filter_map(|line| {
            let (key, value) = line.trim().strip_prefix("Lang")?.split_once('$')?;
            let id = key.trim().parse().ok()?;
            let (value, _) = value.split_once('&')?;
            Some((id, value.trim().replace("\\n", "\n")))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::openpal3::loaders::stats::test_data_with_items;
    use fileformats::pal3::gdb::ItemDefinition;

    #[test]
    fn smelting_same_item_needs_two_and_forced_close_restores_reserved_quantity() {
        let data = test_data_with_items(&[
            ItemDefinition {
                id: 1,
                category: 12,
                smelt_input: 1,
                smelt_output: 2,
                ..Default::default()
            },
            ItemDefinition {
                id: 2,
                ..Default::default()
            },
        ]);
        let mut inventory = InventoryState::default();
        inventory.add_stack(1, 1);
        assert!(recipes(&data, &inventory).is_empty());
        inventory.remove_one(1);
        inventory.add_stack(1, 101);

        let mut session = Smelting {
            phase: Phase::Parent,
            ..Default::default()
        };
        session.apply(Action::OpenList, &data, &mut inventory);
        session.apply(Action::Select(session.rows[0]), &data, &mut inventory);
        session.apply(Action::Stage, &data, &mut inventory);
        assert_eq!(inventory.quantity(1), 99);
        session.apply(Action::Acknowledge, &data, &mut inventory);
        session.close(&mut inventory);
        session.close(&mut inventory);
        session.advance(60., &mut inventory);
        assert_eq!(inventory.quantity(1), 101);
        assert_eq!(inventory.quantity(2), 0);
    }
}
