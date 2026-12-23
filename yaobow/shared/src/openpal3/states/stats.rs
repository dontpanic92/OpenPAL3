use fileformats::pal3::gdb::ItemDefinition;
use serde::{Deserialize, Serialize};

use crate::openpal3::loaders::stats::StatsData;

use super::party::PartyState;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Resource {
    Hp,
    Qi,
    Mp,
}

impl TryFrom<i32> for Resource {
    type Error = ();

    fn try_from(value: i32) -> Result<Self, Self::Error> {
        match value {
            0 => Ok(Self::Hp),
            1 => Ok(Self::Qi),
            2 => Ok(Self::Mp),
            _ => Err(()),
        }
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Resources {
    pub hp: i32,
    pub qi: i32,
    pub mp: i32,
}

impl Resources {
    fn get_mut(&mut self, resource: Resource) -> &mut i32 {
        match resource {
            Resource::Hp => &mut self.hp,
            Resource::Qi => &mut self.qi,
            Resource::Mp => &mut self.mp,
        }
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Attributes {
    pub hp: i32,
    pub qi: i32,
    pub mp: i32,
    pub attack: i32,
    pub defense: i32,
    pub speed: i32,
    pub luck: i32,
    /// Water, fire, wind, thunder, earth.
    pub elements: [i32; 5],
}

impl Attributes {
    fn values(self) -> [i32; 12] {
        [
            self.hp,
            self.qi,
            self.mp,
            self.attack,
            self.defense,
            self.speed,
            self.luck,
            self.elements[0],
            self.elements[1],
            self.elements[2],
            self.elements[3],
            self.elements[4],
        ]
    }

    fn from_values(values: [i32; 12]) -> Self {
        Self {
            hp: values[0],
            qi: values[1],
            mp: values[2],
            attack: values[3],
            defense: values[4],
            speed: values[5],
            luck: values[6],
            elements: values[7..].try_into().unwrap(),
        }
    }

    fn resources(self) -> Resources {
        Resources {
            hp: self.hp,
            qi: self.qi,
            mp: self.mp,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum FieldPoisonMode {
    HalfCurrentThenOne = 0,
    HalfMaximum = 2,
    FivePercent = 3,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CharacterStats {
    level: i32,
    experience: i32,
    base: Attributes,
    current: Resources,
    equipment: [Option<u32>; 6],
    /// Native poison order: wind, thunder, water, fire, earth.
    poisons: [u8; 5],
    /// Terrain's role-local condition is not part of the battle poison record.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    field_poison: Option<FieldPoisonMode>,
}

impl CharacterStats {
    fn new_for_game(game: crate::GameType, role: usize) -> Self {
        let pal3a = game == crate::GameType::PAL3A;
        let (level, experience) = if pal3a {
            [(1, 0), (1, 0), (6, 240), (30, 21150), (22, 7700)][role]
        } else {
            [(1, 0), (1, 0), (14, 5594), (10, 1943), (13, 4341)][role]
        };
        let grown = growth(role, level, pal3a);
        let base = Attributes {
            hp: grown[0],
            qi: grown[1],
            mp: grown[2],
            attack: grown[3],
            defense: grown[4],
            speed: if pal3a {
                [4, 3, 5, 4, 4][role]
            } else {
                [3, 5, 4, 4, 3][role]
            },
            luck: if pal3a {
                [5, 2, 4, 4, 3][role]
            } else {
                [2, 4, 5, 1, 3][role]
            },
            elements: if pal3a {
                [
                    [1, 2, 3, 1, 3],
                    [5, 4, 3, 4, 1],
                    [2, 2, 6, 1, 2],
                    [3, 4, 1, 2, 5],
                    [3, 1, 2, 6, 3],
                ][role]
            } else {
                [
                    [3, 3, 6, 1, 2],
                    [2, 4, 2, 3, 5],
                    [4, 2, 3, 6, 5],
                    [6, 3, 4, 3, 2],
                    [1, 4, 3, 2, 2],
                ][role]
            },
        };
        let equipment = match game {
            // Native PAL3A PlayerMgr::Init (0x40aa83..0x40b245):
            // [cloth, hat, shoes, ornament1, ornament2, weapon].
            crate::GameType::PAL3A => [
                [Some(80001), None, Some(83002), None, None, Some(82101)],
                [None, Some(84101), None, None, None, Some(82201)],
                [
                    Some(80102),
                    Some(84102),
                    Some(83101),
                    None,
                    None,
                    Some(82301),
                ],
                [
                    Some(80006),
                    Some(84004),
                    Some(83005),
                    None,
                    None,
                    Some(82404),
                ],
                [
                    Some(80005),
                    Some(84007),
                    Some(83006),
                    None,
                    None,
                    Some(82508),
                ],
            ][role],
            _ => [
                None,
                None,
                None,
                None,
                None,
                [None, Some(82201), Some(82101), Some(82301), Some(82001)][role],
            ],
        };
        Self {
            level,
            experience,
            base,
            current: base.resources(),
            equipment,
            poisons: [0; 5],
            field_poison: None,
        }
    }

    pub fn level(&self) -> i32 {
        self.level
    }

    pub fn experience(&self) -> i32 {
        self.experience
    }

    pub fn base(&self) -> Attributes {
        self.base
    }

    pub fn current(&self) -> Resources {
        self.current
    }

    /// Native equipment slots; the weapon occupies slot 5.
    pub fn equipment(&self) -> &[Option<u32>; 6] {
        &self.equipment
    }

    pub fn poisons(&self) -> &[u8; 5] {
        &self.poisons
    }

    pub(crate) fn field_poison(&self) -> Option<FieldPoisonMode> {
        self.field_poison
    }

    pub(super) fn menu_poison(&self, index: usize) -> i32 {
        self.poisons[index].max(u8::from(
            self.field_poison.is_some_and(|mode| mode as usize == index),
        )) as i32
    }

    fn attributes(&self, data: &StatsData, magic_sword: &MagicSwordStats) -> Attributes {
        let mut values = self.base.values();
        // Native 0x40be80: weapon modifiers only use the first seven amounts.
        for (slot, id) in self.equipment.iter().enumerate() {
            let Some(item) = id.and_then(|id| data.item(id)) else {
                continue;
            };
            for (index, value) in values.iter_mut().enumerate() {
                if item.modes[index] == 0 && (slot != 5 || index < 7) {
                    *value = value.wrapping_add(item.amounts[index] as i32);
                }
                if index >= 7 && item.elements[index - 7] {
                    *value = value.wrapping_add(1);
                }
            }
            if data.game() == crate::GameType::PAL3 && slot == 5 && item.id == 6603 {
                values[3] = values[3].wrapping_add(magic_sword.attack_bonus);
                if let Some(&element) = [0, 1, 3, 2, 4].get(magic_sword.element as usize) {
                    values[7 + element] = values[7 + element].wrapping_add(1);
                }
            }
        }
        Attributes::from_values(values)
    }

    fn clamp_resources(&mut self, data: &StatsData, magic_sword: &MagicSwordStats) {
        let max = self.attributes(data, magic_sword).resources();
        self.current.hp = self.current.hp.clamp(0, max.hp.max(0));
        self.current.qi = self.current.qi.clamp(0, max.qi.max(0));
        self.current.mp = self.current.mp.clamp(0, max.mp.max(0));
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct MagicSwordStats {
    pub(crate) attack_bonus: i32,
    element: i32,
    pub(crate) spell_id: u32,
    pub(crate) charge_per_marker: i32,
}

impl Default for MagicSwordStats {
    fn default() -> Self {
        // Native reset 0x4078b8 / 0x4078dc seeds wind and +35 attack.
        Self {
            attack_bonus: 35,
            element: 3,
            spell_id: 2224,
            charge_per_marker: 10,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatsState {
    characters: [CharacterStats; 5],
    magic_sword: MagicSwordStats,
    #[serde(default)]
    pal3a: bool,
}

impl Default for StatsState {
    fn default() -> Self {
        Self::new_for_game(crate::GameType::PAL3)
    }
}

impl StatsState {
    pub fn new_for_game(game: crate::GameType) -> Self {
        Self {
            characters: std::array::from_fn(|role| CharacterStats::new_for_game(game, role)),
            magic_sword: MagicSwordStats::default(),
            pal3a: game == crate::GameType::PAL3A,
        }
    }
    pub fn magic_sword_charge_config(&self) -> (u32, i32) {
        (
            self.magic_sword.spell_id,
            self.magic_sword.charge_per_marker,
        )
    }

    pub(crate) fn select_magic_sword_element(&mut self, element: i32) {
        self.magic_sword.element = element;
    }

    pub(crate) fn cultivate_magic_sword(
        &mut self,
        data: &StatsData,
        stock: &[(u32, i32)],
        count: i32,
        completed: [bool; 5],
    ) {
        self.magic_sword = self.project_magic_sword(data, stock, count, completed);
    }

    pub(crate) fn project_magic_sword(
        &self,
        data: &StatsData,
        stock: &[(u32, i32)],
        count: i32,
        completed: [bool; 5],
    ) -> MagicSwordStats {
        let mut weapons = 0;
        let mut weapon_attack = 0;
        let mut ornaments = 0;
        let mut ornament_attack = 0;
        let mut ornament_defense = 0;
        let mut armor = 0;
        let mut armor_defense = 0;
        for &(id, quantity) in stock {
            let item = data
                .item(id)
                .expect("Sword stock was admitted from the GDB");
            let attack = i32::from(item.amounts[3]) * quantity;
            let defense = i32::from(item.amounts[4]) * quantity;
            match item.category {
                11 => {
                    weapons += quantity;
                    weapon_attack += attack;
                }
                10 => {
                    ornaments += quantity;
                    ornament_attack += attack;
                    ornament_defense += defense;
                }
                7..=9 => {
                    armor += quantity;
                    armor_defense += defense;
                }
                _ => {}
            }
        }
        // 0x4ab094..0x4ab1c9: positive integer averages, two x87
        // nearest-even conversions through f32, then stage-specific bounds.
        let average = |sum: i32, quantity| {
            if sum > 0 && quantity > 0 {
                sum / quantity
            } else {
                0
            }
        };
        let round = |value: f64| (value as f32).round_ties_even() as i32;
        let armor_attack = round(
            f64::from(average(armor_defense, armor))
                * (f64::from(armor) * f64::from(0.01_f32) + f64::from(0.9_f32))
                * f64::from(0.2_f32),
        );
        let attack = average(weapon_attack, weapons)
            + average(ornament_attack, ornaments)
            + average(ornament_defense, ornaments)
            + armor_attack;
        let attack = round(f64::from(attack) * (1.0 + f64::from(count) * f64::from(0.02_f32)));
        let (min, max) = [
            (40, 70),
            (60, 90),
            (70, 110),
            (90, 120),
            (90, 130),
            (95, 145),
            (110, 160),
            (120, 185),
            (140, 200),
            (150, 220),
        ][count.clamp(0, 9) as usize];
        MagicSwordStats {
            attack_bonus: attack.clamp(min, max),
            charge_per_marker: (self.magic_sword.charge_per_marker + (armor + ornaments) / 5
                - weapons / 2)
                .clamp(1, 20),
            spell_id: data.sword_spell(completed),
            element: self.magic_sword.element,
        }
    }

    pub fn hazard_damage(
        &mut self,
        party: &PartyState,
        fraction: f32,
        data: &StatsData,
    ) -> [i32; 5] {
        let mut deltas = [0; 5];
        for role in party.members() {
            let character = &mut self.characters[role as usize];
            let maximum = character.attributes(data, &self.magic_sword).hp;
            let old = character.current.hp;
            // 0x4101f0 keeps the subtraction in x87 precision; 0x553514
            // truncates the FINAL value. 100 HP with native 0.1f becomes 89.
            let hp = ((old as f64 - maximum as f64 * fraction as f64).trunc() as i32).max(1);
            character.current.hp = hp;
            deltas[role as usize] = hp - old;
        }
        deltas
    }

    pub(crate) fn set_equipment(
        &mut self,
        role: i32,
        slot: usize,
        id: Option<u32>,
        data: &StatsData,
    ) {
        let character = &mut self.characters[role as usize];
        character.equipment[slot] = id;
        character.clamp_resources(data, &self.magic_sword);
    }

    /// Poison indices use native wind/thunder/water/fire/earth order.
    pub fn set_poison(&mut self, role: i32, element: usize, value: u8) -> bool {
        let Some(poison) = self
            .characters
            .get_mut(role as usize)
            .and_then(|character| character.poisons.get_mut(element))
        else {
            return false;
        };
        *poison = value;
        true
    }

    pub(crate) fn set_field_poison(&mut self, role: i32, mode: Option<FieldPoisonMode>) {
        if let Some(character) = self.characters.get_mut(role as usize) {
            character.field_poison = mode;
        }
    }

    pub(crate) fn item_applies(&self, role: i32, item: &ItemDefinition, data: &StatsData) -> bool {
        let Some(character) = self.character(role) else {
            return false;
        };
        if item.use_kind == 15 {
            return true;
        }
        let maximum = character.attributes(data, &self.magic_sword).values();
        let mut current = maximum;
        current[..3].copy_from_slice(&[
            character.current.hp,
            character.current.qi,
            character.current.mp,
        ]);
        // Native 0x49ca70 also admits zero-HP targets and permanent boosts at full pools.
        let mut score = 0i32;
        for i in 0..12 {
            if item.modes[i] == 3 {
                score = score.wrapping_add(1);
            }
            if item.amounts[i] > 0 {
                score = score.wrapping_add(maximum[i].wrapping_sub(current[i]));
            }
        }
        for i in 0..5 {
            if item.conditions[i] != 0 {
                score = score.wrapping_add(character.menu_poison(i));
            }
        }
        score > 0
    }

    pub(crate) fn item_target(
        &self,
        party: &PartyState,
        item: &ItemDefinition,
        data: &StatsData,
    ) -> Option<i32> {
        let mut scores = [0i32; 5];
        let mut positive_potential = false;
        for role in party.members() {
            let character = &self.characters[role as usize];
            let maximum = character.attributes(data, &self.magic_sword).values();
            let mut current = maximum;
            current[..3].copy_from_slice(&[
                character.current.hp,
                character.current.qi,
                character.current.mp,
            ]);
            let mut potential = 0i32;
            let score = &mut scores[role as usize];
            for i in 0..12 {
                if item.amounts[i] > 0 {
                    *score = score.wrapping_add(maximum[i].wrapping_sub(current[i]));
                    potential = potential.wrapping_add(item.amounts[i] as i32);
                }
                // Native 0x49c660 repeats poison contributions inside the
                // attribute loop; eligibility 0x49ca70 counts them only once.
                for element in [2, 3, 0, 1, 4] {
                    if item.conditions[element] != 0 {
                        *score = score.wrapping_add(character.menu_poison(element));
                        potential = potential.wrapping_add(item.conditions[element] as i32);
                    }
                }
                positive_potential |= potential > 0;
            }
        }
        if !positive_potential {
            return None;
        }
        let first = party
            .members()
            .find(|&role| scores[role as usize] > 0)
            .unwrap_or(0);
        let mut target = first;
        let mut best = scores[first as usize].max(0);
        for role in party.members() {
            if scores[role as usize] >= best {
                target = role;
                best = scores[role as usize];
            }
        }
        Some(if scores[target as usize] == 0 {
            0
        } else if scores[target as usize] == scores[first as usize] {
            first
        } else {
            target
        })
    }

    pub(crate) fn apply_item(&mut self, role: i32, item: &ItemDefinition, data: &StatsData) {
        if item.use_kind == 15 {
            let character = &mut self.characters[role as usize];
            let old = growth(role as usize, character.level, self.pal3a);
            character.level = character.level.wrapping_add(1).min(99);
            let new = growth(role as usize, character.level, self.pal3a);
            let mut base = character.base.values();
            for i in 0..5 {
                base[i] = base[i].wrapping_sub(old[i]).wrapping_add(new[i]);
            }
            character.base = Attributes::from_values(base);
            character.clamp_resources(data, &self.magic_sword);
            return;
        }
        let character = &mut self.characters[role as usize];
        let maximum = character.attributes(data, &self.magic_sword).values();
        let mut base = character.base.values();
        for i in 0..12 {
            let amount = item.amounts[i] as i32;
            if item.modes[i] == 3 {
                base[i] = base[i].wrapping_add(amount);
            } else if i < 3 {
                let delta = if item.modes[i] == 1 {
                    // Native 0x49e040 stores f32 before rounding; 0x49e2c1
                    // divides party percentages before multiplying.
                    let value = if item.use_scope == 2 {
                        amount.wrapping_div(100).wrapping_mul(maximum[i]) as f32
                    } else {
                        (amount as f64 * 0.01f32 as f64 * maximum[i] as f64) as f32
                    }
                    .round_ties_even();
                    if value >= 2147483648.0 || value < -2147483648.0 {
                        i32::MIN
                    } else {
                        value as i32
                    }
                } else {
                    amount
                };
                let current = character
                    .current
                    .get_mut(Resource::try_from(i as i32).unwrap());
                *current = current.wrapping_add(delta);
            }
        }
        character.base = Attributes::from_values(base);
        for i in 0..5 {
            if item.conditions[i] >= 2 {
                character.poisons[i] = 0;
            }
        }
        if character
            .field_poison
            .is_some_and(|mode| item.conditions[mode as usize] >= 2)
        {
            character.field_poison = None;
        }
        character.clamp_resources(data, &self.magic_sword);
    }

    pub fn character(&self, role_id: i32) -> Option<&CharacterStats> {
        self.characters.get(role_id as usize)
    }

    pub fn attributes(&self, role_id: i32, data: &StatsData) -> Option<Attributes> {
        self.character(role_id)
            .map(|character| character.attributes(data, &self.magic_sword))
    }

    pub fn attributes_with_equipment(
        &self,
        role_id: i32,
        slot: usize,
        candidate: Option<u32>,
        data: &StatsData,
    ) -> Option<Attributes> {
        let mut preview = self.character(role_id)?.clone();
        if slot >= preview.equipment.len() {
            return None;
        }
        preview.equipment[slot] = candidate;
        Some(preview.attributes(data, &self.magic_sword))
    }

    pub(crate) fn set_jingtian_weapon(&mut self, id: u32, data: &StatsData) {
        self.characters[0].equipment[5] = Some(id);
        self.characters[0].clamp_resources(data, &self.magic_sword);
    }

    pub(crate) fn remove_equipped_item(&mut self, id: u32, slots: std::ops::Range<usize>) {
        for character in &mut self.characters {
            for slot in &mut character.equipment[slots.clone()] {
                if *slot == Some(id) {
                    *slot = None;
                }
            }
        }
    }

    pub fn fill_all_resources(&mut self, data: &StatsData) {
        for character in &mut self.characters {
            character.current = character.attributes(data, &self.magic_sword).resources();
        }
    }

    pub fn set_resource(
        &mut self,
        role_id: i32,
        resource: Resource,
        value: i32,
        data: &StatsData,
    ) -> bool {
        let Some(character) = self.characters.get_mut(role_id as usize) else {
            return false;
        };
        *character.current.get_mut(resource) = value;
        character.clamp_resources(data, &self.magic_sword);
        true
    }

    pub fn restore_resource(&mut self, role_id: i32, resource: Resource, data: &StatsData) -> bool {
        let Some(character) = self.characters.get_mut(role_id as usize) else {
            return false;
        };
        let mut max = character.attributes(data, &self.magic_sword).resources();
        *character.current.get_mut(resource) = *max.get_mut(resource);
        true
    }

    pub(crate) fn write_script_resource(
        &mut self,
        role_id: i32,
        resource: Resource,
        value: i32,
    ) -> bool {
        let Some(character) = self.characters.get_mut(role_id as usize) else {
            return false;
        };
        // The native setter writes one raw current-resource word without clamping.
        *character.current.get_mut(resource) = value;
        true
    }

    pub(crate) fn encampment_reward(&mut self, role: i32, reward: i32, data: &StatsData) {
        if let Some(character) = self.characters.get_mut(role as usize) {
            let max = character.attributes(data, &self.magic_sword).resources();
            character.current.hp = (character.current.hp + reward * max.hp / 100).clamp(0, max.hp);
        }
    }

    pub fn add_base_attributes(
        &mut self,
        role_id: i32,
        bonus: Attributes,
        data: &StatsData,
    ) -> bool {
        let Some(character) = self.characters.get_mut(role_id as usize) else {
            return false;
        };
        let base = character.base.values();
        let bonus = bonus.values();
        character.base =
            Attributes::from_values(std::array::from_fn(|i| base[i].wrapping_add(bonus[i])));
        character.clamp_resources(data, &self.magic_sword);
        true
    }

    pub fn add_experience(&mut self, role_id: i32, amount: i32) -> bool {
        let Some(character) = self.characters.get_mut(role_id as usize) else {
            return false;
        };
        // Native EXP grants accumulate independently of level-up processing.
        character.experience = character.experience.wrapping_add(amount);
        true
    }

    pub(crate) fn chest_experience(&self, role: i32, percent: i32, data: &StatsData) -> i32 {
        let Some(character) = self.character(role) else {
            return 0;
        };
        if percent <= 0 {
            return 0;
        }
        let difference = data
            .experience_threshold(character.level + 1)
            .wrapping_sub(data.experience_threshold(character.level));
        native_round(difference.wrapping_mul(percent) as f64 * 0.01).max(0)
    }

    pub(crate) fn apply_battle_progress(
        &mut self,
        role: usize,
        experience: i32,
        level: i32,
    ) -> Option<[i32; 5]> {
        let character = self.characters.get_mut(role)?;
        if level < character.level {
            return None;
        }
        let old = growth(role, character.level, self.pal3a);
        let new = growth(role, level, self.pal3a);
        let delta = std::array::from_fn(|i| new[i].wrapping_sub(old[i]));
        let mut base = character.base.values();
        for i in 0..5 {
            base[i] = base[i].wrapping_add(delta[i]);
        }
        character.base = Attributes::from_values(base);
        character.level = level;
        character.experience = experience;
        Some(delta)
    }

    pub(crate) fn set_battle_resources(&mut self, role: usize, resources: Resources) {
        self.characters[role].current = resources;
    }

    pub fn advance_level(&mut self, role_id: i32, data: &StatsData) -> bool {
        let role = role_id as usize;
        let Some(character) = self.characters.get_mut(role) else {
            return false;
        };
        if character.level >= 99 {
            return false;
        }
        let old = growth(role, character.level, self.pal3a);
        character.level += 1;
        let new = growth(role, character.level, self.pal3a);
        let mut base = character.base.values();
        // Ordinary level-up preserves permanent bonuses and does not refill pools.
        for i in 0..5 {
            base[i] = base[i].wrapping_sub(old[i]).wrapping_add(new[i]);
        }
        character.base = Attributes::from_values(base);
        character.clamp_resources(data, &self.magic_sword);
        true
    }

    pub fn average_level(
        &mut self,
        party: &PartyState,
        role_id: i32,
        offset: i32,
        data: &StatsData,
    ) -> bool {
        let role = role_id as usize;
        if role >= self.characters.len() {
            return false;
        }
        let (sum, count) = party.members().filter(|&other| other != role_id).fold(
            (0i32, 0i32),
            |(sum, count), other| {
                (
                    sum.wrapping_add(self.characters[other as usize].level),
                    count + 1,
                )
            },
        );
        if count == 0 {
            return true;
        }
        let character = &mut self.characters[role];
        character.level = character.level.max((sum / count).wrapping_add(offset));
        character.experience = data.experience_threshold(character.level);
        let new = growth(role, character.level, self.pal3a);
        let mut base = character.base.values();
        base[..5].copy_from_slice(&new);
        character.base = Attributes::from_values(base);
        character.current = character.attributes(data, &self.magic_sword).resources();
        true
    }
}

// PAL3 0x408d10..0x408fb2; PAL3A 0x409e94..0x40a059.
fn growth(role: usize, level: i32, pal3a: bool) -> [i32; 5] {
    let linear = |base: i32, rate: i32| base.wrapping_add(level.wrapping_mul(rate));
    if pal3a {
        let attack = if role == 1 {
            5.5
        } else {
            [5., 0., 4.5, 6., 6.][role]
        };
        let defense = if matches!(role, 3 | 4) { 5. } else { 4. };
        return [
            linear([70, 80, 65, 85, 90][role], [8, 9, 7, 9, 9][role]),
            linear([8, 12, 6, 16, 10][role], 1),
            linear([20, 16, 40, 30, 24][role], [4, 3, 8, 6, 5][role]),
            native_round([20., 25., 18., 30., 28.][role] + attack * level as f64),
            native_round([18., 14., 16., 17., 20.][role] + defense * level as f64),
        ];
    }
    let l = f64::from(level as f32);
    let qi = if role == 4 {
        (l.sqrt() + 1.) * 9.
    } else {
        [8., 6., 7., 5.][role] + 9. * l.sqrt()
    };
    [
        linear([80, 75, 80, 60, 100][role], [8, 7, 9, 7, 9][role]),
        native_round(qi),
        linear([25, 25, 22, 30, 20][role], [4, 5, 4, 6, 4][role]),
        native_round([26., 24., 20., 22., 35.][role] + [4.5, 4., 4.5, 4., 5.][role] * l),
        native_round(
            [17., 13., 16., 16., 18.][role] + f64::from([3.3f32, 3., 3.5, 3., 3.][role]) * l,
        ),
    ]
}

fn native_round(value: f64) -> i32 {
    // Native x87 stores f32 before converting to i32 with nearest-even rounding.
    let rounded = (value as f32).round_ties_even() as f64;
    if !rounded.is_finite() || rounded < i32::MIN as f64 || rounded > i32::MAX as f64 {
        i32::MIN
    } else {
        rounded as i32
    }
}

pub(crate) fn kill_flyer_cost(hp: i32) -> i32 {
    if hp <= 0 {
        0
    } else {
        native_round(f64::from(hp) * 0.01).max(1)
    }
}

pub(crate) fn kill_flyer_remaining_hp(hp: i32, cost: i32) -> i32 {
    hp.saturating_sub(cost).max(1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::openpal3::loaders::stats::test_data;

    #[test]
    fn kill_flyer_native_cost_uses_one_percent_with_positive_minimum() {
        assert_eq!(kill_flyer_cost(0), 0);
        assert_eq!(kill_flyer_cost(1), 1);
        assert_eq!(kill_flyer_cost(149), 1);
        assert_eq!(kill_flyer_cost(150), 2);
        assert_eq!(kill_flyer_cost(250), 2);
        assert_eq!(kill_flyer_cost(350), 4);
        assert_eq!(kill_flyer_remaining_hp(1, 1), 1);
        assert_eq!(kill_flyer_remaining_hp(0, 0), 1);
        assert_eq!(kill_flyer_remaining_hp(120, 1), 119);
    }

    #[test]
    fn encampment_rewards_only_native_role_resource_and_clamps() {
        let data = test_data();
        let mut stats = StatsState::default();
        for character in &mut stats.characters {
            character.base = Attributes::from_values([100; 12]);
            character.current = Resources {
                hp: 20,
                qi: 30,
                mp: 40,
            };
            character.equipment = [None; 6];
        }
        stats.encampment_reward(1, 50, &data);
        assert_eq!(
            stats.character(1).unwrap().current(),
            Resources {
                hp: 70,
                qi: 30,
                mp: 40
            }
        );
        stats.encampment_reward(2, 100, &data);
        assert_eq!(
            stats.character(2).unwrap().current(),
            Resources {
                hp: 100,
                qi: 30,
                mp: 40
            }
        );
        stats.encampment_reward(3, 50, &data);
        assert_eq!(
            stats.character(3).unwrap().current(),
            Resources {
                hp: 70,
                qi: 30,
                mp: 40
            }
        );
    }

    #[test]
    fn native_inventory_recommendation_weights_poison_twelve_times_without_scaling_deficits() {
        let data = test_data();
        let mut stats = StatsState::default();
        let mut party = PartyState::default();
        party.set_in_team(1, true);
        for character in &mut stats.characters {
            character.base = Attributes::from_values([100; 12]);
            character.current = character.base.resources();
            character.equipment = [None; 6];
        }
        stats.characters[0].current.hp = 80;
        stats.characters[1].poisons[0] = 2;
        let mut item = ItemDefinition {
            amounts: [100, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
            ..Default::default()
        };
        item.conditions[0] = 2;
        assert_eq!(stats.item_target(&party, &item, &data), Some(1));
        item.amounts[0] = i16::MAX;
        item.modes[0] = 1;
        assert_eq!(stats.item_target(&party, &item, &data), Some(1));
        item.conditions[0] = 0;
        assert_eq!(stats.item_target(&party, &item, &data), Some(0));
        item.amounts[0] = -100;
        assert_eq!(stats.item_target(&party, &item, &data), None);
        item.conditions[0] = -2;
        assert!(stats.item_applies(1, &item, &data));
        assert_eq!(stats.item_target(&party, &item, &data), None);
    }

    #[test]
    fn native_inventory_recommendation_preserves_potential_ties_and_absent_role_zero_fallback() {
        let data = test_data();
        let mut stats = StatsState::default();
        let mut party = PartyState::default();
        party.set_in_team(0, false);
        party.set_in_team(3, true);
        party.set_in_team(1, true);
        for character in &mut stats.characters {
            character.base = Attributes::from_values([100; 12]);
            character.current = character.base.resources();
            character.equipment = [None; 6];
        }
        let mut item = ItemDefinition::default();
        item.modes[3] = 3;
        assert!(stats.item_applies(1, &item, &data));
        assert_eq!(stats.item_target(&party, &item, &data), None);
        item.amounts[3] = 2;
        assert_eq!(stats.item_target(&party, &item, &data), Some(0));
        item.amounts[0] = 100;
        stats.characters[1].current.hp = 50;
        stats.characters[3].current.hp = 50;
        assert_eq!(stats.item_target(&party, &item, &data), Some(1));
        stats.characters[3].current.hp = 49;
        assert_eq!(stats.item_target(&party, &item, &data), Some(3));
        party.set_in_team(3, false);
        assert_eq!(stats.item_target(&party, &item, &data), Some(1));
        party.set_in_team(1, false);
        assert_eq!(stats.item_target(&party, &item, &data), None);
    }

    #[test]
    fn hazard_damage_matches_native_final_truncation_party_filter_and_nonfatal_clamp() {
        let data = test_data();
        for (fraction, expected) in [(0.1, 89), (0.15, 84)] {
            let mut stats = StatsState::default();
            let mut party = PartyState::default();
            party.set_in_team(2, true);
            for character in &mut stats.characters {
                character.base.hp = 100;
                character.equipment = [None; 6];
                character.current = Resources {
                    hp: 100,
                    qi: 7,
                    mp: 11,
                };
            }
            stats.characters[2].current.hp = 0;
            let deltas = stats.hazard_damage(&party, fraction, &data);
            assert_eq!(deltas, [expected - 100, 0, 1, 0, 0]);
            assert_eq!(
                stats.characters[0].current,
                Resources {
                    hp: expected,
                    qi: 7,
                    mp: 11
                }
            );
            assert_eq!(stats.characters[1].current.hp, 100);
            assert_eq!(stats.characters[2].current.hp, 1);
            stats.hazard_damage(&party, fraction, &data);
            assert_eq!(stats.characters[2].current.hp, 1);
        }
        let mut stats = StatsState::default();
        let mut party = PartyState::default();
        party.set_in_team(1, true);
        stats.fill_all_resources(&data);
        stats.hazard_damage(&party, 0.15, &data);
        // Xuejian's equipment raises max HP from 82 to 87.
        assert_eq!(stats.characters[1].current.hp, 73);
    }
    #[test]
    fn equipped_item_cleanup_distinguishes_all_slots_from_linked_accessories() {
        let mut stats = StatsState::default();
        for role in &mut stats.characters {
            role.equipment = [Some(8150); 6];
        }
        stats.remove_equipped_item(8150, 3..5);
        for role in &stats.characters {
            assert_eq!(
                role.equipment,
                [Some(8150), Some(8150), Some(8150), None, None, Some(8150)]
            );
        }
        stats.remove_equipped_item(8150, 0..6);
        assert!(
            stats
                .characters
                .iter()
                .all(|role| role.equipment == [None; 6])
        );
    }

    #[test]
    fn native_seeds_and_growth_use_final_f32_and_ties_even_rounding() {
        let stats = StatsState::default();
        for (role, level, exp, expected) in [
            (0, 1, 0, [88, 17, 29, 30, 20]),
            (1, 1, 0, [82, 15, 30, 28, 16]),
            (2, 14, 5594, [206, 41, 78, 83, 65]),
            (3, 10, 1943, [130, 33, 90, 62, 46]),
            (4, 13, 4341, [217, 41, 72, 100, 57]),
        ] {
            let character = stats.character(role).unwrap();
            assert_eq!(character.level(), level);
            assert_eq!(character.experience(), exp);
            assert_eq!(character.base().values()[..5], expected);
        }
        assert_eq!(growth(0, 3, false)[3], 40);
        assert_eq!(growth(0, 5, false)[4], 34);
        assert_eq!(growth(0, 99, false), [872, 98, 421, 472, 344]);
    }

    #[test]
    fn pal3a_native_initial_stats_and_growth_are_distinct_from_pal3() {
        let stats = StatsState::new_for_game(crate::GameType::PAL3A);
        for (role, level, exp, base) in [
            (0, 1, 0, [78, 9, 24, 25, 22]),
            (1, 1, 0, [89, 13, 19, 30, 18]),
            (2, 6, 240, [107, 12, 88, 45, 40]),
            (3, 30, 21150, [355, 46, 210, 210, 167]),
            (4, 22, 7700, [288, 32, 134, 160, 130]),
        ] {
            let character = stats.character(role).unwrap();
            assert_eq!(character.level(), level);
            assert_eq!(character.experience(), exp);
            assert_eq!(character.base().values()[..5], base);
            assert_eq!(character.base().speed, [4, 3, 5, 4, 4][role as usize]);
            assert_eq!(character.base().luck, [5, 2, 4, 4, 3][role as usize]);
        }
        assert_eq!(stats.character(0).unwrap().base().elements, [1, 2, 3, 1, 3]);
        assert_eq!(stats.character(1).unwrap().base().elements, [5, 4, 3, 4, 1]);
        assert_eq!(stats.character(2).unwrap().base().elements, [2, 2, 6, 1, 2]);
        assert_eq!(stats.character(3).unwrap().base().elements, [3, 4, 1, 2, 5]);
        assert_eq!(stats.character(4).unwrap().base().elements, [3, 1, 2, 6, 3]);
        assert_eq!(growth(0, 99, true), [862, 107, 416, 515, 414]);
        assert_eq!(growth(1, 3, true), [107, 15, 25, 42, 26]);
        let restored: StatsState =
            serde_json::from_str(&serde_json::to_string(&stats).unwrap()).unwrap();
        assert_eq!(restored, stats);
    }

    #[test]
    fn pal3a_chest_exp_uses_next_level_threshold_and_native_rounding() {
        let data = test_data().with_game_for_test(crate::GameType::PAL3A);
        let stats = StatsState::new_for_game(crate::GameType::PAL3A);
        assert_eq!(stats.chest_experience(0, 10, &data), 10);
        assert_eq!(stats.chest_experience(0, 5, &data), 5);
        assert_eq!(stats.chest_experience(0, 3, &data), 3);
        assert_eq!(stats.chest_experience(0, 0, &data), 0);
    }

    #[test]
    fn equipment_uses_loaded_modifiers_and_keeps_current_pools_separate() {
        let data = test_data();
        let mut stats = StatsState::default();
        stats.fill_all_resources(&data);
        let character = stats.character(1).unwrap();
        let attributes = stats.attributes(1, &data).unwrap();
        assert_eq!(attributes.hp, 87);
        assert_eq!(attributes.attack, 35);
        assert_eq!(attributes.defense, 14);
        assert_eq!(attributes.mp, 30);
        assert_eq!(attributes.speed, 4);
        assert_eq!(attributes.elements, [2, 4, 2, 4, 5]);
        assert_eq!(character.base().attack, 28);
        assert_eq!(character.current().hp, 87);
        stats.set_resource(1, Resource::Hp, 200, &data);
        assert_eq!(stats.character(1).unwrap().current().hp, 87);
        stats.set_resource(1, Resource::Mp, -1, &data);
        assert_eq!(stats.character(1).unwrap().current().mp, 0);
        assert!(!stats.set_resource(5, Resource::Hp, 1, &data));
    }

    #[test]
    fn armor_adds_signed_element_amounts_and_flags_but_ignores_nonzero_modes() {
        let data = test_data();
        let mut stats = StatsState::default();
        stats.characters[1].equipment[0] = Some(99999);
        assert_eq!(
            stats.attributes(1, &data).unwrap(),
            Attributes {
                hp: 107,
                qi: 15,
                mp: 27,
                attack: 33,
                defense: 14,
                speed: 6,
                luck: 5,
                elements: [1, 4, 7, 4, 5],
            }
        );
    }

    #[test]
    fn ordinary_level_up_preserves_permanent_bonuses_and_injuries() {
        let data = test_data();
        let mut stats = StatsState::default();
        stats.set_resource(0, Resource::Hp, 12, &data);
        stats.add_base_attributes(
            0,
            Attributes {
                hp: 10,
                attack: 3,
                ..Default::default()
            },
            &data,
        );
        stats.add_experience(0, 123);
        assert!(stats.advance_level(0, &data));
        let character = stats.character(0).unwrap();
        assert_eq!(character.level(), 2);
        assert_eq!(character.base().hp, 106);
        assert_eq!(character.base().attack, 38);
        assert_eq!(character.current().hp, 12);
        assert_eq!(character.experience(), 123);
        while stats.advance_level(0, &data) {}
        assert_eq!(stats.character(0).unwrap().level(), 99);
        assert_eq!(stats.character(0).unwrap().base().hp, 882);
    }

    #[test]
    fn average_level_excludes_target_and_resets_even_when_level_is_unchanged() {
        let data = test_data();
        let mut stats = StatsState::default();
        let mut party = PartyState::default();
        party.set_in_team(3, true);
        assert!(stats.average_level(&party, 1, 2, &data));
        let character = stats.character(1).unwrap();
        assert_eq!(character.level(), 7);
        assert_eq!(character.experience(), 600);
        assert_eq!(character.current().hp, 129);

        party.set_in_team(1, true);
        stats.add_base_attributes(
            1,
            Attributes {
                hp: 99,
                ..Default::default()
            },
            &data,
        );
        stats.set_resource(1, Resource::Hp, 1, &data);
        stats.average_level(&party, 1, -50, &data);
        let character = stats.character(1).unwrap();
        assert_eq!(character.level(), 7);
        assert_eq!(character.base().hp, 124);
        assert_eq!(character.current().hp, 129);
        assert!(!stats.average_level(&party, -1, 0, &data));
    }

    #[test]
    fn average_level_with_no_other_members_is_a_noop_and_script_levels_are_not_capped() {
        let data = test_data();
        let mut stats = StatsState::default();
        let mut party = PartyState::default();
        stats.set_resource(0, Resource::Hp, 1, &data);
        let before = stats.clone();
        assert!(stats.average_level(&party, 0, 99, &data));
        assert_eq!(stats, before);
        party.set_in_team(3, true);
        stats.average_level(&party, 0, 100, &data);
        assert_eq!(stats.character(0).unwrap().level(), 110);
        assert_eq!(stats.character(0).unwrap().experience(), i32::MAX);
    }
}
