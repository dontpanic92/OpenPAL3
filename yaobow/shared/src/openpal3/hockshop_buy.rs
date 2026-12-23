use std::collections::BTreeSet;

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};

use super::states::persistent_state::PersistentState;

pub(crate) const TRANSITION_SOUND: &str = "wa001";
pub(crate) const STRATEGY_CHOICE_ORDER: [usize; 4] = [1, 2, 3, 0];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Action {
    Select(u32),
    Add,
    Subtract,
    Clear,
    Checkout,
    Exit,
}

#[derive(Default)]
pub(crate) struct BuyKeys {
    pub enter: bool,
    pub page_up: bool,
    pub page_down: bool,
    pub space: bool,
}

impl BuyKeys {
    pub fn actions(self) -> impl Iterator<Item = Action> {
        [
            self.enter.then_some(Action::Checkout),
            if self.page_up {
                Some(Action::Add)
            } else if self.page_down {
                Some(Action::Subtract)
            } else {
                self.space.then_some(Action::Clear)
            },
        ]
        .into_iter()
        .flatten()
    }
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

#[derive(Clone, Deserialize, Serialize)]
pub(crate) struct HockShopSnapshot {
    pub stock: BuyStock,
    pub strategy: usize,
    pub period: usize,
    pub interest: usize,
    pub redemption: usize,
}

impl Default for HockShopSnapshot {
    fn default() -> Self {
        Self {
            stock: BuyStock::default(),
            strategy: 0,
            period: 1,
            interest: 1,
            redemption: 1,
        }
    }
}

impl HockShopSnapshot {
    pub(crate) fn select_strategy_option(&mut self, choice: usize) -> bool {
        let Some(&strategy) = STRATEGY_CHOICE_ORDER.get(choice) else {
            return false;
        };
        self.strategy = if self.strategy == strategy {
            0
        } else {
            strategy
        };
        true
    }

    pub(crate) fn modifiers(&self) -> [usize; 3] {
        [self.period, self.interest, self.redemption]
    }

    pub(crate) fn select_modifier(&mut self, group: usize, choice: usize) -> bool {
        if choice >= 3 {
            return false;
        }
        let value = match group {
            0 => &mut self.period,
            1 => &mut self.interest,
            2 => &mut self.redemption,
            _ => return false,
        };
        *value = if *value == choice { 1 } else { choice };
        true
    }

    pub(crate) fn valid_settings(&self) -> bool {
        self.strategy < 4 && self.modifiers().into_iter().all(|index| index < 3)
    }
}

#[derive(Clone, Default, Deserialize, Serialize)]
pub(crate) struct BuyStock(Option<(usize, [Vec<Option<u32>>; 4])>);

impl BuyStock {
    pub(crate) fn ensure_grade(
        &mut self,
        grade: usize,
        mut generate: impl FnMut(usize) -> Vec<u32>,
    ) {
        if self
            .0
            .as_ref()
            .is_none_or(|(stocked_grade, _)| *stocked_grade != grade)
        {
            self.0 = Some((
                grade,
                std::array::from_fn(|strategy| generate(strategy).into_iter().map(Some).collect()),
            ));
        }
    }

    pub(crate) fn get(&self, strategy: usize) -> Option<&[Option<u32>]> {
        self.0.as_ref().map(|(_, lists)| lists[strategy].as_slice())
    }

    pub(crate) fn get_mut(&mut self, strategy: usize) -> Option<&mut [Option<u32>]> {
        self.0
            .as_mut()
            .map(|(_, lists)| lists[strategy].as_mut_slice())
    }
}

pub(crate) fn display_offers(
    stock: &[Option<u32>],
    count: usize,
    mut roll: impl FnMut() -> u32,
) -> Vec<u32> {
    let available = stock.iter().flatten().count();
    if count == 0 || available == 0 {
        return Vec::new();
    }

    // Retail draws once before checking whether the unsold rows all fit.
    let mut draw = roll();
    if available <= count {
        return stock.iter().flatten().copied().collect();
    }

    let mut remaining = stock.to_vec();
    let mut offers = Vec::with_capacity(count);
    loop {
        let index = (draw & 0x7fff) as usize % remaining.len();
        if let Some(id) = remaining[index].take() {
            offers.push(id);
            if offers.len() == count {
                return offers;
            }
        }
        draw = roll();
    }
}

pub(crate) struct BuyDraft {
    pub offers: Vec<Offer>,
    pub selected: Option<u32>,
    pub insufficient_funds: bool,
    staged: BTreeSet<u32>,
    sold_on_return: BTreeSet<u32>,
}

impl BuyDraft {
    pub fn new(offers: Vec<Offer>) -> Self {
        Self {
            selected: offers.first().map(|offer| offer.id),
            offers,
            insufficient_funds: false,
            staged: BTreeSet::new(),
            sold_on_return: BTreeSet::new(),
        }
    }

    pub fn staged(&self, id: u32) -> bool {
        self.staged.contains(&id)
    }

    pub(crate) fn button_sound(&self, action: Action) -> Option<&'static str> {
        match action {
            Action::Exit => Some(TRANSITION_SOUND),
            // Retail gates Yes and No on the offer list, not the staged cart.
            Action::Checkout | Action::Clear if !self.offers.is_empty() => Some(TRANSITION_SOUND),
            // Admitted quantity actions request the endpoint cue even if the count is unchanged.
            Action::Add | Action::Subtract if self.selected.is_some() => Some("wa004"),
            _ => None,
        }
    }

    pub(crate) fn keyboard_sound(&self, action: Action) -> Option<&'static str> {
        match action {
            Action::Checkout | Action::Add | Action::Subtract => self.button_sound(action),
            _ => None,
        }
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
        stock: &mut [Option<u32>],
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
                    self.staged.iter().all(|&id| stock.contains(&Some(id))),
                    "HockShop Buy offer is no longer available"
                );
                // Retail 0x46ed16 marks the latest checkout rows before the wallet check.
                // Neither No nor Exit clears these marks before the parent reads them.
                self.sold_on_return.clone_from(&self.staged);
                if state.money() < total {
                    self.insufficient_funds = true;
                    return Ok(Transition::Stay);
                }
                state.add_money(-total);
                for offer in self.offers.iter().filter(|offer| self.staged(offer.id)) {
                    // Retail 0x40ccf0 uses the standard inventory merge (99 cap).
                    state.inventory_mut().add_stack(offer.id, 1);
                }
                return Ok(self.return_to_shop(stock));
            }
            Action::Checkout => {}
            Action::Exit => return Ok(self.return_to_shop(stock)),
        }
        Ok(Transition::Stay)
    }

    fn return_to_shop(&mut self, stock: &mut [Option<u32>]) -> Transition {
        for slot in stock {
            if slot.is_some_and(|id| self.sold_on_return.contains(&id)) {
                *slot = None;
            }
        }
        self.staged.clear();
        self.sold_on_return.clear();
        Transition::ReturnToShop
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stage(
        draft: &mut BuyDraft,
        state: &mut PersistentState,
        stock: &mut [Option<u32>],
        id: u32,
    ) {
        draft.apply(Action::Select(id), state, stock).unwrap();
        draft.apply(Action::Add, state, stock).unwrap();
    }

    #[test]
    fn hockshop_modifier_choices_are_direct_and_reselecting_restores_the_middle_value() {
        for group in 0..3 {
            for choice in 0..3 {
                let mut shop = HockShopSnapshot {
                    period: 0,
                    interest: 2,
                    redemption: 0,
                    strategy: 3,
                    ..Default::default()
                };
                assert!(shop.select_modifier(group, (choice + 1) % 3));
                let mut expected = shop.modifiers();
                assert!(shop.select_modifier(group, choice));
                expected[group] = choice;
                assert_eq!(shop.modifiers(), expected);
                assert!(shop.select_modifier(group, choice));
                expected[group] = 1;
                assert_eq!(shop.modifiers(), expected);
                assert_eq!(shop.strategy, 3);
                assert!(!shop.select_modifier(3, choice));
                assert!(!shop.select_modifier(group, 3));
                assert_eq!(shop.modifiers(), expected);
            }
        }
    }

    #[test]
    fn hockshop_strategy_selection_uses_display_order_without_mutating_stock() {
        let mut shop = HockShopSnapshot {
            period: 0,
            interest: 2,
            redemption: 1,
            ..Default::default()
        };
        shop.stock.ensure_grade(2, |strategy| {
            vec![300 + strategy as u32, 500 + strategy as u32]
        });
        shop.stock.get_mut(2).unwrap()[0] = None;
        for (row, value) in [1, 2, 3, 0].into_iter().enumerate() {
            shop.strategy = (value + 1) % 4;
            assert!(shop.select_strategy_option(row));
            assert_eq!(shop.strategy, value);
            assert_eq!(
                shop.stock.get(shop.strategy).unwrap()[1],
                Some(500 + value as u32)
            );
            assert!(shop.select_strategy_option(row));
            assert_eq!(shop.strategy, 0);
        }
        assert!(!shop.select_strategy_option(4));
        assert_eq!(shop.modifiers(), [0, 2, 1]);
        assert_eq!(shop.stock.get(2).unwrap(), [None, Some(502)]);
    }

    #[test]
    fn hockshop_exit_snapshot_roundtrips_stock_holes_empty_lists_and_settings() {
        let app = crate::GameType::PAL3.app_name();
        let mut state = PersistentState::new(app.into());
        state.set_scene_name("Q10".into(), "Q10".into());
        let path =
            std::env::temp_dir().join(format!("openpal3-hockshop-{}.json", std::process::id()));
        state.save_to_path(&path).unwrap();
        let legacy = PersistentState::load_from_path(app, &path)
            .unwrap()
            .hockshop_snapshot();
        assert!(legacy.stock.get(0).is_none());
        assert_eq!(
            [
                legacy.strategy,
                legacy.period,
                legacy.interest,
                legacy.redemption
            ],
            [0, 1, 1, 1]
        );

        let mut shop = HockShopSnapshot {
            strategy: 3,
            period: 1,
            interest: 2,
            redemption: 0,
            ..legacy
        };
        shop.stock.ensure_grade(2, |strategy| match strategy {
            0 => vec![6000, 6001, 6002],
            1 => vec![],
            2 => vec![6020, 6021],
            3 => vec![6030],
            _ => unreachable!(),
        });
        shop.stock.get_mut(0).unwrap()[1] = None;
        state.set_hockshop_snapshot(shop);
        state.save_to_path(&path).unwrap();
        let loaded = PersistentState::load_from_path(app, &path);
        std::fs::remove_file(&path).unwrap();
        let mut reopened = loaded.unwrap().hockshop_snapshot();
        reopened
            .stock
            .ensure_grade(2, |_| panic!("restored stock must not be rerolled"));
        assert_eq!(
            [
                reopened.strategy,
                reopened.period,
                reopened.interest,
                reopened.redemption
            ],
            [3, 1, 2, 0]
        );
        assert_eq!(
            reopened.stock.get(0).unwrap(),
            [Some(6000), None, Some(6002)]
        );
        assert_eq!(reopened.stock.get(1).unwrap(), []);
        assert_eq!(reopened.stock.get(2).unwrap(), [Some(6020), Some(6021)]);
        assert_eq!(reopened.stock.get(3).unwrap(), [Some(6030)]);
    }

    #[test]
    fn hockshop_buy_display_retries_sold_and_already_selected_slots() {
        let stock = [None, Some(101), Some(102), Some(103)];
        let mut rolls = [4, 3, 3, 1].into_iter();
        assert_eq!(
            display_offers(&stock, 2, || rolls.next().unwrap()),
            [103, 101]
        );
        assert_eq!(rolls.next(), None);
    }

    #[test]
    fn hockshop_buy_display_keeps_stock_order_when_all_unsold_rows_fit() {
        let stock = [None, Some(101), None, Some(103)];
        let mut rolls = [3].into_iter();
        assert_eq!(
            display_offers(&stock, 2, || rolls.next().unwrap()),
            [101, 103]
        );
        assert_eq!(rolls.next(), None);
        assert!(display_offers(&[None; 4], 2, || unreachable!()).is_empty());
        assert!(display_offers(&stock, 0, || unreachable!()).is_empty());
    }

    #[test]
    fn hockshop_buy_keeps_sold_rows_isolated_across_strategy_switches() {
        let mut state = PersistentState::new("pal3".to_owned());
        state.add_money(100);
        let mut stock = BuyStock::default();
        stock.ensure_grade(2, |strategy| vec![1, strategy as u32 + 2]);

        let offer = Offer { id: 1, price: 20 };
        let mut draft = BuyDraft::new(vec![offer]);
        let active = stock.get_mut(0).unwrap();
        stage(&mut draft, &mut state, active, offer.id);
        assert_eq!(
            draft.apply(Action::Checkout, &mut state, active).unwrap(),
            Transition::ReturnToShop
        );

        stock.ensure_grade(2, |_| {
            panic!("same-grade investment should not reroll stock")
        });
        assert_eq!(stock.get(1), Some([Some(1), Some(3)].as_slice()));
        assert_eq!(stock.get(0), Some([None, Some(2)].as_slice()));

        let mut regenerated = Vec::new();
        stock.ensure_grade(4, |strategy| {
            regenerated.push(strategy);
            vec![1, strategy as u32 + 10]
        });
        assert_eq!(regenerated, [0, 1, 2, 3]);
        assert_eq!(stock.get(0), Some([Some(1), Some(10)].as_slice()));
        assert_eq!(stock.get(3), Some([Some(1), Some(13)].as_slice()));
    }

    #[test]
    fn hockshop_buy_feedback_depends_on_offers_not_affordability_or_cart_contents() {
        let empty = BuyDraft::new(vec![]);
        assert_eq!(empty.button_sound(Action::Checkout), None);
        assert_eq!(empty.button_sound(Action::Clear), None);
        assert_eq!(empty.button_sound(Action::Exit), Some("wa001"));

        let mut state = PersistentState::new("pal3".to_owned());
        state.add_money(-state.money());
        let mut stock = [Some(1)];
        let mut draft = BuyDraft::new(vec![Offer { id: 1, price: 20 }]);
        assert_eq!(draft.button_sound(Action::Checkout), Some("wa001"));
        assert_eq!(draft.button_sound(Action::Clear), Some("wa001"));
        stage(&mut draft, &mut state, &mut stock, 1);
        assert_eq!(
            draft
                .apply(Action::Checkout, &mut state, &mut stock)
                .unwrap(),
            Transition::Stay
        );
        assert!(draft.insufficient_funds);
        assert_eq!(draft.button_sound(Action::Checkout), Some("wa001"));
    }

    #[test]
    fn hockshop_buy_clear_and_exit_do_not_charge_or_consume_offers() {
        let mut state = PersistentState::new("pal3".to_owned());
        state.add_money(100);
        let money = state.money();
        let mut stock = [Some(1), Some(2)];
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
        assert_eq!(stock, [Some(1), Some(2)]);
        assert_eq!(BuyDraft::new(offers).total(), Some(0));
    }

    #[test]
    fn hockshop_buy_space_reset_preserves_failed_checkout_marks_and_wallet() {
        let mut state = PersistentState::new("pal3".to_owned());
        let money = state.money();
        let mut stock = [Some(1), Some(2)];
        let mut draft = BuyDraft::new(vec![Offer {
            id: 1,
            price: money + 1,
        }]);
        draft.apply(Action::Add, &mut state, &mut stock).unwrap();
        assert_eq!(
            draft
                .apply(Action::Checkout, &mut state, &mut stock)
                .unwrap(),
            Transition::Stay
        );
        assert!(draft.insufficient_funds);

        let keys = BuyKeys {
            space: true,
            ..Default::default()
        };
        for action in keys.actions() {
            assert_eq!(draft.keyboard_sound(action), None);
            draft.apply(action, &mut state, &mut stock).unwrap();
        }
        assert!(!draft.insufficient_funds);
        assert_eq!(draft.selected, None);
        assert_eq!(draft.total(), Some(0));
        assert_eq!(stock, [Some(1), Some(2)]);

        assert_eq!(
            draft.apply(Action::Exit, &mut state, &mut stock).unwrap(),
            Transition::ReturnToShop
        );
        assert_eq!(stock, [None, Some(2)]);
        assert_eq!(state.money(), money);
        assert!(state.inventory().stacks().is_empty());
    }

    #[test]
    fn hockshop_buy_keys_checkout_before_quantity_and_prefer_page_up() {
        let mut state = PersistentState::new("pal3".to_owned());
        let mut stock = [Some(1)];
        let mut draft = BuyDraft::new(vec![Offer {
            id: 1,
            price: state.money() + 1,
        }]);
        draft.apply(Action::Add, &mut state, &mut stock).unwrap();

        for (page_up, expected, quantity) in [(true, Action::Add, 1), (false, Action::Subtract, 0)]
        {
            let keys = BuyKeys {
                enter: true,
                page_up,
                page_down: true,
                space: true,
            };
            let mut cues = Vec::new();
            for action in keys.actions() {
                cues.push((action, draft.keyboard_sound(action)));
                assert_eq!(
                    draft.apply(action, &mut state, &mut stock).unwrap(),
                    Transition::Stay
                );
            }
            assert_eq!(
                cues,
                [(Action::Checkout, Some("wa001")), (expected, Some("wa004"))]
            );
            assert_eq!(i32::from(draft.staged(1)), quantity);
            assert!(!draft.insufficient_funds);
        }

        assert_eq!(
            draft.keyboard_sound(Action::Subtract),
            Some("wa004"),
            "PageDown at zero still requests a cue"
        );
        draft.apply(Action::Exit, &mut state, &mut stock).unwrap();
        assert_eq!(
            stock,
            [None],
            "checkout marked the item before PageDown removed it"
        );
    }

    #[test]
    fn hockshop_buy_insufficient_funds_keep_the_cart_and_do_not_partially_settle() {
        let mut state = PersistentState::new("pal3".to_owned());
        state.add_money(-state.money() + 40);
        let mut stock = [Some(1), Some(2), Some(3)];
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
        assert_eq!(stock, [Some(1), Some(2), Some(3)]);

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
        assert_eq!(stock, [None, Some(2), Some(3)]);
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
        let mut stock = [Some(2), Some(1)];
        let mut draft = BuyDraft::new(vec![Offer { id: 2, price: 22 }, Offer { id: 1, price: 10 }]);
        stage(&mut draft, &mut state, &mut stock, 1);
        stage(&mut draft, &mut state, &mut stock, 2);
        stock[1] = None;
        assert!(
            draft
                .apply(Action::Checkout, &mut state, &mut stock)
                .is_err()
        );
        assert_eq!(state.money(), money);
        assert!(state.inventory().stacks().is_empty());
        assert_eq!(stock, [Some(2), None]);
        stock[1] = Some(1);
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
        assert_eq!(stock, [None, None]);
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH"]
    fn shipped_pal3_hockshop_buy_matches_last_attempt_on_return_to_shop() {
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
        let state = PersistentState::new("pal3".to_owned());
        let initial_stock = levels.buy_items(
            4,
            0,
            &items.iter().collect::<Vec<_>>(),
            state.inventory(),
            &mut rng,
        );
        let offers = initial_stock
            .iter()
            .filter_map(|&id| {
                let price = levels.buy_price(4, items.iter().find(|item| item.id == id)?.price)?;
                (price > 0).then_some(Offer { id, price })
            })
            .take(2)
            .collect::<Vec<_>>();
        let first = offers[0];
        let second = offers[1];
        let total = first.price + second.price;

        // The native handler at 0x46f650 and parent sold-flag writeback at 0x521872
        // were exercised with UI and inventory I/O stubbed.
        use Action::{Add, Checkout, Clear, Exit, Select, Subtract};
        for (wallet, actions, remaining_money, awarded, sold) in [
            (total, vec![Checkout], 0, [1, 1], [true, true]),
            (
                first.price,
                vec![Checkout, Exit],
                first.price,
                [0, 0],
                [true, true],
            ),
            (
                first.price,
                vec![Checkout, Clear, Checkout, Exit],
                first.price,
                [0, 0],
                [true, true],
            ),
            (
                first.price,
                vec![Checkout, Subtract, Checkout],
                0,
                [1, 0],
                [true, false],
            ),
            (
                0,
                vec![Checkout, Clear, Select(second.id), Add, Checkout, Exit],
                0,
                [0, 0],
                [false, true],
            ),
        ] {
            let initial_slots = initial_stock.iter().copied().map(Some).collect::<Vec<_>>();
            let mut stock = initial_slots.clone();
            let mut state = PersistentState::new("pal3".to_owned());
            state.add_money(wallet - state.money());
            state.inventory_mut().add_stack(first.id, 98);
            let mut draft = BuyDraft::new(offers.clone());
            for offer in &offers {
                stage(&mut draft, &mut state, &mut stock, offer.id);
            }
            assert_eq!(draft.total(), Some(total));
            let (last, preceding) = actions.split_last().unwrap();
            for &action in preceding {
                assert_eq!(
                    draft.apply(action, &mut state, &mut stock).unwrap(),
                    Transition::Stay,
                    "{actions:?}"
                );
                assert_eq!(stock, initial_slots, "{actions:?}");
                assert_eq!(state.money(), wallet, "{actions:?}");
                assert_eq!(state.inventory().quantity(first.id), 98, "{actions:?}");
                assert_eq!(state.inventory().quantity(second.id), 0, "{actions:?}");
            }
            assert_eq!(
                draft.apply(*last, &mut state, &mut stock).unwrap(),
                Transition::ReturnToShop,
                "{actions:?}"
            );
            assert_eq!(state.money(), remaining_money, "{actions:?}");
            assert_eq!(
                state.inventory().quantity(first.id),
                98 + awarded[0],
                "{actions:?}"
            );
            assert_eq!(
                state.inventory().quantity(second.id),
                awarded[1],
                "{actions:?}"
            );
            assert_eq!(
                stock,
                initial_stock
                    .iter()
                    .copied()
                    .map(
                        |id| (!(sold[0] && id == first.id || sold[1] && id == second.id))
                            .then_some(id)
                    )
                    .collect::<Vec<_>>(),
                "{actions:?}"
            );
        }
    }
}
