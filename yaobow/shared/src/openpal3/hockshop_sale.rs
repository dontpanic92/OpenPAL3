use std::collections::BTreeMap;

use anyhow::{Context, Result, ensure};
use fileformats::pal3::gdb::ItemDefinition;

use super::{
    loaders::stats::StatsData,
    states::{inventory::InventoryState, persistent_state::PersistentState},
    ui::deal::SaleCategory,
};

pub(crate) const TRANSITION_SOUND: &str = "wa001";

pub(crate) const CATEGORIES: [SaleCategory; 6] = [
    SaleCategory::Recovery,
    SaleCategory::Treasure,
    SaleCategory::Attack,
    SaleCategory::Material,
    SaleCategory::Antique,
    SaleCategory::Equipment,
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Action {
    Select(Option<u32>),
    SelectCategory(usize),
    RejectCategory,
    Add,
    Subtract,
    Clear,
    Checkout,
    Exit,
}

#[derive(Default)]
pub(crate) struct SaleKeys {
    pub enter: bool,
    pub page_up: bool,
    pub page_down: bool,
    pub space: bool,
    pub left: bool,
    pub right: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum SaleShortcut {
    Quantity(Action),
    CategoryStep(i32),
}

impl SaleKeys {
    pub fn shortcut(&self) -> Option<SaleShortcut> {
        if self.page_up {
            Some(SaleShortcut::Quantity(Action::Add))
        } else if self.page_down {
            Some(SaleShortcut::Quantity(Action::Subtract))
        } else if self.space {
            // HockShop Sale never shows the standard Sale notice.
            None
        } else if self.left {
            Some(SaleShortcut::CategoryStep(-1))
        } else {
            self.right.then_some(SaleShortcut::CategoryStep(1))
        }
    }

    pub(crate) fn escape_requested(&self, escape: bool) -> bool {
        escape && !self.enter && !self.space && self.shortcut().is_none()
    }

    pub(crate) fn action_for_frame(
        &self,
        escape: bool,
        pointer_action: impl FnOnce() -> Option<Action>,
    ) -> Option<Action> {
        if self.enter {
            Some(Action::Checkout)
        } else if self.escape_requested(escape) {
            Some(Action::Exit)
        } else {
            pointer_action()
        }
    }
}

impl Action {
    fn button_sound(self) -> Option<&'static str> {
        match self {
            Self::Checkout | Self::Clear | Self::Exit | Self::SelectCategory(_) => {
                Some(TRANSITION_SOUND)
            }
            Self::RejectCategory => Some("wa004"),
            Self::Select(_) | Self::Add | Self::Subtract => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Transition {
    Stay,
    ReturnToShop,
}

#[derive(Default)]
pub(crate) struct SaleDraft {
    selected: Option<u32>,
    quantities: BTreeMap<u32, i32>,
}

impl SaleDraft {
    pub fn new(inventory: &InventoryState, data: &StatsData) -> Self {
        Self {
            selected: Self::first_in_category(inventory, data, 0),
            ..Self::default()
        }
    }

    pub fn first_in_category(
        inventory: &InventoryState,
        data: &StatsData,
        tab: usize,
    ) -> Option<u32> {
        Self::items(inventory, data)
            .find(|(item, _)| CATEGORIES[tab].contains(item, false))
            .map(|(item, _)| item.id)
    }

    pub fn items<'a>(
        inventory: &'a InventoryState,
        data: &'a StatsData,
    ) -> impl Iterator<Item = (&'a ItemDefinition, i32)> {
        inventory.stacks().iter().filter_map(|stack| {
            let item = data.item(stack.id)?;
            (stack.count > 0 && eligible(item)).then_some((item, stack.count))
        })
    }

    pub fn selected(&self) -> Option<u32> {
        self.selected
    }

    pub fn quantity(&self, id: u32) -> i32 {
        self.quantities.get(&id).copied().unwrap_or(0)
    }

    pub(crate) fn select_category(
        &mut self,
        inventory: &InventoryState,
        data: &StatsData,
        tab: usize,
    ) {
        self.selected = Self::first_in_category(inventory, data, tab);
    }

    pub(crate) fn adjust_quantity(
        &mut self,
        inventory: &InventoryState,
        action: Action,
    ) -> Option<&'static str> {
        let id = self.selected?;
        let owned = inventory.quantity(id).max(0);
        let delta = match action {
            Action::Add => 1,
            Action::Subtract => -1,
            _ => return None,
        };
        let count = self.quantity(id).saturating_add(delta).clamp(0, owned);
        if count > 0 {
            self.quantities.insert(id, count);
        } else {
            self.quantities.remove(&id);
        }
        let endpoint = if delta > 0 {
            count == owned
        } else {
            count == 0
        };
        Some(if endpoint { "wa004" } else { "wa005" })
    }

    pub fn total(&self, data: &StatsData) -> Option<i32> {
        self.quantities
            .iter()
            .try_fold(0i32, |total, (&id, &count)| {
                let price = Self::unit_price(data.item(id)?);
                total.checked_add(price.checked_mul(count)?)
            })
    }

    pub fn unit_price(item: &ItemDefinition) -> i32 {
        // 0x4767d0 divides the base price before multiplying by the draft quantity.
        item.price / 2
    }

    pub fn apply(
        &mut self,
        action: Action,
        state: &mut PersistentState,
        data: &StatsData,
    ) -> Result<(Transition, Option<&'static str>)> {
        match action {
            Action::Select(id) => {
                self.selected = id.filter(|id| {
                    Self::items(state.inventory(), data).any(|(item, _)| item.id == *id)
                });
            }
            Action::SelectCategory(tab) => self.select_category(state.inventory(), data, tab),
            Action::RejectCategory => {}
            Action::Add | Action::Subtract => {
                return Ok((
                    Transition::Stay,
                    self.adjust_quantity(state.inventory(), action),
                ));
            }
            Action::Clear => *self = Self::default(),
            Action::Checkout => {
                let total = self.total(data).context("invalid HockShop sale total")?;
                ensure!(
                    state.money().checked_add(total).is_some(),
                    "HockShop wallet overflow"
                );
                for (&id, &count) in &self.quantities {
                    ensure!(
                        state.inventory().quantity(id) >= count
                            && data.item(id).is_some_and(eligible),
                        "HockShop sale item {id} is no longer available"
                    );
                }
                for (&id, &count) in &self.quantities {
                    let bag = state.inventory_mut();
                    if count == bag.quantity(id) {
                        bag.remove_stack(id);
                    } else {
                        for _ in 0..count {
                            bag.remove_one(id);
                        }
                    }
                }
                state.add_money(total);
                *self = Self::default();
                return Ok((Transition::ReturnToShop, action.button_sound()));
            }
            Action::Exit => {
                *self = Self::default();
                return Ok((Transition::ReturnToShop, action.button_sound()));
            }
        }
        Ok((Transition::Stay, action.button_sound()))
    }
}

fn eligible(item: &ItemDefinition) -> bool {
    CATEGORIES
        .iter()
        .any(|category| category.contains(item, false))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::openpal3::loaders::stats::test_data_with_items;

    fn fixture() -> (StatsData, PersistentState) {
        let data = test_data_with_items(&[
            ItemDefinition {
                id: 1,
                category: 1,
                price: 9,
                ..Default::default()
            },
            ItemDefinition {
                id: 2,
                category: 7,
                price: 5,
                ..Default::default()
            },
            ItemDefinition {
                id: 3,
                category: 6,
                price: 99,
                ..Default::default()
            },
            ItemDefinition {
                id: 8146,
                category: 7,
                price: 99,
                ..Default::default()
            },
        ]);
        let mut state = PersistentState::new("pal3".to_owned());
        for id in [1, 2, 3, 8146] {
            state.inventory_mut().add_stack(id, 3);
        }
        (data, state)
    }

    #[test]
    fn hockshop_sale_stages_multiple_categories_and_pays_half_per_unit_once() {
        let (data, mut state) = fixture();
        let money = state.money();
        let mut draft = SaleDraft::new(state.inventory(), &data);
        assert_eq!(
            SaleDraft::items(state.inventory(), &data)
                .map(|(item, _)| item.id)
                .collect::<Vec<_>>(),
            [1, 2],
        );
        assert_eq!(draft.selected(), Some(1));
        for _ in 0..4 {
            draft.apply(Action::Add, &mut state, &data).unwrap();
        }
        assert_eq!(draft.quantity(1), 3);
        draft.apply(Action::Subtract, &mut state, &data).unwrap();
        draft
            .apply(Action::Select(Some(2)), &mut state, &data)
            .unwrap();
        draft.apply(Action::Subtract, &mut state, &data).unwrap();
        assert_eq!(draft.quantity(2), 0);
        draft.apply(Action::Add, &mut state, &data).unwrap();
        assert_eq!(draft.total(&data), Some(10));
        assert_eq!(state.money(), money);
        assert_eq!(state.inventory().quantity(1), 3);
        assert_eq!(state.inventory().quantity(2), 3);
        assert_eq!(
            draft.apply(Action::Checkout, &mut state, &data).unwrap(),
            (Transition::ReturnToShop, Some("wa001"))
        );
        assert_eq!(state.money(), money + 10);
        assert_eq!(state.inventory().quantity(1), 1);
        assert_eq!(state.inventory().quantity(2), 2);
        assert_eq!(
            draft.apply(Action::Checkout, &mut state, &data).unwrap(),
            (Transition::ReturnToShop, Some("wa001"))
        );
        assert_eq!(state.money(), money + 10, "empty checkout never pays again");
    }

    #[test]
    fn hockshop_sale_enter_checks_out_before_pointer_input_even_on_an_empty_cart() {
        let (data, mut state) = fixture();
        let money = state.money();
        let mut draft = SaleDraft::new(state.inventory(), &data);

        let keys = SaleKeys::default();
        assert_eq!(
            keys.action_for_frame(false, || Some(Action::Clear)),
            Some(Action::Clear)
        );
        assert_eq!(
            keys.action_for_frame(true, || unreachable!()),
            Some(Action::Exit)
        );
        let keys = SaleKeys {
            enter: true,
            space: true,
            ..Default::default()
        };
        assert!(!keys.escape_requested(true));
        let checkout = keys.action_for_frame(true, || unreachable!()).unwrap();
        assert_eq!(
            draft.apply(checkout, &mut state, &data).unwrap(),
            (Transition::ReturnToShop, Some("wa001"))
        );
        assert_eq!(state.money(), money);
        assert_eq!(state.inventory().quantity(1), 3);
    }

    #[test]
    fn hockshop_sale_shortcuts_prioritize_quantity_then_category() {
        let mut keys = SaleKeys {
            page_up: true,
            page_down: true,
            space: true,
            left: true,
            right: true,
            ..SaleKeys::default()
        };
        assert_eq!(keys.shortcut(), Some(SaleShortcut::Quantity(Action::Add)));
        assert!(!keys.escape_requested(true));
        keys.page_up = false;
        assert_eq!(
            keys.shortcut(),
            Some(SaleShortcut::Quantity(Action::Subtract))
        );
        keys.page_down = false;
        assert_eq!(keys.shortcut(), None);
        keys.space = false;
        assert_eq!(keys.shortcut(), Some(SaleShortcut::CategoryStep(-1)));
        assert!(!keys.escape_requested(true));
        keys.left = false;
        assert_eq!(keys.shortcut(), Some(SaleShortcut::CategoryStep(1)));
    }

    #[test]
    fn hockshop_sale_space_keeps_the_draft_and_allows_pointer_input() {
        let (data, mut state) = fixture();
        let money = state.money();
        let mut draft = SaleDraft::new(state.inventory(), &data);
        draft.apply(Action::Add, &mut state, &data).unwrap();
        let keys = SaleKeys {
            space: true,
            right: true,
            ..SaleKeys::default()
        };

        assert_eq!(keys.shortcut(), None);
        assert_eq!(keys.action_for_frame(true, || None), None);
        assert_eq!(draft.selected(), Some(1));
        assert_eq!(draft.quantity(1), 1);
        assert_eq!(state.money(), money);
        assert_eq!(state.inventory().quantity(1), 3);

        assert!(!keys.escape_requested(true));
        let action = keys.action_for_frame(true, || Some(Action::Clear)).unwrap();
        assert_eq!(
            draft.apply(action, &mut state, &data).unwrap().0,
            Transition::Stay
        );
        assert_eq!(draft.selected(), None);
        assert_eq!(draft.quantity(1), 0);
    }

    #[test]
    fn hockshop_sale_quantity_keys_request_endpoint_and_interior_cues() {
        let (data, state) = fixture();
        let mut draft = SaleDraft::new(state.inventory(), &data);
        for (action, count, sound) in [
            (Action::Subtract, 0, "wa004"),
            (Action::Add, 1, "wa005"),
            (Action::Add, 2, "wa005"),
            (Action::Add, 3, "wa004"),
            (Action::Add, 3, "wa004"),
            (Action::Subtract, 2, "wa005"),
        ] {
            assert_eq!(
                draft.adjust_quantity(state.inventory(), action),
                Some(sound)
            );
            assert_eq!(draft.quantity(1), count);
        }
        draft.select_category(state.inventory(), &data, 5);
        assert_eq!(draft.selected(), Some(2));
        draft.select_category(state.inventory(), &data, 4);
        assert_eq!(draft.selected(), None);
        assert_eq!(
            draft.adjust_quantity(state.inventory(), Action::Subtract),
            None
        );
        draft.select_category(state.inventory(), &data, 0);
        assert_eq!(draft.selected(), Some(1));
        assert_eq!(draft.quantity(1), 2);
        assert_eq!(state.inventory().quantity(1), 3);
    }

    #[test]
    fn hockshop_sale_no_clears_and_stays_exit_discards_and_returns() {
        let (data, mut state) = fixture();
        let money = state.money();
        let mut draft = SaleDraft::new(state.inventory(), &data);
        for id in [1, 2] {
            draft
                .apply(Action::Select(Some(id)), &mut state, &data)
                .unwrap();
            draft.apply(Action::Add, &mut state, &data).unwrap();
        }
        assert_eq!(
            draft.apply(Action::Clear, &mut state, &data).unwrap(),
            (Transition::Stay, Some("wa001"))
        );
        assert_eq!(draft.selected(), None);
        assert_eq!(draft.total(&data), Some(0));
        draft.apply(Action::Add, &mut state, &data).unwrap();
        assert_eq!(draft.total(&data), Some(0), "No clears the active row too");
        draft
            .apply(Action::Select(Some(1)), &mut state, &data)
            .unwrap();
        draft.apply(Action::Add, &mut state, &data).unwrap();
        assert_eq!(
            draft.apply(Action::Exit, &mut state, &data).unwrap(),
            (Transition::ReturnToShop, Some("wa001"))
        );
        assert_eq!(state.money(), money);
        assert_eq!(state.inventory().quantity(1), 3);
        assert_eq!(state.inventory().quantity(2), 3);
        let reopened = SaleDraft::new(state.inventory(), &data);
        assert_eq!(reopened.selected(), Some(1));
        assert_eq!(reopened.total(&data), Some(0));
    }

    #[test]
    fn hockshop_sale_stale_stock_does_not_partially_settle() {
        let (data, mut state) = fixture();
        let money = state.money();
        let mut draft = SaleDraft::new(state.inventory(), &data);
        for id in [1, 2] {
            draft
                .apply(Action::Select(Some(id)), &mut state, &data)
                .unwrap();
            draft.apply(Action::Add, &mut state, &data).unwrap();
        }
        state.inventory_mut().remove_stack(2);
        assert!(draft.apply(Action::Checkout, &mut state, &data).is_err());
        assert_eq!(draft.total(&data), Some(6));
        assert_eq!(state.inventory().quantity(1), 3);
        assert_eq!(state.money(), money);
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH"]
    fn shipped_pal3_hockshop_sale_checks_out_retail_stock_at_its_base_price() {
        use common::store_ext::StoreExt2;
        use fileformats::pal3::gdb::read_items;

        let vfs = packfs::init_virtual_fs(std::env::var("PAL3_ASSET_PATH").unwrap(), None);
        let bytes = vfs
            .read_to_end("/basedata/basedata/cbdata/PAL3_Softstar.gdb")
            .unwrap();
        let items = read_items(&bytes).unwrap();
        let data = test_data_with_items(&items);
        let recovery = items
            .iter()
            .find(|item| item.category == 1 && item.price > 0)
            .unwrap();
        let equipment = items
            .iter()
            .find(|item| CATEGORIES[5].contains(item, false) && item.price > 0)
            .unwrap();
        let mut state = PersistentState::new("pal3".to_owned());
        let money = state.money();
        for item in [recovery, equipment] {
            state.inventory_mut().add_stack(item.id, 2);
        }
        let mut draft = SaleDraft::new(state.inventory(), &data);
        for item in [recovery, equipment] {
            draft
                .apply(Action::Select(Some(item.id)), &mut state, &data)
                .unwrap();
            for _ in 0..2 {
                draft.apply(Action::Add, &mut state, &data).unwrap();
            }
        }
        assert_eq!(
            draft.apply(Action::Checkout, &mut state, &data).unwrap(),
            (Transition::ReturnToShop, Some("wa001"))
        );
        assert_eq!(
            state.money(),
            money + 2 * (recovery.price / 2 + equipment.price / 2)
        );
        assert!(state.inventory().stacks().is_empty());
    }
}
