use std::collections::HashMap;

use common::store_ext::StoreExt2;
use crate::openpal3::{loaders::stats::StatsData, states::persistent_state::PersistentState};

#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct DealHarsh {
    pub accept_quantum: f32,
    pub accept_talk: [String; 2],
    pub refuse_quantum: f32,
    pub refuse_talk: [String; 2],
    pub harsh_quantum: f32,
    pub harsh_talk: [String; 2],
    pub force_accept_to: [String; 2],
    pub force_accept_back: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BargainOutcome { Accepted, Refused, Forced, Harsh }

#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct DealRng { seed: u32 }

impl DealRng {
    pub fn draw(&mut self) -> i32 {
        self.seed = self.seed.wrapping_mul(214013).wrapping_add(2531011);
        ((self.seed >> 16) & 0x7fff & 0x3ff) as i32
    }

    pub fn chance(&mut self, probability: f32) -> bool {
        let percent = (probability * 100.).round_ties_even() as i32;
        if percent <= 0 { return false; }
        let threshold = (percent as f32 * 10.24f32) as i32;
        self.draw() < threshold
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct DealConfig {
    pub st: i32,
    pub dk: i32,
    pub merchant_id: u16,
    pub merchant_name: String,
    pub mc: u8,
    pub patience: i32,
    pub fields: HashMap<String, String>,
    pub harsh: [DealHarsh; 5],
    pub equip: Vec<i32>,
    pub prop: Vec<i32>,
}

impl DealConfig {
    pub fn dialogue(&self, key: &str) -> Option<&str> {
        self.fields.get(key).map(String::as_str).filter(|text| !text.is_empty())
    }

    pub fn bargain(&self, discount: i32, refusals: i32, rng: &mut DealRng, fallback: &mut impl FnMut() -> i32) -> Option<BargainOutcome> {
        if self.dk == 0 { return None; }
        let harsh = self.harsh.get(usize::try_from(discount).ok()?)?;
        let accept = if harsh.accept_quantum == 0. { (fallback() % 100) as f32 * 0.01 } else { harsh.accept_quantum };
        if rng.chance(accept) { return Some(BargainOutcome::Accepted); }
        let refuse = if harsh.refuse_quantum == 0. { (fallback() % 100) as f32 * 0.01 } else { harsh.refuse_quantum };
        if rng.chance(refuse) {
            return Some(if refusals + 1 >= self.patience { BargainOutcome::Forced } else { BargainOutcome::Refused });
        }
        Some(BargainOutcome::Harsh)
    }

    pub fn discounted_price(price: i32, discount: i32) -> Option<i32> {
        if price < 0 { return None; }
        if discount == -1 { return Some(price); }
        if !(0..5).contains(&discount) { return None; }
        Some((i64::from(price) * i64::from(discount + 5) / 10) as i32)
    }

    pub fn buy_limit(money: i32, unit_price: i32, owned: i32) -> i32 {
        let room = 99 - owned.clamp(0, 99);
        if unit_price == 0 { room } else { room.min(money / unit_price) }
    }

    pub fn sell_limit(money: i32, unit_price: i32, owned: i32) -> i32 {
        let stock = owned.min(99);
        if unit_price == 0 { stock } else { stock.min((i32::MAX - money.max(0)) / unit_price) }
    }

    pub fn buy(&self, state: &mut PersistentState, data: &StatsData, item: i32, discount: i32, count: i32) -> Option<i32> {
        if !self.equip.contains(&item) && !self.prop.contains(&item) { return None; }
        let id = u32::try_from(item).ok()?;
        let unit = Self::discounted_price(data.item(id)?.price, discount)?;
        if !(1..=Self::buy_limit(state.money(), unit, state.inventory().quantity(id))).contains(&count) {
            return None;
        }
        let price = unit.checked_mul(count)?;
        state.add_money(-price);
        state.inventory_mut().add_stack(id, count);
        Some(price)
    }

    pub fn equipment_offer_limit(money: i32, unit_price: i32, owned: i32) -> i32 {
        if unit_price <= 0 || money <= 0 {
            return 0;
        }
        let affordable_total = (i64::from(money) * 2 + 1).min(i64::from(i32::MAX));
        (99 - owned.clamp(0, 99)).min((affordable_total / i64::from(unit_price)) as i32)
    }

    pub fn buy_equipment_offer(
        &self,
        state: &mut PersistentState,
        data: &StatsData,
        id: u32,
        discount: i32,
        count: i32,
    ) -> Option<i32> {
        if self.dk == 0 || !self.equip.contains(&i32::try_from(id).ok()?)
            || !(1..=99 - state.inventory().quantity(id).clamp(0, 99)).contains(&count)
        {
            return None;
        }
        // The equipment cart discounts the whole total, then truncates once.
        let total = data.item(id)?.price.checked_mul(count)?;
        let price = Self::discounted_price(total, discount)?;
        if !(1..=state.money()).contains(&price) {
            return None;
        }
        state.add_money(-price);
        state.inventory_mut().add_stack(id, count);
        Some(price)
    }

    pub fn sell(state: &mut PersistentState, data: &StatsData, item: i32, count: i32) -> Option<i32> {
        let id = u32::try_from(item).ok()?;
        let base = data.item(id)?.price;
        if base < 0 { return None; }
        let unit = base / 2;
        if !(1..=Self::sell_limit(state.money(), unit, state.inventory().quantity(id))).contains(&count) {
            return None;
        }
        let price = unit * count;
        for _ in 0..count {
            state.inventory_mut().remove_one(id);
        }
        state.add_money(price);
        Some(price)
    }

    pub fn parse(text: &str) -> Self {
        let mut fields = HashMap::new();
        let mut harsh = std::array::from_fn(|_| DealHarsh::default());
        let mut equip = vec![];
        let mut prop = vec![];
        let mut group = None;
        let mut section = false;
        let mut begin = false;
        let mut chars = text.chars().peekable();
        while let Some(ch) = chars.next() {
            if ch == ';' {
                for ch in chars.by_ref() { if ch == '\n' { break; } }
                continue;
            }
            if ch.is_whitespace() || ch == ',' { continue; }
            if ch == '$' {
                for ch in chars.by_ref() { if ch == '&' { break; } }
                continue;
            }
            let mut key = String::from(ch);
            while let Some(&next) = chars.peek() {
                if next.is_whitespace() || next == ',' || next == '$' || next == ';' { break; }
                key.push(chars.next().unwrap());
            }
            if key.eq_ignore_ascii_case("begin") { begin = true; continue; }
            if begin {
                if key.eq_ignore_ascii_case("sec1") { section = true; }
                begin = false;
                continue;
            }
            if key.eq_ignore_ascii_case("end") { if section { break; } continue; }
            if !section { continue; }
            if key == "#" { group = None; continue; }
            if let Some(index) = ["five", "six", "seven", "eight", "nine"].iter()
                .position(|name| key.eq_ignore_ascii_case(name)) {
                group = Some(index);
                continue;
            }
            if key.eq_ignore_ascii_case("equip") { group = Some(5); continue; }
            if key.eq_ignore_ascii_case("prop") { group = Some(6); continue; }
            let mut value = String::new();
            while let Some(&next) = chars.peek() {
                if next == '$' {
                    chars.next();
                    for ch in chars.by_ref() { if ch == '&' { break; } value.push(ch); }
                    break;
                }
                if next == ';' || next == '\n' { break; }
                chars.next();
            }
            let key = key.to_ascii_lowercase();
            if key == "item_id" {
                if let Ok(item) = value.parse::<i32>() {
                    match group {
                        Some(5) if equip.len() < 200 => equip.push(item),
                        Some(6) if prop.len() < 200 => prop.push(item),
                        _ => {}
                    }
                }
            } else if let Some(index @ 0..=4) = group {
                let harsh = &mut harsh[index];
                match key.as_str() {
                    "acptquantum" => harsh.accept_quantum = value.parse().unwrap_or(0.),
                    "acpttalk1" => harsh.accept_talk[0] = value,
                    "acpttalk2" => harsh.accept_talk[1] = value,
                    "rfusquantum" => harsh.refuse_quantum = value.parse().unwrap_or(0.),
                    "rfustalk1" => harsh.refuse_talk[0] = value,
                    "rfustalk2" => harsh.refuse_talk[1] = value,
                    "harshquantum" => harsh.harsh_quantum = value.parse().unwrap_or(0.),
                    "harshtalk1" => harsh.harsh_talk[0] = value,
                    "harshtalk2" => harsh.harsh_talk[1] = value,
                    "forceacpttalkto1" => harsh.force_accept_to[0] = value,
                    "forceacpttalkto2" => harsh.force_accept_to[1] = value,
                    "forceacpttalkback" => harsh.force_accept_back = value,
                    _ => {}
                }
            } else {
                fields.insert(key, value);
            }
        }
        let value = |key: &str| fields.get(key).map(String::as_str).unwrap_or("");
        Self {
            st: value("st").parse().unwrap_or(0),
            dk: value("dk").parse().unwrap_or(0),
            merchant_id: value("m_id").parse().unwrap_or(0),
            merchant_name: value("m_name").to_string(),
            mc: value("mc").parse().unwrap_or(0),
            patience: value("patience").parse().unwrap_or(0),
            fields,
            harsh,
            equip,
            prop,
        }
    }

    pub fn load(vfs: &mini_fs::MiniFs, path: &str) -> anyhow::Result<Self> {
        let path = path.replace('\\', "/");
        anyhow::ensure!(!path.is_empty() && !path.split('/').any(|part| part == ".." || part.contains(':')), "invalid Deal config path");
        let path = format!("/basedata/basedata/{}", path.trim_start_matches('/'));
        let text = vfs.read_to_end_from_gbk(path).map_err(|error| anyhow::anyhow!("{error}"))?;
        Ok(Self::parse(&text))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_deal_sec1_st_fields_and_quoted_text() {
        let config = DealConfig::parse("Begin,sec1\nST $1&\nDK $2&\nM_ID $42&\nM_Name $Merchant, name&\nMC $3&\nPatience $7&\nBeginTalk $hello; world&\nEnd");
        assert_eq!(config.st, 1);
        assert_eq!(config.dk, 2);
        assert_eq!(config.merchant_id, 42);
        assert_eq!(config.merchant_name, "Merchant, name");
        assert_eq!(config.mc, 3);
        assert_eq!(config.patience, 7);
        assert_eq!(config.fields["begintalk"], "hello; world");
        assert_eq!(config.dialogue("begintalk"), Some("hello; world"));
        assert_eq!(config.dialogue("leave"), None);
    }

    #[test]
    fn native_deal_nested_harsh_and_item_lists() {
        let config = DealConfig::parse("Begin,sec1\nFIVE\nAcptQuantum $0.1&\nAcptTalk1 $yes&\nRfusQuantum $0.7&\nHarshTalk2 $no&\n#\nNINE\nAcptQuantum $0.95&\n#\nEquip\nItem_ID $80001&\nItem_ID $80002&\n#\nProp\nItem_ID $42&\n#\nEnd");
        assert_eq!(config.harsh[0].accept_quantum, 0.1);
        assert_eq!(config.harsh[0].accept_talk[0], "yes");
        assert_eq!(config.harsh[0].refuse_quantum, 0.7);
        assert_eq!(config.harsh[0].harsh_talk[1], "no");
        assert_eq!(config.harsh[4].accept_quantum, 0.95);
        assert_eq!(config.equip, [80001, 80002]);
        assert_eq!(config.prop, [42]);
    }

    #[test]
    fn native_deal_discount_and_purchase_require_listed_item_and_money() {
        assert_eq!(DealConfig::discounted_price(101, 0), Some(50));
        assert_eq!(DealConfig::discounted_price(101, 4), Some(90));
        assert_eq!(DealConfig::discounted_price(101, -1), Some(101));
        assert_eq!(DealConfig::discounted_price(101, 5), None);
        let data = crate::openpal3::loaders::stats::test_data_with_items(&[
            fileformats::pal3::gdb::ItemDefinition { id: 42, price: 100, ..Default::default() }
        ]);
        let mut state = PersistentState::new("deal-test".into());
        let config = DealConfig { prop: vec![42], ..Default::default() };
        assert_eq!(config.buy(&mut state, &data, 43, -1, 1), None);
        assert_eq!(config.buy(&mut state, &data, 42, -1, 1), None);
        state.add_money(100);
        assert_eq!(config.buy(&mut state, &data, 42, 0, 1), Some(50));
        assert_eq!(state.money(), 50);
        assert_eq!(state.inventory().quantity(42), 1);
        assert_eq!(DealConfig::sell(&mut state, &data, 42, 1), Some(50));
        assert_eq!(state.money(), 100);
        assert_eq!(state.inventory().quantity(42), 0);
    }

    #[test]
    fn native_deal_bargain_uses_separate_lcg_and_refusal_patience() {
        let mut rng = DealRng::default();
        assert_eq!(rng.draw(), 38);
        assert_eq!(rng.draw(), 551);
        let mut config = DealConfig { dk: 1, patience: 2, ..Default::default() };
        config.harsh[0].accept_quantum = 1.;
        config.harsh[0].refuse_quantum = 1.;
        assert_eq!(config.bargain(0, 0, &mut DealRng::default(), &mut || 0), Some(BargainOutcome::Accepted));
        config.harsh[0].accept_quantum = 0.01;
        config.harsh[0].refuse_quantum = 1.;
        assert_eq!(config.bargain(0, 1, &mut DealRng::default(), &mut || 0), Some(BargainOutcome::Forced));
    }

    #[test]
    fn deal_equipment_offer_discounts_the_stack_total_and_does_not_overdraw() {
        let data = crate::openpal3::loaders::stats::test_data_with_items(&[
            fileformats::pal3::gdb::ItemDefinition { id: 42, price: 101, ..Default::default() },
        ]);
        let mut state = PersistentState::new("deal-offer-test".into());
        state.add_money(101);
        let config = DealConfig { dk: 1, equip: vec![42], ..Default::default() };
        assert_eq!(DealConfig::equipment_offer_limit(state.money(), 101, 0), 2);
        assert_eq!(config.buy_equipment_offer(&mut state, &data, 42, -1, 2), None);
        assert_eq!(config.buy_equipment_offer(&mut state, &data, 42, 0, 3), None);
        assert_eq!(state.money(), 101);
        assert_eq!(state.inventory().quantity(42), 0);
        assert_eq!(config.buy_equipment_offer(&mut state, &data, 42, 0, 2), Some(101));
        assert_eq!(state.money(), 0);
        assert_eq!(state.inventory().quantity(42), 2);
    }

    #[test]
    fn deal_bulk_trades_reject_invalid_totals_without_mutating_either_balance() {
        let data = crate::openpal3::loaders::stats::test_data_with_items(&[
            fileformats::pal3::gdb::ItemDefinition { id: 42, price: 101, ..Default::default() }
        ]);
        let mut state = PersistentState::new("deal-bulk-test".into());
        state.add_money(250);
        state.inventory_mut().add_stack(42, 97);
        let config = DealConfig { prop: vec![42], ..Default::default() };
        assert_eq!(config.buy(&mut state, &data, 42, 0, 3), None);
        assert_eq!(config.buy(&mut state, &data, 42, -1, 2), Some(202));
        assert_eq!(config.buy(&mut state, &data, 42, 0, 1), None);
        assert_eq!((state.money(), state.inventory().quantity(42)), (48, 99));
        assert_eq!(DealConfig::sell(&mut state, &data, 42, 100), None);
        assert_eq!(DealConfig::sell(&mut state, &data, 42, 2), Some(100));
        assert_eq!((state.money(), state.inventory().quantity(42)), (148, 97));
        state.add_money(i32::MAX - 148);
        assert_eq!(DealConfig::sell(&mut state, &data, 42, 1), None);
        assert_eq!((state.money(), state.inventory().quantity(42)), (i32::MAX, 97));
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH"]
    fn shipped_pal3_deal_sec1_configs_parse() {
        use mini_fs::{EntryKind, Store};
        let vfs = packfs::init_virtual_fs(std::env::var("PAL3_ASSET_PATH").unwrap(), None);
        fn walk(vfs: &mini_fs::MiniFs, path: &str, found: &mut Vec<String>) {
            let Ok(entries) = vfs.entries_path(std::path::Path::new(path)) else { return };
            for entry in entries.flatten() {
                let name = std::path::Path::new(&entry.name).file_name().unwrap().to_string_lossy();
                let child = format!("{path}/{name}");
                if entry.kind == EntryKind::Dir { walk(vfs, &child, found); }
                else if name.to_ascii_lowercase().ends_with(".txt") {
                    if let Ok(text) = vfs.read_to_end_from_gbk(&child) {
                        if text.contains("M_Name") && text.contains("ST") {
                            let config = DealConfig::parse(&text);
                            if !config.merchant_name.is_empty() { found.push(child); }
                        }
                    }
                }
            }
        }
        let mut found = vec![];
        walk(&vfs, "/basedata/basedata/DealScript", &mut found);
        assert!(!found.is_empty(), "shipped DealScript must contain a sec1 merchant config");
        let config = DealConfig::load(&vfs, "DealScript/AnyShop/q01any.txt").unwrap();
        assert!(!config.merchant_name.is_empty());
        assert_eq!(config.harsh[0].accept_quantum, 0.1);
        assert_eq!(config.harsh[4].accept_quantum, 0.95);
        assert!(config.equip.contains(&80001));
        assert!(config.equip.contains(&84104));
        for key in ["begintalk", "entrybuy", "entrysale", "leave", "normalcnsltalk", "harshtalkbuy"] { assert!(config.dialogue(key).is_some(), "{key}"); }
        assert!(found.len() >= 36);
    }

    #[test]
    #[ignore = "requires PAL3A_ASSET_PATH"]
    fn shipped_pal3a_deal_sec1_config_parses() {
        let vfs = packfs::init_virtual_fs(std::env::var("PAL3A_ASSET_PATH").unwrap(), None);
        let config = DealConfig::load(&vfs, "DealScript/AnyShop/q01any.txt").unwrap();
        assert!(!config.merchant_name.is_empty());
        assert!(!config.equip.is_empty() || !config.prop.is_empty());
    }
}
