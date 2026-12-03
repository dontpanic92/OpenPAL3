use crate::openpal3::{loaders::stats::StatsData, states::magic::MagicState};
use fileformats::pal3::gdb::MagicDefinition;

use super::{battle::BattleState, magic::SpellTargets, timeline::ACTOR_SLOTS};

pub(super) const PANEL: [f32; 4] = [2., 278., 251., 484.];
pub(super) const LIST: [f32; 4] = [39., 78., 241., 175.];
pub(super) const TABS: [&str; 6] = ["water", "fire", "thunder", "wind", "earth", "double"];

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

pub(super) fn eligible(battle: &BattleState) -> [bool; ACTOR_SLOTS] {
    std::array::from_fn(|slot| {
        slot >= 5
            && battle.actor(slot).is_some_and(|actor| {
                actor.vitals.enabled && !actor.vitals.removed && !actor.vitals.invulnerable
            })
    })
}

pub(super) fn targets(
    battle: &BattleState,
    target_mode: u8,
    anchor: usize,
) -> Option<SpellTargets> {
    let mask = eligible(battle);
    match target_mode {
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
}
