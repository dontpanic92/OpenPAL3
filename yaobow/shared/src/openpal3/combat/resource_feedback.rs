use super::{CombatRng, group_scheduler::GroupId, native_integer};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FeedbackKind {
    Miss,
    Number {
        amount: i32,
        color: u32,
    },
    Money {
        amount: i32,
    },
    /// Native `0x4fdfc0` case 1 (`0x4f2ab8..0x4f2b62`): `%s -%d` with `Lang["Witch"]`
    /// when prerequisite-16 skills consume item `0x17e1`.
    Witch {
        amount: i32,
    },
}

impl FeedbackKind {
    pub fn text(self, money_suffix: &str, witch_label: &str) -> String {
        match self {
            Self::Miss => "MISS".into(),
            Self::Number { amount, .. } => amount.to_string(),
            Self::Money { amount } => format!("{amount}{money_suffix}"),
            Self::Witch { amount } => format!("{witch_label} -{amount}"),
        }
    }

    fn color(self) -> u32 {
        match self {
            Self::Number { color: 0, .. } => 0x3232ff,
            Self::Number { color, .. } => color & 0xffffff,
            Self::Miss | Self::Money { .. } | Self::Witch { .. } => 0x32ffff,
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct Origin {
    world: [f32; 3],
    offset: i32,
    jitter: i32,
}

#[derive(Debug, PartialEq)]
pub struct FeedbackDraw {
    pub position: [f32; 2],
    pub color: u32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct FloatingFeedback {
    pub group: GroupId,
    pub slot: usize,
    pub text: String,
    pub position: [f32; 2],
    pub color: u32,
}

/// Native 4fdb10/4fdfc0 callback state, not a separate allocator or RNG owner.
#[derive(Debug)]
pub struct ResourceFeedback {
    kind: FeedbackKind,
    start: f32,
    duration: f32,
    origin: Option<Origin>,
    finished: bool,
}

impl ResourceFeedback {
    pub fn new(kind: FeedbackKind, start: f32, duration: f32) -> Self {
        Self {
            kind,
            start,
            duration,
            origin: None,
            finished: false,
        }
    }

    pub fn finished(&self) -> bool {
        self.finished
    }

    /// The caller supplies the corresponding actor anchor, shared stack and gameplay RNG.
    /// Projection returns native NDC; viewport dimensions must be nonzero.
    pub fn advance(
        &mut self,
        now: f32,
        anchor: [f32; 3],
        stack: &mut f32,
        rng: &mut CombatRng,
        project: impl FnOnce([f32; 3]) -> [f32; 2],
        viewport: [u32; 2],
    ) -> Option<FeedbackDraw> {
        if self.finished {
            return None;
        }
        let origin = self.origin.get_or_insert_with(|| {
            // PAL3 0x4fdd90 / PAL3A 0x4ef636 project from rest + 80,
            // without occupying the stack used by damage numbers.
            let (height, offset) = if self.kind == FeedbackKind::Miss {
                (anchor[1] + 80., 0)
            } else {
                *stack += 10.;
                (50., native_integer(*stack))
            };
            Origin {
                world: [anchor[0], height, anchor[2]],
                offset,
                jitter: (rng.next_u15() & 31) as i32,
            }
        });
        let projected = project(origin.world);
        let elapsed = f64::from(now) - f64::from(self.start);
        let progress = (elapsed / f64::from(self.duration)).min(1.);
        let alpha = native_integer(((1. - progress) * 255.) as f32) as u8;
        let rise = native_integer(if self.kind == FeedbackKind::Miss {
            (progress * 32.) as f32
        } else {
            (elapsed * 30.) as f32
        });
        let [width, height] = viewport.map(f64::from);
        // Native uses -0.5 followed by integer subtraction, truncating before the offset.
        let x = ((f64::from(projected[0]) + 1.) * width * -0.5) as i64 as i32;
        let y = ((1. - f64::from(projected[1])) * height * -0.5) as i64 as i32;
        let left = match self.kind {
            FeedbackKind::Number { .. } | FeedbackKind::Miss => 16,
            FeedbackKind::Money { .. } | FeedbackKind::Witch { .. } => 32,
        };
        let x = origin.jitter.wrapping_sub(x).wrapping_sub(left);
        let y = origin.offset.wrapping_sub(y).wrapping_sub(rise);
        self.finished = elapsed > f64::from(self.duration);
        Some(FeedbackDraw {
            position: [
                (f64::from(x) * 2. / width - 1.) as f32,
                (1. - f64::from(y) * 2. / height) as f32,
            ],
            color: self.kind.color() | (u32::from(alpha) << 24),
        })
    }
}

/// Native 503cf0 runs after callback scanning and text/actor updates.
pub fn decay_offsets(offsets: &mut [f32], delta: f64) {
    for offset in offsets {
        if *offset > 160. {
            *offset = 160.;
        } else if *offset > 0. {
            *offset = (f64::from(*offset) - delta * 30.) as f32;
        }
        if *offset < 0. {
            *offset = 0.;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_scan_captures_position_stack_and_shared_rng_until_strict_expiry() {
        let mut feedback = ResourceFeedback::new(
            FeedbackKind::Number {
                amount: -350,
                color: 0,
            },
            0.,
            2.,
        );
        let mut stack = 2.5;
        let mut rng = CombatRng::new(1);
        let first = feedback
            .advance(
                0.,
                [10., 999., 30.],
                &mut stack,
                &mut rng,
                |world| {
                    assert_eq!(world, [10., 50., 30.]);
                    [0.25, 0.5]
                },
                [800, 600],
            )
            .unwrap();
        assert_eq!(stack, 12.5);
        assert_eq!(feedback.origin.unwrap().offset, 12);
        assert_eq!(first.color, 0xff3232ff);
        assert_eq!(rng.draws(), 1);
        for now in [2., 2.00001] {
            let draw = feedback
                .advance(
                    now,
                    [90., -500., 100.],
                    &mut stack,
                    &mut rng,
                    |world| {
                        assert_eq!(world, [10., 50., 30.]);
                        [0.25, 0.5]
                    },
                    [800, 600],
                )
                .unwrap();
            assert_eq!(draw.color >> 24, 0);
            assert_eq!(feedback.finished(), now > 2.);
        }
        assert_eq!(rng.draws(), 1);
        assert_eq!(
            feedback.advance(
                3.,
                [0.; 3],
                &mut stack,
                &mut rng,
                |_| unreachable!(),
                [800, 600],
            ),
            None
        );
        assert_eq!(rng.draws(), 1);
    }

    #[test]
    fn excess_stacking_clamps_before_resuming_decay_on_the_following_frame() {
        let mut offsets = [-1., 0., 10., 160., 170.];
        decay_offsets(&mut offsets, 0.5);
        assert_eq!(offsets, [0., 0., 0., 145., 160.]);
        decay_offsets(&mut offsets, 0.5);
        assert_eq!(offsets, [0., 0., 0., 130., 145.]);
    }

    #[test]
    #[ignore = "requires PAL3_FEEDBACK_MANAGER_ORACLE"]
    fn original_resource_feedback_preserves_scan_order_rng_geometry_and_decay() {
        fn floats<const N: usize>(value: &serde_json::Value) -> [f32; N] {
            std::array::from_fn(|i| value[i].as_f64().unwrap() as f32)
        }

        let native: serde_json::Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_FEEDBACK_MANAGER_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        for history in native["histories"].as_array().unwrap() {
            let viewport = std::array::from_fn(|i| history["viewport"][i].as_u64().unwrap() as u32);
            let mut rng = CombatRng::new(1);
            let mut offsets = [0.; 11];
            let mut groups: Vec<Option<(usize, ResourceFeedback)>> = Vec::new();
            for frame in history["frames"].as_array().unwrap() {
                let now = frame["now"].as_f64().unwrap() as f32;
                for registration in frame["registrations"].as_array().unwrap() {
                    let payload = &registration["payload"];
                    let source = payload[1].as_u64().unwrap() as usize;
                    let kind = match registration["function"].as_str().unwrap() {
                        "0x4fdb10" => FeedbackKind::Number {
                            amount: payload[0].as_i64().unwrap() as i32,
                            color: payload[2].as_i64().unwrap() as u32,
                        },
                        "0x4fdfc0" => {
                            assert_eq!(payload[0], 2);
                            FeedbackKind::Money {
                                amount: payload[2].as_i64().unwrap() as i32,
                            }
                        }
                        function => panic!("unexpected callback {function}"),
                    };
                    let index = groups.iter().position(Option::is_none).unwrap_or_else(|| {
                        groups.push(None);
                        groups.len() - 1
                    });
                    assert_eq!(index, registration["group"].as_u64().unwrap() as usize);
                    groups[index] = Some((
                        source,
                        ResourceFeedback::new(
                            kind,
                            now,
                            registration["duration"].as_f64().unwrap() as f32,
                        ),
                    ));
                }
                let mut draws = Vec::new();
                let mut projected = Vec::new();
                for group in &mut groups {
                    let Some((source, feedback)) = group else {
                        continue;
                    };
                    if feedback.finished() {
                        *group = None;
                        continue;
                    }
                    let key = match feedback.kind {
                        FeedbackKind::Number { .. } => "number",
                        FeedbackKind::Money { .. } | FeedbackKind::Witch { .. } => "money",
                        FeedbackKind::Miss => "miss",
                    };
                    let anchor = floats(&frame["anchors"][*source][key]);
                    let draw = feedback
                        .advance(
                            now,
                            anchor,
                            &mut offsets[*source],
                            &mut rng,
                            |world| {
                                projected.push(world);
                                floats(&frame["projection"])
                            },
                            viewport,
                        )
                        .unwrap();
                    draws.push((feedback.kind.text("<Money>", "<Witch>"), draw));
                }
                let expected_draws: Vec<_> = frame["draws"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|draw| {
                        (
                            draw["text"].as_str().unwrap().to_owned(),
                            FeedbackDraw {
                                position: floats(&draw["position"]),
                                color: draw["color"].as_u64().unwrap() as u32,
                            },
                        )
                    })
                    .collect();
                let expected_projected: Vec<[f32; 3]> = frame["projected"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(floats)
                    .collect();
                assert_eq!(draws, expected_draws, "{frame}");
                assert_eq!(projected, expected_projected, "{frame}");
                assert_eq!(rng.state(), frame["seed"].as_u64().unwrap() as u32);
                assert_eq!(rng.draws(), frame["rng_draws"].as_u64().unwrap() as u32);
                assert_eq!(offsets, floats::<11>(&frame["before_decay"]));
                decay_offsets(&mut offsets, frame["delta"].as_f64().unwrap());
                assert_eq!(offsets, floats::<11>(&frame["after_decay"]));
                let active: Vec<_> = groups
                    .iter()
                    .enumerate()
                    .filter_map(|(index, group)| {
                        group.as_ref().map(|(_, feedback)| {
                            let origin = feedback.origin.unwrap();
                            serde_json::json!({
                                "index": index,
                                "kind": match feedback.kind {
                                    FeedbackKind::Number { .. } => 6,
                                    FeedbackKind::Money { .. } | FeedbackKind::Witch { .. } => 8,
                                    FeedbackKind::Miss => 7,
                                },
                                "state": 3,
                                "callback": if feedback.finished() { 4 } else { 3 },
                                "offset": origin.offset,
                                "jitter": origin.jitter,
                            })
                        })
                    })
                    .collect();
                assert_eq!(serde_json::json!(active), frame["groups"], "{frame}");
            }
        }
        for case in native["decay"].as_array().unwrap() {
            let mut offsets = [case["offset"].as_f64().unwrap() as f32];
            decay_offsets(&mut offsets, case["delta"].as_f64().unwrap());
            assert_eq!(offsets[0], case["result"].as_f64().unwrap() as f32);
        }
    }

    #[test]
    fn witch_feedback_matches_native_4fdfc0_case_1() {
        let kind = FeedbackKind::Witch { amount: 1 };
        assert_eq!(kind.text("文", "蛊"), "蛊 -1");
        assert_eq!(kind.color(), 0x32ffff);
        let mut feedback = ResourceFeedback::new(kind, 1.0, 3.5);
        let mut stack = 0.0;
        let mut rng = CombatRng::new(7);
        let draw = feedback
            .advance(
                1.0,
                [0.0, 0.0, 0.0],
                &mut stack,
                &mut rng,
                |_| [0.0, 0.0],
                [800, 600],
            )
            .unwrap();
        assert_eq!(draw.color & 0xffffff, 0x32ffff);
        assert!(!feedback.finished());
    }
}
