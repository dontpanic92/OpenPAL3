use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use anyhow::Context;
use serde::{Deserialize, Serialize};

use super::asset_manager::AssetManager;
use super::combat::timeline::Opening;
use super::save_slots::PAL3A_COMPLETION_SLOT;
use super::states::inventory::InventoryState;
use super::states::persistent_state::PersistentState;
use crate::GameType;

const VERSION: u32 = 1;
const REMOVED_ITEMS: [u32; 20] = [
    6119, 8152, 6120, 8153, 6121, 8154, 6122, 8155, 6123, 8156, 6427, 6124, 8157, 6646, 8158, 6409,
    6410, 6411, 6412, 6413,
];

pub fn prompt(assets: &AssetManager, key: &str, fallback: &str) -> String {
    use common::store_ext::StoreExt2;

    match assets
        .vfs()
        .read_to_end_from_gbk("/basedata/basedata/AssisLang.lang")
    {
        Ok(text) => {
            if let Some(value) = super::encampment::language_entry(&text, key) {
                return value.replace("\\n", "\n");
            }
            log::warn!("Missing PAL3A completion prompt {key}");
        }
        Err(error) => log::warn!("Cannot read PAL3A completion prompt {key}: {error}"),
    }
    fallback.to_owned()
}

pub(crate) enum EndingPrompt {
    Ask {
        text: String,
        elapsed: f32,
        armed: bool,
    },
    Save {
        failed: bool,
    },
    ConfirmExit,
    ReturnToTitle,
}

impl EndingPrompt {
    pub(crate) fn advance(&mut self, delta: f32) -> bool {
        match self {
            Self::Ask { elapsed, armed, .. } => {
                let accepts_input = *armed;
                *elapsed += delta;
                *armed = *elapsed > 0.6;
                accepts_input
            }
            Self::ReturnToTitle => false,
            _ => true,
        }
    }

    pub(crate) fn choose(&self, yes: bool, write: impl FnOnce() -> anyhow::Result<()>) -> Self {
        match (self, yes) {
            (Self::Ask { .. }, true) | (Self::ConfirmExit, false) => Self::Save { failed: false },
            (Self::Save { .. }, true) => match write() {
                Ok(()) => Self::ReturnToTitle,
                Err(error) => {
                    log::error!("Cannot write PAL3A completion slot: {error:#}");
                    Self::Save { failed: true }
                }
            },
            (Self::Save { .. }, false) => Self::ConfirmExit,
            _ => Self::ReturnToTitle,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct AchievementProgress {
    earned_titles: u64,
    combined_actions: u16,
    counters: [u32; 28],
    last_title: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum WheelTitleEvent {
    Transform,
    Petal,
}

impl WheelTitleEvent {
    const fn title(self) -> (u32, u32) {
        match self {
            Self::Transform => (23, 6624),
            Self::Petal => (24, 6625),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NormalAttackTitleSource {
    NangongHuang,
    WenHui,
    WangPengxu,
    XingXuan,
    LeiYuange,
}

impl NormalAttackTitleSource {
    const REWARD: u32 = 6610;

    pub(crate) fn from_slot(slot: usize) -> Option<Self> {
        match slot {
            0 => Some(Self::NangongHuang),
            1 => Some(Self::WenHui),
            2 => Some(Self::WangPengxu),
            3 => Some(Self::XingXuan),
            4 => Some(Self::LeiYuange),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AttackTitleEvent {
    NangongHuangCritical,
    WenHuiCritical,
    WangPengxuCritical,
    XingXuanCritical,
    LeiYuangeCritical,
    Normal(NormalAttackTitleSource),
}

impl AttackTitleEvent {
    pub(crate) fn for_critical(source: NormalAttackTitleSource) -> Self {
        match source {
            NormalAttackTitleSource::NangongHuang => Self::NangongHuangCritical,
            NormalAttackTitleSource::WenHui => Self::WenHuiCritical,
            NormalAttackTitleSource::WangPengxu => Self::WangPengxuCritical,
            NormalAttackTitleSource::XingXuan => Self::XingXuanCritical,
            NormalAttackTitleSource::LeiYuange => Self::LeiYuangeCritical,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct StatusTitleThresholds {
    pub(crate) level: i32,
    pub(crate) money: i32,
    pub(crate) hours: u32,
    max_stats_level: u32,
    max_stats_resource: u32,
    high_favor: u32,
    broad_favor: u32,
    low_favor: u32,
    collection_percent: u32,
    collection_total: u32,
    wheel_transforms: i32,
    wheel_petals: i32,
    party_ambushes: i32,
    enemy_ambushes: i32,
    npc_interactions: i32,
    ghost_hunt_completions: i32,
    low_cash_transactions: i32,
    protect_actions: i32,
    successful_steals: i32,
    failed_steals: i32,
    role_7412_zero_hp: i32,
    imbibed_enemies: i32,
    consecutive_victories: i32,
    money_heal_targets: i32,
    poison_cleanse_uses: i32,
    hemostatic_herb_uses: i32,
    spirit_restoring_pill_uses: i32,
    nangong_huang_attacks: i32,
    wen_hui_attacks: i32,
    wang_pengxu_attacks: i32,
    xing_xuan_attacks: i32,
    lei_yuange_attacks: i32,
    nangong_huang_criticals: i32,
    wen_hui_criticals: i32,
    wang_pengxu_criticals: i32,
    xing_xuan_criticals: i32,
    lei_yuange_criticals: i32,
}

pub(crate) const HEMOSTATIC_HERB_ID: u32 = 6201;
pub(crate) const SPIRIT_RESTORING_PILL_ID: u32 = 6206;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StealOutcome {
    Success,
    Empty,
}

impl StatusTitleThresholds {
    pub(crate) const EMPLOYEE_CARD: u32 = 8159;
    pub(crate) const SPELL_MASTERY_TITLE: (u32, u32) = (47, 6629);
    const PARTY_AMBUSH_TITLE: (u32, u32) = (20, 6619);
    const ENEMY_AMBUSH_TITLE: (u32, u32) = (21, 6620);
    const NPC_INTERACTION_TITLE: (u32, u32) = (26, 6627);
    const GHOST_HUNT_TITLE: (u32, u32) = (27, 6617);
    const LOW_CASH_TITLE: (u32, u32) = (1, 6601);
    const PROTECT_TITLE: (u32, u32) = (25, 6626);
    const SUCCESSFUL_STEAL_TITLE: (u32, u32) = (4, 6606);
    const FAILED_STEAL_TITLE: (u32, u32) = (5, 6607);
    const ROLE_7412_TITLE: (u32, u32) = (19, 6618);
    const IMBIBE_VICTORY_TITLE: (u32, u32) = (22, 6623);
    const VICTORY_STREAK_TITLE: (u32, u32) = (18, 6612);
    const MONEY_HEAL_TITLE: (u32, u32) = (6, 6608);
    const POISON_CLEANSE_TITLE: (u32, u32) = (7, 6609);
    const HEMOSTATIC_HERB_TITLE: (u32, u32) = (2, 6604);
    const SPIRIT_RESTORING_PILL_TITLE: (u32, u32) = (3, 6605);
    const CRITICAL_ATTACK_REWARD: u32 = 6611;
    const TITLES: [(u32, u32); 9] = [
        (38, 6602),
        (39, 6603),
        (40, 6613),
        (41, 6614),
        (42, 6615),
        (43, 6616),
        (44, 6621),
        (45, 6622),
        (46, 6628),
    ];

    pub(crate) fn reward_items() -> impl Iterator<Item = u32> {
        Self::TITLES
            .into_iter()
            .map(|(_, item)| item)
            .chain([
                Self::EMPLOYEE_CARD,
                Self::SPELL_MASTERY_TITLE.1,
                Self::PARTY_AMBUSH_TITLE.1,
                Self::ENEMY_AMBUSH_TITLE.1,
                Self::NPC_INTERACTION_TITLE.1,
                Self::GHOST_HUNT_TITLE.1,
                Self::LOW_CASH_TITLE.1,
                Self::PROTECT_TITLE.1,
                Self::SUCCESSFUL_STEAL_TITLE.1,
                Self::FAILED_STEAL_TITLE.1,
                Self::ROLE_7412_TITLE.1,
                Self::IMBIBE_VICTORY_TITLE.1,
                Self::VICTORY_STREAK_TITLE.1,
                Self::MONEY_HEAL_TITLE.1,
                Self::POISON_CLEANSE_TITLE.1,
                Self::HEMOSTATIC_HERB_TITLE.1,
                Self::SPIRIT_RESTORING_PILL_TITLE.1,
                NormalAttackTitleSource::REWARD,
                Self::CRITICAL_ATTACK_REWARD,
            ])
            .chain(
                [WheelTitleEvent::Transform, WheelTitleEvent::Petal].map(|event| event.title().1),
            )
            .chain(AchievementProgress::PREREQUISITE_TITLES.map(|(_, item, _)| item))
    }

    pub(crate) fn parse(text: &str) -> anyhow::Result<Self> {
        let value = |key| -> anyhow::Result<&str> {
            super::encampment::language_entry(text, key)
                .map(str::trim)
                .with_context(|| format!("Missing PAL3A NameSys key {key}"))
        };
        let thresholds = Self {
            level: value("SLKT_LV")?.parse().context("Invalid SLKT_LV")?,
            money: value("DFW_MONEY")?.parse().context("Invalid DFW_MONEY")?,
            hours: value("JHSR_TIME")?.parse().context("Invalid JHSR_TIME")?,
            max_stats_level: value("ZBZJ_LV")?.parse().context("Invalid ZBZJ_LV")?,
            max_stats_resource: value("ZBZJ_JQS")?.parse().context("Invalid ZBZJ_JQS")?,
            high_favor: value("FLJK_FAVOR")?.parse().context("Invalid FLJK_FAVOR")?,
            broad_favor: value("ZYFY_FAVOR")?.parse().context("Invalid ZYFY_FAVOR")?,
            low_favor: value("WQJK_FAVOR")?.parse().context("Invalid WQJK_FAVOR")?,
            collection_percent: value("JCWG_PER")?.parse().context("Invalid JCWG_PER")?,
            collection_total: value("JCWG_ALL")?.parse().context("Invalid JCWG_ALL")?,
            wheel_transforms: value("BBXR")?.parse().context("Invalid BBXR")?,
            wheel_petals: value("HFHY")?.parse().context("Invalid HFHY")?,
            party_ambushes: value("SCGM")?.parse().context("Invalid SCGM")?,
            enemy_ambushes: value("MXGZ")?.parse().context("Invalid MXGZ")?,
            npc_interactions: value("JXXK")?.parse().context("Invalid JXXK")?,
            ghost_hunt_completions: value("QLDS")?.parse().context("Invalid QLDS")?,
            low_cash_transactions: value("SMC")?.parse().context("Invalid SMC")?,
            protect_actions: value("HHSZ")?.parse().context("Invalid HHSZ")?,
            successful_steals: value("WYST")?.parse().context("Invalid WYST")?,
            failed_steals: value("MSKK")?.parse().context("Invalid MSKK")?,
            role_7412_zero_hp: value("FMNBS")?.parse().context("Invalid FMNBS")?,
            imbibed_enemies: value("WLZS")?.parse().context("Invalid WLZS")?,
            consecutive_victories: value("DFBB")?.parse().context("Invalid DFBB")?,
            money_heal_targets: value("XHJS")?.parse().context("Invalid XHJS")?,
            poison_cleanse_uses: value("SHYW")?.parse().context("Invalid SHYW")?,
            hemostatic_herb_uses: value("XBSB")?.parse().context("Invalid XBSB")?,
            spirit_restoring_pill_uses: value("WMNZ")?.parse().context("Invalid WMNZ")?,
            nangong_huang_attacks: value("PMSL_NGH")?.parse().context("Invalid PMSL_NGH")?,
            wen_hui_attacks: value("PMSL_WH")?.parse().context("Invalid PMSL_WH")?,
            wang_pengxu_attacks: value("PMSL_WPX")?.parse().context("Invalid PMSL_WPX")?,
            xing_xuan_attacks: value("PMSL_XX")?.parse().context("Invalid PMSL_XX")?,
            lei_yuange_attacks: value("PMSL_LYG")?.parse().context("Invalid PMSL_LYG")?,
            nangong_huang_criticals: value("YMWD_NGH")?.parse().context("Invalid YMWD_NGH")?,
            wen_hui_criticals: value("YMWD_WH")?.parse().context("Invalid YMWD_WH")?,
            wang_pengxu_criticals: value("YMWD_WPX")?.parse().context("Invalid YMWD_WPX")?,
            xing_xuan_criticals: value("YMWD_XX")?.parse().context("Invalid YMWD_XX")?,
            lei_yuange_criticals: value("YMWD_LYG")?.parse().context("Invalid YMWD_LYG")?,
        };
        anyhow::ensure!(
            thresholds.collection_total != 0,
            "PAL3A JCWG_ALL cannot be zero"
        );
        Ok(thresholds)
    }

    pub(crate) fn awards(
        self,
        roles: [(i32, super::states::stats::Attributes); 5],
        favor: [i32; 5],
        money: i32,
        play_seconds: f64,
        collected: usize,
        all_recipes_composed: bool,
    ) -> impl Iterator<Item = (u32, u32)> {
        // Native status refresh 0x404091 checks all five roles and truncates
        // play time to whole hours before comparing it with JHSR_TIME.
        [
            roles.iter().all(|(level, _)| *level >= self.level),
            roles.iter().all(|&(level, base)| {
                level as u32 >= self.max_stats_level
                    && [base.hp, base.qi, base.mp]
                        .into_iter()
                        .all(|value| value as u32 >= self.max_stats_resource)
            }),
            money >= self.money,
            // Retail compares raw unsigned favor slots 1–2 and 1–4, not the
            // lead's slot 0 or the extra script slot 5.
            favor[1..3]
                .iter()
                .all(|&value| value as u32 > self.high_favor),
            favor[1..5]
                .iter()
                .all(|&value| value as u32 >= self.broad_favor),
            favor[1..3]
                .iter()
                .all(|&value| (value as u32) < self.low_favor),
            collected as u64 * 100
                >= u64::from(self.collection_percent) * u64::from(self.collection_total),
            all_recipes_composed,
            play_seconds >= f64::from(self.hours) * 3600.,
        ]
        .into_iter()
        .zip(Self::TITLES)
        .filter_map(|(earned, award)| earned.then_some(award))
    }
}

pub(super) fn counts_for_collection_title(category: u8) -> bool {
    // PAL3Aunpack.dll filter selector 18, jump table entry 0x100072c3.
    matches!(category, 1..=3 | 7..=11)
}

impl AchievementProgress {
    pub(crate) fn record_wheel_event(
        &mut self,
        event: WheelTitleEvent,
        thresholds: StatusTitleThresholds,
    ) -> Option<u32> {
        let threshold = match event {
            WheelTitleEvent::Transform => thresholds.wheel_transforms,
            WheelTitleEvent::Petal => thresholds.wheel_petals,
        };
        self.record_counted_title(event.title(), threshold)
    }

    pub(crate) fn record_battle_opening(
        &mut self,
        opening: Opening,
        thresholds: StatusTitleThresholds,
    ) -> Option<u32> {
        let (title, threshold) = match opening {
            Opening::Normal => return None,
            Opening::PartyReady => (
                StatusTitleThresholds::PARTY_AMBUSH_TITLE,
                thresholds.party_ambushes,
            ),
            Opening::EnemiesReady => (
                StatusTitleThresholds::ENEMY_AMBUSH_TITLE,
                thresholds.enemy_ambushes,
            ),
        };
        self.record_counted_title(title, threshold)
    }

    pub(crate) fn record_npc_interaction(
        &mut self,
        thresholds: StatusTitleThresholds,
    ) -> Option<u32> {
        self.record_counted_title(
            StatusTitleThresholds::NPC_INTERACTION_TITLE,
            thresholds.npc_interactions,
        )
    }

    pub(crate) fn record_steal(
        &mut self,
        outcome: StealOutcome,
        thresholds: StatusTitleThresholds,
    ) -> Option<u32> {
        let (title, threshold) = match outcome {
            StealOutcome::Success => (
                StatusTitleThresholds::SUCCESSFUL_STEAL_TITLE,
                thresholds.successful_steals,
            ),
            StealOutcome::Empty => (
                StatusTitleThresholds::FAILED_STEAL_TITLE,
                thresholds.failed_steals,
            ),
        };
        self.record_counted_title(title, threshold)
    }

    pub(crate) fn record_protect_action(
        &mut self,
        thresholds: StatusTitleThresholds,
    ) -> Option<u32> {
        self.record_counted_title(
            StatusTitleThresholds::PROTECT_TITLE,
            thresholds.protect_actions,
        )
    }

    pub(crate) fn record_low_cash_transaction(
        &mut self,
        thresholds: StatusTitleThresholds,
    ) -> Option<u32> {
        self.record_counted_title(
            StatusTitleThresholds::LOW_CASH_TITLE,
            thresholds.low_cash_transactions,
        )
    }

    pub(crate) fn record_ghost_hunt_completion(
        &mut self,
        thresholds: StatusTitleThresholds,
    ) -> Option<u32> {
        self.record_counted_title(
            StatusTitleThresholds::GHOST_HUNT_TITLE,
            thresholds.ghost_hunt_completions,
        )
    }

    pub(crate) fn record_role_7412_zero_hp(
        &mut self,
        thresholds: StatusTitleThresholds,
    ) -> Option<u32> {
        self.record_counted_title(
            StatusTitleThresholds::ROLE_7412_TITLE,
            thresholds.role_7412_zero_hp,
        )
    }

    pub(crate) fn record_imbibe_victory(
        &mut self,
        thresholds: StatusTitleThresholds,
    ) -> Option<u32> {
        self.record_counted_title(
            StatusTitleThresholds::IMBIBE_VICTORY_TITLE,
            thresholds.imbibed_enemies,
        )
    }

    pub(crate) fn record_victory_streak(
        &mut self,
        thresholds: StatusTitleThresholds,
    ) -> Option<u32> {
        self.record_counted_title(
            StatusTitleThresholds::VICTORY_STREAK_TITLE,
            thresholds.consecutive_victories,
        )
    }

    pub(crate) fn reset_victory_streak(&mut self) {
        self.counters[StatusTitleThresholds::VICTORY_STREAK_TITLE.0 as usize] = 0;
    }

    pub(crate) fn record_money_heal_target(
        &mut self,
        thresholds: StatusTitleThresholds,
    ) -> Option<u32> {
        self.record_counted_title(
            StatusTitleThresholds::MONEY_HEAL_TITLE,
            thresholds.money_heal_targets,
        )
    }

    pub(crate) fn record_poison_cleanse_use(
        &mut self,
        thresholds: StatusTitleThresholds,
    ) -> Option<u32> {
        self.record_counted_title(
            StatusTitleThresholds::POISON_CLEANSE_TITLE,
            thresholds.poison_cleanse_uses,
        )
    }

    pub(crate) fn record_hemostatic_herb_use(
        &mut self,
        thresholds: StatusTitleThresholds,
    ) -> Option<u32> {
        self.record_counted_title(
            StatusTitleThresholds::HEMOSTATIC_HERB_TITLE,
            thresholds.hemostatic_herb_uses,
        )
    }

    pub(crate) fn record_spirit_restoring_pill_use(
        &mut self,
        thresholds: StatusTitleThresholds,
    ) -> Option<u32> {
        self.record_counted_title(
            StatusTitleThresholds::SPIRIT_RESTORING_PILL_TITLE,
            thresholds.spirit_restoring_pill_uses,
        )
    }

    pub(crate) fn record_normal_attack_title(
        &mut self,
        source: NormalAttackTitleSource,
        thresholds: StatusTitleThresholds,
    ) -> Option<u32> {
        const FIRST: usize = 8;
        let (index, threshold) = match source {
            NormalAttackTitleSource::NangongHuang => (FIRST, thresholds.nangong_huang_attacks),
            NormalAttackTitleSource::WenHui => (FIRST + 1, thresholds.wen_hui_attacks),
            NormalAttackTitleSource::WangPengxu => (FIRST + 2, thresholds.wang_pengxu_attacks),
            NormalAttackTitleSource::XingXuan => (FIRST + 3, thresholds.xing_xuan_attacks),
            NormalAttackTitleSource::LeiYuange => (FIRST + 4, thresholds.lei_yuange_attacks),
        };
        if self.earned_titles & (1 << index) != 0 {
            return None;
        }
        let count = &mut self.counters[index];
        *count = count.wrapping_add(1);
        if *count as i32 != threshold {
            return None;
        }
        // PAL3A 0x403df7 awards at exact equality and marks the entire 8–12 family.
        self.earned_titles |= 0b1_1111 << FIRST;
        self.last_title = index as u32;
        Some(NormalAttackTitleSource::REWARD)
    }

    pub(crate) fn record_attack_title(
        &mut self,
        event: AttackTitleEvent,
        thresholds: StatusTitleThresholds,
    ) -> Option<u32> {
        const FIRST_CRITICAL: usize = 13;
        let (index, threshold) = match event {
            AttackTitleEvent::Normal(source) => {
                return self.record_normal_attack_title(source, thresholds);
            }
            AttackTitleEvent::NangongHuangCritical => {
                (FIRST_CRITICAL, thresholds.nangong_huang_criticals)
            }
            AttackTitleEvent::WenHuiCritical => (FIRST_CRITICAL + 1, thresholds.wen_hui_criticals),
            AttackTitleEvent::WangPengxuCritical => {
                (FIRST_CRITICAL + 2, thresholds.wang_pengxu_criticals)
            }
            AttackTitleEvent::XingXuanCritical => {
                (FIRST_CRITICAL + 3, thresholds.xing_xuan_criticals)
            }
            AttackTitleEvent::LeiYuangeCritical => {
                (FIRST_CRITICAL + 4, thresholds.lei_yuange_criticals)
            }
        };
        if self.earned_titles & (1 << index) != 0 {
            return None;
        }
        let count = &mut self.counters[index];
        *count = count.wrapping_add(1);
        if (*count as i32) < threshold {
            return None;
        }
        // PAL3A 0x403eb6 uses >= and marks the separate 13–17 family.
        self.earned_titles |= 0b1_1111 << FIRST_CRITICAL;
        self.last_title = index as u32;
        Some(StatusTitleThresholds::CRITICAL_ATTACK_REWARD)
    }

    fn record_counted_title(&mut self, (index, item): (u32, u32), threshold: i32) -> Option<u32> {
        if self.earned_titles & (1 << index) != 0 {
            return None;
        }
        let count = &mut self.counters[index as usize];
        *count = count.wrapping_add(1);
        (*count as i32 >= threshold && self.earn_title(index)).then_some(item)
    }

    // Status evaluation checks these after the individual titles, so a newly
    // earned prerequisite can unlock its composite title in the same visit.
    const PREREQUISITE_TITLES: [(u32, u32, &[u32]); 8] = [
        (30, 6631, &[2, 3]),
        (31, 6632, &[4, 5]),
        (32, 6633, &[6, 7]),
        (33, 6634, &[8, 13, 18]),
        (34, 6635, &[40, 45, 44]),
        (35, 6636, &[25, 41, 42]),
        (36, 6637, &[26, 1, 46]),
        (37, 6638, &[22, 27, 23, 24]),
    ];

    pub(crate) fn earn_prerequisite_titles(&mut self) -> impl Iterator<Item = u32> + '_ {
        Self::PREREQUISITE_TITLES
            .into_iter()
            .filter_map(|(index, item, required)| {
                let ready = required
                    .iter()
                    .all(|&title| self.earned_titles & (1 << title) != 0);
                (ready && self.earn_title(index)).then_some(item)
            })
    }

    pub(crate) fn unlocks_q01(&self) -> bool {
        self.earned_titles == ((1 << 48) - 1) & !((1 << 0) | (1 << 28))
    }

    pub(crate) fn record_combined_action(&mut self, id: u32) -> bool {
        const TITLE: u32 = 29;
        if !(501..=510).contains(&id) || self.earned_titles & (1 << TITLE) != 0 {
            return false;
        }
        self.combined_actions |= 1 << (id - 501);
        self.combined_actions == 0x3ff && self.earn_title(TITLE)
    }

    pub(crate) fn earn_title(&mut self, index: u32) -> bool {
        let bit = 1 << index;
        if self.earned_titles & bit != 0 {
            return false;
        }
        self.earned_titles |= bit;
        self.last_title = index;
        true
    }

    /// Maps the most recently earned PAL3A title index to its showcase item ID
    /// (retail `PAL3Aunpacked.exe` `0x404e26`, table at `0x5721d4`).
    pub(crate) fn last_title_item_id(&self) -> u32 {
        Self::title_item_id(self.last_title)
    }

    pub(crate) const fn title_item_id(index: u32) -> u32 {
        const TITLE_ITEMS: [u32; 48] = [
            0, 6601, 6604, 6605, 6606, 6607, 6608, 6609, 6610, 6610, 6610, 6610, 6610, 6611, 6611,
            6611, 6611, 6611, 6612, 6618, 6619, 6620, 6623, 6624, 6625, 6626, 6627, 6617, 0, 6630,
            6631, 6632, 6633, 6634, 6635, 6636, 6637, 6638, 6602, 6603, 6613, 6614, 6615, 6616,
            6621, 6622, 6628, 6629,
        ];
        if (index as usize) < TITLE_ITEMS.len() {
            TITLE_ITEMS[index as usize]
        } else {
            0
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub struct CompletionSave {
    version: u32,
    pub(super) money: i32,
    pub(super) play_seconds: f64,
    pub(super) inventory: InventoryState,
    pub(super) handbook_records: Vec<u32>,
    pub(super) achievements: AchievementProgress,
    pub(super) q01_unlocked: bool,
}

impl CompletionSave {
    pub(super) fn new(
        money: i32,
        play_seconds: f64,
        inventory: InventoryState,
        handbook_records: Vec<u32>,
        achievements: AchievementProgress,
        q01_unlocked: bool,
    ) -> Self {
        Self {
            version: VERSION,
            money,
            play_seconds,
            inventory,
            handbook_records,
            achievements,
            q01_unlocked,
        }
    }

    fn path() -> PathBuf {
        crate::ydirs::save_dir()
            .join(GameType::PAL3A.app_name())
            .join("Save")
            .join(format!("{PAL3A_COMPLETION_SLOT}.completion.json"))
    }

    pub fn load() -> anyhow::Result<Option<Self>> {
        Self::read(&Self::path())
    }

    pub(super) fn read(path: &Path) -> anyhow::Result<Option<Self>> {
        let content = match crate::storage::read(path) {
            Ok(content) => content,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        let save: Self = serde_json::from_slice(&content)?;
        anyhow::ensure!(
            save.version == VERSION,
            "Unsupported PAL3A completion save version"
        );
        Ok(Some(save))
    }

    pub(crate) fn write(&self) -> anyhow::Result<()> {
        self.write_to(&Self::path())
    }

    pub(super) fn write_to(&self, path: &Path) -> anyhow::Result<()> {
        // The atomic payload is also the completion marker.
        PersistentState::write_save_file(path, &serde_json::to_vec(self)?)
    }
}

pub(super) fn carries_item(id: u32, category: u8) -> bool {
    if REMOVED_ITEMS.contains(&id) {
        return false;
    }
    if id == 8159 {
        // Retail retains the employee card but stalls on its stack. Advance normally.
        return true;
    }
    match category {
        6 => (6601..=6638).contains(&id),
        7..=11 => false,
        _ => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn last_title_item_id_tracks_latest_earned_pal3a_title() {
        let mut progress = AchievementProgress::default();
        assert_eq!(progress.last_title_item_id(), 0);
        assert!(progress.earn_title(25));
        assert_eq!(progress.last_title_item_id(), 6626);
        assert!(!progress.earn_title(25));
        assert!(progress.earn_title(47));
        assert_eq!(progress.last_title_item_id(), 6629);
        assert_eq!(AchievementProgress::title_item_id(0), 0);
        assert_eq!(AchievementProgress::title_item_id(28), 0);
        assert_eq!(AchievementProgress::title_item_id(99), 0);
    }

    #[test]
    fn completion_prompt_arms_after_600ms_and_only_writes_on_slot_confirmation() {
        let mut ask = EndingPrompt::Ask {
            text: String::new(),
            elapsed: 0.,
            armed: false,
        };
        assert!(!ask.advance(0.6));
        assert!(!ask.advance(0.001));
        assert!(ask.advance(0.));
        let no_write = || panic!("This choice must not write a save");
        assert!(matches!(
            ask.choose(false, no_write),
            EndingPrompt::ReturnToTitle
        ));
        let slot = ask.choose(true, no_write);
        assert!(matches!(slot, EndingPrompt::Save { failed: false }));
        let failed = slot.choose(true, || anyhow::bail!("disk is full"));
        assert!(matches!(failed, EndingPrompt::Save { failed: true }));
        assert!(matches!(
            failed.choose(true, || Ok(())),
            EndingPrompt::ReturnToTitle
        ));
        let exit = failed.choose(false, no_write);
        assert!(matches!(exit, EndingPrompt::ConfirmExit));
        assert!(matches!(
            exit.choose(false, no_write),
            EndingPrompt::Save { failed: false }
        ));
        assert!(matches!(
            exit.choose(true, no_write),
            EndingPrompt::ReturnToTitle
        ));
    }

    #[test]
    fn all_distinct_combined_actions_award_the_title_once() {
        let mut progress = AchievementProgress::default();
        assert!(!progress.record_combined_action(500));
        for id in 501..510 {
            assert!(!progress.record_combined_action(id));
            assert!(!progress.record_combined_action(id));
        }
        assert!(progress.record_combined_action(510));
        assert!(!progress.record_combined_action(510));
        assert_eq!(progress.last_title, 29);
        assert!(!progress.unlocks_q01());
        progress.earned_titles = ((1 << 48) - 1) & !((1 << 0) | (1 << 28));
        assert!(progress.unlocks_q01());
    }

    fn title_thresholds() -> StatusTitleThresholds {
        StatusTitleThresholds::parse(
            "SLKT_LV $99&\nDFW_MONEY $9999999&\nJHSR_TIME $100&\n\
             FLJK_FAVOR $90&\nZYFY_FAVOR $60&\nWQJK_FAVOR $20&\n\
             ZBZJ_LV $99&\nZBZJ_JQS $999&\nJCWG_PER $90&\nJCWG_ALL $500&\nBBXR $50&\nHFHY $100&\n\
             SCGM $150&\nMXGZ $100&\nJXXK $5000&\nQLDS $1&\nSMC $100&\nHHSZ $100&\nWYST $100&\nMSKK $200&\nFMNBS $300&\n\
             WLZS $1000&\nDFBB $200&\nXHJS $300&\nSHYW $200&\nXBSB $300&\nWMNZ $300&\n\
             PMSL_NGH $3000&\nPMSL_WH $3000&\nPMSL_WPX $3000&\nPMSL_XX $3000&\nPMSL_LYG $3000&\n\
             YMWD_NGH $300&\nYMWD_WH $300&\nYMWD_WPX $300&\nYMWD_XX $300&\nYMWD_LYG $300&",
        )
        .unwrap()
    }

    #[test]
    fn steal_titles_resume_and_award_once_at_independent_thresholds() {
        use StealOutcome::{Empty, Success};
        let thresholds = title_thresholds();
        let mut progress = AchievementProgress::default();
        for _ in 0..99 {
            assert_eq!(progress.record_steal(Success, thresholds), None);
        }
        for _ in 0..199 {
            assert_eq!(progress.record_steal(Empty, thresholds), None);
        }
        let mut progress: AchievementProgress =
            serde_json::from_slice(&serde_json::to_vec(&progress).unwrap()).unwrap();
        assert_eq!(progress.record_steal(Success, thresholds), Some(6606));
        assert_eq!(progress.record_steal(Success, thresholds), None);
        assert_eq!((progress.counters[4], progress.last_title), (100, 4));
        assert_eq!(progress.record_steal(Empty, thresholds), Some(6607));
        assert_eq!(progress.record_steal(Empty, thresholds), None);
        assert_eq!((progress.counters[5], progress.last_title), (200, 5));
    }

    #[test]
    fn nangong_huang_attack_title_awards_at_equality_and_marks_the_family() {
        use NormalAttackTitleSource::NangongHuang;
        let thresholds = title_thresholds();
        let mut progress = AchievementProgress::default();
        progress.counters[8] = 2998;
        progress.earned_titles = (1 << 9) | (1 << 13);
        assert_eq!(
            progress.record_normal_attack_title(NangongHuang, thresholds),
            None
        );
        let mut progress: AchievementProgress =
            serde_json::from_slice(&serde_json::to_vec(&progress).unwrap()).unwrap();
        assert_eq!(
            progress.record_normal_attack_title(NangongHuang, thresholds),
            Some(6610)
        );
        assert_eq!(progress.earned_titles, 0x3f00);
        assert_eq!(progress.last_title, 8);

        let mut restored: AchievementProgress =
            serde_json::from_slice(&serde_json::to_vec(&progress).unwrap()).unwrap();
        assert_eq!(
            restored.record_normal_attack_title(NangongHuang, thresholds),
            None
        );
        assert_eq!(restored.counters[8], 3000);
        restored.earned_titles &= !(1 << 8);
        assert_eq!(
            restored.record_normal_attack_title(NangongHuang, thresholds),
            None
        );
        assert_eq!(restored.counters[8], 3001);
    }

    #[test]
    fn wen_hui_attack_counter_is_independent_until_either_family_member_earns_the_title() {
        use NormalAttackTitleSource::{NangongHuang, WenHui};

        let thresholds = StatusTitleThresholds {
            wen_hui_attacks: 2,
            ..title_thresholds()
        };
        let mut progress = AchievementProgress::default();
        progress.counters[8] = 2999;
        assert_eq!(
            progress.record_normal_attack_title(WenHui, thresholds),
            None
        );
        assert_eq!(progress.counters[8..10], [2999, 1]);
        for (first, second, winner) in [(WenHui, NangongHuang, 9), (NangongHuang, WenHui, 8)] {
            let mut progress = progress.clone();
            assert_eq!(
                progress.record_normal_attack_title(first, thresholds),
                Some(6610)
            );
            let counters = progress.counters;
            assert_eq!(
                progress.record_normal_attack_title(second, thresholds),
                None
            );
            assert_eq!(progress.counters, counters);
            assert_eq!(progress.earned_titles, 0x1f00);
            assert_eq!(progress.last_title, winner);
        }
    }

    #[test]
    fn wang_pengxu_attack_title_uses_its_own_bit_and_freezes_the_family() {
        use NormalAttackTitleSource::{NangongHuang, WangPengxu, WenHui};

        let thresholds = StatusTitleThresholds {
            wang_pengxu_attacks: 2,
            ..title_thresholds()
        };
        let mut progress = AchievementProgress::default();
        progress.counters[8..10].copy_from_slice(&[2999, 2999]);
        assert_eq!(
            progress.record_normal_attack_title(WangPengxu, thresholds),
            None
        );
        assert_eq!(progress.counters[8..11], [2999, 2999, 1]);
        for (first, last_title) in [(NangongHuang, 8), (WenHui, 9), (WangPengxu, 10)] {
            let mut progress = progress.clone();
            assert_eq!(
                progress.record_normal_attack_title(first, thresholds),
                Some(6610)
            );
            let counters = progress.counters;
            for source in [NangongHuang, WenHui, WangPengxu] {
                assert_eq!(
                    progress.record_normal_attack_title(source, thresholds),
                    None
                );
            }
            assert_eq!(progress.counters, counters);
            assert_eq!(progress.earned_titles, 0x1f00);
            assert_eq!(progress.last_title, last_title);
        }

        progress.earned_titles = (1 << 8) | (1 << 9);
        assert_eq!(
            progress.record_normal_attack_title(WangPengxu, thresholds),
            Some(6610)
        );
        assert_eq!(progress.last_title, 10);
    }

    #[test]
    fn xing_xuan_uses_his_own_attack_counter_and_records_title_11() {
        use NormalAttackTitleSource::{NangongHuang, WangPengxu, WenHui, XingXuan};

        let thresholds = StatusTitleThresholds {
            xing_xuan_attacks: 2,
            ..title_thresholds()
        };
        let mut progress = AchievementProgress::default();
        progress.counters[8..11].fill(2999);
        assert_eq!(
            progress.record_normal_attack_title(XingXuan, thresholds),
            None
        );
        assert_eq!(progress.counters[8..12], [2999, 2999, 2999, 1]);
        let mut sibling_wins = progress.clone();
        assert_eq!(
            sibling_wins.record_normal_attack_title(WangPengxu, thresholds),
            Some(6610)
        );
        assert_eq!(
            sibling_wins.record_normal_attack_title(XingXuan, thresholds),
            None
        );
        assert_eq!(sibling_wins.counters[11], 1);

        assert_eq!(
            progress.record_normal_attack_title(XingXuan, thresholds),
            Some(6610)
        );
        for source in [NangongHuang, WenHui, WangPengxu, XingXuan] {
            assert_eq!(
                progress.record_normal_attack_title(source, thresholds),
                None
            );
        }
        assert_eq!(progress.counters[8..12], [2999, 2999, 2999, 2]);
        assert_eq!(progress.last_title, 11);
    }

    #[test]
    fn lei_yuange_competes_for_the_shared_reward_without_merging_counters() {
        use NormalAttackTitleSource::{LeiYuange, NangongHuang, WangPengxu, WenHui, XingXuan};

        let thresholds = StatusTitleThresholds {
            lei_yuange_attacks: 2,
            ..title_thresholds()
        };
        let sources = [NangongHuang, WenHui, WangPengxu, XingXuan, LeiYuange];
        let mut progress = AchievementProgress::default();
        progress.counters[8..12].fill(2999);
        assert_eq!(
            progress.record_normal_attack_title(LeiYuange, thresholds),
            None
        );
        assert_eq!(progress.counters[8..13], [2999, 2999, 2999, 2999, 1]);
        for (winner, first) in sources.into_iter().enumerate() {
            let mut progress = progress.clone();
            assert_eq!(
                progress.record_normal_attack_title(first, thresholds),
                Some(6610)
            );
            let counters = progress.counters;
            for source in sources {
                assert_eq!(
                    progress.record_normal_attack_title(source, thresholds),
                    None
                );
            }
            assert_eq!(progress.counters, counters);
            assert_eq!(progress.earned_titles, 0x1f00);
            assert_eq!(progress.last_title, 8 + winner as u32);
        }

        progress.earned_titles = 0x0f00;
        progress.counters[12] = 2;
        assert_eq!(
            progress.record_normal_attack_title(LeiYuange, thresholds),
            None
        );
        assert_eq!(progress.counters[12], 3);
    }

    #[test]
    fn nangong_huang_critical_title_awards_above_threshold_without_touching_normal_progress() {
        use AttackTitleEvent::NangongHuangCritical;

        let thresholds = title_thresholds();
        let mut progress = AchievementProgress::default();
        progress.counters[8] = 2999;
        progress.counters[13] = 300;
        progress.earned_titles = (1 << 8) | (1 << 14);

        assert_eq!(
            progress.record_attack_title(NangongHuangCritical, thresholds),
            Some(6611)
        );
        assert_eq!(progress.earned_titles, 0x3e100);
        assert_eq!(progress.last_title, 13);
        assert_eq!(
            progress.record_attack_title(NangongHuangCritical, thresholds),
            None
        );
        assert_eq!((progress.counters[8], progress.counters[13]), (2999, 301));
    }

    #[test]
    fn wen_hui_critical_title_shares_the_family_but_checks_its_own_counter_and_bit() {
        use AttackTitleEvent::{NangongHuangCritical, WenHuiCritical};

        let thresholds = StatusTitleThresholds {
            wen_hui_criticals: 2,
            ..title_thresholds()
        };
        let mut progress = AchievementProgress::default();
        progress.counters[13] = 299;
        assert_eq!(
            progress.record_attack_title(WenHuiCritical, thresholds),
            None
        );
        assert_eq!(progress.counters[13..15], [299, 1]);
        for (first, second, winner) in [
            (WenHuiCritical, NangongHuangCritical, 14),
            (NangongHuangCritical, WenHuiCritical, 13),
        ] {
            let mut progress = progress.clone();
            assert_eq!(progress.record_attack_title(first, thresholds), Some(6611));
            let counters = progress.counters;
            assert_eq!(progress.record_attack_title(second, thresholds), None);
            assert_eq!(progress.counters, counters);
            assert_eq!(progress.earned_titles, 0x3e000);
            assert_eq!(progress.last_title, winner);
        }

        progress.earned_titles = 1 << 13;
        progress.counters[14] = 2;
        assert_eq!(
            progress.record_attack_title(WenHuiCritical, thresholds),
            Some(6611)
        );
        assert_eq!(progress.counters[14], 3);
        assert_eq!(progress.last_title, 14);
    }

    #[test]
    fn lei_yuange_critical_title_competes_with_the_preceding_sources() {
        use AttackTitleEvent::{
            LeiYuangeCritical, NangongHuangCritical, WangPengxuCritical, WenHuiCritical,
            XingXuanCritical,
        };

        let thresholds = StatusTitleThresholds {
            lei_yuange_criticals: 2,
            ..title_thresholds()
        };
        let sources = [
            NangongHuangCritical,
            WenHuiCritical,
            WangPengxuCritical,
            XingXuanCritical,
            LeiYuangeCritical,
        ];
        let mut progress = AchievementProgress::default();
        progress.counters[13..17].fill(299);
        assert_eq!(
            progress.record_attack_title(LeiYuangeCritical, thresholds),
            None
        );
        assert_eq!(progress.counters[13..18], [299, 299, 299, 299, 1]);
        for (winner, first) in sources.into_iter().enumerate() {
            let mut progress = progress.clone();
            assert_eq!(progress.record_attack_title(first, thresholds), Some(6611));
            let counters = progress.counters;
            for source in sources {
                assert_eq!(progress.record_attack_title(source, thresholds), None);
            }
            assert_eq!(progress.counters, counters);
            assert_eq!(progress.earned_titles, 0x3e000);
            assert_eq!(progress.last_title, 13 + winner as u32);
        }
    }

    #[test]
    fn defeat_clears_the_victory_counter_even_after_title_is_earned() {
        let thresholds = title_thresholds();
        let mut progress = AchievementProgress::default();
        for _ in 0..199 {
            assert_eq!(progress.record_victory_streak(thresholds), None);
        }
        assert_eq!(progress.record_victory_streak(thresholds), Some(6612));
        progress.reset_victory_streak();
        assert_eq!(progress.record_victory_streak(thresholds), None);
        assert_eq!((progress.counters[18], progress.last_title), (0, 18));
    }

    #[test]
    fn role_7412_title_resumes_and_awards_once_at_300() {
        let thresholds = title_thresholds();
        let mut progress = AchievementProgress::default();
        for _ in 0..299 {
            assert_eq!(progress.record_role_7412_zero_hp(thresholds), None);
        }
        let mut progress: AchievementProgress =
            serde_json::from_slice(&serde_json::to_vec(&progress).unwrap()).unwrap();
        assert_eq!(progress.record_role_7412_zero_hp(thresholds), Some(6618));
        assert_eq!(progress.record_role_7412_zero_hp(thresholds), None);
        assert_eq!((progress.counters[19], progress.last_title), (300, 19));
    }

    #[test]
    fn wheel_title_counters_resume_and_freeze_at_their_independent_thresholds() {
        let thresholds = title_thresholds();
        let mut progress = AchievementProgress::default();
        use WheelTitleEvent::{Petal, Transform};
        for _ in 0..49 {
            assert_eq!(progress.record_wheel_event(Transform, thresholds), None);
        }
        for _ in 0..99 {
            assert_eq!(progress.record_wheel_event(Petal, thresholds), None);
        }
        let mut restored: AchievementProgress =
            serde_json::from_slice(&serde_json::to_vec(&progress).unwrap()).unwrap();
        assert_eq!(restored.record_wheel_event(Petal, thresholds), Some(6625));
        assert_eq!(restored.last_title, 24);
        assert_eq!(
            restored.record_wheel_event(Transform, thresholds),
            Some(6624)
        );
        assert_eq!(restored.last_title, 23);
        assert_eq!(restored.record_wheel_event(Petal, thresholds), None);
        assert_eq!(restored.record_wheel_event(Transform, thresholds), None);
        assert_eq!(&restored.counters[23..25], &[50, 100]);
        assert_eq!(restored.last_title, 23);
    }

    #[test]
    fn composite_titles_require_all_prerequisites_and_preserve_award_order() {
        let mut progress = AchievementProgress::default();
        for title in [2, 40, 44, 26, 46, 22, 23, 24] {
            progress.earn_title(title);
        }
        assert_eq!(progress.earn_prerequisite_titles().next(), None);

        for title in [3, 45, 1, 27] {
            progress.earn_title(title);
        }
        assert_eq!(
            progress.earn_prerequisite_titles().collect::<Vec<_>>(),
            [6631, 6635, 6637, 6638]
        );
        assert_eq!(progress.last_title, 37);
        assert_eq!(progress.earn_prerequisite_titles().next(), None);
    }
}
