use crate::openpal3::{
    loaders::stats::StatsData,
    states::{inventory::InventoryState, magic::MagicState},
};
use fileformats::pal3::gdb::{ItemDefinition, MagicDefinition};

use super::{battle::BattleState, magic::SpellTargets, timeline::ACTOR_SLOTS};

pub(super) const PANEL: [f32; 4] = [2., 278., 251., 484.];
/// Native PAL3A `0x50cf69..0x50cfaa` (`0x5ec078..0x5ec07c`): `249x226` at `(2, 258)`.
pub(super) const PANEL_PAL3A: [f32; 4] = [2., 258., 251., 484.];
pub(super) const LIST: [f32; 4] = [39., 78., 241., 175.];
/// Native PAL3A `0x5ec080..0x5ec08c`: `214x119` at `(39, 78)`.
pub(super) const LIST_PAL3A: [f32; 4] = [39., 78., 253., 197.];
pub(super) const TABS: [&str; 6] = ["water", "fire", "thunder", "wind", "earth", "double"];
// Native CBSkillList (0x517bd3..0x517beb, 0x51aeea..0x51af66): 256x256 panel, single 6-row list.
pub(super) const SKILL_PANEL: [f32; 4] = [5., 237., 261., 493.];
pub(super) const SKILL_LIST: [f32; 4] = [39., 110., 241., 226.];
/// Native PAL3A `0x511c96..0x511cd3` (`0x5ec0c4..0x5ec0d0`): `208x136` at `(39, 92)`.
pub(super) const SKILL_LIST_PAL3A: [f32; 4] = [39., 92., 247., 228.];
// Native CBItemList (0x517af3, 0x519c50..0x51a250): 249x206 panel, 3 tabs, 5-row scrollable list.
pub(super) const ITEM_PANEL: [f32; 4] = [6., 278., 255., 484.];
/// Native PAL3A `0x50ce96..0x50ced7` (`0x5ec038..0x5ec03c`): `249x226` at `(6, 258)`.
pub(super) const ITEM_PANEL_PAL3A: [f32; 4] = [6., 258., 255., 484.];
pub(super) const ITEM_LIST: [f32; 4] = [39., 78., 241., 175.];
/// Native PAL3A `0x5ec040..0x5ec04c`: `202x118` at `(39, 78)`.
pub(super) const ITEM_LIST_PAL3A: [f32; 4] = [39., 78., 241., 196.];

pub(super) fn panel_for_game(game: crate::GameType) -> [f32; 4] {
    if game == crate::GameType::PAL3A {
        PANEL_PAL3A
    } else {
        PANEL
    }
}

pub(super) fn list_for_game(game: crate::GameType) -> [f32; 4] {
    if game == crate::GameType::PAL3A {
        LIST_PAL3A
    } else {
        LIST
    }
}

pub(super) fn skill_list_for_game(game: crate::GameType) -> [f32; 4] {
    if game == crate::GameType::PAL3A {
        SKILL_LIST_PAL3A
    } else {
        SKILL_LIST
    }
}

pub(super) fn item_panel_for_game(game: crate::GameType) -> [f32; 4] {
    if game == crate::GameType::PAL3A {
        ITEM_PANEL_PAL3A
    } else {
        ITEM_PANEL
    }
}

pub(super) fn item_list_for_game(game: crate::GameType) -> [f32; 4] {
    if game == crate::GameType::PAL3A {
        ITEM_LIST_PAL3A
    } else {
        ITEM_LIST
    }
}
pub(super) const ITEM_TABS: [&str; 3] = ["recover", "attack", "treasure"];
pub(super) const ITEM_TAB_RECTS: [[f32; 4]; 3] = [
    [40., 27., 72., 59.],
    [72., 27., 104., 59.],
    [104., 27., 136., 59.],
];

#[derive(Default)]
pub(super) struct SpellKeys {
    physical: [bool; 3],
    logical: [bool; 3],
}

impl SpellKeys {
    pub fn update(&mut self, down: [bool; 3]) -> [bool; 3] {
        // Native 4055fe treats held/released, but not newly pressed, physical keys as down.
        let edges = std::array::from_fn(|i| self.physical[i] && !self.logical[i]);
        self.logical = self.physical;
        self.physical = down;
        edges
    }
}

#[derive(Default)]
pub(super) struct SpellMouse {
    physical: bool,
    record: [u32; 4],
}

#[derive(Clone, Copy, Default)]
pub(super) struct SpellMouseInput {
    pub clicked: bool,
    pub first_clicked: bool,
    pub held: bool,
}

impl SpellMouse {
    pub fn target_clicked(&self) -> bool {
        self.record[3] == 1 && matches!(self.record[0] & 15, 1 | 2)
    }

    pub fn update(&mut self, down: bool, now: u32) -> SpellMouseInput {
        let held = self.physical;
        self.physical = down;
        let [flag, idle_since, previous_flag, count] = &mut self.record;
        if !held {
            *count = 0;
            if *idle_since == 0 {
                // 402a90 retains the flag on the first idle frame after release.
                *idle_since = now;
            } else {
                *flag = 0;
                if now.wrapping_sub(*idle_since) > 100 {
                    *previous_flag = 0;
                }
            }
        } else {
            if *idle_since != 0 {
                *flag = if *previous_flag == 0 { 1 } else { 2 };
                *previous_flag = *flag;
                *count = 0;
            }
            *idle_since = 0;
            *count = count.wrapping_add(1);
        }
        SpellMouseInput {
            clicked: *count == 1,
            first_clicked: *count == 1 && *flag == 1,
            held: *flag == 1,
        }
    }
}

/// Native 43e8a0 adds padding8 to the authored list inset [2,-4].
pub(super) fn row_text_positions(row: usize) -> [[f32; 2]; 3] {
    [0., 96., 133.].map(|column| [LIST[0] + 10. + column, LIST[1] + 4. + row as f32 * 19.])
}

pub(super) fn visible_rows(list: [f32; 4]) -> usize {
    (((list[3] - list[1]).max(19.) as usize) / 19).max(1)
}

pub(super) fn selection_rect_for_list(list: [f32; 4], row: usize) -> [f32; 4] {
    let width = list[2] - list[0];
    let height = list[3] - list[1];
    let top = 4. + row as f32 * 19.;
    [6.5, top, width - 17.5, (top + 17.).min(height)]
}

#[cfg_attr(not(test), allow(dead_code))]
pub(super) fn selection_rect(row: usize) -> [f32; 4] {
    selection_rect_for_list(LIST, row)
}

/// Native 0x51aeea..0x51af66: col 0 width 150 (name), col 1 width 43 (Qi cost), row height 19.
pub(super) fn skill_row_text_positions_for_game(
    game: crate::GameType,
    row: usize,
) -> [[f32; 2]; 2] {
    let list = skill_list_for_game(game);
    [0., 150.].map(|column| [list[0] + 10. + column, list[1] + 4. + row as f32 * 19.])
}

/// Native PAL3 `0x51ae69..0x51ae9d` (`[39, 219, 241, 259]`) vs PAL3A `0x50afc3..0x50afe2`,
/// `0x511c14..0x511c24` (`[39, 225, 247, 264]`).
pub(super) fn skill_description_glyphs_for_game(
    game: crate::GameType,
    text: &str,
) -> Vec<super::ending_rewards::Glyph> {
    let (y_shift, right) = if game == crate::GameType::PAL3A {
        (6, 247)
    } else {
        (0, 241)
    };
    let mut glyphs = Vec::new();
    let mut chars = text.chars();
    let (mut x, mut y) = (47, 243 + y_shift);
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            match chars.next() {
                Some('n') => {
                    x = 47;
                    y += 16;
                }
                Some('t') => x = 47 + ((x - 47) / 8 + 8) / 8 * 64,
                _ => {}
            }
            continue;
        }
        let advance = if ch.is_ascii() { 8 } else { 16 };
        if x + advance > right {
            x = 47;
            y += 16;
        }
        if y > 252 + y_shift {
            break;
        }
        glyphs.push(super::ending_rewards::Glyph {
            ch,
            position: [x as f32, y as f32],
        });
        x += advance;
    }
    glyphs
}

/// Native 0x519ea0..0x519f60: col 0 width 150 (name), col 1 width 43 (count), row height 19.
pub(super) fn item_row_text_positions(row: usize) -> [[f32; 2]; 2] {
    [0., 150.].map(|column| {
        [
            ITEM_LIST[0] + 10. + column,
            ITEM_LIST[1] + 4. + row as f32 * 19.,
        ]
    })
}

/// Native PAL3 `0x519d30..0x519d70` (`[37, 170, 237, 210]`) vs PAL3A `0x5ec068..0x5ec074` (`[37, 196, 237, 236]`).
pub(super) fn item_description_glyphs_for_game(
    game: crate::GameType,
    text: &str,
) -> Vec<super::ending_rewards::Glyph> {
    let y_shift = if game == crate::GameType::PAL3A {
        26
    } else {
        0
    };
    let mut glyphs = Vec::new();
    let mut chars = text.chars();
    let (mut x, mut y) = (45, 194 + y_shift);
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            match chars.next() {
                Some('n') => {
                    x = 45;
                    y += 16;
                }
                Some('t') => x = 45 + ((x - 45) / 8 + 8) / 8 * 64,
                _ => {}
            }
            continue;
        }
        let advance = if ch.is_ascii() { 8 } else { 16 };
        if x + advance > 237 {
            x = 45;
            y += 16;
        }
        if y > 202 + y_shift {
            break;
        }
        glyphs.push(super::ending_rewards::Glyph {
            ch,
            position: [x as f32, y as f32],
        });
        x += advance;
    }
    glyphs
}

#[derive(Clone)]
pub(super) struct ItemRow {
    pub definition: ItemDefinition,
    pub count: i32,
    pub enabled: bool,
}

impl ItemRow {
    pub fn columns(&self) -> [String; 2] {
        [self.definition.name.clone(), self.count.to_string()]
    }

    pub fn description(&self) -> &str {
        self.definition
            .description
            .split_once('$')
            .map_or(self.definition.description.as_str(), |(_, text)| text)
    }
}

/// Native `PlayerMgr::ItemFilter` (`0x40d010`) cases 14 (`recover`), 2 (`attack`), 15 (`treasure`).
pub(super) fn item_matches_tab(tab: usize, def: &ItemDefinition) -> bool {
    match tab {
        // Case 14 (0x40d2be): category == 1 and revive or positive/full HP/Qi/MP recovery.
        0 => {
            def.category == 1
                && (def.conditions[24] == 2
                    || def.modes[0] == 2
                    || def.amounts[0] > 0
                    || def.modes[1] == 2
                    || def.amounts[1] > 0
                    || def.modes[2] == 2
                    || def.amounts[2] > 0)
        }
        // Case 2 (0x40d075): category == 2 (offensive/throwable items).
        1 => def.category == 2,
        // Case 15 (0x40d332): category == 1 and any condition in 0..26 except 23/24 is 1 or 2.
        2 => {
            def.category == 1
                && (0..26).any(|index| {
                    index != 23 && index != 24 && matches!(def.conditions[index], 1 | 2)
                })
        }
        _ => false,
    }
}

/// Native `FillItemList` (`0x4f95f0..0x4f9782`) + `0x4f7050` spirit-bead charge gate.
#[cfg(test)]
pub(super) fn item_rows(data: &StatsData, inventory: &InventoryState, tab: usize) -> Vec<ItemRow> {
    item_rows_with_charges(data, inventory, tab, [0; 7])
}

pub(super) fn item_rows_with_charges(
    data: &StatsData,
    inventory: &InventoryState,
    tab: usize,
    spirit_bead_charges: [u8; 7],
) -> Vec<ItemRow> {
    let mut rows: Vec<ItemRow> = inventory
        .stacks()
        .iter()
        .filter(|stack| stack.count > 0)
        .filter_map(|stack| {
            let def = data.item(stack.id)?;
            item_matches_tab(tab, def).then(|| ItemRow {
                // Native 0x4f7050/0x4f70a0 enables Five Spirit Beads / Poison Pearl (6119..=6125)
                // only while their per-bead charge counter (`0xbfdb71..=0xbfdb77`) is > 0.
                enabled: !super::battle::is_spirit_bead(def.id)
                    || spirit_bead_charges[(def.id - 6119) as usize] > 0,
                definition: def.clone(),
                count: stack.count,
            })
        })
        .collect();
    rows.sort_by_key(|row| row.definition.id);
    rows
}

/// Native PAL3 `442890/541210` (`[40, 170]`) vs PAL3A `0x5ec0ac..0x5ec0b8` (`[40, 196]`).
#[cfg_attr(not(test), allow(dead_code))]
pub(super) fn description_glyphs(text: &str) -> Vec<super::ending_rewards::Glyph> {
    description_glyphs_for_game(crate::GameType::PAL3, text)
}

pub(super) fn description_glyphs_for_game(
    game: crate::GameType,
    text: &str,
) -> Vec<super::ending_rewards::Glyph> {
    let y_shift = if game == crate::GameType::PAL3A {
        26
    } else {
        0
    };
    let mut glyphs = Vec::new();
    let mut chars = text.chars();
    let (mut x, mut y) = (48, 194 + y_shift);
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            match chars.next() {
                Some('n') => {
                    x = 48;
                    y += 16;
                }
                Some('t') => x = 48 + ((x - 48) / 8 + 8) / 8 * 64,
                _ => {}
            }
            continue;
        }
        let advance = if ch.is_ascii() { 8 } else { 16 };
        if x + advance > 241 {
            x = 48;
            y += 16;
        }
        if y > 198 + y_shift {
            break;
        }
        glyphs.push(super::ending_rewards::Glyph {
            ch,
            position: [x as f32, y as f32],
        });
        x += advance;
    }
    glyphs
}

pub(super) struct SpellRow<'a> {
    pub definition: &'a MagicDefinition,
    pub rank: u16,
    pub uses: u8,
}

impl SpellRow<'_> {
    pub fn columns(&self) -> [String; 3] {
        [
            self.definition.name.clone(),
            format!("{:2}", self.definition.mp_cost),
            format!("{}/{:02}", self.rank, self.uses),
        ]
    }

    pub fn description(&self) -> &str {
        self.definition
            .description
            .split_once('$')
            .map_or("", |(_, text)| text)
    }
}

pub(super) fn catalog(data: &StatsData, source: usize) -> [Vec<&MagicDefinition>; 6] {
    let mut groups: [Vec<_>; 6] = Default::default();
    if source >= 5 {
        return groups;
    }
    for spell in data.magics() {
        if !matches!(spell.kind, 1..=3) || !spell.usable_by[source] {
            continue;
        }
        let count = spell.elements.iter().filter(|&&element| element).count();
        let group = if count > 1 {
            5
        } else if let Some(group) = [0, 1, 3, 2, 4]
            .iter()
            .position(|&element| spell.elements[element])
        {
            group
        } else {
            continue;
        };
        if groups[group].len() < 8 {
            groups[group].push(spell);
        }
    }
    groups
}

pub(super) fn rows<'a>(
    data: &'a StatsData,
    magic: &'a MagicState,
    source: usize,
) -> [Vec<SpellRow<'a>>; 6] {
    catalog(data, source).map(|group| {
        group
            .into_iter()
            .filter_map(|definition| {
                let progress = magic.progress(source as i32, definition.id)?;
                Some(SpellRow {
                    definition,
                    rank: u16::from(progress.level) + 1,
                    uses: progress.uses,
                })
            })
            .collect()
    })
}

pub(super) fn spell_can_revive(def: &MagicDefinition) -> bool {
    matches!(def.kind, 1 | 3) && def.conditions[24] == 2
}

pub(super) struct SkillRow<'a> {
    pub definition: &'a MagicDefinition,
    pub qi_cost: i32,
    pub enabled: bool,
}

impl SkillRow<'_> {
    pub fn columns(&self) -> [String; 2] {
        [self.definition.name.clone(), format!("{}", self.qi_cost)]
    }

    pub fn description(&self) -> &str {
        self.definition
            .description
            .split_once('$')
            .map_or("", |(_, text)| text)
    }
}

/// Native PAL3A `0x4ea2cc` / `0x4e8515`: Wang Pengxu's `4308` (`0x10d4`, 朱仙变)
/// displays and requires the actor's full `maximum.qi` instead of `def.qi_cost`.
pub(super) fn skill_required_qi(
    actor: &super::battle::PhysicalActor,
    def: &MagicDefinition,
) -> i32 {
    if def.id == 0x10d4 {
        actor.vitals.maximum.qi
    } else {
        def.qi_cost
    }
}

/// Native `0x4f7480` (Qi cost) + `0x4f7200` (`CheckSkillExtraCost` prerequisite gate)
/// used by `CBSkillList::FillList` (`0x4f91b0..0x4f92ee`) and `IsCommandValid` (`0x4f7670`),
/// plus native PAL3A `0x4ea3c3` (disables `4308` while slot 2 is transformed).
pub(super) fn skill_row_enabled(
    battle: &BattleState,
    source: usize,
    def: &MagicDefinition,
    inventory: Option<&InventoryState>,
) -> bool {
    let Some(actor) = battle.actor(source) else {
        return false;
    };
    if !actor.vitals.enabled || actor.vitals.current.qi < skill_required_qi(actor, def) {
        return false;
    }
    if source == 2 && def.id == 0x10d4 && actor.transformed {
        return false;
    }
    match def.prerequisite {
        -1 | 11..=15 => true,
        0 => actor.vitals.current.hp >= def.prerequisite_value,
        1 => actor.vitals.current.qi >= def.prerequisite_value,
        2 => actor.vitals.current.mp >= def.prerequisite_value,
        3 => battle.effective_attack_for_slot(source) >= def.prerequisite_value,
        4 => battle.effective_defense_for_slot(source) >= def.prerequisite_value,
        5 => actor.favor >= def.prerequisite_value,
        6 => actor.experience >= def.prerequisite_value,
        7 => actor.effective_speed() >= def.prerequisite_value,
        8 => actor.effective_luck() >= def.prerequisite_value,
        9 => actor.level >= def.prerequisite_value,
        10 => {
            let money = battle.money();
            if money < def.prerequisite_value {
                return false;
            }
            let is_pal3a = battle.game() == crate::GameType::PAL3A;
            match def.id {
                0x10d1 if !is_pal3a => money >= 1000,
                0x106e if is_pal3a => money >= 3000,
                0x1006 if !is_pal3a => {
                    let alive_party = (0..5)
                        .filter(|&slot| {
                            battle.actor(slot).is_some_and(|ally| {
                                ally.vitals.enabled
                                    && !ally.vitals.removed
                                    && ally.vitals.current.hp > 0
                            })
                        })
                        .count() as i32;
                    let party_leader_level = battle.actor(0).map_or(actor.level, |a| a.level);
                    money >= (party_leader_level + 20) * alive_party * 2
                }
                0x100a if is_pal3a => {
                    let alive_party = (0..5)
                        .filter(|&slot| {
                            battle.actor(slot).is_some_and(|ally| {
                                ally.vitals.enabled
                                    && !ally.vitals.removed
                                    && ally.vitals.current.hp > 0
                            })
                        })
                        .count() as i32;
                    let party_leader_level = battle.actor(0).map_or(actor.level, |a| a.level);
                    money >= (party_leader_level + 20) * alive_party * 2
                }
                _ => true,
            }
        }
        16 => inventory.is_some_and(|inv| {
            inv.stacks()
                .iter()
                .any(|stack| stack.id == 0x17e1 && stack.count > 0)
        }),
        _ => false,
    }
}

/// Native PAL3 `0x4f91b0..0x4f9340` (`FillSkillList`, 6 slots) and PAL3A `0x4ea261..0x4ea429`
/// (up to 9 owned `kind == 0` skills per party role).
pub(super) fn skill_rows<'a>(
    data: &'a StatsData,
    magic: &'a MagicState,
    battle: &BattleState,
    source: usize,
    inventory: Option<&InventoryState>,
) -> Vec<SkillRow<'a>> {
    if source >= 5 {
        return Vec::new();
    }
    let max_skills = if data.game() == crate::GameType::PAL3A {
        9
    } else {
        6
    };
    data.magics()
        .filter(|definition| {
            definition.kind == 0
                && definition.usable_by[source]
                && magic.progress(source as i32, definition.id).is_some()
        })
        .take(max_skills)
        .map(|definition| SkillRow {
            qi_cost: battle.actor(source).map_or(definition.qi_cost, |actor| {
                skill_required_qi(actor, definition)
            }),
            enabled: skill_row_enabled(battle, source, definition, inventory),
            definition,
        })
        .collect()
}

pub(super) fn eligible(battle: &BattleState) -> [bool; ACTOR_SLOTS] {
    std::array::from_fn(|slot| {
        slot >= 5
            && battle.actor(slot).is_some_and(|actor| {
                actor.vitals.enabled && !actor.vitals.removed && !actor.vitals.invulnerable
            })
    })
}

#[cfg(test)]
pub(super) fn eligible_for_mode(battle: &BattleState, target_mode: u8) -> [bool; ACTOR_SLOTS] {
    eligible_for_mode_with_revive(battle, target_mode, false)
}

/// Native PAL3 `0x4eed16..0x4eed34` (`CCBRoleState::CanBeSelect`): skill `4401` (`0x1131`)
/// is the only action allowed to select a Hermit (`invulnerable`, condition 23) actor in PAL3.
pub(super) fn allows_invulnerable_target(battle: &BattleState, action_id: u32) -> bool {
    battle.game() != crate::GameType::PAL3A && action_id == 4401
}

/// Native `0x4fd61a..0x4fd653`: when `CanRevive` (`0x4f6cd0`, `conditions[24] == 2`)
/// holds, dead enabled party slots (`0..5`) remain selectable alongside living allies.
/// Native PAL3A `0x4f6cd1..0x4f6cf9`: transformed `slot 0` (Wolf) and `slot 2` (Peach-Beast)
/// are excluded from ally target selection (`target_mode == 1 | 2`).
pub(super) fn eligible_for_mode_with_revive(
    battle: &BattleState,
    target_mode: u8,
    can_revive: bool,
) -> [bool; ACTOR_SLOTS] {
    eligible_for_mode_with_options(battle, target_mode, can_revive, false)
}

pub(super) fn eligible_for_mode_with_options(
    battle: &BattleState,
    target_mode: u8,
    can_revive: bool,
    allow_invulnerable: bool,
) -> [bool; ACTOR_SLOTS] {
    match target_mode {
        1 | 2 => std::array::from_fn(|slot| {
            slot < 5
                && battle.actor(slot).is_some_and(|actor| {
                    !(battle.game() == crate::GameType::PAL3A
                        && matches!(slot, 0 | 2)
                        && actor.transformed)
                        && !actor.vitals.removed
                        && (allow_invulnerable || !actor.vitals.invulnerable)
                        && (can_revive || (actor.vitals.enabled && actor.vitals.current.hp > 0))
                })
        }),
        3 | 4 => std::array::from_fn(|slot| {
            slot >= 5
                && battle.actor(slot).is_some_and(|actor| {
                    actor.vitals.enabled
                        && !actor.vitals.removed
                        && (allow_invulnerable || !actor.vitals.invulnerable)
                })
        }),
        _ => [false; ACTOR_SLOTS],
    }
}

#[cfg(test)]
pub(super) fn targets(
    battle: &BattleState,
    target_mode: u8,
    anchor: usize,
) -> Option<SpellTargets> {
    targets_with_revive(battle, target_mode, anchor, false)
}

pub(super) fn targets_with_revive(
    battle: &BattleState,
    target_mode: u8,
    anchor: usize,
    can_revive: bool,
) -> Option<SpellTargets> {
    targets_with_options(battle, target_mode, anchor, can_revive, false)
}

pub(super) fn targets_with_options(
    battle: &BattleState,
    target_mode: u8,
    anchor: usize,
    can_revive: bool,
    allow_invulnerable: bool,
) -> Option<SpellTargets> {
    let mask = eligible_for_mode_with_options(battle, target_mode, can_revive, allow_invulnerable);
    match target_mode {
        1 if mask.get(anchor).copied().unwrap_or(false) => Some(SpellTargets::Single(anchor)),
        2 if anchor < 5 && battle.actor(anchor).is_some() && mask.contains(&true) => {
            Some(SpellTargets::Group(mask))
        }
        3 if mask.get(anchor).copied().unwrap_or(false) => Some(SpellTargets::Single(anchor)),
        // Native 503ae0 builds the group independently of its default anchor.
        4 if anchor >= 5 && battle.actor(anchor).is_some() && mask.contains(&true) => {
            Some(SpellTargets::Group(mask))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::openpal3::{
        combat::{battle::PhysicalActor, target_selection::opponent_default, timeline::Opening},
        states::stats::{Attributes, Resources},
    };

    #[test]
    fn physical_spell_key_edges_are_delayed_once_and_do_not_repeat() {
        let mut keys = SpellKeys::default();
        for (down, edge) in [
            (false, false),
            (true, false),
            (true, true),
            (true, false),
            (false, false),
            (false, false),
            (true, false),
            (false, true),
            (false, false),
        ] {
            assert_eq!(keys.update([down, false, false]), [edge, false, false]);
        }
    }

    #[test]
    fn spell_mouse_filters_rapid_row_clicks_but_not_arrow_edges_and_retains_release_flag() {
        for gap in [100, 101] {
            let mut mouse = SpellMouse::default();
            mouse.update(false, 1);
            mouse.update(true, 2);
            let first = mouse.update(false, 3);
            assert!(first.clicked && first.first_clicked && first.held);
            let released = mouse.update(false, 4);
            assert!(!released.clicked && released.held);
            let pressed = mouse.update(true, 4 + gap);
            assert!(!pressed.clicked && !pressed.held);
            let second = mouse.update(false, 5 + gap);
            assert!(second.clicked);
            assert_eq!(second.first_clicked, gap > 100);
            assert_eq!(second.held, gap > 100);
        }
    }

    #[test]
    #[ignore = "requires PAL3_SPELL_PHYSICAL_MOUSE_ORACLE from local original executable"]
    fn original_physical_mouse_records_match_click_classification_and_trailing_hold() {
        let native: serde_json::Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_SPELL_PHYSICAL_MOUSE_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        for case in ["cases", "tabs", "clocks"]
            .into_iter()
            .flat_map(|group| native[group].as_array().unwrap())
        {
            let mut mouse = SpellMouse::default();
            for step in case["steps"].as_array().unwrap() {
                let input =
                    mouse.update(step["down"] == true, step["now"].as_u64().unwrap() as u32);
                let expected: [u32; 4] =
                    std::array::from_fn(|i| step["logical"][i].as_u64().unwrap() as u32);
                assert_eq!(mouse.record, expected, "{step}");
                assert_eq!(input.clicked, expected[3] == 1);
                assert_eq!(input.first_clicked, expected[3] == 1 && expected[0] == 1);
                assert_eq!(input.held, expected[0] == 1);
                assert_eq!(
                    mouse.target_clicked(),
                    expected[3] == 1 && matches!(expected[0] & 15, 1 | 2)
                );
            }
        }
    }

    #[test]
    #[ignore = "requires PAL3_SPELL_PHYSICAL_KEYS_ORACLE from local original executable"]
    fn original_physical_spell_key_transitions_match_delayed_logical_edges() {
        let native: serde_json::Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_SPELL_PHYSICAL_KEYS_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        for sequence in native["sequences"].as_array().unwrap() {
            let mut keys = SpellKeys::default();
            for step in sequence["steps"].as_array().unwrap() {
                let down = [0xc8, 0xd0, 0x1c].map(|scan| {
                    step["pressed"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|key| *key == scan)
                });
                let expected =
                    ["up", "down", "confirm"].map(|key| step["keys"][key]["record"][3] == 1);
                assert_eq!(keys.update(down), expected, "{step}");
            }
        }
    }

    #[test]
    fn description_uses_native_halfwidth_tabs_and_clips_wrapped_lines() {
        let glyphs: Vec<_> = description_glyphs("a\\tb水\\nnot visible")
            .into_iter()
            .map(|glyph| (glyph.ch, glyph.position))
            .collect();
        assert_eq!(
            glyphs,
            [
                ('a', [48., 194.]),
                ('b', [112., 194.]),
                ('水', [120., 194.]),
            ]
        );
        assert_eq!(description_glyphs(&"A".repeat(25)).len(), 24);
        assert_eq!(description_glyphs(&"水".repeat(13)).len(), 12);
    }

    #[test]
    #[ignore = "requires PAL3_SPELL_TEXT_ORACLE from local original executable"]
    fn original_spell_row_positions_and_description_glyphs_match() {
        let native: serde_json::Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_SPELL_TEXT_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        for case in native["lists"].as_array().unwrap() {
            let count = case["count"].as_u64().unwrap() as usize;
            let scroll = case["scroll"].as_u64().unwrap() as usize;
            let expected_rows = count.saturating_sub(scroll).min(5);
            assert_eq!(case["text"].as_array().unwrap().len(), expected_rows * 3);
            for call in case["text"].as_array().unwrap() {
                let text = call["text"].as_str().unwrap();
                let column = text.as_bytes()[1] as usize - b'0' as usize;
                let row = text.as_bytes()[3] as usize - b'0' as usize;
                let position = row_text_positions(row - scroll)[column];
                assert_eq!(
                    position,
                    [
                        call["position"][0].as_f64().unwrap() as f32 - PANEL[0],
                        call["position"][1].as_f64().unwrap() as f32 - PANEL[1],
                    ],
                    "{case}",
                );
                assert_eq!(call["size"], 16);
            }
        }
        for case in native["descriptions"].as_array().unwrap() {
            let actual: Vec<_> = description_glyphs(case["text"].as_str().unwrap())
                .into_iter()
                .map(|glyph| (glyph.ch.to_string(), glyph.position))
                .collect();
            let expected: Vec<_> = case["glyphs"]
                .as_array()
                .unwrap()
                .iter()
                .map(|glyph| {
                    assert_eq!(glyph["font"], 1);
                    (
                        glyph["text"].as_str().unwrap().to_owned(),
                        [
                            glyph["baseline"][0].as_f64().unwrap() as f32 - PANEL[0],
                            glyph["baseline"][1].as_f64().unwrap() as f32 - PANEL[1],
                        ],
                    )
                })
                .collect();
            assert_eq!(actual, expected, "{case}");
        }
    }

    #[test]
    #[ignore = "requires PAL3_SPELL_SELECTION_ORACLE from local original executable"]
    fn original_spell_defaults_and_filtered_target_masks_match() {
        let native: serde_json::Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_SPELL_SELECTION_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        for case in native["targets"].as_array().unwrap() {
            let actors = std::array::from_fn(|slot| {
                let input = &case["actors"][slot];
                if input.is_null() {
                    return None;
                }
                let mut actor = PhysicalActor::new(
                    1,
                    Attributes {
                        hp: input["maximum"].as_i64().unwrap() as i32,
                        speed: input["speed"].as_i64().unwrap() as i32,
                        ..Default::default()
                    },
                    Resources {
                        hp: input["hp"].as_i64().unwrap() as i32,
                        qi: 0,
                        mp: 0,
                    },
                );
                actor.vitals.enabled = input["enabled"].as_bool().unwrap();
                actor.vitals.removed = input["removed"].as_bool().unwrap();
                actor.vitals.invulnerable = input["invulnerable"].as_bool().unwrap();
                Some(actor)
            });
            let mut battle = BattleState::new(actors, Opening::Normal, 1, 0);
            for slot in 0..ACTOR_SLOTS {
                let input = &case["actors"][slot];
                if input.is_null() {
                    continue;
                }
                battle.timeline_mut().set_progress(
                    slot,
                    input["ready"].as_i64().unwrap() as i32,
                    input["action"].as_i64().unwrap() as i32,
                    input["preparing"].as_bool().unwrap(),
                );
            }
            let single = case["mode"] == 17;
            let eligible = eligible(&battle);
            assert_eq!(serde_json::json!(eligible), case["eligible"], "{case}");
            let selected = opponent_default(
                &battle,
                if single {
                    eligible
                } else {
                    [true; ACTOR_SLOTS]
                },
                single,
            );
            assert_eq!(serde_json::json!(selected), case["effective"], "{case}");
            let mask = match selected
                .and_then(|anchor| targets(&battle, if single { 3 } else { 4 }, anchor))
            {
                Some(SpellTargets::Single(target)) => std::array::from_fn(|slot| slot == target),
                Some(SpellTargets::Group(mask)) => mask,
                None => [false; ACTOR_SLOTS],
            };
            assert_eq!(serde_json::json!(mask), case["mask"], "{case}");
            for flag in ["label", "model"] {
                assert_eq!(serde_json::json!(mask), case["flags"][0][flag], "{case}");
                assert_eq!(
                    serde_json::json!(([false; ACTOR_SLOTS])),
                    case["flags"][1][flag],
                    "{case}"
                );
            }
            assert_eq!(
                case["flags"][0]["count"],
                mask.iter().filter(|&&value| value).count()
            );
            assert_eq!(case["flags"][0]["task_active"], mask.contains(&true));
        }
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH and PAL3_SPELL_ROWS_ORACLE from local original game"]
    fn original_owned_catalog_order_and_row_text_match() {
        use crate::openpal3::{asset_manager::AssetManager, scene::mechanism_tests::UnusedFactory};
        use std::rc::Rc;

        let assets = AssetManager::new(
            Rc::new(UnusedFactory),
            Rc::new(packfs::init_virtual_fs(
                std::env::var("PAL3_ASSET_PATH").unwrap(),
                None,
            )),
        );
        let data = assets.stats_data();
        let native: serde_json::Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_SPELL_ROWS_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        for case in native["cases"].as_array().unwrap() {
            let source = case["source"].as_u64().unwrap() as usize;
            let mut magic = serde_json::json!({"learned": [{}, {}, {}, {}, {}]});
            for (group, definitions) in catalog(&data, source).iter().enumerate() {
                for (index, definition) in definitions.iter().enumerate() {
                    let slot = group * 8 + index;
                    let owned = match case["ownership"].as_str().unwrap() {
                        "all" => true,
                        "alternate" => slot % 2 == 0,
                        "basic" => definition.id == [301, 306, 311, 316, 321][source],
                        "none" => false,
                        _ => unreachable!(),
                    };
                    if owned {
                        magic["learned"][source][definition.id.to_string()] =
                            serde_json::json!({"level": slot % 4, "uses": (slot * 7).min(255)});
                    }
                }
            }
            let magic: MagicState = serde_json::from_value(magic).unwrap();
            for (group, rows) in rows(&data, &magic, source).iter().enumerate() {
                let expected = case["groups"][group].as_array().unwrap();
                assert_eq!(rows.len(), expected.len(), "{case}");
                for (row, expected) in rows.iter().zip(expected) {
                    assert_eq!(
                        row.definition.id,
                        expected["spell_id"].as_u64().unwrap() as u32
                    );
                    assert_eq!(serde_json::json!(row.columns()), expected["text"]);
                }
            }
        }
    }

    #[test]
    fn pal3a_4308_skill_row_displays_max_qi_and_disables_below_full_qi_or_while_transformed() {
        let mut def = MagicDefinition {
            id: 0x10d4,
            name: "朱仙变".to_string(),
            description: "变身$消耗全部神".to_string(),
            kind: 0,
            usable_by: [false, false, true, false, false],
            prerequisite: -1,
            ..Default::default()
        };
        let make_battle = |current_qi: i32, max_qi: i32, transformed: bool| {
            let actors = std::array::from_fn(|slot| {
                if slot == 2 {
                    let mut actor = PhysicalActor::new(
                        20,
                        Attributes {
                            hp: 500,
                            qi: max_qi,
                            mp: 200,
                            speed: 5,
                            ..Default::default()
                        },
                        Resources {
                            hp: 500,
                            qi: current_qi,
                            mp: 200,
                        },
                    );
                    actor.transformed = transformed;
                    Some(actor)
                } else {
                    None
                }
            });
            BattleState::new(actors, Opening::Normal, 1, 0)
        };

        let low_qi = make_battle(99, 100, false);
        assert!(!skill_row_enabled(&low_qi, 2, &def, None));
        let low_row = SkillRow {
            qi_cost: skill_required_qi(low_qi.actor(2).unwrap(), &def),
            enabled: skill_row_enabled(&low_qi, 2, &def, None),
            definition: &def,
        };
        assert_eq!(low_row.columns(), ["朱仙变".to_string(), "100".to_string()]);

        let full_qi = make_battle(100, 100, false);
        assert!(skill_row_enabled(&full_qi, 2, &def, None));

        let transformed = make_battle(100, 100, true);
        assert!(!skill_row_enabled(&transformed, 2, &def, None));

        def.id = 0x1001;
        def.qi_cost = 25;
        assert_eq!(skill_required_qi(low_qi.actor(2).unwrap(), &def), 25);
        assert!(skill_row_enabled(&low_qi, 2, &def, None));
    }

    #[test]
    fn money_heal_and_pal3a_4206_skill_row_enabled_count_alive_party_and_gate_money() {
        let make_actor = |level: i32, hp: i32| {
            PhysicalActor::new(
                level,
                Attributes {
                    hp: 500,
                    qi: 100,
                    mp: 200,
                    speed: 5,
                    ..Default::default()
                },
                Resources {
                    hp,
                    qi: 100,
                    mp: 200,
                },
            )
        };
        let make_battle = |game: crate::GameType, money: i32| {
            let mut actors = std::array::from_fn(|_| None);
            // 2 alive party members (slot 0 level 10, slot 1 alive, slot 2 dead),
            // and 4 alive enemies to ensure alive_party (2) is counted, not alive_enemies (4).
            actors[0] = Some(make_actor(10, 200));
            actors[1] = Some(make_actor(10, 200));
            let mut dead = make_actor(10, 0);
            dead.vitals.enabled = false;
            actors[2] = Some(dead);
            for slot in 5..9 {
                actors[slot] = Some(make_actor(10, 200));
            }
            let mut battle = BattleState::new(actors, Opening::Normal, 1, money);
            battle.set_game(game);
            battle
        };

        // Required for 2 alive party with slot0 level 10: (10 + 20) * 2 * 2 = 120.
        // (Old enemy-count bug would have required (10 + 20) * 4 * 2 = 240.)
        let pal3_heal = MagicDefinition {
            id: 0x1006,
            kind: 0,
            prerequisite: 10,
            prerequisite_value: 0,
            ..Default::default()
        };
        assert!(!skill_row_enabled(
            &make_battle(crate::GameType::PAL3, 119),
            0,
            &pal3_heal,
            None
        ));
        assert!(skill_row_enabled(
            &make_battle(crate::GameType::PAL3, 120),
            0,
            &pal3_heal,
            None
        ));

        let pal3a_heal = MagicDefinition {
            id: 0x100a,
            kind: 0,
            prerequisite: 10,
            prerequisite_value: 0,
            ..Default::default()
        };
        assert!(!skill_row_enabled(
            &make_battle(crate::GameType::PAL3A, 119),
            0,
            &pal3a_heal,
            None
        ));
        assert!(skill_row_enabled(
            &make_battle(crate::GameType::PAL3A, 120),
            0,
            &pal3a_heal,
            None
        ));

        let pal3a_4206 = MagicDefinition {
            id: 0x106e,
            kind: 0,
            prerequisite: 10,
            prerequisite_value: 500,
            ..Default::default()
        };
        assert!(!skill_row_enabled(
            &make_battle(crate::GameType::PAL3A, 2999),
            0,
            &pal3a_4206,
            None
        ));
        assert!(skill_row_enabled(
            &make_battle(crate::GameType::PAL3A, 3000),
            0,
            &pal3a_4206,
            None
        ));
    }

    #[test]
    fn pal3_skill_4401_can_target_invulnerable_hermit_actors() {
        let make_actor = |invulnerable: bool| {
            let mut actor = PhysicalActor::new(
                10,
                Attributes {
                    hp: 500,
                    speed: 5,
                    ..Default::default()
                },
                Resources {
                    hp: 500,
                    qi: 0,
                    mp: 0,
                },
            );
            actor.vitals.invulnerable = invulnerable;
            actor
        };
        let make_battle = |game: crate::GameType| {
            let mut actors = std::array::from_fn(|_| None);
            actors[0] = Some(make_actor(true));
            actors[5] = Some(make_actor(true));
            let mut battle = BattleState::new(actors, Opening::Normal, 1, 0);
            battle.set_game(game);
            battle
        };

        let pal3 = make_battle(crate::GameType::PAL3);
        assert!(allows_invulnerable_target(&pal3, 4401));
        assert!(!allows_invulnerable_target(&pal3, 4402));
        assert!(
            eligible_for_mode_with_options(
                &pal3,
                1,
                false,
                allows_invulnerable_target(&pal3, 4401)
            )[0]
        );
        assert!(
            eligible_for_mode_with_options(
                &pal3,
                3,
                false,
                allows_invulnerable_target(&pal3, 4401)
            )[5]
        );
        assert!(!eligible_for_mode_with_options(&pal3, 1, false, false)[0]);
        assert!(!eligible_for_mode_with_options(&pal3, 3, false, false)[5]);

        let pal3a = make_battle(crate::GameType::PAL3A);
        assert!(!allows_invulnerable_target(&pal3a, 4401));
    }
}
