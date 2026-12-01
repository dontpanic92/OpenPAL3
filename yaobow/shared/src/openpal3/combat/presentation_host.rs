use crate::openpal3::scene::RoleController;
use anyhow::{Context, Result, bail};
use radiance::{
    comdef::{IEntityExt, ISceneExt},
    components::mesh::AnimatedMeshComponent,
};

use super::{
    actor_tasks::{ActorTaskCallback, ActorTaskMode, ActorTaskQueue},
    ai::EnemyAiProfile,
    arena::{BattleArena, rest_yaw},
    camera::EntryCamera,
    casting::{CastingAnimation, SpellTiming, enemy_cast_animation},
    casting_presentation::{CastingPresentation, CastingStep},
    commands::{
        ActionId, AttackMarkers, BattleCommands, CommandError, CommandEvent, TurnGates, TurnReport,
    },
    ending_exp::ExpRowsStep,
    ending_music::EndingMusicState,
    ending_presentation::{BattleEndingHost, EndingHostStep},
    ending_ui::EndingUiInput,
    guard_presentation::{GuardPresentation, GuardStep},
    lifecycle::{BattleTerminal, TerminalPhase, TerminalSignals},
    melee_presentation::{MeleePresentation, MeleeStep, Phase},
    movement::apply_heading,
    reaction_presentation::{HitReaction, ReactionStep},
    settlement::SettlementReport,
    timeline::ACTOR_SLOTS,
    ui::{BattleUi, BattleUiCommand},
};

#[derive(Default)]
pub struct PresentationHostStep {
    pub entry_finished: bool,
    pub melees: Vec<(usize, MeleeStep)>,
    pub guards: Vec<(usize, GuardStep)>,
    pub casts: Vec<(usize, CastingStep)>,
    pub reactions: Vec<(usize, ReactionStep)>,
    pub disabled: [bool; ACTOR_SLOTS],
    pub ending: Option<EndingHostStep>,
    pub turns: Option<TurnReport>,
    pub ui_command: Option<Result<ActionId, CommandError>>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::openpal3::{
        asset_manager::AssetManager,
        combat::{battle::BattleState, magic::SpellTargets, timeline::Opening},
        scene::mechanism_tests::{UnusedFactory, live_admission_host},
    };
    use std::rc::Rc;

    fn casting_host(assets: Rc<AssetManager>, source: usize) -> Box<BattlePresentationHost> {
        let mut host = Box::new(live_admission_host(assets.clone(), source, 0));
        let actors = std::array::from_fn(|slot| {
            host.commands
                .battle()
                .actor(slot)
                .cloned()
                .map(|mut actor| {
                    actor.attributes.mp = 10000;
                    actor.vitals.maximum.mp = 10000;
                    actor.vitals.current.mp = 10000;
                    actor
                })
        });
        host.commands = BattleCommands::new(BattleState::new(actors, Opening::EnemiesReady, 1, 0));
        host.commands.set_running(true);
        host.enable_trial_casting(&assets).unwrap();
        host
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH and PAL3_ROUND_CAST_ORACLE; CPU terminal boundary only"]
    fn shipped_casting_trial_terminal_matches_native_round_limit_boundary() {
        use crate::openpal3::combat::{lifecycle::BattleSettings, timeline::READY_THRESHOLD};
        let native: serde_json::Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_ROUND_CAST_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        let assets = Rc::new(AssetManager::new(
            Rc::new(UnusedFactory),
            Rc::new(packfs::init_virtual_fs(
                std::env::var("PAL3_ASSET_PATH").unwrap(),
                None,
            )),
        ));
        let data = assets.stats_data();
        for case in native["cases"].as_array().unwrap() {
            let source = case["source"].as_u64().unwrap() as usize;
            let spell = case["spell"].as_u64().unwrap() as u32;
            let stage = case["stage"].as_str().unwrap();
            let mut host = casting_host(assets.clone(), source);
            let profile = EnemyAiProfile::from_role(data.combat_role(706).unwrap());
            let id = host
                .commands
                .queue_enemy_spell(source, &profile, spell, SpellTargets::Single(0), &data)
                .unwrap();
            host.queued[source] = Some(id);
            if stage != "queued" {
                host.advance(0.).unwrap();
            }
            if matches!(stage, "casting" | "effect_due") {
                host.commands
                    .battle_mut_for_test()
                    .timeline_mut()
                    .set_progress(source, 0, READY_THRESHOLD, true);
                for _ in 0..3 {
                    host.advance(0.125).unwrap();
                    host.arena.scene.update(0.125);
                }
                assert!(host.casts[source].is_some());
            }
            if case["blocking"].as_bool().unwrap() {
                host.commands
                    .battle_mut_for_test()
                    .timeline_mut()
                    .set_progress(0, READY_THRESHOLD, 0, false);
                host.queue_attack(0, source).unwrap();
            }
            let mut terminal = BattleTerminal::new(BattleSettings {
                max_rounds: 1,
                must_fail: case["must_fail"].as_bool().unwrap(),
                ..Default::default()
            });
            let selected = terminal.select(
                host.commands.battle(),
                TerminalSignals {
                    rounds: 1,
                    blocking_hit_group: host.trial_terminal_blocked(),
                    victory_group_active: false,
                    active_presentations: 0,
                },
            );
            assert_eq!(selected.is_some(), case["mode"] == 5, "{case}");
            assert!(host.commands.spell_action(id).is_ok());
            assert!(host.has_pending_presentations());
            if selected.is_some() {
                assert_eq!(terminal.phase(), TerminalPhase::Victory);
                assert!(
                    !case["cancelled"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|v| v == true)
                );
            }
            if stage == "effect_due" {
                let before = host
                    .commands
                    .battle()
                    .actor(source)
                    .unwrap()
                    .vitals
                    .current
                    .mp;
                let mut boundary = BattleTerminal::new(BattleSettings {
                    max_rounds: 0,
                    must_fail: case["must_fail"].as_bool().unwrap(),
                    ..Default::default()
                });
                host.set_max_rounds(0);
                let step = host.advance_trial(2., &mut boundary).unwrap();
                if selected.is_some() {
                    assert_eq!(boundary.phase(), TerminalPhase::Victory);
                    assert!(step.casts.is_empty());
                    assert_eq!(
                        host.commands
                            .battle()
                            .actor(source)
                            .unwrap()
                            .vitals
                            .current
                            .mp,
                        before,
                    );
                    assert!(
                        !host
                            .commands
                            .battle()
                            .actor(0)
                            .unwrap()
                            .poison
                            .active
                            .iter()
                            .any(|&v| v)
                    );
                    assert_eq!(case["late_packets"], 1);
                } else {
                    assert_eq!(boundary.phase(), TerminalPhase::Fighting);
                    assert!(step.casts.iter().any(|(_, cast)| {
                        cast.callback
                            .as_ref()
                            .is_some_and(|step| step.effect.is_some())
                    }));
                    assert_eq!(
                        host.commands
                            .battle()
                            .actor(source)
                            .unwrap()
                            .vitals
                            .current
                            .mp,
                        before - data.magic(spell).unwrap().mp_cost,
                    );
                }
            }
        }
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH and PAL3_CAST_GROUP_ORACLE; controlled model-over events"]
    fn shipped_casting_group_matches_original_ownership_and_callback_clocks() {
        use crate::openpal3::combat::timeline::READY_THRESHOLD;
        let native: serde_json::Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_CAST_GROUP_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        let assets = Rc::new(AssetManager::new(
            Rc::new(UnusedFactory),
            Rc::new(packfs::init_virtual_fs(
                std::env::var("PAL3_ASSET_PATH").unwrap(),
                None,
            )),
        ));
        let data = assets.stats_data();
        let links = assets.combat_effect_links();
        for case in native["cases"].as_array().unwrap() {
            let source = case["source"].as_u64().unwrap() as usize;
            let spell = case["spell"].as_u64().unwrap() as u32;
            let variant = case["variant"].as_str().unwrap();
            let mut host = casting_host(assets.clone(), source);
            let profile = EnemyAiProfile::from_role(data.combat_role(706).unwrap());
            let id = host
                .commands
                .queue_enemy_spell(source, &profile, spell, SpellTargets::Single(0), &data)
                .unwrap();
            host.commands.advance_to(0.).unwrap();
            host.commands
                .battle_mut_for_test()
                .timeline_mut()
                .set_progress(source, 0, READY_THRESHOLD, true);
            host.commands.advance_to(0.).unwrap();
            let entity = host.arena.actor(source).unwrap();
            let mut cast = CastingPresentation::new(
                &mut host.commands,
                id,
                entity.clone(),
                ActorTaskQueue::default(),
                0.,
                &links,
                &data,
            )
            .unwrap();
            let mut effects = 0;
            for (frame, expected) in case["frames"].as_array().unwrap().iter().enumerate() {
                if frame == 4 && variant == "hit" {
                    cast.receive_damage(&host.commands).unwrap();
                }
                if frame == 4 && variant == "death" {
                    while host
                        .commands
                        .battle()
                        .actor(source)
                        .unwrap()
                        .vitals
                        .current
                        .hp
                        > 0
                    {
                        host.commands
                            .battle_mut_for_test()
                            .resolve_physical(0, source)
                            .unwrap();
                    }
                    host.commands.normalize_resources();
                }
                if matches!(frame, 6 | 8) {
                    entity.update(10.);
                    entity.update(0.);
                }
                let step = cast
                    .advance(
                        &mut host.commands,
                        expected["now"].as_f64().unwrap() as f32,
                        [true; ACTOR_SLOTS],
                        &data,
                    )
                    .unwrap();
                effects += usize::from(
                    step.callback
                        .as_ref()
                        .is_some_and(|step| step.effect.is_some()),
                );
                let label = format!("{source}/{spell}/{variant}/{frame}");
                assert_eq!(
                    step.finished,
                    !expected["command_active"].as_bool().unwrap(),
                    "{label}"
                );
                assert_eq!(
                    cast.actor_idle(),
                    expected["tasks"].as_u64().unwrap() == 0,
                    "{label}"
                );
                assert_eq!(
                    effects as u64,
                    expected["effects"].as_u64().unwrap(),
                    "{label}"
                );
                assert_eq!(
                    host.commands.spell_action(id).is_ok(),
                    !step.finished,
                    "{label}"
                );
            }
            host.arena.scene.unload();
        }
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH; real actor playback and CPU scene, not GPU rendering"]
    fn shipped_casting_host_preserves_poison_costs_interruptions_and_death() {
        let assets = Rc::new(AssetManager::new(
            Rc::new(UnusedFactory),
            Rc::new(packfs::init_virtual_fs(
                std::env::var("PAL3_ASSET_PATH").unwrap(),
                None,
            )),
        ));
        let data = assets.stats_data();
        for source in [5, 10] {
            for spell in [207, 215] {
                for variant in [
                    "normal",
                    "before_pose",
                    "after_pose",
                    "double_hit",
                    "death",
                    "death_at_effect",
                ] {
                    let mut host = casting_host(assets.clone(), source);
                    let profile = EnemyAiProfile::from_role(data.combat_role(706).unwrap());
                    let id = host
                        .commands
                        .queue_enemy_spell(source, &profile, spell, SpellTargets::Single(0), &data)
                        .unwrap();
                    host.queued[source] = Some(id);
                    let mut starts = 0;
                    let mut effects = 0;
                    let mut injected = false;
                    let mut poisoned = false;
                    let mut callback_start = None;
                    for _ in 0..1200 {
                        if variant == "death_at_effect"
                            && !injected
                            && callback_start.is_some_and(|start| {
                                let next = (f64::from(host.time) + 1. / 60.) as f32;
                                next - start
                                    >= assets.combat_effect_links().get(spell).unwrap().effect_time
                            })
                        {
                            while host
                                .commands
                                .battle()
                                .actor(source)
                                .unwrap()
                                .vitals
                                .current
                                .hp
                                > 0
                            {
                                host.commands
                                    .battle_mut_for_test()
                                    .resolve_physical(0, source)
                                    .unwrap();
                            }
                            // Leave enabled stale, as a marker earlier in the host scan does.
                            host.receive_damage(source).unwrap();
                            injected = true;
                        }
                        let step = host.advance(1. / 60.).unwrap_or_else(|error| {
                            panic!("{source}/{spell}/{variant}: {error:#}")
                        });
                        for (_, cast) in &step.casts {
                            if cast.callback.is_some() {
                                callback_start.get_or_insert(host.time);
                            }
                            starts += usize::from(cast.animation_started);
                            if let Some(effect) =
                                cast.callback.as_ref().and_then(|step| step.effect.as_ref())
                            {
                                effects += 1;
                                assert_eq!(effect.mp_change, -data.magic(spell).unwrap().mp_cost);
                                assert!(effect.targets[0].poison_changed);
                                assert_eq!(effect.targets[0].hp_change, 0);
                                assert!(
                                    host.commands.battle().actor(0).unwrap().poison.active
                                        [if spell == 207 { 0 } else { 3 }]
                                );
                                poisoned = true;
                                assert!(
                                    host.has_pending_presentations(),
                                    "packet is not group retirement"
                                );
                            }
                        }
                        let before_pose = host.casts[source].is_some() && starts == 0;
                        if !injected
                            && ((variant == "before_pose" && before_pose)
                                || (matches!(variant, "after_pose" | "double_hit" | "death")
                                    && starts > 0))
                        {
                            for _ in 0..if variant == "double_hit" { 2 } else { 1 } {
                                host.commands
                                    .battle_mut_for_test()
                                    .resolve_physical(0, source)
                                    .unwrap();
                                if variant == "death" {
                                    while host
                                        .commands
                                        .battle()
                                        .actor(source)
                                        .unwrap()
                                        .vitals
                                        .current
                                        .hp
                                        > 0
                                    {
                                        host.commands
                                            .battle_mut_for_test()
                                            .resolve_physical(0, source)
                                            .unwrap();
                                    }
                                }
                                host.commands.normalize_resources();
                                host.receive_damage(source).unwrap();
                            }
                            injected = true;
                        }
                        host.arena.scene.update(1. / 60.);
                        if !host.has_pending_presentations() {
                            break;
                        }
                    }
                    assert!(
                        !host.has_pending_presentations(),
                        "{source}/{spell}/{variant}"
                    );
                    assert_eq!(
                        host.commands.spell_action(id),
                        Err(CommandError::UnknownAction)
                    );
                    assert_eq!(
                        effects,
                        usize::from(!variant.starts_with("death")),
                        "{source}/{spell}/{variant}"
                    );
                    assert_eq!(poisoned, !variant.starts_with("death"));
                    assert!(starts > 0);
                    assert_eq!(
                        host.commands
                            .battle()
                            .actor(source)
                            .unwrap()
                            .vitals
                            .current
                            .mp,
                        10000 - data.magic(spell).unwrap().mp_cost * effects as i32,
                    );
                    if variant == "normal" {
                        let before = host.commands.battle().actor(0).unwrap().vitals.current.hp;
                        let mut poison_damage = false;
                        let mut reaction = false;
                        for _ in 0..3600 {
                            if !host.has_pending_presentations()
                                && host.commands.ready_actors().any(|slot| slot == 0)
                            {
                                host.queue_attack(0, 5).unwrap();
                            }
                            let step = host.advance(1. / 60.).unwrap();
                            if let Some(turns) = &step.turns {
                                poison_damage |= turns.turns.iter().any(|turn| {
                                    turn.source == 0
                                        && turn.poison.iter().any(|tick| tick.hp_change < 0)
                                });
                            }
                            reaction |=
                                poison_damage && step.reactions.iter().any(|(slot, _)| *slot == 0);
                            host.arena.scene.update(1. / 60.);
                            if reaction {
                                break;
                            }
                        }
                        assert!(
                            poison_damage && reaction,
                            "{source}/{spell}: poison turn/reaction missing"
                        );
                        assert!(
                            host.commands.battle().actor(0).unwrap().vitals.current.hp < before
                        );
                    }
                    host.arena.scene.unload();
                }
            }
        }

        let mut host = casting_host(assets, 5);
        let profile = EnemyAiProfile::from_role(data.combat_role(706).unwrap());
        let id = host
            .commands
            .queue_enemy_spell(5, &profile, 207, SpellTargets::Single(0), &data)
            .unwrap();
        host.queued[5] = Some(id);
        for _ in 0..1200 {
            let step = host.advance(1. / 60.).unwrap();
            if step.casts.iter().any(|(_, step)| step.animation_started) {
                let controller =
                    RoleController::get_role_controller(host.arena.actor(5).unwrap()).unwrap();
                assert!(controller.inner::<RoleController>().try_play_anim(
                    "z1", crate::openpal3::scene::RoleAnimationRepeatMode::Loop,
                ));
                assert!(host.advance(1. / 60.).is_err());
                assert!(host.blocked().is_some());
                assert_eq!(
                    host.commands.battle().actor(5).unwrap().vitals.current.mp,
                    10000
                );
                assert!(
                    !host
                        .commands
                        .battle()
                        .actor(0)
                        .unwrap()
                        .poison
                        .active
                        .contains(&true)
                );
                break;
            }
            host.arena.scene.update(1. / 60.);
        }
        assert!(host.blocked().is_some(), "casting pose never started");
        host.arena.scene.unload();
    }
}

impl PresentationHostStep {
    pub fn play_motion_audio(
        &self,
        state: &mut crate::openpal3::states::global_state::GlobalState,
    ) -> std::io::Result<()> {
        for (_, melee) in &self.melees {
            melee.play_motion_audio(state)?;
        }
        Ok(())
    }
}

/// Actual arena/animation driver for supported ordinary presentations.
/// It neither owns the adventure scene stack nor publishes a battle outcome.
/// Casting without cosmetic VFX is available only through explicit trial admission.
pub struct BattlePresentationHost {
    arena: BattleArena,
    commands: BattleCommands,
    entry: EntryCamera,
    entry_finished: bool,
    time: f32,
    queued: [Option<ActionId>; ACTOR_SLOTS],
    melees: [Option<MeleePresentation>; ACTOR_SLOTS],
    guards: [Option<GuardPresentation>; ACTOR_SLOTS],
    casts: [Option<CastingPresentation>; ACTOR_SLOTS],
    trial_casting: Option<(
        std::rc::Rc<crate::openpal3::loaders::stats::StatsData>,
        std::rc::Rc<fileformats::pal3::effect_link::EffectLinks>,
    )>,
    actor_tasks: [ActorTaskQueue<Phase>; ACTOR_SLOTS],
    reaction_playback: [Option<(u64, u64)>; ACTOR_SLOTS],
    idle_reactions: [Option<HitReaction>; ACTOR_SLOTS],
    guard_idle_playback: [Option<(u64, u64)>; ACTOR_SLOTS],
    ending: Option<BattleEndingHost>,
    blocked: Option<String>,
    ui: BattleUi,
    turns_allowed: bool,
    round_limit_reached: bool,
}

impl BattlePresentationHost {
    pub fn new(
        arena: BattleArena,
        mut commands: BattleCommands,
        mut entry: EntryCamera,
    ) -> Result<Self> {
        for slot in 0..ACTOR_SLOTS {
            match (commands.battle().actor(slot), arena.actor(slot)) {
                (None, None) => continue,
                (Some(actor), Some(entity)) => {
                    if actor.vitals.current.hp <= 0 {
                        bail!("Unsupported initial actor state");
                    }
                    if actor.unsupported_turn_effects {
                        bail!("Unsupported rendered turn effects");
                    }
                    MeleePresentation::preflight_actor(commands.battle(), slot, &entity)?;
                    HitReaction::preflight(commands.battle(), slot, &entity)?;
                }
                _ => bail!("Battle scalar/arena actor mismatch at slot {slot}"),
            }
        }
        let time = commands.battle().timeline().time();
        entry.update_camera(&mut arena.scene.camera_mut(), time)?;
        commands.set_running(false);
        commands.set_active(false);
        Ok(Self {
            arena,
            commands,
            entry,
            entry_finished: false,
            time,
            queued: [None; ACTOR_SLOTS],
            melees: std::array::from_fn(|_| None),
            guards: std::array::from_fn(|_| None),
            casts: std::array::from_fn(|_| None),
            trial_casting: None,
            actor_tasks: std::array::from_fn(|_| ActorTaskQueue::default()),
            reaction_playback: [None; ACTOR_SLOTS],
            idle_reactions: std::array::from_fn(|_| None),
            guard_idle_playback: [None; ACTOR_SLOTS],
            ending: None,
            blocked: None,
            ui: BattleUi::default(),
            turns_allowed: true,
            round_limit_reached: false,
        })
    }

    pub fn arena(&self) -> &BattleArena {
        &self.arena
    }

    pub(crate) fn enable_trial_casting(
        &mut self,
        assets: &crate::openpal3::asset_manager::AssetManager,
    ) -> Result<()> {
        let data = assets.stats_data();
        let links = assets.combat_effect_links();
        let actors = std::array::from_fn(|slot| self.commands.battle().actor(slot).cloned());
        for source in 5..ACTOR_SLOTS {
            let Some(actor) = &actors[source] else {
                continue;
            };
            let role = data
                .combat_role(actor.role_id.context("Missing enemy role")?)
                .context("Unknown enemy role")?;
            let profile = EnemyAiProfile::from_role(role);
            super::ai::choose_offensive_action(
                &actors,
                source,
                &profile,
                &mut super::CombatRng::new(0),
                [true; ACTOR_SLOTS],
                &data,
            )
            .map_err(|error| anyhow::anyhow!("Unsupported trial AI {}: {error:?}", role.id))?;
            for spell_id in profile.spells.into_iter().filter(|&id| id != 0) {
                let spell = data.magic(spell_id).context("Unknown trial spell")?;
                if actors[..5]
                    .iter()
                    .flatten()
                    .any(|actor| actor.vitals.money_shield)
                {
                    bail!("Unsupported trial spell money-shield presentation");
                }
                let targets = match spell.target_mode {
                    3 => super::magic::SpellTargets::Single(
                        (0..5)
                            .find(|&slot| actors[slot].is_some())
                            .context("Missing trial spell target")?,
                    ),
                    4 => super::magic::SpellTargets::Group(std::array::from_fn(|slot| {
                        slot < 5 && actors[slot].is_some()
                    })),
                    _ => bail!("Unsupported trial spell target mode"),
                };
                self.commands
                    .battle()
                    .validate_enemy_spell(source, &profile, spell_id, targets, &data, false)
                    .map_err(|error| {
                        anyhow::anyhow!("Unsupported trial spell {spell_id}: {error:?}")
                    })?;
                let link = links
                    .get(spell_id)
                    .context("Missing authored trial spell timing")?;
                if !(SpellTiming {
                    first_visual: link.stages[0].start_time,
                    second_visual: link.stages[1].start_time,
                    effect: link.effect_time,
                })
                .valid()
                {
                    bail!("Invalid authored trial spell timing");
                }
                let controller = RoleController::get_role_controller(
                    self.arena.actor(source).context("Missing caster entity")?,
                )
                .context("Missing caster controller")?;
                let animation = enemy_cast_animation(&data, profile.role_id, spell_id)
                    .map_err(|error| anyhow::anyhow!("Unsupported trial cast pose: {error:?}"))?;
                CastingAnimation::new(controller, animation)
                    .map_err(|error| anyhow::anyhow!("Cannot preload trial casting: {error:?}"))?;
            }
        }
        self.trial_casting = Some((data, links));
        Ok(())
    }

    pub fn commands(&self) -> &BattleCommands {
        &self.commands
    }

    #[cfg(test)]
    pub(super) fn commands_mut_for_test(&mut self) -> &mut BattleCommands {
        &mut self.commands
    }

    #[cfg(test)]
    pub(super) fn queue_enemy_spell_for_test(&mut self, source: usize, spell: u32) {
        let (data, _) = self.trial_casting.as_ref().unwrap();
        let role = self
            .commands
            .battle()
            .actor(source)
            .unwrap()
            .role_id
            .unwrap();
        let profile = EnemyAiProfile::from_role(data.combat_role(role).unwrap());
        self.queued[source] = Some(
            self.commands
                .queue_enemy_spell(
                    source,
                    &profile,
                    spell,
                    super::magic::SpellTargets::Single(0),
                    data,
                )
                .unwrap(),
        );
    }

    pub fn command_ui(&self) -> &BattleUi {
        &self.ui
    }

    pub fn select_source(&mut self, source: usize) -> bool {
        if source >= 5
            || !self.entry_finished
            || self.blocked.is_some()
            || self.ending.is_some()
            || !self.turns_allowed
            || self.round_limit_reached
            || !self.arena.scene.is_active()
            || !self.actor_idle()[source]
        {
            return false;
        }
        self.ui.select_source(&self.commands, source)
    }

    pub fn select_attack_target(&mut self, target: usize) -> bool {
        self.ui.begin_attack(&self.commands) && self.ui.choose_target(&self.commands, target)
    }

    pub fn select_defend(&mut self) -> bool {
        self.ui
            .selected_source()
            .is_some_and(|source| self.guard_supported(source))
            && self.ui.choose_defend()
    }

    fn guard_supported(&self, source: usize) -> bool {
        self.arena.actor(source).is_some_and(|entity| {
            GuardPresentation::preflight(self.commands.battle(), source, &entity).is_ok()
        })
    }

    pub fn cancel_guard(&mut self, source: usize) -> Result<()> {
        self.guards
            .get_mut(source)
            .and_then(Option::as_mut)
            .context("Missing owned guard group")?
            .cancel();
        Ok(())
    }

    pub fn cancel_selection(&mut self) {
        self.ui.cancel();
    }

    pub fn draw_ui(&mut self, ui: &imgui::Ui, names: &[String; ACTOR_SLOTS]) {
        self.draw_controls(ui, names, true);
    }

    pub(crate) fn draw_trial_ui(&mut self, ui: &imgui::Ui, names: &[String; ACTOR_SLOTS]) {
        if let Some((data, _)) = &self.trial_casting {
            ui.window("PAL3 spell trial")
                .always_auto_resize(true)
                .build(|| {
                    ui.text("Experimental spell presentation");
                    ui.text("VFX, tint and spell audio are not rendered.");
                    for (slot, cast) in self.casts.iter().enumerate() {
                        if let Some(spell) = cast.as_ref().and_then(CastingPresentation::name_spell)
                        {
                            ui.text(format!(
                                "{}: {}",
                                names[slot],
                                data.magic(spell).unwrap().name
                            ));
                        }
                    }
                    for (slot, name) in names.iter().enumerate() {
                        if let Some(actor) = self.commands.battle().actor(slot) {
                            for (index, poison) in ["wind", "thunder", "water", "fire", "earth"]
                                .into_iter()
                                .enumerate()
                            {
                                if actor.poison.active[index] {
                                    ui.text(format!("{name}: {poison} poison"));
                                }
                            }
                        }
                    }
                });
        }
        self.draw_controls(ui, names, false);
    }

    fn draw_controls(&mut self, ui: &imgui::Ui, names: &[String; ACTOR_SLOTS], allow_defend: bool) {
        if !self.entry_finished
            || self.blocked.is_some()
            || self.ending.is_some()
            || !self.turns_allowed
            || self.round_limit_reached
            || !self.arena.scene.is_active()
        {
            self.ui.cancel();
            return;
        }
        let guard_supported = allow_defend
            && self
                .ui
                .selected_source()
                .is_some_and(|source| self.guard_supported(source));
        self.ui.draw_with_actor_idle(
            ui,
            &self.commands,
            names,
            self.actor_idle(),
            guard_supported,
        );
    }

    pub fn set_turns_allowed(&mut self, allowed: bool) {
        self.turns_allowed = allowed;
    }

    pub fn set_max_rounds(&mut self, max_rounds: i32) {
        self.commands.set_max_rounds(max_rounds);
        self.round_limit_reached = false;
    }

    fn actor_idle(&self) -> [bool; ACTOR_SLOTS] {
        std::array::from_fn(|slot| {
            if let Some(cast) = &self.casts[slot] {
                return cast.actor_idle();
            }
            if let Some(guard) = &self.guards[slot] {
                return guard.actor_idle();
            }
            self.melees[slot].as_ref().map_or_else(
                || self.actor_tasks[slot].is_idle(),
                MeleePresentation::actor_idle,
            )
        })
    }

    pub fn entry_finished(&self) -> bool {
        self.entry_finished
    }

    pub fn blocked(&self) -> Option<&str> {
        self.blocked.as_deref()
    }

    pub fn ending(&self) -> Option<&BattleEndingHost> {
        self.ending.as_ref()
    }

    pub fn ending_terminal_signals(&self) -> Option<TerminalSignals> {
        if self.blocked.is_some() || !self.arena.scene.is_active() {
            return None;
        }
        self.ending.as_ref().map(|ending| {
            let mut signals = ending.terminal_signals(self.commands.rounds());
            signals.active_presentations +=
                self.melees.iter().filter(|melee| melee.is_some()).count() as i32
                    + self.guards.iter().filter(|guard| guard.is_some()).count() as i32
                    + self.casts.iter().filter(|cast| cast.is_some()).count() as i32
                    + (0..ACTOR_SLOTS)
                        .filter(|&slot| {
                            !self.actor_tasks[slot].is_idle() || self.idle_reactions[slot].is_some()
                        })
                        .count() as i32;
            signals
        })
    }

    /// The native terminal selector supplies the phase, not a caller-chosen
    /// victory. Verified post-attack party returns and enemy reactions
    /// may overlap victory; other physical/casting ownership must drain first.
    pub fn begin_ending(
        &mut self,
        assets: &crate::openpal3::asset_manager::AssetManager,
        terminal: &BattleTerminal,
        report: Option<&SettlementReport>,
        music: EndingMusicState,
    ) -> Result<()> {
        let pending_returns = self.pending_returns();
        let unsupported_pending =
            self.has_pending_presentations()
                && (terminal.phase() != TerminalPhase::Victory
                    || self.queued.iter().any(Option::is_some)
                    || self.guards.iter().any(Option::is_some)
                    || self.casts.iter().any(Option::is_some)
                    || self.melees.iter().enumerate().any(|(slot, melee)| {
                        melee.is_some() && (slot >= 5 || !pending_returns[slot])
                    })
                    || (0..5).any(|slot| {
                        !self.actor_tasks[slot].is_idle() || self.idle_reactions[slot].is_some()
                    }));
        if !self.entry_finished
            || self.blocked.is_some()
            || self.commands.has_defend_commands()
            || unsupported_pending
            || self.ending.is_some()
            || !self.arena.scene.is_active()
            || terminal.outcome().is_some()
        {
            bail!("Physical arena is not ready for ending ownership");
        }
        for slot in 0..ACTOR_SLOTS {
            self.validate_guard_idle(slot)?;
        }
        let ending = match (terminal.phase(), report) {
            (TerminalPhase::Victory, Some(report)) => {
                BattleEndingHost::new_victory_with_pending_returns(
                    assets,
                    &self.arena,
                    self.commands.battle(),
                    report,
                    self.time,
                    music,
                    pending_returns,
                )?
            }
            (TerminalPhase::Defeat, None) => {
                BattleEndingHost::new_defeat(assets, &self.arena, self.time, music)?
            }
            _ => bail!("Unsupported or unstaged terminal ending"),
        };
        if terminal.phase() == TerminalPhase::Victory {
            for slot in 0..5 {
                if let Some(entity) = self.arena.actor(slot) {
                    apply_heading(&mut entity.transform().borrow_mut(), rest_yaw(slot));
                }
            }
        }
        self.ending = Some(ending);
        self.guard_idle_playback = [None; ACTOR_SLOTS];
        self.ui.cancel();
        self.commands.set_active(false);
        self.commands.set_running(false);
        Ok(())
    }

    /// Separate UI update phase; neither call advances the ending-group clock.
    pub fn advance_ending_rows_to(&mut self, now: f32) -> Result<Option<ExpRowsStep>> {
        let valid = self.blocked.is_none() && self.arena.scene.is_active();
        let result = self
            .ending
            .as_mut()
            .context("No ending UI owner")?
            .advance_rows_to(now, valid);
        self.guard_result(result)
    }

    pub fn advance_ending_gauges(&mut self, delta: f32) -> Result<()> {
        let valid = self.blocked.is_none() && self.arena.scene.is_active();
        let result = self
            .ending
            .as_mut()
            .context("No ending UI owner")?
            .advance_gauges(delta, valid);
        self.guard_result(result)
    }

    pub fn has_pending_presentations(&self) -> bool {
        self.queued.iter().any(Option::is_some)
            || self.melees.iter().any(Option::is_some)
            || self.guards.iter().any(Option::is_some)
            || self.casts.iter().any(Option::is_some)
            || self.actor_tasks.iter().any(|tasks| !tasks.is_idle())
            || self.idle_reactions.iter().any(Option::is_some)
    }

    /// Native 0x4f7910 does not wait for enemy group14. The basic trial
    /// freezes the scene at settlement capture; native ending admission is separate.
    fn trial_terminal_blocked(&self) -> bool {
        !self.entry_finished
            || self.queued.iter().flatten().any(|&id| {
                !self
                    .commands
                    .spell_action(id)
                    .is_ok_and(|(source, _)| source >= 5)
            })
            || self.melees.iter().any(Option::is_some)
            || self.guards.iter().any(Option::is_some)
            || self.casts[..5].iter().any(Option::is_some)
            || self.actor_tasks.iter().any(|tasks| !tasks.is_idle())
            || self.idle_reactions.iter().any(Option::is_some)
    }

    fn pending_returns(&self) -> [bool; 5] {
        std::array::from_fn(|slot| {
            self.melees[slot]
                .as_ref()
                .and_then(|melee| melee.victory_return_slot(&self.commands))
                == Some(slot)
        })
    }

    /// Admission is capability-gated, not an AI fallback or guessed idle signal.
    pub fn queue_attack(&mut self, source: usize, target: usize) -> Result<ActionId> {
        self.queue_attack_command(source, target)
            .map_err(|error| anyhow::anyhow!("Cannot queue physical presentation: {error:?}"))
    }

    fn queue_attack_command(
        &mut self,
        source: usize,
        target: usize,
    ) -> Result<ActionId, CommandError> {
        if !self.entry_finished
            || self.blocked.is_some()
            || !self.turns_allowed
            || self.round_limit_reached
            || !self.arena.scene.is_active()
            || source >= ACTOR_SLOTS
            || self.queued[source].is_some()
            || self.melees[source].is_some()
            || self.guards[source].is_some()
            || self.casts[source].is_some()
            || self.ending.is_some()
        {
            return Err(CommandError::NotReady);
        }
        let id = self
            .commands
            .queue_attack_with_markers(source, target, AttackMarkers::NATIVE)?;
        self.queued[source] = Some(id);
        Ok(id)
    }

    fn queue_defend_command(&mut self, source: usize) -> Result<ActionId, CommandError> {
        if source >= 5
            || !self.entry_finished
            || self.blocked.is_some()
            || self.ending.is_some()
            || !self.turns_allowed
            || self.round_limit_reached
            || !self.arena.scene.is_active()
            || self.queued[source].is_some()
            || self.melees[source].is_some()
            || self.guards[source].is_some()
            || self.casts[source].is_some()
        {
            return Err(CommandError::NotReady);
        }
        if !self.guard_supported(source) {
            return Err(CommandError::UnsupportedPresentation);
        }
        let id = self.commands.queue_defend(source)?;
        self.queued[source] = Some(id);
        Ok(id)
    }

    /// Caller-driven native noncasting decision; no autonomous retry or fallback.
    pub fn queue_enemy_physical(
        &mut self,
        source: usize,
        data: &crate::openpal3::loaders::stats::StatsData,
    ) -> Result<Option<ActionId>> {
        if source < 5
            || source >= ACTOR_SLOTS
            || !self.entry_finished
            || self.blocked.is_some()
            || self.ending.is_some()
            || !self.turns_allowed
            || self.round_limit_reached
            || self.ui.is_open()
            || !self.arena.scene.is_active()
            || self.queued[source].is_some()
            || self.melees[source].is_some()
            || self.guards[source].is_some()
            || !self.actor_idle()[source]
        {
            bail!("Physical AI actor is not ready");
        }
        let role_id = self
            .commands
            .battle()
            .actor(source)
            .and_then(|actor| actor.role_id)
            .context("Missing physical AI role")?;
        let profile = EnemyAiProfile::from_role(
            data.combat_role(role_id)
                .context("Missing physical AI profile")?,
        );
        let mut at_rest = [false; ACTOR_SLOTS];
        for (slot, rest) in at_rest.iter_mut().enumerate() {
            if self.commands.battle().actor(slot).is_some() {
                *rest = self.arena.actor_at_rest(slot)?;
            }
        }
        let id = self
            .commands
            .queue_enemy_physical_with_markers(
                source,
                &profile,
                at_rest,
                Some(AttackMarkers::NATIVE),
            )
            .map_err(|error| anyhow::anyhow!("Cannot queue physical AI: {error:?}"))?;
        self.queued[source] = id;
        Ok(id)
    }

    pub(crate) fn queue_ready_trial_enemies(
        &mut self,
        data: &crate::openpal3::loaders::stats::StatsData,
    ) -> Result<()> {
        if !self.entry_finished
            || !self.turns_allowed
            || self.round_limit_reached
            || self.ui.is_open()
        {
            return Ok(());
        }
        let ready: Vec<_> = self
            .commands
            .ready_actors()
            .filter(|&slot| slot >= 5)
            .collect();
        for source in ready {
            if self.actor_idle()[source]
                && self.queued[source].is_none()
                && self.melees[source].is_none()
                && self.guards[source].is_none()
                && self.casts[source].is_none()
                && self.arena.actor_at_rest(source)?
            {
                if self.trial_casting.is_none() {
                    bail!("Trial offensive AI has not been admitted");
                }
                let role = self
                    .commands
                    .battle()
                    .actor(source)
                    .unwrap()
                    .role_id
                    .unwrap();
                let profile = EnemyAiProfile::from_role(data.combat_role(role).unwrap());
                let at_rest = self.at_rest()?;
                self.queued[source] = self
                    .commands
                    .queue_enemy_offensive_with_markers(
                        source,
                        &profile,
                        at_rest,
                        data,
                        Some(AttackMarkers::NATIVE),
                    )
                    .map_err(|error| {
                        anyhow::anyhow!("Cannot queue trial offensive AI: {error:?}")
                    })?;
            }
        }
        Ok(())
    }

    fn at_rest(&self) -> Result<[bool; ACTOR_SLOTS]> {
        let mut at_rest = [false; ACTOR_SLOTS];
        for (slot, rest) in at_rest.iter_mut().enumerate() {
            if self.commands.battle().actor(slot).is_some() {
                *rest = self.arena.actor_at_rest(slot)?;
            }
        }
        Ok(at_rest)
    }

    /// Called once by the director, before the engine ticks the arena scene.
    /// Never tick the scene here: doing so would advance rendered markers twice.
    pub fn advance(&mut self, delta_sec: f64) -> Result<PresentationHostStep> {
        self.advance_with_ending_input(delta_sec, EndingUiInput::default(), true)
    }

    pub fn advance_with_ending_input(
        &mut self,
        delta_sec: f64,
        input: EndingUiInput,
        manage_music: bool,
    ) -> Result<PresentationHostStep> {
        self.advance_with_terminal(delta_sec, input, manage_music, None)
    }

    pub(super) fn advance_trial(
        &mut self,
        delta_sec: f64,
        terminal: &mut BattleTerminal,
    ) -> Result<PresentationHostStep> {
        self.advance_with_terminal(delta_sec, EndingUiInput::default(), true, Some(terminal))
    }

    fn advance_with_terminal(
        &mut self,
        delta_sec: f64,
        input: EndingUiInput,
        manage_music: bool,
        terminal: Option<&mut BattleTerminal>,
    ) -> Result<PresentationHostStep> {
        if !delta_sec.is_finite() || delta_sec < 0. {
            bail!("Invalid physical presentation delta");
        }
        let now = (f64::from(self.time) + delta_sec) as f32;
        if !now.is_finite() {
            bail!("Invalid physical presentation clock");
        }
        let result = self.advance_frame(now, delta_sec, input, manage_music, terminal);
        self.guard_result(result)
    }

    fn guard_result<T>(&mut self, result: Result<T>) -> Result<T> {
        if let Err(error) = &result {
            self.blocked = Some(error.to_string());
            self.commands.set_active(false);
            self.commands.set_running(false);
        }
        result
    }

    fn advance_frame(
        &mut self,
        now: f32,
        delta_sec: f64,
        input: EndingUiInput,
        manage_music: bool,
        terminal: Option<&mut BattleTerminal>,
    ) -> Result<PresentationHostStep> {
        if let Some(reason) = &self.blocked {
            bail!("Physical presentation host blocked: {reason}");
        }
        if !self.arena.scene.is_active() {
            bail!("Physical presentation arena is inactive");
        }
        for slot in 0..ACTOR_SLOTS {
            self.validate_guard_idle(slot)?;
        }
        self.time = now;
        let mut report = PresentationHostStep::default();
        if self.ending.is_some() {
            let events = self.commands.advance_to(now).map_err(|error| {
                anyhow::anyhow!("Cannot advance ending battle clock: {error:?}")
            })?;
            if !events.is_empty() {
                bail!("Unexpected physical command after ending admission");
            }
            report.entry_finished = true;
            self.advance_presentations(delta_sec, &mut report)?;
            if self.blocked.is_some() {
                return Ok(report);
            }
            let pending_returns = self.pending_returns();
            report.ending = Some(
                self.ending
                    .as_mut()
                    .unwrap()
                    .advance_to_with_pending_returns(
                        now,
                        self.commands.battle(),
                        input,
                        manage_music,
                        pending_returns,
                    )?,
            );
            return Ok(report);
        }
        if !self.entry_finished {
            self.ui.cancel();
            self.entry_finished = self
                .entry
                .update_camera(&mut self.arena.scene.camera_mut(), now)?;
            self.commands
                .advance_to(now)
                .map_err(|error| anyhow::anyhow!("Cannot advance entry clock: {error:?}"))?;
            if self.entry_finished {
                self.commands.set_running(true);
                self.commands.set_active(true);
            }
            report.entry_finished = self.entry_finished;
            return Ok(report);
        }
        if let Some(command) = self.ui.take_pending() {
            report.ui_command = Some(match command {
                BattleUiCommand::Attack { source, target } => {
                    self.queue_attack_command(source, target)
                }
                BattleUiCommand::Defend { source } => self.queue_defend_command(source),
            });
        }
        self.commands
            .set_paused(self.ui.is_open() || self.round_limit_reached);
        let mut events = self.commands.expire_defends_for_mode(self.turns_allowed);
        events.extend(
            self.commands
                .advance_to(now)
                .map_err(|error| anyhow::anyhow!("Cannot advance battle clock: {error:?}"))?,
        );
        let mut expired_guards = vec![];
        for event in events {
            match event {
                CommandEvent::Started { id, source, .. } if Some(id) == self.queued[source] => {
                    self.queued[source] = None;
                    if self.melees[source].is_some() {
                        bail!("Physical actor is still owned at action dispatch");
                    }
                    self.validate_reaction_playback(source)?;
                    self.validate_guard_idle(source)?;
                    if let Some(reaction) = &self.idle_reactions[source] {
                        reaction.validate(self.commands.battle())?;
                    }
                    let tasks = std::mem::take(&mut self.actor_tasks[source]);
                    self.melees[source] = Some(self.arena.start_melee_with_tasks(
                        &mut self.commands,
                        id,
                        tasks,
                    )?);
                    self.idle_reactions[source] = None;
                    self.reaction_playback[source] = None;
                    self.guard_idle_playback[source] = None;
                }
                CommandEvent::Cancelled { id, .. } if self.queued.contains(&Some(id)) => {
                    let slot = self
                        .queued
                        .iter()
                        .position(|queued| *queued == Some(id))
                        .unwrap();
                    self.queued[slot] = None;
                }
                CommandEvent::DefendStarted { id, source } if Some(id) == self.queued[source] => {
                    self.queued[source] = None;
                    if self.guards[source].is_some() || self.melees[source].is_some() {
                        bail!("Guard actor is still owned at action dispatch");
                    }
                    self.validate_reaction_playback(source)?;
                    self.validate_guard_idle(source)?;
                    if let Some(reaction) = &self.idle_reactions[source] {
                        reaction.validate(self.commands.battle())?;
                    }
                    let tasks = std::mem::take(&mut self.actor_tasks[source]);
                    self.guards[source] = Some(GuardPresentation::new(
                        &self.commands,
                        id,
                        self.arena.actor(source).context("Missing guard entity")?,
                        tasks,
                    )?);
                    self.idle_reactions[source] = None;
                    self.reaction_playback[source] = None;
                    self.guard_idle_playback[source] = None;
                }
                CommandEvent::DefendEnded { source, .. } => expired_guards.push(source),
                CommandEvent::SpellPreparing { id, source, .. }
                    if self.queued[source] == Some(id) && self.trial_casting.is_some() => {}
                CommandEvent::SpellReady { id, source, .. }
                    if self.queued[source] == Some(id) && self.trial_casting.is_some() =>
                {
                    if self.melees[source].is_some()
                        || self.guards[source].is_some()
                        || self.casts[source].is_some()
                    {
                        bail!("Casting actor is still owned at dispatch");
                    }
                    self.validate_reaction_playback(source)?;
                    self.validate_guard_idle(source)?;
                    if let Some(reaction) = &self.idle_reactions[source] {
                        reaction.validate(self.commands.battle())?;
                    }
                    let (data, links) = self.trial_casting.as_ref().unwrap();
                    self.casts[source] = Some(CastingPresentation::new(
                        &mut self.commands,
                        id,
                        self.arena.actor(source).context("Missing casting entity")?,
                        std::mem::take(&mut self.actor_tasks[source]),
                        now,
                        links,
                        data,
                    )?);
                    self.queued[source] = None;
                    self.idle_reactions[source] = None;
                    self.reaction_playback[source] = None;
                    self.guard_idle_playback[source] = None;
                }
                CommandEvent::SpellCancelled { id, .. } if self.queued.contains(&Some(id)) => {
                    let source = self
                        .queued
                        .iter()
                        .position(|queued| *queued == Some(id))
                        .unwrap();
                    self.queued[source] = None;
                }
                _ => bail!("Unexpected command in physical presentation host"),
            }
        }
        for source in expired_guards {
            if self.guard_idle_playback[source].is_some() {
                self.validate_guard_idle(source)?;
                let entity = self
                    .arena
                    .actor(source)
                    .context("Missing guard idle actor")?;
                let controller = RoleController::get_role_controller(entity).unwrap();
                let role = controller.inner::<RoleController>();
                let idle = super::reaction_presentation::idle_clip(
                    source,
                    self.commands.battle().actor(source).unwrap(),
                );
                if role.active_animation_name() != idle
                    && !role
                        .try_play_anim(idle, crate::openpal3::scene::RoleAnimationRepeatMode::Loop)
                {
                    bail!("Cannot restore expired guard idle");
                }
                self.guard_idle_playback[source] = None;
            }
        }
        if let Some(terminal) = terminal {
            // Native context/terminal update precedes group14 timed packets.
            self.accept_rendered_turns(&mut report)?;
            if terminal
                .select(
                    self.commands.battle(),
                    TerminalSignals {
                        rounds: self.commands.rounds(),
                        blocking_hit_group: self.trial_terminal_blocked(),
                        victory_group_active: false,
                        active_presentations: 0,
                    },
                )
                .is_some()
            {
                report.entry_finished = true;
                return Ok(report);
            }
            self.advance_presentations(delta_sec, &mut report)?;
        } else {
            self.advance_presentations(delta_sec, &mut report)?;
            self.accept_rendered_turns(&mut report)?;
        }
        report.entry_finished = true;
        Ok(report)
    }

    fn accept_rendered_turns(&mut self, report: &mut PresentationHostStep) -> Result<()> {
        if self.blocked.is_none() {
            let turns = self
                .commands
                .accept_turns(TurnGates {
                    actor_idle: self.actor_idle(),
                    ui_open: self.ui.is_open(),
                    external_mode_allows_turns: self.turns_allowed,
                })
                .map_err(|error| anyhow::anyhow!("Cannot accept rendered actor turn: {error:?}"))?;
            self.round_limit_reached |= turns.round_limit_reached;
            let disabled = self.commands.normalize_resources();
            for (slot, disabled) in disabled.into_iter().enumerate() {
                report.disabled[slot] |= disabled;
            }
            for turn in &turns.turns {
                for tick in &turn.poison {
                    if tick.hp_change < 0 {
                        self.receive_damage(turn.source)?;
                    }
                }
            }
            report.turns = Some(turns);
        }
        Ok(())
    }

    fn advance_presentations(
        &mut self,
        delta_sec: f64,
        report: &mut PresentationHostStep,
    ) -> Result<()> {
        for slot in 0..ACTOR_SLOTS {
            if self.melees[slot].is_none()
                && self.guards[slot].is_none()
                && self.casts[slot].is_none()
            {
                self.advance_unowned(slot, report)?;
            }
        }
        for slot in 0..ACTOR_SLOTS {
            if self.casts[slot].is_some() {
                // Earlier physical markers in this scan may have killed this
                // caster. Publish that state before admitting a timed packet.
                for (slot, disabled) in self.commands.normalize_resources().into_iter().enumerate()
                {
                    report.disabled[slot] |= disabled;
                }
                let at_rest = self.at_rest()?;
                let current = self.casts[slot].as_mut().unwrap();
                let (data, _) = self
                    .trial_casting
                    .as_ref()
                    .context("Missing casting data")?;
                let mut step = current.advance(&mut self.commands, self.time, at_rest, data)?;
                if let Some(reaction) = step.reaction.take() {
                    report.reactions.push((slot, reaction));
                }
                if step.finished {
                    self.actor_tasks[slot] = current.take_tasks();
                    self.casts[slot] = None;
                }
                let recipients: Vec<_> = step
                    .callback
                    .as_ref()
                    .and_then(|callback| callback.effect.as_ref())
                    .map(|effect| {
                        effect
                            .targets
                            .iter()
                            // 0x4f2eef adds the actor callback only for negative damage.
                            // Poison application alone does not play a hit animation.
                            .filter(|target| !target.missed && target.hp_change < 0)
                            .map(|target| target.target)
                            .collect()
                    })
                    .unwrap_or_default();
                for (slot, disabled) in self.commands.normalize_resources().into_iter().enumerate()
                {
                    report.disabled[slot] |= disabled;
                }
                for target in recipients {
                    self.receive_damage(target)?;
                }
                report.casts.push((slot, step));
                continue;
            }
            if let Some(current) = &mut self.guards[slot] {
                let mut step = current.advance(&mut self.commands)?;
                if let Some(reaction) = step.reaction.take() {
                    report.reactions.push((slot, reaction));
                }
                if step.finished {
                    self.actor_tasks[slot] = current.take_tasks();
                    self.guards[slot] = None;
                    self.guard_idle_playback[slot] = Some(self.actor_playback(slot)?);
                }
                report.guards.push((slot, step));
                continue;
            }
            let Some(current) = &mut self.melees[slot] else {
                continue;
            };
            if let Some((source, target)) = current.pending_approach() {
                current.refresh_approach(self.arena.melee_contact(
                    self.commands.battle(),
                    source,
                    target,
                )?)?;
            }
            let step = current.advance(&mut self.commands, delta_sec, true, || false)?;
            if step.cancelled {
                self.blocked = Some(
                    step.failure
                        .clone()
                        .unwrap_or_else(|| "Invalidated melee presentation".into()),
                );
                self.commands.set_active(false);
                self.commands.set_running(false);
            }
            if step.finished {
                self.actor_tasks[slot] = current.take_tasks();
                self.melees[slot] = None;
            }
            report.melees.push((slot, step));
            if self.blocked.is_some() {
                break;
            }
        }
        for (slot, disabled) in self.commands.normalize_resources().into_iter().enumerate() {
            report.disabled[slot] |= disabled;
        }
        if self.blocked.is_some() {
            return Ok(());
        }
        for (_, melee) in &report.melees {
            if let Some(slot) = melee.released_reaction {
                self.queue_reaction(slot)?;
                // Physical release is a central transition, not an actor-task
                // dispatch; group6 can start its reaction in this same scan.
                let mut reaction_report = PresentationHostStep::default();
                self.advance_unowned(slot, &mut reaction_report)?;
                report.reactions.extend(reaction_report.reactions);
            }
            if let Some((slot, reaction)) = &melee.reaction {
                report.reactions.push((
                    *slot,
                    ReactionStep {
                        over: reaction.over,
                        hidden: reaction.hidden,
                        finished: reaction.finished,
                    },
                ));
            }
            for hit in &melee.hits {
                let Some(slot) = hit.recipient else { continue };
                if melee.queued_reaction == Some(slot) {
                    continue;
                }
                if let Some(recipient) = &mut self.melees[slot] {
                    recipient.receive_hit(&self.commands, hit)?;
                    continue;
                }
                if let Some(recipient) = &mut self.guards[slot] {
                    recipient.receive_hit(&self.commands, hit)?;
                    continue;
                }
                if let Some(recipient) = &mut self.casts[slot] {
                    recipient.receive_damage(&self.commands)?;
                    continue;
                }
                self.queue_reaction(slot)?;
            }
        }
        Ok(())
    }

    fn receive_damage(&mut self, slot: usize) -> Result<()> {
        if let Some(recipient) = &mut self.melees[slot] {
            recipient.receive_damage(&self.commands)
        } else if let Some(recipient) = &mut self.guards[slot] {
            recipient.receive_damage(&self.commands)
        } else if let Some(recipient) = &mut self.casts[slot] {
            recipient.receive_damage(&self.commands)
        } else {
            self.queue_reaction(slot)
        }
    }

    fn actor_playback(&self, slot: usize) -> Result<(u64, u64)> {
        let entity = self.arena.actor(slot).context("Missing reaction entity")?;
        let controller =
            RoleController::get_role_controller(entity).context("Missing reaction controller")?;
        let role = controller.inner::<RoleController>();
        if !role.is_active() || role.auto_play_idle() {
            bail!("Invalidated reaction role");
        }
        Ok((
            role.playback_id(),
            role.active_animation()
                .inner::<AnimatedMeshComponent>()
                .playback_id(),
        ))
    }

    fn validate_reaction_playback(&self, slot: usize) -> Result<()> {
        if let Some(playback) = self.reaction_playback[slot] {
            if self.actor_playback(slot)? != playback {
                bail!("Invalidated unowned reaction playback");
            }
        }
        Ok(())
    }

    fn validate_guard_idle(&self, slot: usize) -> Result<()> {
        if self.guard_idle_playback[slot]
            .is_some_and(|playback| self.actor_playback(slot).ok() != Some(playback))
        {
            bail!("Invalidated guard idle playback");
        }
        Ok(())
    }

    fn queue_reaction(&mut self, slot: usize) -> Result<()> {
        self.validate_reaction_playback(slot)?;
        self.validate_guard_idle(slot)?;
        if let Some(reaction) = &self.idle_reactions[slot] {
            reaction.validate(self.commands.battle())?;
        }
        HitReaction::preflight(
            self.commands.battle(),
            slot,
            &self.arena.actor(slot).context("Missing reaction actor")?,
        )?;
        if self.actor_tasks[slot].owner().is_some() {
            bail!("Unexpected unowned reaction queue owner");
        }
        self.actor_tasks[slot]
            .inject(ActorTaskMode::Interrupt, Phase::Reaction(None))
            .map_err(|error| anyhow::anyhow!("Cannot queue unowned reaction: {error:?}"))?;
        self.reaction_playback[slot] = Some(self.actor_playback(slot)?);
        self.idle_reactions[slot] = None;
        self.guard_idle_playback[slot] = None;
        Ok(())
    }

    fn advance_unowned(&mut self, slot: usize, report: &mut PresentationHostStep) -> Result<()> {
        if self.actor_tasks[slot].is_idle() {
            if let Some(reaction) = &mut self.idle_reactions[slot] {
                let step = reaction.advance(self.commands.battle(), true)?;
                if step.finished {
                    self.idle_reactions[slot] = None;
                }
                report.reactions.push((slot, step));
            }
            return Ok(());
        }
        self.validate_reaction_playback(slot)?;
        self.idle_reactions[slot] = None;
        let entity = self
            .arena
            .actor(slot)
            .context("Missing unowned reaction actor")?;
        let event = self.actor_tasks[slot].dispatch_event(|phase, initialized| -> Result<_> {
            let Phase::Reaction(reaction) = phase else {
                bail!("Unexpected unowned actor task");
            };
            if !*initialized {
                *reaction = Some(HitReaction::start(self.commands.battle(), slot, entity)?);
                *initialized = true;
            }
            let step = reaction
                .as_mut()
                .context("Missing initialized reaction")?
                .advance(self.commands.battle(), true)?;
            let finished = step.over || step.finished;
            report.reactions.push((slot, step));
            Ok(ActorTaskCallback {
                finished,
                ..Default::default()
            })
        })?;
        if let Some(Phase::Reaction(reaction)) = event.completed {
            self.idle_reactions[slot] = reaction;
        }
        self.reaction_playback[slot] = if self.actor_tasks[slot].is_idle() {
            None
        } else {
            Some(self.actor_playback(slot)?)
        };
        Ok(())
    }
}
