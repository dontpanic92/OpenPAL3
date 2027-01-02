use crate::openpal3::{
    hockshop_buy::HockShopSnapshot,
    states::{
        inventory::InventoryState,
        persistent_state::{HOCKSHOP_MAX, PersistentState},
    },
};
use crate::scripting::sce::{SceCommand, SceState, vm::SceProcContext};
use common::store_ext::StoreExt2;
use crosscom::ComRc;
use fileformats::pal3::gdb::ItemDefinition;
use radiance::comdef::ISceneManager;
use radiance::radiance::UiManager;
use rand::Rng;

// init.scs record 49; native 0x523bc1 checks it on parent activation.
const HOCKSHOP_GUT: i16 = -32719;

#[derive(Debug, Clone, Copy)]
pub(crate) struct SceCommandGetHockShopGrade(pub(crate) i16);

#[derive(Debug, Clone, Copy)]
pub(crate) enum HockShopSetting {
    Strategy,
    Period,
    Interest,
    Redemption,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct SceCommandGetHockShopSetting(pub(crate) HockShopSetting, pub(crate) i16);

fn write_query(
    variable: i16,
    value: i32,
    local: Option<&mut SceProcContext>,
    persistent: &mut PersistentState,
) {
    if variable < 0 {
        persistent.set_global(variable, value);
    } else if let Some(local) = local {
        local.set_local(variable, value);
    } else {
        log::warn!("HockShop query: no active procedure for local {variable}");
    }
}

impl SceCommandGetHockShopGrade {
    fn apply(&self, local: Option<&mut SceProcContext>, persistent: &mut PersistentState) {
        // The host commits principal immediately, so both live and saved queries use it.
        let grade = HockShopLevels::investment_grade(persistent.hockshop_investment()) as i32;
        write_query(self.0, grade, local, persistent);
    }
}

impl SceCommand for SceCommandGetHockShopGrade {
    fn update(
        &mut self,
        _: ComRc<ISceneManager>,
        _: &UiManager,
        state: &mut SceState,
        _: f32,
    ) -> bool {
        self.apply(
            state.context.try_current_proc_context_mut(),
            &mut state.global_state.persistent_state_mut(),
        );
        true
    }
}

impl HockShopSetting {
    fn read(self, snapshot: Option<&HockShopSnapshot>) -> Option<i32> {
        let defaults;
        let snapshot = if let Some(snapshot) = snapshot {
            snapshot
        } else {
            defaults = HockShopSnapshot::default();
            &defaults
        };
        let (value, limit) = match self {
            Self::Strategy => (snapshot.strategy, 4),
            Self::Period => (snapshot.period, 3),
            Self::Interest => (snapshot.interest, 3),
            Self::Redemption => (snapshot.redemption, 3),
        };
        (value < limit).then_some(value as i32)
    }
}

impl SceCommandGetHockShopSetting {
    fn apply(
        &self,
        value: Option<i32>,
        local: Option<&mut SceProcContext>,
        persistent: &mut PersistentState,
    ) {
        if let Some(value) = value {
            write_query(self.1, value, local, persistent);
        }
    }
}

impl SceCommand for SceCommandGetHockShopSetting {
    fn update(
        &mut self,
        _: ComRc<ISceneManager>,
        _: &UiManager,
        state: &mut SceState,
        _: f32,
    ) -> bool {
        let value = if state.hockshop {
            self.0.read(Some(&state.hockshop_working))
        } else {
            self.0.read(
                state
                    .global_state
                    .persistent_state()
                    .saved_hockshop_snapshot(),
            )
        };
        self.apply(
            value,
            state.context.try_current_proc_context_mut(),
            &mut state.global_state.persistent_state_mut(),
        );
        true
    }
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct HockShopLevel {
    pub flags: u8,
    pub buy_discount: f32,
    pub prop_num: i32,
    pub display_min: i32,
    pub display_max: i32,
    pub item_weights: [[f32; 3]; 4],
    pub base_dividend: f32,
    pub dividend: [[f32; 9]; 4],
}

impl Default for HockShopLevel {
    fn default() -> Self {
        Self {
            flags: 0,
            buy_discount: 1.,
            prop_num: 0,
            display_min: 0,
            display_max: 0,
            item_weights: [[0.; 3]; 4],
            base_dividend: 0.,
            dividend: [[0.; 9]; 4],
        }
    }
}

#[derive(Debug, Clone, Default)]
pub(crate) struct HockShopLevels(pub [HockShopLevel; 5]);

fn buy_category_quotas(weights: [f32; 3], count: i32, mut roll: impl FnMut() -> u32) -> [usize; 3] {
    // Retail truncates the authored percent, then rounds the scaled cutoff.
    // Use fixed host rounding rather than depending on the active x87 mode.
    let cutoffs = weights.map(|weight| {
        let percent = (f64::from(weight) * 100.).trunc();
        (percent as f32 * 10.24).round_ties_even() as u32
    });
    let mut quotas = [0; 3];
    if cutoffs == [0; 3] {
        if count > 0 {
            log::warn!(
                "HockShop cannot allocate {count} stock slots with no positive category chances"
            );
        }
        return quotas;
    }

    let mut remaining = count;
    while remaining > 0 {
        if let Some(category) = cutoffs
            .iter()
            .position(|&cutoff| cutoff > 0 && roll() < cutoff)
        {
            quotas[category] += 1;
            remaining -= 1;
        }
    }
    quotas
}

fn append_buy_stock_rows(
    items: &[&ItemDefinition],
    quota: usize,
    matches_category: impl Fn(&ItemDefinition) -> bool,
    can_stock: impl Fn(&ItemDefinition) -> bool,
    selected: &mut Vec<u32>,
    mut roll: impl FnMut() -> u32,
) {
    let quota = quota.min(items.iter().filter(|item| matches_category(item)).count());
    let initial_len = selected.len();
    for _ in 0..items.len() {
        let item = items[(roll() & 0x7fff) as usize % items.len()];
        if matches_category(item) && can_stock(item) && !selected.contains(&item.id) {
            selected.push(item.id);
            // Retail only checks the cap after an admitted row, even when it is zero.
            if selected.len() - initial_len >= quota {
                break;
            }
        }
    }
}

fn is_buy_equipment(item: &ItemDefinition) -> bool {
    matches!(item.category, 2 | 3) && !matches!(item.id, 6119..=6125 | 6408..=6413 | 6427)
}

fn append_buy_curio_rows(
    items: &[&ItemDefinition],
    quota: usize,
    bag: &InventoryState,
    selected: &mut Vec<u32>,
    roll: impl FnMut() -> u32,
) {
    // The retail pre-count reads past the copied IDs. Only the draw checks the actual bag.
    append_buy_stock_rows(
        items,
        quota,
        |item| item.category == 4 && !matches!(item.id, 6001 | 6010 | 6021 | 6023 | 6025 | 6026),
        |item| !bag.contains(item.id),
        selected,
        roll,
    );
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum InvestmentEntry {
    Open,
    NoCash(i32),
    Unavailable,
}

fn assistant_caption(text: &str, id: &str) -> anyhow::Result<String> {
    text.lines()
        .find_map(|line| {
            line.trim()
                .strip_prefix(id)
                .and_then(|line| line.trim().strip_prefix('$'))
        })
        .and_then(|value| value.split('&').next())
        .map(|value| value.trim().to_owned())
        .ok_or_else(|| anyhow::anyhow!("missing HockShop caption {id}"))
}

impl HockShopLevels {
    pub fn investment_grade(total: i32) -> usize {
        // Retail grades the invested share of the cap in quarter increments.
        (total.clamp(0, HOCKSHOP_MAX) / (HOCKSHOP_MAX / 4)) as usize
    }

    pub fn investment_max(total: i32, money: i32) -> i32 {
        money
            .max(0)
            .min((crate::openpal3::states::persistent_state::HOCKSHOP_MAX - total.max(0)).max(0))
    }

    pub(crate) fn investment_entry(&self, level: usize, money: i32) -> InvestmentEntry {
        if level >= 4 || self.0[level].flags & (1 << 4) == 0 {
            InvestmentEntry::Unavailable
        } else if money <= 0 {
            InvestmentEntry::NoCash(money)
        } else {
            InvestmentEntry::Open
        }
    }

    pub fn buy_price(&self, level: usize, price: i32) -> Option<i32> {
        if price < 0 {
            return None;
        }
        let discount = self.0.get(level)?.buy_discount;
        Some((price as f32 * discount) as i32)
    }

    pub fn display_count(&self, level: usize, rng: &mut impl Rng) -> usize {
        let Some(level) = self.0.get(level) else {
            return 0;
        };
        if level.display_max <= 0 {
            return 0;
        }
        let min = level.display_min.max(0);
        let max = level.display_max;
        if max <= min {
            return min as usize;
        }
        // Retail Buy samples DisMinNum + rand() % (DisMaxNum - DisMinNum).
        rng.gen_range(min..max) as usize
    }

    pub fn buy_items(
        &self,
        level: usize,
        strategy: usize,
        items: &[&ItemDefinition],
        bag: &InventoryState,
        rng: &mut impl Rng,
    ) -> Vec<u32> {
        let Some(level) = self.0.get(level) else {
            return vec![];
        };
        if level.flags & (1 << 1) == 0 {
            return vec![];
        }
        let Some(weights) = level.item_weights.get(strategy) else {
            return vec![];
        };
        let [supplies, equipment, curios] =
            buy_category_quotas(*weights, level.prop_num, || rng.r#gen::<u32>() & 0x3ff);
        let mut selected = Vec::new();
        let positive_price = |item: &ItemDefinition| item.price > 0;
        append_buy_stock_rows(
            items,
            supplies,
            |item| item.category == 1,
            positive_price,
            &mut selected,
            || rng.r#gen(),
        );
        append_buy_stock_rows(
            items,
            equipment,
            is_buy_equipment,
            positive_price,
            &mut selected,
            || rng.r#gen(),
        );
        append_buy_curio_rows(items, curios, bag, &mut selected, || rng.r#gen());
        selected
    }

    pub fn dividend(
        &self,
        level: usize,
        strategy: usize,
        period: usize,
        interest: usize,
        redemption: usize,
        principal: i32,
    ) -> Option<i32> {
        let level = self.0.get(level)?;
        let weights = level.dividend.get(strategy)?;
        if period > 2 || interest > 2 || redemption > 2 {
            return None;
        }
        let factor = weights[period] + weights[3 + interest] + weights[6 + redemption];
        let base = (principal as f32 * level.base_dividend) as i32;
        Some((base as f32 * (1. + factor)) as i32)
    }

    pub fn payout_notice(vfs: &mini_fs::MiniFs) -> anyhow::Result<String> {
        let text = vfs
            .read_to_end_from_gbk("/basedata/basedata/AssisLang.lang")
            .map_err(|error| anyhow::anyhow!("{error}"))?;
        assistant_caption(&text, "Lang075")
    }

    pub(crate) fn no_investment_cash_notice(
        vfs: &mini_fs::MiniFs,
        money: i32,
    ) -> anyhow::Result<String> {
        let text = vfs
            .read_to_end_from_gbk("/basedata/basedata/AssisLang.lang")
            .map_err(|error| anyhow::anyhow!("{error}"))?;
        let wallet = assistant_caption(&text, "Lang069")?;
        let warning = assistant_caption(&text, "Lang260")?;
        Ok(format!("\n        {wallet}: {money}, {warning}"))
    }

    pub fn claim_payout(
        &self,
        state: &mut PersistentState,
        strategy: usize,
        period: usize,
        interest: usize,
        redemption: usize,
    ) -> Option<i32> {
        if state.get_global(HOCKSHOP_GUT).unwrap_or(0) <= 0 {
            return None;
        }
        let principal = state.hockshop_investment();
        if principal <= 0 {
            return None;
        }
        let amount = self.dividend(
            Self::investment_grade(principal),
            strategy,
            period,
            interest,
            redemption,
            principal,
        )?;
        if amount <= 0 {
            return None;
        }
        state.add_money(amount);
        state.set_global(HOCKSHOP_GUT, 0);
        Some(amount)
    }

    pub fn parse(text: &str) -> Self {
        let mut levels = Self::default();
        let mut level = None;
        let mut category = None;
        let mut dividend = None;
        for raw in text.lines() {
            let line = raw.split(';').next().unwrap_or("").trim();
            if line.is_empty() {
                continue;
            }
            let (key, value) = line
                .split_once('$')
                .map(|(key, value)| (key.trim(), value.split('&').next().unwrap_or("").trim()))
                .unwrap_or((line, ""));
            match key.to_ascii_lowercase().as_str() {
                "hl_e" => {
                    level = Some(0);
                    category = None;
                    dividend = None;
                }
                "hl_d" => {
                    level = Some(1);
                    category = None;
                    dividend = None;
                }
                "hl_c" => {
                    level = Some(2);
                    category = None;
                    dividend = None;
                }
                "hl_b" => {
                    level = Some(3);
                    category = None;
                    dividend = None;
                }
                "hl_a" => {
                    level = Some(4);
                    category = None;
                    dividend = None;
                }
                "catholicon" => {
                    category = Some(0);
                }
                "chandlery" => {
                    category = Some(1);
                }
                "jewellery" => {
                    category = Some(2);
                }
                "any" => {
                    category = Some(3);
                }
                "dividend_catholicon" => {
                    dividend = Some(0);
                }
                "dividend_chandlery" => {
                    dividend = Some(1);
                }
                "dividend_jewellery" => {
                    dividend = Some(2);
                }
                "dividend_any" => {
                    dividend = Some(3);
                }
                "#" => {
                    level = None;
                    category = None;
                    dividend = None;
                }
                "&" => {
                    category = None;
                }
                "*" => {
                    dividend = None;
                }
                _ => {
                    let Some(index) = level else { continue };
                    let level = &mut levels.0[index];
                    let key = key.to_ascii_lowercase();
                    let flag = match key.as_str() {
                        "sale" => Some(0),
                        "buy" => Some(1),
                        "meloncutting" => Some(2),
                        "dealin" => Some(3),
                        "invest" => Some(4),
                        "rest" => Some(5),
                        "exhibit" => Some(6),
                        _ => None,
                    };
                    if let Some(flag) = flag {
                        if value.parse::<i32>().unwrap_or(0) != 0 {
                            level.flags |= 1 << flag;
                        }
                    } else if let Some(index) = category {
                        let slot = match key.as_str() {
                            "resume" => Some(0),
                            "attack" => Some(1),
                            "ancient" => Some(2),
                            _ => None,
                        };
                        if let Some(slot) = slot {
                            level.item_weights[index][slot] = value.parse().unwrap_or(0.);
                        }
                    } else if let Some(index) = dividend {
                        let slot = match key.as_str() {
                            "lo_periodplus" => Some(0),
                            "mi_periodplus" => Some(1),
                            "hi_periodplus" => Some(2),
                            "lo_accrualplus" => Some(3),
                            "mi_accrualplus" => Some(4),
                            "hi_accrualplus" => Some(5),
                            "lo_unhockplus" => Some(6),
                            "mi_unhockplus" => Some(7),
                            "hi_unhockplus" => Some(8),
                            _ => None,
                        };
                        if let Some(slot) = slot {
                            level.dividend[index][slot] = value.parse().unwrap_or(0.);
                        }
                    } else {
                        match key.as_str() {
                            "buydiscount" => level.buy_discount = value.parse().unwrap_or(0.),
                            "propnum" => level.prop_num = value.parse().unwrap_or(0),
                            "disminnum" => level.display_min = value.parse().unwrap_or(0),
                            "dismaxnum" => level.display_max = value.parse().unwrap_or(0),
                            "basedividend" => level.base_dividend = value.parse().unwrap_or(0.),
                            _ => {}
                        }
                    }
                }
            }
        }
        levels
    }

    pub fn load(vfs: &mini_fs::MiniFs) -> anyhow::Result<Self> {
        let text = vfs
            .read_to_end_from_gbk("/basedata/basedata/SubGame/HockShop/Data/HockShopLevel.hsl")
            .map_err(|error| anyhow::anyhow!("{error}"))?;
        anyhow::ensure!(
            text.contains("HL_E") && text.contains("HL_A"),
            "missing HockShop levels"
        );
        Ok(Self::parse(&text))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn query_context() -> SceProcContext {
        use crate::openpal3::loaders::sce_loader::{SceFile, SceProc, SceProcHeader};
        use std::{collections::HashMap, rc::Rc};

        let sce = Rc::new(SceFile {
            proc_num: 1,
            proc_headers: vec![SceProcHeader {
                id: 1,
                offset: 0,
                name: "test".into(),
            }],
            procs: HashMap::from([(
                1,
                SceProc {
                    id: 1,
                    name: "test".into(),
                    local_vars: vec![],
                    inst: vec![],
                },
            )]),
        });
        SceProcContext::new_from_id(sce, 1)
    }

    #[test]
    fn opcode_101_queries_current_grade_without_mutating_investment() {
        let mut local = query_context();
        let mut persistent = PersistentState::new("OpenPAL3".into());
        let local_query = SceCommandGetHockShopGrade(0);
        let global_query = SceCommandGetHockShopGrade(-32767);
        persistent.add_money(500_000);
        persistent.set_global(-32767, 93);

        local_query.apply(Some(&mut local), &mut persistent);
        assert_eq!(local.get_local(0), Some(0));
        assert_eq!(persistent.get_global(-32767), Some(93));

        assert!(persistent.invest_hockshop(375_000));
        local_query.apply(Some(&mut local), &mut persistent);
        assert_eq!(local.get_local(0), Some(3));
        assert!(persistent.invest_hockshop(125_000));
        let remaining_money = persistent.money();
        global_query.apply(Some(&mut local), &mut persistent);
        assert_eq!(persistent.get_global(-32767), Some(4));
        assert_eq!(local.get_local(0), Some(3));
        assert_eq!(persistent.hockshop_investment(), 500_000);
        assert_eq!(persistent.money(), remaining_money);
    }

    #[test]
    fn hockshop_setting_queries_write_only_the_requested_destination() {
        use HockShopSetting::{Period, Strategy};
        let mut local = query_context();
        let mut persistent = PersistentState::new("OpenPAL3".into());
        let strategy_query = SceCommandGetHockShopSetting(Strategy, 4);
        let period_query = SceCommandGetHockShopSetting(Period, -32767);
        assert_eq!(Strategy.read(persistent.saved_hockshop_snapshot()), Some(0));
        assert_eq!(Period.read(persistent.saved_hockshop_snapshot()), Some(1));
        persistent.set_hockshop_snapshot(HockShopSnapshot {
            strategy: 3,
            period: 2,
            interest: 0,
            redemption: 1,
            ..HockShopSnapshot::default()
        });
        persistent.set_global(-32767, 93);

        let strategy = Strategy.read(persistent.saved_hockshop_snapshot());
        let period = Period.read(persistent.saved_hockshop_snapshot());
        strategy_query.apply(strategy, Some(&mut local), &mut persistent);
        assert_eq!(local.get_local(4), Some(3));
        assert_eq!(persistent.get_global(-32767), Some(93));
        period_query.apply(period, Some(&mut local), &mut persistent);
        assert_eq!(persistent.get_global(-32767), Some(2));
        assert_eq!(local.get_local(4), Some(3));

        let invalid = HockShopSnapshot {
            strategy: 4,
            period: 3,
            ..HockShopSnapshot::default()
        };
        strategy_query.apply(
            Strategy.read(Some(&invalid)),
            Some(&mut local),
            &mut persistent,
        );
        period_query.apply(
            Period.read(Some(&invalid)),
            Some(&mut local),
            &mut persistent,
        );
        assert_eq!(local.get_local(4), Some(3));
        assert_eq!(persistent.get_global(-32767), Some(2));
        let snapshot = persistent.saved_hockshop_snapshot().unwrap();
        assert_eq!((snapshot.strategy, snapshot.period), (3, 2));
    }

    #[test]
    fn opcodes_122_and_123_read_distinct_settings() {
        let interest = SceCommandGetHockShopSetting(HockShopSetting::Interest, 2);
        let redemption = SceCommandGetHockShopSetting(HockShopSetting::Redemption, 3);
        let mut local = query_context();
        let mut persistent = PersistentState::new("OpenPAL3".into());
        assert_eq!(
            interest.0.read(persistent.saved_hockshop_snapshot()),
            Some(1)
        );
        assert_eq!(
            redemption.0.read(persistent.saved_hockshop_snapshot()),
            Some(1)
        );
        persistent.set_hockshop_snapshot(HockShopSnapshot {
            strategy: 3,
            period: 1,
            interest: 2,
            redemption: 0,
            ..HockShopSnapshot::default()
        });
        local.set_local(1, 42);
        for query in [interest, redemption] {
            let value = query.0.read(persistent.saved_hockshop_snapshot());
            query.apply(value, Some(&mut local), &mut persistent);
        }
        assert_eq!(local.get_local(2), Some(2));
        assert_eq!(local.get_local(3), Some(0));
        assert_eq!(local.get_local(1), Some(42));

        let invalid = HockShopSnapshot {
            interest: 3,
            redemption: 3,
            ..HockShopSnapshot::default()
        };
        for query in [interest, redemption] {
            query.apply(
                query.0.read(Some(&invalid)),
                Some(&mut local),
                &mut persistent,
            );
        }
        assert_eq!(local.get_local(2), Some(2));
        assert_eq!(local.get_local(3), Some(0));
        let snapshot = persistent.saved_hockshop_snapshot().unwrap();
        assert_eq!((snapshot.interest, snapshot.redemption), (2, 0));
    }

    #[test]
    fn native_hockshop_level_flags_and_nested_values() {
        let levels = HockShopLevels::parse(
            "Begin,sec1\nHL_E\nSale $1&\nInvest $1&\nBuyDiscount $1&\nCATHOLICON\nRESUME $0.88&\n&\nDIVIDEND_CATHOLICON\nhi_UnHockPlus $-0.1&\n*\n#\nHL_A\nSale $1&\nBuyDiscount $0.7&\nEnd",
        );
        assert_eq!(levels.0[0].flags, 0x11);
        assert_eq!(levels.0[0].buy_discount, 1.);
        assert_eq!(levels.0[0].item_weights[0][0], 0.88);
        assert_eq!(levels.0[0].dividend[0][8], -0.1);
        assert_eq!(levels.0[4].flags, 1);
        assert_eq!(levels.0[4].buy_discount, 0.7);
        assert_eq!(levels.investment_entry(0, 1), InvestmentEntry::Open);
        assert_eq!(levels.investment_entry(0, 0), InvestmentEntry::NoCash(0));
        assert_eq!(levels.investment_entry(0, -1), InvestmentEntry::NoCash(-1));
        assert_eq!(levels.investment_entry(4, 1), InvestmentEntry::Unavailable);
        assert_eq!(HockShopLevels::investment_grade(0), 0);
        assert_eq!(HockShopLevels::investment_grade(124_999), 0);
        assert_eq!(HockShopLevels::investment_grade(125_000), 1);
        assert_eq!(HockShopLevels::investment_grade(249_999), 1);
        assert_eq!(HockShopLevels::investment_grade(250_000), 2);
        assert_eq!(HockShopLevels::investment_grade(374_999), 2);
        assert_eq!(HockShopLevels::investment_grade(375_000), 3);
        assert_eq!(HockShopLevels::investment_grade(499_999), 3);
        assert_eq!(HockShopLevels::investment_grade(500_000), 4);
        assert_eq!(HockShopLevels::investment_max(499_000, 10_000), 1_000);
    }

    #[test]
    fn native_hockshop_buy_uses_level_weights_and_exclusions() {
        let levels = HockShopLevels::parse(
            "HL_D\nBuy $1&\nBuyDiscount $0.7&\nPropNum $3&\nCATHOLICON\nRESUME $1&\nATTACK $0&\nANCIENT $0&\n&\n#",
        );
        assert_eq!(levels.buy_price(1, 100), Some(70));
        assert_eq!(levels.buy_price(1, -1), None);
        assert_eq!(levels.buy_price(0, 100), Some(100));
        assert_eq!(
            levels.display_count(0, &mut rand::rngs::mock::StepRng::new(0, 1)),
            0
        );
        let make = |id, category| ItemDefinition {
            id,
            category,
            price: 100,
            ..ItemDefinition::default()
        };
        let items = [
            make(6119, 3),
            make(6409, 3),
            make(1, 1),
            make(2, 1),
            make(3, 1),
            make(4, 1),
        ];
        let items = items.iter().collect::<Vec<_>>();
        let bag = InventoryState::default();
        let mut rng = rand::rngs::mock::StepRng::new(3, 1);
        assert_eq!(levels.buy_items(1, 0, &items, &bag, &mut rng), [1, 2, 3]);
        let levels = HockShopLevels::parse(
            "HL_D\nBuy $1&\nPropNum $2&\nCATHOLICON\nRESUME $0&\nATTACK $1&\nANCIENT $0&\n&\n#",
        );
        let mut rng = rand::rngs::mock::StepRng::new(0, 1);
        assert_eq!(levels.buy_items(1, 0, &items, &bag, &mut rng), [1]);
    }

    #[test]
    fn hockshop_buy_supply_draws_have_a_catalog_sized_attempt_budget() {
        let make = |id, category, price| ItemDefinition {
            id,
            category,
            price,
            ..Default::default()
        };
        let items = [
            make(101, 1, 100),
            make(102, 2, 100),
            make(103, 1, 0),
            make(104, 1, 100),
        ];
        let items = items.iter().collect::<Vec<_>>();
        for (quota, scripted, expected) in [
            (2, &[0, 0, 1, 2][..], &[101][..]),
            (2, &[1, 3, 3, 0][..], &[104, 101][..]),
            (0, &[2, 3][..], &[104][..]),
            (4, &[1, 1, 1, 1][..], &[][..]),
        ] {
            let mut rolls = scripted.iter().copied();
            let mut selected = Vec::new();
            append_buy_stock_rows(
                &items,
                quota,
                |item| item.category == 1,
                |item| item.price > 0,
                &mut selected,
                || rolls.next().unwrap(),
            );
            assert_eq!(selected, expected);
            assert_eq!(rolls.next(), None);
        }
    }

    #[test]
    fn hockshop_buy_equipment_draws_spend_attempts_on_rejected_rows() {
        let make = |id, category, price| ItemDefinition {
            id,
            category,
            price,
            ..Default::default()
        };
        let items = [
            make(101, 1, 100),
            make(6119, 3, 100),
            make(6200, 2, 0),
            make(6201, 2, 100),
            make(6202, 3, 100),
            make(6002, 4, 100),
            make(6203, 3, -5),
        ];
        let items = items.iter().collect::<Vec<_>>();
        for (quota, scripted, expected) in [
            (2, &[1, 2, 6, 0, 3, 3, 5][..], &[101, 6201][..]),
            (2, &[11, 3][..], &[101, 6202, 6201][..]),
            (0, &[1, 4][..], &[101, 6202][..]),
            (8, &[3, 4, 0, 1, 2, 5, 6][..], &[101, 6201, 6202][..]),
        ] {
            let mut rolls = scripted.iter().copied();
            let mut selected = vec![101];
            append_buy_stock_rows(
                &items,
                quota,
                is_buy_equipment,
                |item| item.price > 0,
                &mut selected,
                || rolls.next().unwrap(),
            );
            assert_eq!(selected, expected);
            assert_eq!(rolls.next(), None);
        }
        append_buy_stock_rows(
            &[],
            2,
            is_buy_equipment,
            |item| item.price > 0,
            &mut Vec::new(),
            || unreachable!(),
        );
    }

    #[test]
    fn hockshop_buy_curio_cap_counts_catalog_rows_but_draws_reject_bag_records() {
        let make = |id, category, price| ItemDefinition {
            id,
            category,
            price,
            ..Default::default()
        };
        let items = [
            make(101, 1, 100),
            make(6001, 4, 100),
            make(6002, 4, 100),
            make(6003, 4, 100),
            make(6004, 4, 0),
            make(6005, 4, -5),
            make(6201, 3, 100),
            make(6006, 4, 100),
        ];
        let items = items.iter().collect::<Vec<_>>();
        let mut bag = InventoryState::default();
        for (id, count) in [(6002, 0), (6003, -2), (6201, 3)] {
            bag.add_stack(id, count);
        }
        for (quota, scripted, expected) in [
            (8, &[0, 1, 2, 3, 4, 4, 5, 6][..], &[101, 6004, 6005][..]),
            (
                8,
                &[4, 5, 7, 0, 2, 3, 6, 1][..],
                &[101, 6004, 6005, 6006][..],
            ),
            (2, &[2, 3, 5, 12][..], &[101, 6005, 6004][..]),
            (0, &[1, 7][..], &[101, 6006][..]),
        ] {
            let mut rolls = scripted.iter().copied();
            let mut selected = vec![101];
            append_buy_curio_rows(&items, quota, &bag, &mut selected, || rolls.next().unwrap());
            assert_eq!(selected, expected);
            assert_eq!(rolls.next(), None);
        }
        append_buy_curio_rows(&[], 2, &bag, &mut Vec::new(), || unreachable!());
    }

    #[test]
    fn hockshop_buy_does_not_backfill_a_category_shortage() {
        let levels = HockShopLevels::parse(
            "HL_D\nBuy $1&\nPropNum $4&\nANY\nRESUME $0.75&\nATTACK $0.25&\n&\n#",
        );
        let make = |id, category| ItemDefinition {
            id,
            category,
            price: 100,
            ..Default::default()
        };
        let items = [make(5001, 1), make(6201, 2), make(6202, 2), make(6203, 3)];
        let items = items.iter().collect::<Vec<_>>();
        let bag = InventoryState::default();
        // Supply takes 0, 257, 514, then misses on 771; equipment takes 4.
        let mut rng = rand::rngs::mock::StepRng::new(0, 257);
        assert_eq!(levels.buy_items(1, 3, &items, &bag, &mut rng), [5001, 6201]);

        let mut rng = rand::rngs::mock::StepRng::new(0, 257);
        assert_eq!(levels.buy_items(1, 3, &items[1..], &bag, &mut rng), [6202]);
    }

    #[test]
    fn hockshop_buy_chances_short_circuit_in_category_order() {
        let mut rolls = [511, 512, 255, 512, 256, 122].into_iter();
        assert_eq!(
            buy_category_quotas([0.5, 0.25, 0.125], 3, || rolls.next().unwrap()),
            [1, 1, 1]
        );
        assert_eq!(rolls.next(), None);
    }

    #[test]
    fn hockshop_buy_chances_retry_a_full_miss_without_allocating_a_slot() {
        let mut rolls = [512, 256, 123, 511].into_iter();
        assert_eq!(
            buy_category_quotas([0.5, 0.25, 0.125], 1, || rolls.next().unwrap()),
            [1, 0, 0]
        );
        assert_eq!(rolls.next(), None);
    }

    #[test]
    fn hockshop_buy_chances_skip_nonpositive_whole_percentages() {
        let mut rolls = [1023].into_iter();
        assert_eq!(
            buy_category_quotas([0., 0.001, 1.], 1, || rolls.next().unwrap()),
            [0, 0, 1]
        );
        assert_eq!(rolls.next(), None);
        assert_eq!(
            buy_category_quotas([0., 0.001, -1.], 1, || unreachable!()),
            [0; 3]
        );
    }

    #[test]
    fn hockshop_buy_requires_positive_prices_for_supplies_and_equipment_but_not_curios() {
        let levels =
            HockShopLevels::parse("HL_D\nBuy $1&\nPropNum $3&\nJEWELLERY\nANCIENT $1&\n&\n#");
        let make = |id, category, price| ItemDefinition {
            id,
            category,
            price,
            ..Default::default()
        };
        let items = [
            make(1, 1, 0),
            make(2, 1, 1),
            make(3, 2, 0),
            make(4, 3, 1),
            make(6001, 4, 1),
            make(6002, 4, 0),
        ];
        let items = items.iter().collect::<Vec<_>>();
        let mut rng = rand::rngs::mock::StepRng::new(0, 1);
        assert_eq!(
            levels.buy_items(1, 2, &items, &InventoryState::default(), &mut rng),
            [2, 4, 6002]
        );
    }

    #[test]
    fn hockshop_buy_excludes_held_curio_records_only_when_generating_stock() {
        let levels = HockShopLevels::parse(
            "HL_D\nBuy $1&\nPropNum $8&\n\
             JEWELLERY\nANCIENT $1&\n&\n\
             ANY\nATTACK $0.5&\nANCIENT $0.5&\n&\n#",
        );
        let make = |id, category| ItemDefinition {
            id,
            category,
            price: 100,
            ..Default::default()
        };
        let items = [
            make(6002, 4),
            make(6003, 4),
            make(6004, 4),
            make(6005, 4),
            make(6414, 3),
        ];
        let items = items.iter().collect::<Vec<_>>();
        let mut bag = InventoryState::default();
        let mut stock = crate::openpal3::hockshop_buy::BuyStock::default();
        let generate = |bag: &InventoryState, strategy| {
            let mut rng = rand::rngs::mock::StepRng::new(0, 1);
            levels.buy_items(1, strategy, &items, bag, &mut rng)
        };
        stock.ensure_grade(1, |strategy| generate(&bag, strategy));

        for (id, count) in [(6002, 1), (6003, 0), (6004, -2), (6414, 1)] {
            bag.add_stack(id, count);
        }
        stock.ensure_grade(1, |_| panic!("existing stock should not be regenerated"));
        assert!(stock.get(2).unwrap().contains(&Some(6002)));
        assert_eq!(generate(&bag, 3), [6414, 6005]);
        assert_eq!(generate(&bag, 2), [6414, 6005]);
    }

    #[test]
    fn hockshop_buy_display_excludes_the_configured_maximum() {
        use rand::{SeedableRng, rngs::StdRng};
        use std::collections::BTreeSet;

        let levels = HockShopLevels::parse(
            "HL_D\nDisMinNum $2&\nDisMaxNum $4&\n#\n\
             HL_A\nDisMinNum $6&\nDisMaxNum $10&\n#",
        );
        let mut rng = StdRng::seed_from_u64(0);
        for (grade, expected) in [(1, 2..4), (4, 6..10)] {
            let sampled = (0..256)
                .map(|_| levels.display_count(grade, &mut rng))
                .collect::<BTreeSet<_>>();
            assert_eq!(sampled, expected.collect());
        }
    }

    #[test]
    fn native_hockshop_payout_consumes_gut_once_and_keeps_principal() {
        let levels = HockShopLevels::parse(
            "HL_D\nBaseDividend $0.2&\nDIVIDEND_CATHOLICON\nlo_PeriodPlus $0.1&\nmi_PeriodPlus $0.05&\nlo_UnHockPlus $0.1&\n*\n#",
        );
        let mut state = PersistentState::new("test".to_owned());
        state.add_money(125_000);
        assert!(state.invest_hockshop(125_000));
        state.set_global(HOCKSHOP_GUT, 1);
        assert_eq!(levels.claim_payout(&mut state, 0, 1, 1, 1), Some(26_249));
        assert_eq!(state.money(), 26_249);
        assert_eq!(state.hockshop_investment(), 125_000);
        assert_eq!(state.get_global(HOCKSHOP_GUT), Some(0));
        assert_eq!(levels.claim_payout(&mut state, 0, 1, 1, 1), None);
        let mut state = PersistentState::new("test".to_owned());
        state.add_money(100);
        assert!(state.invest_hockshop(100));
        state.set_global(HOCKSHOP_GUT, 1);
        assert_eq!(levels.claim_payout(&mut state, 0, 1, 1, 1), None);
        assert_eq!(state.get_global(HOCKSHOP_GUT), Some(1));
    }
    #[test]
    #[ignore = "requires PAL3_ASSET_PATH"]
    fn shipped_pal3_hockshop_levels() {
        let vfs = std::rc::Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3_ASSET_PATH").unwrap(),
            None,
        ));
        let levels = HockShopLevels::load(&vfs).unwrap();
        assert_eq!(levels.0[0].flags, 0x11);
        assert_eq!(levels.0[1].flags, 0x57);
        assert_eq!(levels.0[2].flags, 0x5f);
        assert_eq!(levels.0[4].flags, 0x6f);
        assert_eq!((levels.0[1].display_min, levels.0[1].display_max), (2, 4));
        assert_eq!(levels.0[4].buy_discount, 0.7);
        assert_eq!(levels.0[4].prop_num, 40);
        assert_eq!((levels.0[4].display_min, levels.0[4].display_max), (6, 10));
        assert_eq!(levels.0[4].item_weights[0][0], 0.92);
        assert_eq!(levels.0[4].dividend[0][8], -0.25);
        assert_eq!(
            levels.display_count(1, &mut rand::rngs::mock::StepRng::new(0, 1)),
            2
        );
        assert_eq!(
            levels.display_count(4, &mut rand::rngs::mock::StepRng::new(0, 1)),
            6
        );
        assert_eq!(levels.dividend(1, 0, 0, 0, 0, 100), Some(24));
        assert_eq!(levels.dividend(1, 0, 0, 0, 2, 100), Some(20));
        assert_eq!(levels.dividend(4, 0, 0, 0, 0, 100), Some(37));
        assert_eq!(levels.dividend(1, 0, 3, 0, 0, 100), None);
        assert_eq!(
            HockShopLevels::payout_notice(&vfs).unwrap(),
            "您巳得到当铺的分红"
        );
        assert_eq!(
            HockShopLevels::no_investment_cash_notice(&vfs, 0).unwrap(),
            "\n        持有金钱: 0, 无法增资"
        );
        assert_eq!(
            HockShopLevels::no_investment_cash_notice(&vfs, -1).unwrap(),
            "\n        持有金钱: -1, 无法增资"
        );
        for cue in ["/snd/wa003.wav", "/snd/wa001.wav"] {
            let cue = vfs.read_to_end(cue).unwrap();
            assert_eq!(&cue[..4], b"RIFF");
            assert_eq!(&cue[8..12], b"WAVE");
        }
        let scs = vfs.read_to_end("/basedata/basedata/init.scs").unwrap();
        assert!(scs[7 + 23 * 49..].starts_with(b"HockShop_Gut"));
        let assets = crate::openpal3::asset_manager::AssetManager::new_for_game(
            crate::openpal3::scene::alpha_test_factory(),
            vfs,
            crate::GameType::PAL3,
        );
        let data = assets.stats_data();
        let items = data.items_in_database_order().collect::<Vec<_>>();
        let database = assets
            .vfs()
            .read_to_end("/basedata/basedata/cbdata/PAL3_Softstar.gdb")
            .unwrap();
        let records = fileformats::pal3::gdb::read_items(&database).unwrap();
        assert!(
            items
                .iter()
                .map(|item| item.id)
                .eq(records.iter().map(|item| item.id))
        );
        let bag = InventoryState::default();
        let mut rng = rand::rngs::mock::StepRng::new(0, 1);
        let buy = levels.buy_items(1, 0, &items, &bag, &mut rng);
        assert_eq!(buy.len(), 12);
        assert_eq!(
            buy.iter().collect::<std::collections::HashSet<_>>().len(),
            12
        );
        assert!(
            buy[..10]
                .iter()
                .all(|id| data.item(*id).is_some_and(|item| item.category == 1))
        );
        assert!(data.item(buy[10]).is_some_and(is_buy_equipment));
        assert!(data.item(buy[11]).is_some_and(|item| item.category == 4));

        let stock_filters = HockShopLevels::parse(
            "HL_D\nBuy $1&\nPropNum $10&\n\
             CHANDLERY\nATTACK $1&\n&\n\
             JEWELLERY\nANCIENT $1&\n&\n#",
        );
        for (strategy, category, excluded) in [
            (1, 3, &[6408][..]),
            (2, 4, &[6001, 6010, 6021, 6023, 6025, 6026][..]),
        ] {
            let mut candidates = excluded
                .iter()
                .map(|id| data.item(*id).unwrap())
                .collect::<Vec<_>>();
            assert!(
                candidates
                    .iter()
                    .all(|item| item.category == category && item.price > 0)
            );
            let control = items
                .iter()
                .copied()
                .find(|item| {
                    item.category == category
                        && item.price > 0
                        && !matches!(item.id, 6119..=6125 | 6408..=6413 | 6427)
                        && !excluded.contains(&item.id)
                })
                .unwrap();
            candidates.push(control);
            let mut rng = rand::rngs::mock::StepRng::new(0, 1);
            assert_eq!(
                stock_filters.buy_items(1, strategy, &candidates, &bag, &mut rng),
                [control.id]
            );
            if category == 4 {
                let mut bag = InventoryState::default();
                bag.add_stack(control.id, 1);
                assert!(
                    stock_filters
                        .buy_items(1, strategy, &candidates, &bag, &mut rng)
                        .is_empty()
                );
            }
        }
    }
}
