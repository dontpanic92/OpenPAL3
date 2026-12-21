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
    Add,
    Subtract,
    Clear,
    Checkout,
    Exit,
}

impl Action {
    pub(crate) fn for_frame(
        escape: bool,
        enter: bool,
        pointer_action: impl FnOnce() -> Option<Self>,
    ) -> Option<Self> {
        if escape {
            Some(Self::Exit)
        } else if enter {
            Some(Self::Checkout)
        } else {
            pointer_action()
        }
    }

    pub(crate) fn button_sound(self) -> Option<&'static str> {
        match self {
            Self::Checkout | Self::Clear | Self::Exit => Some(TRANSITION_SOUND),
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
            selected: Self::items(inventory, data)
                .find(|(item, _)| CATEGORIES[0].contains(item, false))
                .map(|(item, _)| item.id),
            ..Self::default()
        }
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
    ) -> Result<Transition> {
        match action {
            Action::Select(id) => {
                self.selected = id.filter(|id| {
                    Self::items(state.inventory(), data).any(|(item, _)| item.id == *id)
                });
            }
            Action::Add | Action::Subtract => {
                if let Some(id) = self.selected {
                    let owned = state.inventory().quantity(id).max(0);
                    let delta = if action == Action::Add { 1 } else { -1 };
                    let count = self.quantity(id).saturating_add(delta).clamp(0, owned);
                    if count > 0 {
                        self.quantities.insert(id, count);
                    } else {
                        self.quantities.remove(&id);
                    }
                }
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
                return Ok(Transition::ReturnToShop);
            }
            Action::Exit => {
                *self = Self::default();
                return Ok(Transition::ReturnToShop);
            }
        }
        Ok(Transition::Stay)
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
            Transition::ReturnToShop
        );
        assert_eq!(state.money(), money + 10);
        assert_eq!(state.inventory().quantity(1), 1);
        assert_eq!(state.inventory().quantity(2), 2);
        assert_eq!(
            draft.apply(Action::Checkout, &mut state, &data).unwrap(),
            Transition::ReturnToShop
        );
        assert_eq!(state.money(), money + 10, "empty checkout never pays again");
    }

    #[test]
    fn hockshop_sale_enter_checks_out_before_pointer_input_even_on_an_empty_cart() {
        let (data, mut state) = fixture();
        let money = state.money();
        let mut draft = SaleDraft::new(state.inventory(), &data);

        assert_eq!(Action::for_frame(false, false, || Some(Action::Clear)), Some(Action::Clear));
        assert_eq!(Action::for_frame(true, true, || unreachable!()), Some(Action::Exit));
        let checkout = Action::for_frame(false, true, || unreachable!()).unwrap();
        assert_eq!(checkout.button_sound(), Some("wa001"));
        assert_eq!(draft.apply(checkout, &mut state, &data).unwrap(), Transition::ReturnToShop);
        assert_eq!(state.money(), money);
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
            Transition::Stay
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
            Transition::ReturnToShop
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
            Transition::ReturnToShop
        );
        assert_eq!(
            state.money(),
            money + 2 * (recovery.price / 2 + equipment.price / 2)
        );
        assert!(state.inventory().stacks().is_empty());
    }
}
