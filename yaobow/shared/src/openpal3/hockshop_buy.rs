use std::collections::BTreeSet;

use anyhow::{Context, Result, ensure};

use super::states::persistent_state::PersistentState;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Action {
    Select(u32),
    Add,
    Subtract,
    Clear,
    Checkout,
    Exit,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Transition {
    Stay,
    ReturnToShop,
}

#[derive(Clone, Copy)]
pub(crate) struct Offer {
    pub id: u32,
    pub price: i32,
}

pub(crate) struct BuyDraft {
    pub offers: Vec<Offer>,
    pub selected: Option<u32>,
    pub insufficient_funds: bool,
    staged: BTreeSet<u32>,
}

impl BuyDraft {
    pub fn new(offers: Vec<Offer>) -> Self {
        Self {
            selected: offers.first().map(|offer| offer.id),
            offers,
            insufficient_funds: false,
            staged: BTreeSet::new(),
        }
    }

    pub fn staged(&self, id: u32) -> bool {
        self.staged.contains(&id)
    }

    pub fn total(&self) -> Option<i32> {
        self.offers
            .iter()
            .filter(|offer| self.staged(offer.id))
            .try_fold(0i32, |total, offer| total.checked_add(offer.price))
    }

    pub fn apply(
        &mut self,
        action: Action,
        state: &mut PersistentState,
        stock: &mut Vec<u32>,
    ) -> Result<Transition> {
        self.insufficient_funds = false;
        match action {
            Action::Select(id) => {
                if self.offers.iter().any(|offer| offer.id == id) {
                    self.selected = Some(id);
                }
            }
            Action::Add | Action::Subtract => {
                if let Some(id) = self.selected {
                    // HockShop sets the Buy row cap to one at 0x51f76b.
                    if action == Action::Add {
                        self.staged.insert(id);
                    } else {
                        self.staged.remove(&id);
                    }
                }
            }
            Action::Clear => {
                self.selected = None;
                self.staged.clear();
            }
            Action::Checkout if !self.staged.is_empty() => {
                let total = self
                    .total()
                    .filter(|&total| total >= 0)
                    .context("invalid HockShop Buy total")?;
                ensure!(
                    self.staged.iter().all(|id| stock.contains(id)),
                    "HockShop Buy offer is no longer available"
                );
                if state.money() < total {
                    self.insufficient_funds = true;
                    return Ok(Transition::Stay);
                }
                state.add_money(-total);
                for offer in self.offers.iter().filter(|offer| self.staged(offer.id)) {
                    // Retail 0x40ccf0 uses the standard inventory merge (99 cap).
                    state.inventory_mut().add_stack(offer.id, 1);
                }
                stock.retain(|id| !self.staged.contains(id));
                self.staged.clear();
                return Ok(Transition::ReturnToShop);
            }
            Action::Checkout => {}
            Action::Exit => {
                self.staged.clear();
                return Ok(Transition::ReturnToShop);
            }
        }
        Ok(Transition::Stay)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stage(draft: &mut BuyDraft, state: &mut PersistentState, stock: &mut Vec<u32>, id: u32) {
        draft.apply(Action::Select(id), state, stock).unwrap();
        draft.apply(Action::Add, state, stock).unwrap();
    }

    #[test]
    fn hockshop_buy_clear_and_exit_do_not_charge_or_consume_offers() {
        let mut state = PersistentState::new("pal3".to_owned());
        state.add_money(100);
        let money = state.money();
        let mut stock = vec![1, 2];
        let offers = vec![Offer { id: 1, price: 20 }, Offer { id: 2, price: 30 }];
        let mut draft = BuyDraft::new(offers.clone());
        assert_eq!(draft.selected, Some(1));
        stage(&mut draft, &mut state, &mut stock, 1);
        stage(&mut draft, &mut state, &mut stock, 2);
        assert_eq!(
            draft.apply(Action::Clear, &mut state, &mut stock).unwrap(),
            Transition::Stay
        );
        assert_eq!(draft.selected, None);
        assert_eq!(draft.total(), Some(0));
        assert_eq!(
            draft
                .apply(Action::Checkout, &mut state, &mut stock)
                .unwrap(),
            Transition::Stay
        );
        stage(&mut draft, &mut state, &mut stock, 2);
        assert_eq!(
            draft.apply(Action::Exit, &mut state, &mut stock).unwrap(),
            Transition::ReturnToShop
        );
        assert_eq!(state.money(), money);
        assert!(state.inventory().stacks().is_empty());
        assert_eq!(stock, [1, 2]);
        assert_eq!(BuyDraft::new(offers).total(), Some(0));
    }

    #[test]
    fn hockshop_buy_insufficient_funds_keep_the_cart_and_do_not_partially_settle() {
        let mut state = PersistentState::new("pal3".to_owned());
        state.add_money(-state.money() + 40);
        let mut stock = vec![1, 2, 3];
        let mut draft = BuyDraft::new(vec![Offer { id: 1, price: 18 }, Offer { id: 2, price: 25 }]);
        stage(&mut draft, &mut state, &mut stock, 1);
        draft.apply(Action::Add, &mut state, &mut stock).unwrap();
        assert_eq!(draft.total(), Some(18));
        stage(&mut draft, &mut state, &mut stock, 2);
        assert_eq!(
            draft
                .apply(Action::Checkout, &mut state, &mut stock)
                .unwrap(),
            Transition::Stay
        );
        assert!(draft.insufficient_funds);
        assert_eq!(draft.total(), Some(43));
        assert_eq!(state.money(), 40);
        assert!(state.inventory().stacks().is_empty());
        assert_eq!(stock, [1, 2, 3]);

        draft
            .apply(Action::Subtract, &mut state, &mut stock)
            .unwrap();
        assert!(!draft.insufficient_funds);
        assert_eq!(
            draft
                .apply(Action::Checkout, &mut state, &mut stock)
                .unwrap(),
            Transition::ReturnToShop
        );
        assert_eq!(state.money(), 22);
        assert_eq!(state.inventory().quantity(1), 1);
        assert_eq!(state.inventory().quantity(2), 0);
        assert_eq!(stock, [2, 3]);
        assert_eq!(
            draft
                .apply(Action::Checkout, &mut state, &mut stock)
                .unwrap(),
            Transition::Stay
        );
        assert_eq!(state.money(), 22);
    }

    #[test]
    fn hockshop_buy_stale_offer_rejects_the_whole_draft_and_success_preserves_row_order() {
        let mut state = PersistentState::new("pal3".to_owned());
        state.add_money(100);
        let money = state.money();
        let mut stock = vec![2, 1];
        let mut draft = BuyDraft::new(vec![Offer { id: 2, price: 22 }, Offer { id: 1, price: 10 }]);
        stage(&mut draft, &mut state, &mut stock, 1);
        stage(&mut draft, &mut state, &mut stock, 2);
        stock.remove(1);
        assert!(
            draft
                .apply(Action::Checkout, &mut state, &mut stock)
                .is_err()
        );
        assert_eq!(state.money(), money);
        assert!(state.inventory().stacks().is_empty());
        assert_eq!(stock, [2]);
        stock.push(1);
        assert_eq!(
            draft
                .apply(Action::Checkout, &mut state, &mut stock)
                .unwrap(),
            Transition::ReturnToShop
        );
        assert_eq!(state.money(), money - 32);
        assert_eq!(
            state
                .inventory()
                .stacks()
                .iter()
                .map(|stack| stack.id)
                .collect::<Vec<_>>(),
            [2, 1],
        );
        assert!(stock.is_empty());
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH"]
    fn shipped_pal3_hockshop_buy_settles_two_retail_offers_at_the_shipped_discount() {
        use crate::scripting::sce::commands::HockShopLevels;
        use common::store_ext::StoreExt2;
        use fileformats::pal3::gdb::read_items;

        let vfs = std::rc::Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3_ASSET_PATH").unwrap(),
            None,
        ));
        let levels = HockShopLevels::load(&vfs).unwrap();
        let bytes = vfs
            .read_to_end("/basedata/basedata/cbdata/PAL3_Softstar.gdb")
            .unwrap();
        let items = read_items(&bytes).unwrap();
        let mut rng = rand::rngs::mock::StepRng::new(0, 1);
        let mut stock = levels.buy_items(4, 0, &items.iter().collect::<Vec<_>>(), &mut rng);
        let ids = [stock[0], stock[1]];
        let offers = ids.map(|id| {
            let item = items.iter().find(|item| item.id == id).unwrap();
            Offer {
                id,
                price: levels.buy_price(4, item.price).unwrap(),
            }
        });
        let total = offers[0].price + offers[1].price;
        assert!(total > 0);
        let mut state = PersistentState::new("pal3".to_owned());
        state.add_money(total - state.money());
        state.inventory_mut().add_stack(ids[0], 98);
        let mut draft = BuyDraft::new(offers.to_vec());
        for id in ids {
            stage(&mut draft, &mut state, &mut stock, id);
        }
        assert_eq!(draft.total(), Some(total));
        assert_eq!(
            draft
                .apply(Action::Checkout, &mut state, &mut stock)
                .unwrap(),
            Transition::ReturnToShop
        );
        assert_eq!(state.money(), 0);
        assert_eq!(state.inventory().quantity(ids[0]), 99);
        assert_eq!(state.inventory().quantity(ids[1]), 1);
        assert!(ids.iter().all(|id| !stock.contains(id)));
    }
}
