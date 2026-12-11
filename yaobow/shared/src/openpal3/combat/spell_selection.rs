use crate::openpal3::{loaders::stats::StatsData, states::magic::MagicState};
use fileformats::pal3::gdb::MagicDefinition;

use super::{battle::BattleState, magic::SpellTargets, timeline::ACTOR_SLOTS};

pub(super) const PANEL: [f32; 4] = [2., 278., 251., 484.];
pub(super) const LIST: [f32; 4] = [39., 78., 241., 175.];
pub(super) const TABS: [&str; 6] = ["water", "fire", "thunder", "wind", "earth", "double"];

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

#[derive(Clone, Copy)]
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

pub(super) fn selection_rect(row: usize) -> [f32; 4] {
    let top = 4. + row as f32 * 19.;
    [6.5, top, 184.5, (top + 17.).min(97.)]
}

/// Native 442890/541210: font1, padding8 after [40,170], baseline coordinates.
pub(super) fn description_glyphs(text: &str) -> Vec<super::ending_rewards::Glyph> {
    let mut glyphs = Vec::new();
    let mut chars = text.chars();
    let (mut x, mut y) = (48, 194);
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
        if y > 198 {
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
}
