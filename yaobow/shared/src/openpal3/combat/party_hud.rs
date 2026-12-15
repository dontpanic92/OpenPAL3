use anyhow::{Result, bail};

use super::{
    battle::{BattleState, PhysicalActor},
    native_integer,
};

const PANEL_X: [i32; 4] = [0, 207, 403, 600];
const GAUGE_X: [i32; 4] = [119, 314, 510, 707];

pub(super) const STATUS_ART: [(u8, &str, [i32; 2]); 7] = [
    (14, "stable", [16, 16]),
    (19, "mad", [16, 16]),
    (20, "mirror", [20, 17]),
    (21, "wall", [18, 18]),
    (22, "bound", [19, 17]),
    (23, "hermit", [18, 17]),
    (26, "immunity", [37, 17]),
];

pub(super) fn status_icons(actor: &PhysicalActor) -> [bool; 7] {
    STATUS_ART.map(|(condition, _, _)| {
        actor
            .native_condition(i32::from(condition))
            .expect("HUD status must have an owned condition")
    })
}

pub(super) fn status_rect(slot: usize, index: usize) -> [i32; 4] {
    let (condition, _, [width, height]) = STATUS_ART[index];
    let x = PANEL_X[slot] + if condition == 26 { 131 } else { 111 };
    [x, 579, x + width, 579 + height]
}

fn status_tint(now: f32) -> u32 {
    // Original 518e60 stores sin(time*12)*50 as f32 before x87 rounding.
    let pulse = native_integer(((f64::from(now) * 12.).sin() * 50.) as f32) as u8;
    0xff000000 | u32::from(pulse.wrapping_sub(0x38)) * 0x010101
}

pub(super) fn panel_rect(slot: usize) -> [i32; 4] {
    let x = PANEL_X[slot];
    [x, 491, x + 157, 597]
}

#[cfg(test)]
pub(super) fn portrait_rect(slot: usize) -> [i32; 4] {
    portrait_rect_for_game(crate::GameType::PAL3, slot)
}

pub(super) fn portrait_rect_for_game(game: crate::GameType, slot: usize) -> [i32; 4] {
    let shift_slot0 = game == crate::GameType::PAL3 && slot == 0;
    let x = PANEL_X[slot] + if shift_slot0 { 43 } else { 33 };
    let y = if shift_slot0 { 505 } else { 506 };
    [x, y, x + 64, y + 82]
}

#[cfg(test)]
pub(super) fn name_rect(slot: usize) -> [i32; 4] {
    name_rect_for_game(crate::GameType::PAL3, slot)
}

pub(super) fn name_rect_for_game(game: crate::GameType, slot: usize) -> [i32; 4] {
    if game == crate::GameType::PAL3A {
        // PAL3A wz_*.tga nameplates are 32x64 (visible 0..17 x 16..64 -> 20x48 crop)
        // on uniform StatePanel.tga without PAL3's slot-0 Magic Sword bar shift.
        let x = PANEL_X[slot] + [24, 24, 24, 23][slot];
        [x, 524, x + 20, 524 + 48]
    } else {
        let x = PANEL_X[slot] + [38, 24, 24, 23][slot];
        let y = if slot == 0 { 530 } else { 532 };
        [x, y, x + 20, y + 32]
    }
}

pub(super) fn gauge_rect(slot: usize, resource: usize) -> [i32; 4] {
    let x = GAUGE_X[slot] + [0, 9, 2][resource];
    let y = [519, 545, 573][resource];
    [x, y, x + 85, y + 12]
}

pub(super) fn number_position(slot: usize, resource: usize) -> [f32; 2] {
    let rect = gauge_rect(slot, resource);
    [
        (rect[0] + [22, 31, 23][resource]) as f32,
        (rect[1] + 5) as f32,
    ]
}

#[derive(Default, Clone, Copy)]
pub(super) struct HudGauge {
    length: f32,
    target: f32,
    value_per_pixel: f32,
    value: f32,
}

impl HudGauge {
    // Original 43fca0/43fdf0/440560: retain length across retargets and
    // maximum changes; zero maximum updates the ratio but not the target.
    fn advance(&mut self, current: f32, maximum: f32, delta: f32, vertical: bool) {
        let capacity = if vertical { 75. } else { 76. };
        if maximum >= 0. {
            self.value_per_pixel = maximum / capacity;
        }
        if maximum > 0. {
            let current = current.max(0.).min(maximum);
            self.target =
                ((f64::from(current) * f64::from(capacity / maximum)) as f32).min(capacity);
            self.value = (f64::from(self.value_per_pixel) * f64::from(self.length)) as f32;
        }
        let speed = if vertical { 36. } else { 108. };
        if self.length < self.target {
            self.length = (f64::from(self.length) + f64::from(delta) * speed)
                .min(f64::from(self.target)) as f32;
        } else if self.length > self.target {
            self.length = (f64::from(self.length) - f64::from(delta) * speed)
                .max(f64::from(self.target)) as f32;
        } else {
            return;
        }
        self.value = (f64::from(self.value_per_pixel) * f64::from(self.length)) as f32;
    }

    pub(super) fn displayed_value(&self) -> i32 {
        native_integer(self.value)
    }

    pub(super) fn fill_rect(&self, rect: [i32; 4], vertical: bool) -> [i32; 4] {
        if vertical {
            [
                rect[0] + 4,
                (f64::from(rect[3] - 5) - f64::from(self.length)) as i32,
                rect[2] - 2,
                rect[3] - 5,
            ]
        } else {
            [
                rect[0],
                rect[1] + 2,
                (f64::from(rect[0]) + f64::from(self.length)) as i32,
                rect[3] - 3,
            ]
        }
    }
}

pub(super) struct HudRow {
    pub role: usize,
    pub gauges: [HudGauge; 3],
}

pub(super) struct PartyHud {
    pub rows: Vec<HudRow>,
    pub sword: HudGauge,
    pub status_tint: u32,
}

impl PartyHud {
    pub(super) fn new(battle: &BattleState) -> Result<Self> {
        let rows: Vec<_> = (0..5)
            .filter(|&role| battle.actor(role).is_some())
            .map(|role| HudRow {
                role,
                gauges: [HudGauge::default(); 3],
            })
            .collect();
        if rows.len() > 4 {
            bail!("Native party HUD supports at most four present characters");
        }
        Ok(Self {
            rows,
            sword: HudGauge::default(),
            status_tint: status_tint(0.),
        })
    }

    pub(super) fn advance(&mut self, battle: &BattleState, delta: f32, now: f32) -> Result<()> {
        if !delta.is_finite() || delta < 0. || !now.is_finite() || now < 0. {
            bail!("Invalid party HUD clock");
        }
        if !(0..5)
            .filter(|&role| battle.actor(role).is_some())
            .eq(self.rows.iter().map(|row| row.role))
        {
            bail!("Party membership changed without native HUD repacking");
        }
        self.status_tint = status_tint(now);
        for row in &mut self.rows {
            let actor = battle.actor(row.role).unwrap();
            let current = actor.vitals.current;
            let maximum = actor.vitals.maximum;
            for ((gauge, current), maximum) in row
                .gauges
                .iter_mut()
                .zip([current.hp, current.qi, current.mp])
                .zip([maximum.hp, maximum.qi, maximum.mp])
            {
                gauge.advance(current as f32, maximum as f32, delta, false);
            }
        }
        if let Some(actor) = battle.actor(0) {
            let charge = actor.magic_sword_charge.map_or(0., |sword| sword.charge);
            if !charge.is_finite() {
                bail!("Invalid magic-sword HUD charge");
            }
            self.sword.advance(charge * 0.25, 50., delta, true);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::openpal3::{
        combat::{battle::PhysicalActor, timeline::Opening},
        states::stats::{Attributes, Resources},
    };

    fn battle(roster: [bool; 5]) -> BattleState {
        BattleState::new(
            std::array::from_fn(|role| {
                (role < 5 && roster[role]).then(|| {
                    let mut actor = PhysicalActor::new(
                        1,
                        Attributes {
                            hp: 100,
                            qi: 100,
                            mp: 100,
                            ..Default::default()
                        },
                        Resources {
                            hp: 0,
                            qi: 0,
                            mp: 0,
                        },
                    );
                    actor.vitals.enabled = role % 2 == 0;
                    actor
                })
            }),
            Opening::PartyReady,
            1,
            0,
        )
    }

    #[test]
    fn packing_keeps_ko_and_disabled_members_and_rejects_overflow() {
        let battle = battle([false, true, false, true, true]);
        let mut hud = PartyHud::new(&battle).unwrap();
        hud.advance(&battle, 0.5, 0.5).unwrap();
        assert_eq!(
            hud.rows.iter().map(|row| row.role).collect::<Vec<_>>(),
            [1, 3, 4]
        );
        assert_eq!(portrait_rect(1), [240, 506, 304, 588]);
        assert!(hud.advance(&battle, f32::NAN, 0.5).is_err());
        assert!(hud.advance(&battle, -1., 0.5).is_err());
        assert!(hud.advance(&battle, 0., f32::INFINITY).is_err());
        assert!(PartyHud::new(&self::battle([true; 5])).is_err());
    }

    #[test]
    #[ignore = "requires PAL3_PARTY_HUD_ORACLE from local original HUD execution"]
    fn all_packed_rosters_match_original_widget_coordinates() {
        let native: serde_json::Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_PARTY_HUD_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        for case in native["cases"].as_array().unwrap() {
            let roster = std::array::from_fn(|role| case["roster"][role].as_bool().unwrap());
            let hud = PartyHud::new(&battle(roster)).unwrap();
            for (slot, row) in hud.rows.iter().enumerate() {
                assert_eq!(case["slots"][row.role], slot);
                assert_eq!(
                    case["portraits"][row.role]["rect"],
                    serde_json::json!(portrait_rect(slot))
                );
                assert_eq!(
                    case["names"][row.role]["rect"],
                    serde_json::json!(name_rect(slot))
                );
                for resource in 0..3 {
                    assert_eq!(
                        native["number_positions"][slot][resource],
                        serde_json::json!(number_position(slot, resource).map(|v| v as i32))
                    );
                }
                for (id, rect) in [
                    (16, panel_rect(slot)),
                    (32, gauge_rect(slot, 0)),
                    (48, gauge_rect(slot, 1)),
                    (64, gauge_rect(slot, 2)),
                ] {
                    let widget = native["widgets"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .find(|widget| widget["id"] == id + slot)
                        .unwrap();
                    assert_eq!(widget["rect"], serde_json::json!(rect));
                }
            }
        }
    }

    #[test]
    fn pal3a_party_hud_omits_slot0_magic_sword_shift() {
        assert_eq!(
            portrait_rect_for_game(crate::GameType::PAL3, 0),
            [43, 505, 107, 587]
        );
        assert_eq!(
            portrait_rect_for_game(crate::GameType::PAL3A, 0),
            [33, 506, 97, 588]
        );
        assert_eq!(
            name_rect_for_game(crate::GameType::PAL3, 0),
            [38, 530, 58, 562]
        );
        assert_eq!(
            name_rect_for_game(crate::GameType::PAL3A, 0),
            [24, 524, 44, 572]
        );
        for slot in 1..4 {
            assert_eq!(
                portrait_rect_for_game(crate::GameType::PAL3A, slot),
                portrait_rect_for_game(crate::GameType::PAL3, slot)
            );
            let pal3 = name_rect_for_game(crate::GameType::PAL3, slot);
            let pal3a = name_rect_for_game(crate::GameType::PAL3A, slot);
            assert_eq!((pal3[0], pal3[2]), (pal3a[0], pal3a[2]));
            assert_eq!((pal3[1], pal3[3]), (532, 564));
            assert_eq!((pal3a[1], pal3a[3]), (524, 572));
        }
    }

    #[test]
    fn live_gauges_decrease_retarget_and_pause_without_resetting() {
        let mut gauge = HudGauge::default();
        gauge.advance(100., 100., 0.5, false);
        assert_eq!(gauge.displayed_value(), 71);
        gauge.advance(25., 100., 0., false);
        assert_eq!((gauge.length, gauge.displayed_value()), (54., 71));
        gauge.advance(25., 100., 0.5, false);
        assert_eq!((gauge.length, gauge.displayed_value()), (19., 25));
        gauge.advance(100., 200., 0., false);
        assert_eq!((gauge.length, gauge.displayed_value()), (19., 50));
    }

    #[test]
    fn status_icons_ignore_passives_and_poison_and_use_the_paused_host_clock() {
        let battle = battle([true, false, false, false, false]);
        let mut actor = battle.actor(0).unwrap().clone();
        actor.counter = true;
        actor.vitals.defending = true;
        actor.poison.active[0] = true;
        assert_eq!(status_icons(&actor), [false; 7]);
        actor.reflect = true;
        actor.vitals.invulnerable = true;
        actor.magic_barrier = true;
        assert_eq!(
            status_icons(&actor),
            [false, false, true, false, true, true, false]
        );
        let mut hud = PartyHud::new(&battle).unwrap();
        hud.advance(&battle, 0., 4.).unwrap();
        let before = hud.status_tint;
        hud.advance(&battle, 0., 4.).unwrap();
        assert_eq!(hud.status_tint, before);
        hud.advance(&battle, 0.125, 4.125).unwrap();
        assert_ne!(hud.status_tint, before);
    }

    #[test]
    #[ignore = "requires PAL3_HUD_STATUS_ORACLE from local original HUD execution"]
    fn status_visibility_packing_and_pulse_match_original() {
        let native: serde_json::Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_HUD_STATUS_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        for case in native["cases"].as_array().unwrap() {
            let role = case["role"].as_u64().unwrap() as usize;
            let battle = battle(std::array::from_fn(|r| r == 0 || r == role));
            let mut actor = battle.actor(role).unwrap().clone();
            actor.vitals.current.hp = case["hp"].as_i64().unwrap() as i32;
            actor.vitals.enabled = case["enabled"].as_bool().unwrap();
            let active = |condition| case["condition"] == condition || case["condition"] == "all";
            actor.cannot_evade = active(14);
            actor.double_damage = active(19);
            actor.reflect = active(20);
            actor.physical_barrier = active(21);
            actor.magic_barrier = active(22);
            actor.vitals.invulnerable = active(23);
            actor.poison_immune = active(26);
            actor.counter = case["condition"] == "passive-counter";
            let expected: Vec<_> = case["active"]
                .as_array()
                .unwrap()
                .iter()
                .filter_map(|widget| {
                    let path = widget["image"].as_str().unwrap().replace('\\', "/");
                    STATUS_ART
                        .iter()
                        .find(|(_, name, _)| path.ends_with(&format!("/{name}.tga")))
                        .map(|(_, name, _)| *name)
                })
                .collect();
            let actual: Vec<_> = status_icons(&actor)
                .into_iter()
                .zip(STATUS_ART)
                .filter_map(|(active, (_, name, _))| active.then_some(name))
                .collect();
            assert_eq!(actual, expected, "{case}");
        }
        for (index, (_, name, _)) in STATUS_ART.iter().enumerate() {
            for slot in 0..4 {
                let widget = native["widgets"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|widget| {
                        let field = widget["field"].as_u64().unwrap() as usize;
                        (field - 0xb0) % 44 == slot * 4
                            && widget["image"]
                                .as_str()
                                .unwrap()
                                .ends_with(&format!("\\{name}.tga"))
                    })
                    .unwrap();
                assert_eq!(widget["rect"], serde_json::json!(status_rect(slot, index)));
            }
        }
        for sample in native["pulses"].as_array().unwrap() {
            assert_eq!(
                status_tint(sample["now"].as_f64().unwrap() as f32),
                sample["color"].as_u64().unwrap() as u32,
                "{sample}"
            );
        }
    }

    #[test]
    #[ignore = "requires PAL3_HUD_GAUGE_ORACLE from local original gauge execution"]
    fn live_gauge_values_and_fill_rectangles_match_original() {
        let native: serde_json::Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_HUD_GAUGE_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        for case in native["cases"].as_array().unwrap() {
            let vertical = case["vertical"].as_bool().unwrap();
            let mut gauge = HudGauge::default();
            for frame in case["frames"].as_array().unwrap() {
                gauge.advance(
                    frame["current"].as_f64().unwrap() as f32,
                    frame["maximum"].as_f64().unwrap() as f32,
                    frame["delta"].as_f64().unwrap() as f32,
                    vertical,
                );
                assert_eq!(gauge.length, frame["length"].as_f64().unwrap() as f32);
                assert_eq!(gauge.value, frame["value"].as_f64().unwrap() as f32);
                let rect = std::array::from_fn(|i| frame["images"][0][i].as_i64().unwrap() as i32);
                let fill: [i32; 4] =
                    std::array::from_fn(|i| frame["images"][1][i].as_i64().unwrap() as i32);
                assert_eq!(gauge.fill_rect(rect, vertical), fill);
            }
        }
    }
}
