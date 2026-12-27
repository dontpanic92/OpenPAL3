use serde::{Deserialize, Serialize};

use crate::openpal3::combat::battle::PlayerAiStrategy;

const ROLE_COUNT: usize = 5;

fn default_strategies() -> [PlayerAiStrategy; ROLE_COUNT] {
    [PlayerAiStrategy {
        negative: true,
        ..PlayerAiStrategy::default()
    }; ROLE_COUNT]
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PartyState {
    members: [bool; ROLE_COUNT],
    formation_slots: [u8; ROLE_COUNT],
    #[serde(default = "default_strategies")]
    pub(crate) strategies: [PlayerAiStrategy; ROLE_COUNT],
}

impl Default for PartyState {
    fn default() -> Self {
        // Native new-game initialization at PAL3unpacked.exe 0x4092da.
        Self {
            members: [true, false, false, false, false],
            formation_slots: [3, 5, 1, 2, 4],
            strategies: default_strategies(),
        }
    }
}

impl PartyState {
    pub fn contains(&self, role_id: i32) -> bool {
        self.members.get(role_id as usize).copied().unwrap_or(false)
    }

    pub fn members(&self) -> impl Iterator<Item = i32> + '_ {
        self.members
            .iter()
            .enumerate()
            .filter_map(|(role, &member)| member.then_some(role as i32))
    }

    pub fn formation_slot(&self, role_id: i32) -> Option<u8> {
        self.formation_slots.get(role_id as usize).copied()
    }

    pub(crate) fn toggle_lineup_strategy(&mut self, role: i32, option: usize) -> bool {
        if !self.contains(role) {
            return false;
        }
        let ai = &mut self.strategies[role as usize];
        match option {
            0 if ai.enabled && !ai.attack => ai.attack = true,
            0 | 5 if ai.enabled => *ai = PlayerAiStrategy::default(),
            5 => {
                *ai = PlayerAiStrategy {
                    enabled: true,
                    attack: true,
                    ..PlayerAiStrategy::default()
                };
            }
            0 => return false,
            1 if ai.enabled => ai.item = !ai.item,
            2 if ai.enabled => ai.skill = !ai.skill,
            3 if ai.enabled => ai.magic = !ai.magic,
            4 if ai.enabled => ai.negative = !ai.negative,
            _ => return false,
        }
        true
    }

    pub fn set_formation_slot(&mut self, role_id: i32, slot: i32) -> bool {
        if !self.contains(role_id) || !(1..=6).contains(&slot) {
            return false;
        }
        let role = role_id as usize;
        let slot = slot as u8;
        if self.formation_slots[role] == slot {
            return true;
        }
        if let Some(other) = self
            .members
            .iter()
            .enumerate()
            .find_map(|(other, &member)| {
                (member && self.formation_slots[other] == slot).then_some(other)
            })
        {
            self.formation_slots[other] = self.formation_slots[role];
        }
        self.formation_slots[role] = slot;
        true
    }

    pub fn set_in_team(&mut self, role_id: i32, joined: bool) -> bool {
        let role = role_id as usize;
        if role >= ROLE_COUNT {
            return false;
        }

        // InTeam (0x4351a0) only allocates a slot on an absent -> present edge.
        if joined && !self.members[role] {
            for slot in 1..=6 {
                let occupied = self
                    .members
                    .iter()
                    .enumerate()
                    .any(|(other, &member)| member && self.formation_slots[other] == slot);
                if !occupied {
                    self.formation_slots[role] = slot;
                    break;
                }
            }
        }
        self.members[role] = joined;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lineup_strategy_is_per_role_and_old_saves_keep_manual_control() {
        let mut party: PartyState = serde_json::from_str(
            r#"{"members":[true,true,false,false,false],"formation_slots":[3,1,2,5,4]}"#,
        )
        .unwrap();
        assert!(party.strategies[0].negative);
        assert!(!party.strategies[0].enabled);
        assert!(!party.toggle_lineup_strategy(0, 2));
        assert!(party.toggle_lineup_strategy(1, 5));
        assert!(party.toggle_lineup_strategy(1, 2));
        assert!(party.set_formation_slot(1, 3));
        let mut restored: PartyState =
            serde_json::from_str(&serde_json::to_string(&party).unwrap()).unwrap();
        assert!(restored.strategies[1].enabled);
        assert!(restored.strategies[1].attack);
        assert!(restored.strategies[1].skill);
        assert!(!restored.strategies[0].skill);
        assert!(restored.toggle_lineup_strategy(1, 0));
        assert_eq!(restored.strategies[1], PlayerAiStrategy::default());
        assert_eq!(restored.formation_slot(1), Some(3));
    }

    #[test]
    fn joining_allocates_first_free_slot_without_reordering_members() {
        let mut party = PartyState::default();
        assert_eq!(party.members().collect::<Vec<_>>(), vec![0]);

        for role in [4, 2, 1, 3] {
            assert!(party.set_in_team(role, true));
        }
        assert_eq!(party.members().collect::<Vec<_>>(), vec![0, 1, 2, 3, 4]);
        assert_eq!(party.formation_slots, [3, 4, 2, 5, 1]);
        assert!(party.set_in_team(4, true));
        assert_eq!(party.formation_slot(4), Some(1));
    }

    #[test]
    fn leaving_retains_slot_but_rejoining_allocates_it_again() {
        let mut party = PartyState::default();
        party.set_in_team(1, true);
        party.set_in_team(1, false);
        assert!(!party.contains(1));
        assert_eq!(party.formation_slot(1), Some(1));

        party.set_in_team(2, true);
        party.set_in_team(1, true);
        assert_eq!(party.formation_slot(2), Some(1));
        assert_eq!(party.formation_slot(1), Some(2));

        for role in [0, 1, 2] {
            party.set_in_team(role, false);
        }
        assert_eq!(party.members().count(), 0);
    }

    #[test]
    fn invalid_role_ids_do_not_change_membership_or_slots() {
        let mut party = PartyState::default();
        for role in [-1, 5, 6, i32::MIN, i32::MAX] {
            assert!(!party.set_in_team(role, true));
            assert!(!party.contains(role));
            assert_eq!(party.formation_slot(role), None);
        }
        assert_eq!(party.members().collect::<Vec<_>>(), vec![0]);
        assert_eq!(party.formation_slots, [3, 5, 1, 2, 4]);
    }

    #[test]
    fn explicit_formation_swaps_present_members_and_leaves_absent_slots_untouched() {
        let mut party = PartyState::default();
        for role in 1..5 {
            party.set_in_team(role, true);
        }
        assert_eq!(party.formation_slots, [3, 1, 2, 4, 5]);
        assert!(!party.set_formation_slot(0, 0));
        assert!(!party.set_formation_slot(0, 7));
        assert!(!party.set_formation_slot(-1, 1));
        assert!(!party.set_formation_slot(5, 1));
        assert!(party.set_formation_slot(0, 3));
        assert!(party.set_formation_slot(0, 1));
        assert_eq!(party.formation_slots, [1, 3, 2, 4, 5]);
        assert!(party.set_formation_slot(2, 6));
        assert_eq!(party.formation_slots, [1, 3, 6, 4, 5]);
        assert!(party.set_formation_slot(4, 6));
        assert_eq!(party.formation_slots, [1, 3, 5, 4, 6]);
        party.set_in_team(1, false);
        assert!(party.set_formation_slot(0, 3));
        assert_eq!(party.formation_slots, [3, 3, 5, 4, 6]);
        assert!(!party.set_formation_slot(1, 1));
    }
}
