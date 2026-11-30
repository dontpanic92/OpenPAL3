use anyhow::{Result, bail};

use super::{
    camera::Ending,
    ending_exp::{ExpPanel, ExpRowsStep},
    ending_gains::{GainLabels, GainNotice, GainStep},
    ending_music::{EndingMusicKind, EndingMusicState, EndingMusicStep, EndingMusicTask},
    ending_rewards::{Reward, RewardLabels, RewardNotice},
    ending_ui::{EndingUiInput, EndingUiKind, EndingUiStep, EndingUiTask},
    settlement::SettlementReport,
};
use crate::openpal3::loaders::stats::StatsData;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Waiting,
    Running,
    Finished,
}

struct Task {
    phase: Phase,
    delay: f32,
    start: f32,
}

/// Native 0x4fca80 scheduling for an allocated, activated, auto-release group.
/// Callback payloads remain with the presentation owner; no result is published.
pub struct EndingGroup {
    tasks: Vec<Task>,
    last_time: f32,
    cancelled: bool,
    active: bool,
}

impl EndingGroup {
    /// Negative delay waits for predecessor completion; nonnegative delay is
    /// measured from predecessor activation, not its completion.
    pub fn new(start: f32, delays: &[f32]) -> Result<Self> {
        if !start.is_finite()
            || delays.is_empty()
            || delays.len() > 32
            || delays.iter().any(|delay| !delay.is_finite())
        {
            bail!("Invalid ending group");
        }
        let mut tasks: Vec<_> = delays
            .iter()
            .map(|&delay| Task {
                phase: Phase::Waiting,
                delay,
                start: 0.,
            })
            .collect();
        tasks[0].phase = Phase::Running;
        tasks[0].start = start;
        Ok(Self {
            tasks,
            last_time: start,
            cancelled: false,
            active: true,
        })
    }

    pub fn active(&self) -> bool {
        self.active
    }

    /// The callback receives (index, activation time, cancellation), returning
    /// actual completion. An error must abort hosting, not skip the failed task.
    pub fn advance_to(
        &mut self,
        now: f32,
        cancelled: bool,
        group_valid: bool,
        mut callback: impl FnMut(usize, f32, bool) -> Result<bool>,
    ) -> Result<()> {
        if !group_valid || !now.is_finite() || now < self.last_time {
            bail!("Invalidated ending group or clock");
        }
        self.last_time = now;
        self.cancelled |= cancelled;
        if !self.active {
            return Ok(());
        }
        for index in 0..self.tasks.len() {
            if index > 0 && self.tasks[index - 1].phase == Phase::Waiting {
                break;
            }
            match self.tasks[index].phase {
                Phase::Finished => {
                    // This check precedes callback dispatch in the original.
                    // Finishing the final callback is not immediate retirement.
                    if self.tasks.iter().all(|task| task.phase == Phase::Finished) {
                        self.active = false;
                        break;
                    }
                    continue;
                }
                Phase::Waiting => {
                    let previous = &self.tasks[index - 1];
                    let delay = self.tasks[index].delay;
                    let ready = if delay < 0. {
                        previous.phase == Phase::Finished
                    } else {
                        f64::from(now) - f64::from(previous.start) > f64::from(delay)
                    };
                    if !ready {
                        continue;
                    }
                    self.tasks[index].phase = Phase::Running;
                    self.tasks[index].start = now;
                }
                Phase::Running => {}
            }
            if callback(index, self.tasks[index].start, self.cancelled)? {
                self.tasks[index].phase = Phase::Finished;
            }
        }
        Ok(())
    }
}

pub enum EndingEvent {
    Ui(EndingUiStep),
    Music(EndingMusicStep),
}

/// Events retain callback order, including same-frame music-to-banner changes.
pub struct DefeatStep {
    pub events: Vec<EndingEvent>,
    pub active: bool,
}

enum Callback {
    Ui(EndingUiTask),
    Music(EndingMusicTask),
}

/// Ordinary native group25 only. Camera group10 and other active presentation
/// groups are independent; retiring this group alone cannot publish defeat.
pub struct DefeatPresentation {
    group: EndingGroup,
    callbacks: [Option<Callback>; 4],
}

impl DefeatPresentation {
    pub fn active(&self) -> bool {
        self.group.active()
    }

    pub fn new(start: f32) -> Result<Self> {
        Ok(Self {
            group: EndingGroup::new(start, &[-1.; 4])?,
            callbacks: [None, None, None, None],
        })
    }

    pub fn advance_to(
        &mut self,
        now: f32,
        input: EndingUiInput,
        manage_music: bool,
        group_valid: bool,
        music: &mut EndingMusicState,
    ) -> Result<DefeatStep> {
        let mut events = Vec::new();
        let callbacks = &mut self.callbacks;
        self.group.advance_to(
            now,
            input.cancelled,
            group_valid,
            |index, start, cancelled| {
                if callbacks[index].is_none() {
                    callbacks[index] = Some(match index {
                        0 | 3 => Callback::Music(EndingMusicTask::new(
                            if index == 0 {
                                EndingMusicKind::FadeOut
                            } else {
                                EndingMusicKind::Restore
                            },
                            start,
                            if index == 0 { 0.5 } else { 0.2 },
                        )?),
                        _ => Callback::Ui(EndingUiTask::new(
                            if index == 1 {
                                EndingUiKind::Banner(Ending::Defeat)
                            } else {
                                EndingUiKind::FadeOut
                            },
                            start,
                            if index == 1 { 5. } else { 1. },
                            [0; 3],
                        )?),
                    });
                }
                let (event, finished) = match callbacks[index].as_mut().unwrap() {
                    Callback::Ui(task) => {
                        let step = task.advance_to(
                            now,
                            EndingUiInput {
                                pressed: input.pressed,
                                cancelled,
                                ..Default::default()
                            },
                            true,
                        )?;
                        let finished = step.finished;
                        (EndingEvent::Ui(step), finished)
                    }
                    Callback::Music(task) => {
                        let step = task.advance_to(now, manage_music, cancelled, true, music)?;
                        let finished = step.finished;
                        (EndingEvent::Music(step), finished)
                    }
                };
                events.push(event);
                Ok(finished)
            },
        )?;
        Ok(DefeatStep {
            events,
            active: self.group.active(),
        })
    }
}

pub enum VictoryEvent {
    Ui(EndingUiStep),
    Music(EndingMusicStep),
    Gain { index: usize, step: GainStep },
    Reward { index: usize, step: EndingUiStep },
}

pub struct VictoryGroupStep {
    pub events: Vec<VictoryEvent>,
    /// Only group23; independent camera, actor and UI tasks may remain active.
    pub active: bool,
}

enum VictoryCallback {
    Ui(EndingUiKind, f32, Option<EndingUiTask>),
    Music(EndingMusicKind, f32, Option<EndingMusicTask>),
    Admission,
    Gain(GainNotice),
    Reward(RewardNotice),
}

struct VictoryTask {
    callback: VictoryCallback,
    activated: bool,
}

/// Ordinary native group23, using an already staged victory report.
/// Construction preflights every notice before any callback is dispatched.
/// It neither commits settlement nor publishes the aggregate battle outcome.
pub struct VictoryPresentation {
    group: EndingGroup,
    tasks: Vec<VictoryTask>,
    panel: ExpPanel,
}

impl VictoryPresentation {
    pub fn active(&self) -> bool {
        self.group.active()
    }

    pub fn new(
        start: f32,
        report: &SettlementReport,
        gains: &GainLabels,
        rewards: &RewardLabels,
        data: &StatsData,
    ) -> Result<Self> {
        let count =
            6 + report.gains.len() + report.items.len() + usize::from(report.money_gained > 0);
        if count > 32 || report.money_gained < 0 {
            bail!("Unsupported victory task count or money reward");
        }
        let group = EndingGroup::new(start, &vec![-1.; count])?;
        let panel = ExpPanel::new(report.result_cards, gains, start)?;
        let mut callbacks = vec![
            VictoryCallback::Music(EndingMusicKind::FadeOut, 0.5, None),
            VictoryCallback::Ui(EndingUiKind::Banner(Ending::Victory), 3., None),
            VictoryCallback::Admission,
        ];
        for &gain in &report.gains {
            callbacks.push(VictoryCallback::Gain(GainNotice::new(
                gain, gains, data, start,
            )?));
        }
        if report.money_gained > 0 {
            callbacks.push(VictoryCallback::Reward(RewardNotice::new(
                Reward::Money(report.money_gained),
                rewards,
                data,
                start,
            )?));
        }
        for &(id, count) in &report.items {
            callbacks.push(VictoryCallback::Reward(RewardNotice::new(
                Reward::Item { id, count },
                rewards,
                data,
                start,
            )?));
        }
        callbacks.extend([
            VictoryCallback::Ui(EndingUiKind::Wait, 5., None),
            VictoryCallback::Music(EndingMusicKind::Restore, 0.2, None),
            VictoryCallback::Ui(EndingUiKind::FadeOut, 1., None),
        ]);
        Ok(Self {
            group,
            panel,
            tasks: callbacks
                .into_iter()
                .map(|callback| VictoryTask {
                    callback,
                    activated: false,
                })
                .collect(),
        })
    }

    pub fn panel(&self) -> &ExpPanel {
        &self.panel
    }

    pub fn gain_notice(&self, index: usize) -> Option<&GainNotice> {
        match &self.tasks.get(index)?.callback {
            VictoryCallback::Gain(notice) => Some(notice),
            _ => None,
        }
    }

    pub fn reward_notice(&self, index: usize) -> Option<&RewardNotice> {
        match &self.tasks.get(index)?.callback {
            VictoryCallback::Reward(notice) => Some(notice),
            _ => None,
        }
    }

    /// UI leaf tasks continue independently after result-card admission ends.
    pub fn advance_rows_to(&mut self, now: f32, group_valid: bool) -> Result<ExpRowsStep> {
        self.panel.advance_rows_to(now, group_valid)
    }

    pub fn advance_gauges(&mut self, delta: f32, group_valid: bool) -> Result<()> {
        self.panel.advance_gauges(delta, group_valid)
    }

    pub fn advance_to(
        &mut self,
        now: f32,
        input: EndingUiInput,
        manage_music: bool,
        group_valid: bool,
        music: &mut EndingMusicState,
    ) -> Result<VictoryGroupStep> {
        let mut events = Vec::new();
        let tasks = &mut self.tasks;
        let panel = &mut self.panel;
        self.group.advance_to(
            now,
            input.cancelled,
            group_valid,
            |index, start, cancelled| {
                let task = &mut tasks[index];
                if !task.activated {
                    match &mut task.callback {
                        VictoryCallback::Ui(kind, duration, task) => {
                            *task = Some(EndingUiTask::new(*kind, start, *duration, [0; 3])?);
                        }
                        VictoryCallback::Music(kind, duration, task) => {
                            *task = Some(EndingMusicTask::new(*kind, start, *duration)?);
                        }
                        VictoryCallback::Admission => panel.activate_at(start)?,
                        VictoryCallback::Gain(notice) => notice.activate_at(start)?,
                        VictoryCallback::Reward(notice) => notice.activate_at(start)?,
                    }
                    task.activated = true;
                }
                let input = EndingUiInput {
                    pressed: input.pressed,
                    cancelled,
                    ..Default::default()
                };
                let (event, finished) = match &mut task.callback {
                    VictoryCallback::Ui(_, _, task) => {
                        let step = task.as_mut().unwrap().advance_to(now, input, true)?;
                        let finished = step.finished;
                        (VictoryEvent::Ui(step), finished)
                    }
                    VictoryCallback::Music(_, _, task) => {
                        let step = task.as_mut().unwrap().advance_to(
                            now,
                            manage_music,
                            cancelled,
                            true,
                            music,
                        )?;
                        let finished = step.finished;
                        (VictoryEvent::Music(step), finished)
                    }
                    VictoryCallback::Admission => {
                        let step = panel.advance_admission_to(now, input, true)?;
                        let finished = step.finished;
                        (VictoryEvent::Ui(step), finished)
                    }
                    VictoryCallback::Gain(notice) => {
                        let step = notice.advance_to(now, input, true)?;
                        let finished = step.finished;
                        (VictoryEvent::Gain { index, step }, finished)
                    }
                    VictoryCallback::Reward(notice) => {
                        let step = notice.advance_to(now, input, true)?;
                        let finished = step.finished;
                        (VictoryEvent::Reward { index, step }, finished)
                    }
                };
                events.push(event);
                Ok(finished)
            },
        )?;
        Ok(VictoryGroupStep {
            events,
            active: self.group.active(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::openpal3::{
        combat::{
            ending_exp::ExpCharacter,
            ending_gains::{Gain, GainEvent, GainPanel},
            ending_music::MusicCommand,
        },
        loaders::stats::test_data,
        states::stats::Resources,
    };

    fn report() -> SettlementReport {
        SettlementReport {
            pending_experience: [10, 0, 0, 0, 0],
            applied_experience: [10, 0, 0, 0, 0],
            levels: [2, 0, 0, 0, 0],
            money_gained: 0,
            items: Vec::new(),
            learned_spells: Vec::new(),
            gains: Vec::new(),
            result_cards: [
                Some(ExpCharacter {
                    level: 2,
                    earned_experience: 10,
                    current: Resources {
                        hp: 50,
                        qi: 0,
                        mp: 0,
                    },
                    maximum: Resources {
                        hp: 100,
                        qi: 0,
                        mp: 0,
                    },
                    spell_uses: [0; 6],
                    conditions: [false; 5],
                }),
                None,
                None,
                None,
                None,
            ],
        }
    }

    fn labels() -> (GainLabels, RewardLabels) {
        (
            GainLabels::parse(
                "Jingtian $A&\nXuejian $B&\nLongkui $C&\nZixuan $D&\nChangqing $E&\
                 \nLevel $Lv&\nLevelup $Up&\nMastered $Learned&",
            )
            .unwrap(),
            RewardLabels::parse("GetItem $Get&\nMoney $Gold&").unwrap(),
        )
    }

    #[test]
    fn victory_group_keeps_cards_and_ui_clocks_after_cancelled_admission() {
        let (gains, rewards) = labels();
        let mut report = report();
        report.gains.push(Gain::Level { role: 0, level: 2 });
        report.money_gained = 12;
        let before = report.clone();
        let mut ending =
            VictoryPresentation::new(17., &report, &gains, &rewards, &test_data()).unwrap();
        let mut music = EndingMusicState::default();
        let cancelled = EndingUiInput {
            cancelled: true,
            ..Default::default()
        };
        assert!(
            ending
                .advance_to(17., cancelled, false, false, &mut music)
                .is_err()
        );
        assert!(!ending.panel().visible());
        let step = ending
            .advance_to(17., cancelled, false, true, &mut music)
            .unwrap();
        assert!(matches!(
            &step.events[..],
            [VictoryEvent::Music(_), VictoryEvent::Ui(_)]
        ));
        let step = ending
            .advance_to(17.25, cancelled, false, true, &mut music)
            .unwrap();
        assert!(matches!(
            &step.events[..],
            [VictoryEvent::Ui(_), VictoryEvent::Ui(_)]
        ));
        assert!(ending.panel().visible());
        assert_eq!(ending.panel().rows()[0].experience, None);
        let step = ending
            .advance_to(17.5, cancelled, false, true, &mut music)
            .unwrap();
        assert!(matches!(
            &step.events[..],
            [VictoryEvent::Ui(_), VictoryEvent::Gain { index: 3, .. }]
        ));
        assert_eq!(ending.panel().rows()[0].position, [0, -256]);
        // The first UI dispatch, not group activation or admission, starts
        // the counter and entrance clocks.
        assert!(ending.advance_rows_to(18., true).unwrap().events.is_empty());
        ending.advance_gauges(0.5, true).unwrap();
        assert_eq!(ending.panel().rows()[0].gauges[0].displayed_value(), 22);
        ending.advance_rows_to(19., true).unwrap();
        assert_eq!(ending.panel().rows()[0].experience, Some(5));
        for now in [18., 18.25, 18.5, 18.75, 19., 19.25] {
            ending
                .advance_to(now, cancelled, false, true, &mut music)
                .unwrap();
        }
        assert!(!ending.group.active());
        assert!(ending.panel().visible());
        ending.advance_rows_to(20., true).unwrap();
        assert_eq!(ending.panel().rows()[0].experience, Some(10));
        assert_eq!(report, before);
        assert!(ending.advance_gauges(1., false).is_err());
    }

    #[test]
    fn victory_group_preflights_all_notices_and_rejects_native_capacity_overflow() {
        let (gains, rewards) = labels();
        let mut report = report();
        report.items.push((0, 1));
        assert!(VictoryPresentation::new(0., &report, &gains, &rewards, &test_data()).is_err());
        report.items.clear();
        report.gains.push(Gain::Level { role: 5, level: 2 });
        assert!(VictoryPresentation::new(0., &report, &gains, &rewards, &test_data()).is_err());
        report.gains = vec![Gain::Level { role: 0, level: 2 }; 27];
        assert!(VictoryPresentation::new(0., &report, &gains, &rewards, &test_data()).is_err());
        report.gains.truncate(26);
        assert!(VictoryPresentation::new(0., &report, &gains, &rewards, &test_data()).is_ok());
    }

    #[test]
    #[ignore = "requires PAL3_VICTORY_GROUP_ORACLE and PAL3_ASSET_PATH"]
    fn victory_group_matches_original_composed_callbacks_and_retirement() {
        use crate::openpal3::loaders::stats::test_data_with_combat_items;
        use common::store_ext::StoreExt2;
        use fileformats::pal3::gdb::{ItemDefinition, read_magic};
        let oracle: serde_json::Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_VICTORY_GROUP_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        let vfs = packfs::init_virtual_fs(std::env::var("PAL3_ASSET_PATH").unwrap(), None);
        let language = vfs
            .read_to_end_from_gbk("/basedata/basedata/datascript/lang.txt")
            .unwrap();
        let gains = GainLabels::parse(&language).unwrap();
        let rewards = RewardLabels::parse(&language).unwrap();
        let database = vfs
            .read_to_end("/basedata/basedata/cbdata/PAL3_Softstar.gdb")
            .unwrap();
        let data = test_data_with_combat_items(
            &[],
            &read_magic(&database).unwrap(),
            &[ItemDefinition {
                id: 1234,
                name: "Herb".into(),
                ..Default::default()
            }],
        );
        let mut frames = 0;
        for case in oracle["cases"].as_array().unwrap() {
            let mut report = report();
            report.gains = case["gains"]
                .as_array()
                .unwrap()
                .iter()
                .map(|gain| {
                    let role = gain[1].as_i64().unwrap() as i32;
                    let value = gain[2].as_i64().unwrap();
                    match gain[0].as_str().unwrap() {
                        "level" => Gain::Level {
                            role,
                            level: value as i32,
                        },
                        "learned" => Gain::LearnedSpell {
                            role,
                            spell: value as u32,
                        },
                        "rank" => Gain::SpellLevel {
                            role,
                            spell: value as u32,
                            level: gain[3].as_u64().unwrap() as u8,
                        },
                        _ => panic!("Unknown gain"),
                    }
                })
                .collect();
            if case["loot"].as_bool().unwrap() {
                report.money_gained = 12;
                report.items = vec![(1234, 1), (1234, 2)];
            }
            let before = report.clone();
            let mut ending = VictoryPresentation::new(
                case["start"].as_f64().unwrap() as f32,
                &report,
                &gains,
                &rewards,
                &data,
            )
            .unwrap();
            let mut music = EndingMusicState::default();
            let mut fade = [0; 4];
            for frame in case["frames"].as_array().unwrap() {
                let step = ending
                    .advance_to(
                        frame["now"].as_f64().unwrap() as f32,
                        EndingUiInput {
                            pressed: frame["pressed"].as_bool().unwrap(),
                            cancelled: frame["cancel"].as_bool().unwrap(),
                            ..Default::default()
                        },
                        case["enabled"].as_bool().unwrap(),
                        true,
                        &mut music,
                    )
                    .unwrap();
                assert_eq!(step.active, frame["active"].as_bool().unwrap(), "{case}");
                let native = frame["events"].as_array().unwrap();
                assert_eq!(step.events.len(), native.len(), "{case}");
                for (event, native) in step.events.iter().zip(native) {
                    let index = native["index"].as_u64().unwrap() as usize;
                    let mut expected = native["events"].as_array().unwrap().clone();
                    let mut events = Vec::new();
                    match event {
                        VictoryEvent::Music(step) => {
                            assert!(matches!(
                                ending.tasks[index].callback,
                                VictoryCallback::Music(..)
                            ));
                            for command in step.commands() {
                                events.push(match *command {
                                    MusicCommand::Gain(gain) => serde_json::json!(["gain", gain]),
                                    MusicCommand::StopStream(index) => {
                                        serde_json::json!(["stop", index])
                                    }
                                });
                            }
                        }
                        VictoryEvent::Gain {
                            index: actual,
                            step,
                        } => {
                            assert_eq!(index, *actual);
                            let notice = ending.gain_notice(index).unwrap();
                            let widget = match notice.panel() {
                                GainPanel::Plain => 0,
                                GainPanel::Wind => 1,
                                GainPanel::Thunder => 2,
                                GainPanel::Water => 3,
                                GainPanel::Fire => 4,
                                GainPanel::Earth => 5,
                                GainPanel::Mixed => 6,
                            };
                            if expected.first().is_some_and(|event| event[0] == "text") {
                                assert_eq!(
                                    expected.remove(0),
                                    serde_json::json!(["text", widget, notice.text()])
                                );
                            }
                            for event in &step.events {
                                events.push(match event {
                                    GainEvent::Visible(visible) => {
                                        serde_json::json!(["visible", widget, visible])
                                    }
                                    GainEvent::Sound(sound) => {
                                        serde_json::json!(["sound", sound.name])
                                    }
                                });
                            }
                        }
                        VictoryEvent::Reward {
                            index: actual,
                            step,
                        } => {
                            assert_eq!(index, *actual);
                            let notice = ending.reward_notice(index).unwrap();
                            if expected.first().is_some_and(|event| event[0] == "text") {
                                assert_eq!(
                                    expected.remove(0),
                                    serde_json::json!(["text", 7, notice.text()])
                                );
                            }
                            if let Some(visible) = step.reward_notice {
                                events.push(serde_json::json!(["visible", 7, visible]));
                            }
                        }
                        VictoryEvent::Ui(step) => {
                            assert!(matches!(
                                ending.tasks[index].callback,
                                VictoryCallback::Ui(..) | VictoryCallback::Admission
                            ));
                            if let Some((ending, visible)) = step.banner {
                                events.push(serde_json::json!([
                                    "banner",
                                    ending == Ending::Victory,
                                    visible
                                ]));
                            }
                            for (name, hidden) in [
                                ("party_ui", step.hide_party_ui),
                                ("command_ui", step.hide_command_ui),
                            ] {
                                if hidden {
                                    events.push(serde_json::json!([name, false]));
                                }
                            }
                            if step.clear_commands {
                                events.push(serde_json::json!(["clear_commands"]));
                            }
                            if step.show_rewards {
                                events.push(serde_json::json!(["cards", true]));
                            }
                            if let Some(sound) = &step.sound {
                                events.push(serde_json::json!(["sound", sound.name]));
                            }
                            if let Some(rgba) = step.fade {
                                fade = rgba;
                            }
                            events.sort_by_key(ToString::to_string);
                            expected.sort_by_key(ToString::to_string);
                        }
                    }
                    assert_eq!(events, expected, "callback {index}: {case}");
                }
                assert_eq!(serde_json::json!(fade), frame["fade"], "{case}");
                frames += 1;
            }
            assert_eq!(report, before);
        }
        assert!(frames > 0);
    }

    #[test]
    fn ending_group_retires_after_callbacks_and_rejects_stale_ownership() {
        let mut group = EndingGroup::new(17., &[-1.; 3]).unwrap();
        let mut calls = Vec::new();
        assert!(
            group
                .advance_to(17., true, false, |_, _, _| panic!())
                .is_err()
        );
        group
            .advance_to(17., false, true, |index, start, cancelled| {
                calls.push((index, start, cancelled));
                Ok(true)
            })
            .unwrap();
        assert_eq!(calls, [(0, 17., false), (1, 17., false), (2, 17., false)]);
        assert!(group.active());
        assert!(
            group
                .advance_to(16., false, true, |_, _, _| panic!())
                .is_err()
        );
        group
            .advance_to(17., false, true, |_, _, _| panic!())
            .unwrap();
        assert!(!group.active());
        group
            .advance_to(18., false, true, |_, _, _| panic!())
            .unwrap();
    }

    #[test]
    fn ending_group_delay_is_strict_and_can_overlap_its_predecessor() {
        let mut group = EndingGroup::new(0., &[-1., 0.5, -1.]).unwrap();
        let mut calls = Vec::new();
        for now in [0., 0.5, 0.75] {
            group
                .advance_to(now, now == 0.5, true, |index, start, cancelled| {
                    calls.push((index, start, cancelled));
                    Ok(index > 0)
                })
                .unwrap();
        }
        assert_eq!(
            calls,
            [
                (0, 0., false),
                (0, 0., true),
                (0, 0., true),
                (1, 0.75, true),
                (2, 0.75, true),
            ]
        );
        assert!(group.active());
        group
            .advance_to(1., false, true, |index, _, _| {
                assert_eq!(index, 0);
                Ok(true)
            })
            .unwrap();
        assert!(!group.active());
    }

    #[test]
    fn ending_group_defeat_composes_real_callbacks_without_a_fixed_timeout() {
        let mut ending = DefeatPresentation::new(0.).unwrap();
        let mut music = EndingMusicState::default();
        for now in [0., 0.5] {
            let step = ending
                .advance_to(now, EndingUiInput::default(), true, true, &mut music)
                .unwrap();
            assert!(step.active);
            assert!(matches!(&step.events[..], [EndingEvent::Music(_)]));
        }
        let step = ending
            .advance_to(0.75, EndingUiInput::default(), true, true, &mut music)
            .unwrap();
        let [EndingEvent::Music(fade), EndingEvent::Ui(banner)] = &step.events[..] else {
            panic!("Expected music completion before banner admission");
        };
        assert_eq!(
            fade.commands(),
            &[
                MusicCommand::Gain(0.),
                MusicCommand::StopStream(1),
                MusicCommand::StopStream(0),
                MusicCommand::StopStream(2),
            ]
        );
        assert_eq!(banner.banner, Some((Ending::Defeat, true)));
        let step = ending
            .advance_to(
                1.,
                EndingUiInput {
                    pressed: true,
                    ..Default::default()
                },
                true,
                true,
                &mut music,
            )
            .unwrap();
        let [EndingEvent::Ui(banner), EndingEvent::Ui(curtain)] = &step.events[..] else {
            panic!("Expected banner dismissal and curtain initialization");
        };
        assert_eq!(banner.banner, Some((Ending::Defeat, false)));
        assert!(curtain.fade.is_none());
        let step = ending
            .advance_to(2., EndingUiInput::default(), true, true, &mut music)
            .unwrap();
        assert!(matches!(&step.events[..], [EndingEvent::Ui(_)]));
        let step = ending
            .advance_to(2.25, EndingUiInput::default(), true, true, &mut music)
            .unwrap();
        let [EndingEvent::Ui(curtain), EndingEvent::Music(restore)] = &step.events[..] else {
            panic!("Expected opaque curtain before restore");
        };
        assert_eq!(curtain.fade, Some([0, 0, 0, 255]));
        assert_eq!(restore.commands(), &[MusicCommand::Gain(1.)]);
        let step = ending
            .advance_to(2.5, EndingUiInput::default(), true, true, &mut music)
            .unwrap();
        assert!(step.active);
        let step = ending
            .advance_to(2.75, EndingUiInput::default(), true, true, &mut music)
            .unwrap();
        assert!(!step.active);
        assert!(step.events.is_empty());
    }

    #[test]
    #[ignore = "requires PAL3_ENDING_GROUP_ORACLE from the original executable"]
    fn ending_group_matches_original_activation_cancellation_and_retirement() {
        let data: serde_json::Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_ENDING_GROUP_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        let mut frames = 0;
        for case in data["cases"].as_array().unwrap() {
            let delays: Vec<_> = case["delays"]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v.as_f64().unwrap() as f32)
                .collect();
            let mut group =
                EndingGroup::new(case["start"].as_f64().unwrap() as f32, &delays).unwrap();
            let mut calls = vec![0; delays.len()];
            for frame in case["frames"].as_array().unwrap() {
                let mut events = Vec::new();
                group
                    .advance_to(
                        frame["now"].as_f64().unwrap() as f32,
                        frame["cancel"].as_bool().unwrap(),
                        true,
                        |index, start, cancelled| {
                            calls[index] += 1;
                            events.push(serde_json::json!({
                                "index": index, "start": start, "cancelled": cancelled
                            }));
                            Ok(calls[index] >= case["required"][index].as_u64().unwrap())
                        },
                    )
                    .unwrap();
                assert_eq!(events, *frame["events"].as_array().unwrap(), "{case}");
                assert_eq!(group.active(), frame["active"].as_bool().unwrap());
                assert_eq!(i64::from(group.active()), frame["count"].as_i64().unwrap());
                let states: Vec<_> = if group.active() {
                    group
                        .tasks
                        .iter()
                        .map(|task| match task.phase {
                            Phase::Waiting => 2,
                            Phase::Running => 3,
                            Phase::Finished => 4,
                        })
                        .collect()
                } else {
                    Vec::new()
                };
                assert_eq!(serde_json::json!(states), frame["states"], "{case}");
                frames += 1;
            }
        }
        assert!(frames > 0);
    }

    #[test]
    #[ignore = "requires PAL3_ENDING_GROUP_ORACLE from the original executable and DLL"]
    fn ending_group_defeat_matches_original_composed_ui_music_and_cleanup() {
        let data: serde_json::Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_ENDING_GROUP_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        let mut frames = 0;
        for case in data["defeats"].as_array().unwrap() {
            let mut ending =
                DefeatPresentation::new(case["start"].as_f64().unwrap() as f32).unwrap();
            let mut music = EndingMusicState::default();
            let mut fade = [0; 4];
            for frame in case["frames"].as_array().unwrap() {
                let step = ending
                    .advance_to(
                        frame["now"].as_f64().unwrap() as f32,
                        EndingUiInput {
                            pressed: frame["pressed"].as_bool().unwrap(),
                            cancelled: frame["cancel"].as_bool().unwrap(),
                            ..Default::default()
                        },
                        case["enabled"].as_bool().unwrap(),
                        true,
                        &mut music,
                    )
                    .unwrap();
                assert_eq!(step.active, frame["active"].as_bool().unwrap(), "{case}");
                let native_events = frame["events"].as_array().unwrap();
                assert_eq!(step.events.len(), native_events.len(), "{case}");
                for (event, native) in step.events.iter().zip(native_events) {
                    let mut events = Vec::new();
                    match event {
                        EndingEvent::Music(step) => {
                            assert!([0, 3].contains(&native["index"].as_u64().unwrap()));
                            for command in step.commands() {
                                events.push(match *command {
                                    MusicCommand::Gain(gain) => serde_json::json!(["gain", gain]),
                                    MusicCommand::StopStream(index) => {
                                        serde_json::json!(["stop", index])
                                    }
                                });
                            }
                            assert_eq!(serde_json::json!(events), native["events"]);
                        }
                        EndingEvent::Ui(step) => {
                            assert!([1, 2].contains(&native["index"].as_u64().unwrap()));
                            if let Some((ending, visible)) = step.banner {
                                events.push(serde_json::json!([
                                    "banner",
                                    ending == Ending::Victory,
                                    visible
                                ]));
                            }
                            for (kind, hidden) in [
                                ("party_ui", step.hide_party_ui),
                                ("command_ui", step.hide_command_ui),
                            ] {
                                if hidden {
                                    events.push(serde_json::json!([kind, false]));
                                }
                            }
                            if step.clear_commands {
                                events.push(serde_json::json!(["clear_commands"]));
                            }
                            if let Some(sound) = &step.sound {
                                events.push(serde_json::json!(["sound", sound.name]));
                            }
                            if let Some(rgba) = step.fade {
                                fade = rgba;
                            }
                            // Compare UI requests within each callback, retaining
                            // exact callback and music-command ordering.
                            events.sort_by_key(ToString::to_string);
                            let mut native = native["events"].as_array().unwrap().clone();
                            native.sort_by_key(ToString::to_string);
                            assert_eq!(events, native);
                        }
                    }
                }
                assert_eq!(serde_json::json!(fade), frame["fade"], "{case}");
                frames += 1;
            }
        }
        assert!(frames > 0);
    }
}
