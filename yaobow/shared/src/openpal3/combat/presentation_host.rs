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
    audio_playback::{AudioCue, victory_cleanup_cues},
    camera::EntryCamera,
    casting::{CastingAnimation, SpellTiming, enemy_cast_animation},
    casting_presentation::{CastingPresentation, CastingStep},
    commands::{
        ActionId, AttackMarkers, BattleCommands, CommandError, CommandEvent, RootScanItem,
        TurnGates, TurnReport,
    },
    effect_instances::EffectGroupIds,
    effect_playback::{PlaybackError, SpellVisualAnchors},
    effect_world::{EffectPlan, EffectWorld, EffectWorldError},
    ending_exp::ExpRowsStep,
    ending_music::EndingMusicState,
    ending_presentation::{BattleEndingHost, EndingHostStep},
    ending_ui::EndingUiInput,
    group_scheduler::{GroupCallback, GroupId, GroupRoot, GroupScheduler},
    guard_presentation::{GuardPresentation, GuardStep},
    lifecycle::{BattleTerminal, TerminalPhase, TerminalSignals},
    melee_presentation::{MeleePresentation, MeleeStep, Phase},
    movement::apply_heading,
    reaction_presentation::{
        HitReaction, ReactionStep, restore_death_opacity, restore_status_opacity,
    },
    resource_feedback::{FeedbackKind, FloatingFeedback, ResourceFeedback, decay_offsets},
    resources::ResourceNotice,
    settlement::SettlementReport,
    status_opacity::ActorOpacityRestore,
    timeline::ACTOR_SLOTS,
    ui::{BattleUi, BattleUiCommand},
};

#[derive(Default)]
pub struct PresentationHostStep {
    pub entry_finished: bool,
    pub cleanup_audio: Vec<AudioCue>,
    pub effect_audio: Vec<AudioCue>,
    pub melees: Vec<(usize, MeleeStep)>,
    pub guards: Vec<(usize, GuardStep)>,
    pub casts: Vec<(usize, CastingStep)>,
    pub reactions: Vec<(usize, ReactionStep)>,
    pub disabled: [bool; ACTOR_SLOTS],
    pub ending: Option<EndingHostStep>,
    pub turns: Option<TurnReport>,
    pub ui_command: Option<Result<ActionId, CommandError>>,
    pub escaped: bool,
    pub consumed_items: Vec<u32>,
    pub stolen_items: Vec<(u32, i32)>,
    /// Item IDs whose stacks were stolen from the player by enemy attack `914`.
    pub stolen_player_items: Vec<u32>,
    /// Native `0x4f2e1f -> 0x4f8fa0`: pending in-place boss transforms (`(slot, role_id)`).
    pub boss_transforms: Vec<(usize, u32)>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::openpal3::{
        asset_manager::AssetManager,
        combat::{battle::BattleState, magic::SpellTargets, timeline::Opening},
        scene::mechanism_tests::{UnusedFactory, live_admission_host, live_admission_host_with_hp},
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
    #[ignore = "requires PAL3_ASSET_PATH and PAL3_MELEE_ROOT_COMPLETION_ORACLE; actual models and native-art UI"]
    fn shipped_melee_return_releases_tasks_then_retires_group_and_root_in_separate_phases() {
        use radiance_scripting::{
            TextureResolver,
            services::{sprite::SpriteUploader, texture_cache::ImguiTextureCache},
        };
        use std::cell::RefCell;

        struct Textures;
        impl TextureResolver for Textures {
            fn resolve(&mut self, id: i64) -> Option<imgui::TextureId> {
                Some(imgui::TextureId::from(id as usize))
            }
        }
        let native: serde_json::Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_MELEE_ROOT_COMPLETION_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        let assets = Rc::new(AssetManager::new(
            Rc::new(UnusedFactory),
            Rc::new(packfs::init_virtual_fs(
                std::env::var("PAL3_ASSET_PATH").unwrap(),
                None,
            )),
        ));
        let cache = ImguiTextureCache::new(Rc::new(UnusedFactory));
        let skin = Rc::new(
            super::super::ui_skin::BattleUiSkin::load(
                &assets,
                &SpriteUploader::new(&cache),
                Rc::new(RefCell::new(Textures)),
            )
            .unwrap(),
        );
        let models = std::array::from_fn(|slot| {
            match slot {
                0 => "101",
                4 => "102",
                _ => "B06",
            }
            .to_owned()
        });
        for case in native["cases"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|case| case["reaction"] == false)
        {
            let source = case["source"].as_u64().unwrap() as usize;
            let mut host = live_admission_host(assets.clone(), source, 0);
            let actors = std::array::from_fn(|slot| host.commands.battle().actor(slot).cloned());
            host.commands = BattleCommands::new(BattleState::new(
                actors,
                if source < 5 {
                    Opening::PartyReady
                } else {
                    Opening::EnemiesReady
                },
                1,
                0,
            ));
            host.commands.set_running(true);
            for slot in 0..ACTOR_SLOTS {
                if slot != source {
                    host.commands
                        .battle_mut_for_test()
                        .timeline_mut()
                        .set_progress(slot, 0, 0, false);
                }
            }
            host.set_ui_skin(skin.clone(), &models).unwrap();
            let id = host
                .queue_attack_command(source, if source < 5 { 5 } else { 0 })
                .unwrap();
            host.commands
                .set_command_slot_for_test(id, case["command_slot"].as_u64().unwrap() as usize);
            let mut context = imgui::Context::create();
            context.set_ini_filename(None);
            context.fonts().build_rgba32_texture();
            let mut phase = None;
            let mut rng = None;
            let mut complete = false;
            for _ in 0..1200 {
                let step = host.advance(1. / 60.).unwrap();
                if phase.is_none()
                    && host.melees[source]
                        .as_ref()
                        .and_then(|melee| melee.completion_state_for_test())
                        .is_some()
                {
                    phase = Some(0);
                    rng = Some(*host.commands.battle().rng());
                }
                if let Some(frame) = phase {
                    let expected = &case["frames"][frame]["actor"];
                    let (owned, tasks) = host.melees[source]
                        .as_ref()
                        .and_then(|melee| melee.completion_state_for_test())
                        .unwrap_or_else(|| {
                            (
                                host.actor_tasks[source].owner().is_some(),
                                host.actor_tasks[source].tasks().len(),
                            )
                        });
                    assert_eq!(
                        owned,
                        expected["actor_owned"].as_bool().unwrap(),
                        "{source}/{frame}"
                    );
                    assert_eq!(
                        tasks as u64,
                        expected["actor_tasks"].as_u64().unwrap(),
                        "{source}/{frame}"
                    );
                    assert_eq!(
                        host.commands.melee_presentation_slots(id).is_ok(),
                        expected["command_active"].as_bool().unwrap(),
                        "{source}/{frame}"
                    );
                    assert_eq!(
                        host.commands
                            .battle()
                            .timeline()
                            .meter(source)
                            .unwrap()
                            .held(),
                        expected["held"].as_bool().unwrap(),
                        "{source}/{frame}"
                    );
                    assert_eq!(
                        step.melees
                            .iter()
                            .any(|(slot, step)| *slot == source && step.finished),
                        frame == 2
                    );
                    for size in [[800., 600.], [1200., 600.], [600., 800.], [1280., 960.]] {
                        context.io_mut().display_size = size;
                        host.draw_ui(context.frame(), &models);
                        context.render();
                        assert_ne!(host.ui.selected_source(), Some(source));
                        assert!(host.ui.take_pending().is_none());
                        assert_eq!(*host.commands.battle().rng(), rng.unwrap());
                    }
                    if frame == 3 {
                        complete = true;
                        break;
                    }
                    phase = Some(frame + 1);
                }
                host.arena.scene.update(1. / 60.);
            }
            assert!(complete, "{source}: never reached root retirement");
            host.arena.scene.unload();
        }
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH and PAL3_MELEE_FATAL_ROOT_ORACLE; controlled fatal damage with actual models/native-art UI"]
    fn shipped_fatal_melee_releases_reaction_before_group_and_root_retirement() {
        use radiance_scripting::{
            TextureResolver,
            services::{sprite::SpriteUploader, texture_cache::ImguiTextureCache},
        };
        use std::cell::RefCell;

        struct Textures;
        impl TextureResolver for Textures {
            fn resolve(&mut self, id: i64) -> Option<imgui::TextureId> {
                Some(imgui::TextureId::from(id as usize))
            }
        }
        let native: serde_json::Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_MELEE_FATAL_ROOT_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        let assets = Rc::new(AssetManager::new(
            Rc::new(UnusedFactory),
            Rc::new(packfs::init_virtual_fs(
                std::env::var("PAL3_ASSET_PATH").unwrap(),
                None,
            )),
        ));
        let cache = ImguiTextureCache::new(Rc::new(UnusedFactory));
        let skin = Rc::new(
            super::super::ui_skin::BattleUiSkin::load(
                &assets,
                &SpriteUploader::new(&cache),
                Rc::new(RefCell::new(Textures)),
            )
            .unwrap(),
        );
        let models = std::array::from_fn(|slot| {
            match slot {
                0 => "101",
                4 => "102",
                _ => "B06",
            }
            .to_owned()
        });
        for case in native["cases"].as_array().unwrap() {
            let source = case["source"].as_u64().unwrap() as usize;
            let mut host = live_admission_host(assets.clone(), source, 0);
            let actors = std::array::from_fn(|slot| host.commands.battle().actor(slot).cloned());
            host.commands = BattleCommands::new(BattleState::new(
                actors,
                if source < 5 {
                    Opening::PartyReady
                } else {
                    Opening::EnemiesReady
                },
                1,
                0,
            ));
            host.commands.set_running(true);
            for slot in 0..ACTOR_SLOTS {
                if slot != source {
                    host.commands
                        .battle_mut_for_test()
                        .timeline_mut()
                        .set_progress(slot, 0, 0, false);
                }
            }
            host.set_ui_skin(skin.clone(), &models).unwrap();
            let id = host
                .queue_attack_command(source, if source < 5 { 5 } else { 0 })
                .unwrap();
            host.commands
                .set_command_slot_for_test(id, case["command_slot"].as_u64().unwrap() as usize);
            host.advance(0.).unwrap();
            assert!(host.melees[source].is_some());
            host.commands
                .battle_mut_for_test()
                .mutate_hp_for_test(source, -10000);
            host.receive_damage(source).unwrap();
            let rng = *host.commands.battle().rng();
            let mut context = imgui::Context::create();
            context.set_ini_filename(None);
            context.fonts().build_rgba32_texture();
            for frame in 1..4 {
                let report = host.advance(1. / 60.).unwrap();
                let expected = &case["frames"][frame]["groups"];
                assert!(host.blocked().is_none(), "{source}/{frame}");
                assert!(report.melees.iter().all(|(_, step)| step.hits.is_empty()));
                assert_eq!(
                    host.commands.melee_presentation_slots(id).is_ok(),
                    expected["command_active"].as_bool().unwrap(),
                    "{source}/{frame}"
                );
                assert_eq!(
                    host.commands
                        .battle()
                        .timeline()
                        .meter(source)
                        .unwrap()
                        .held(),
                    expected["held"].as_bool().unwrap(),
                    "{source}/{frame}"
                );
                assert_eq!(host.melees[source].is_some(), frame == 1);
                assert_eq!(host.actor_tasks[source].owner(), None);
                assert!(!host.actor_tasks[source].is_idle());
                assert!(report.reactions.iter().any(|(slot, _)| *slot == source));
                assert_eq!(
                    report.melees.iter().any(|(slot, step)| {
                        *slot == source && step.released_reaction == Some(source)
                    }),
                    frame == 1
                );
                assert_eq!(
                    report
                        .melees
                        .iter()
                        .any(|(slot, step)| *slot == source && step.finished),
                    frame == 2
                );
                for size in [[800., 600.], [1200., 600.], [600., 800.], [1280., 960.]] {
                    context.io_mut().display_size = size;
                    host.draw_ui(context.frame(), &models);
                    context.render();
                    assert_ne!(host.ui.selected_source(), Some(source));
                    assert!(host.ui.take_pending().is_none());
                }
                assert_eq!(*host.commands.battle().rng(), rng);
                host.arena.scene.update(1. / 60.);
            }
            host.arena.scene.unload();
        }
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH; fatal UI notification with owned actor models"]
    fn shipped_fatal_selected_source_retires_ui_before_reselection() {
        use crate::openpal3::states::magic::MagicState;
        use radiance_scripting::{
            TextureResolver,
            services::{sprite::SpriteUploader, texture_cache::ImguiTextureCache},
        };
        use std::cell::RefCell;

        struct Textures;
        impl TextureResolver for Textures {
            fn resolve(&mut self, id: i64) -> Option<imgui::TextureId> {
                Some(imgui::TextureId::from(id as usize))
            }
        }
        let assets = Rc::new(AssetManager::new(
            Rc::new(UnusedFactory),
            Rc::new(packfs::init_virtual_fs(
                std::env::var("PAL3_ASSET_PATH").unwrap(),
                None,
            )),
        ));
        let cache = ImguiTextureCache::new(Rc::new(UnusedFactory));
        let skin = Rc::new(
            super::super::ui_skin::BattleUiSkin::load(
                &assets,
                &SpriteUploader::new(&cache),
                Rc::new(RefCell::new(Textures)),
            )
            .unwrap(),
        );
        let models = std::array::from_fn(|slot| {
            match slot {
                0 => "101",
                4 => "102",
                _ => "B06",
            }
            .to_owned()
        });
        for source in [0, 4] {
            for phase in ["wheel", "list", "attack", "spell"] {
                for kind in ["fatal-source", "nonfatal-source", "fatal-other"] {
                    let mut host = casting_host(assets.clone(), source);
                    host.time = 0.;
                    let other = if source == 0 { 4 } else { 0 };
                    let actors = std::array::from_fn(|slot| {
                        host.commands
                            .battle()
                            .actor(slot)
                            .cloned()
                            .map(|mut actor| {
                                if slot < 5 {
                                    actor.vitals.current.hp = 100;
                                    actor.vitals.maximum.hp = 100;
                                }
                                actor
                            })
                    });
                    let mut magic = MagicState::default();
                    assert!(magic.learn(source as i32, 301, &assets.stats_data()));
                    host.commands = BattleCommands::new(
                        BattleState::new(actors, Opening::PartyReady, 6, 0).with_party_magic(magic),
                    );
                    host.commands.set_running(true);
                    host.enable_trial_casting(&assets).unwrap();
                    host.set_ui_skin(skin.clone(), &models).unwrap();
                    assert!(host.select_source(source));
                    if matches!(phase, "list" | "spell") {
                        assert!(host.ui.open_spells(&host.commands));
                        if phase == "spell" {
                            assert!(host.ui.begin_spell(&host.commands, 301));
                        }
                    } else if phase == "attack" {
                        assert!(host.ui.begin_attack(&host.commands));
                    }
                    let victim = if kind == "fatal-other" { other } else { source };
                    host.commands.battle_mut_for_test().mutate_hp_for_test(
                        victim,
                        if kind == "nonfatal-source" { -10 } else { -200 },
                    );
                    host.apply_death_presentations().unwrap();
                    let magic = host.commands.battle().party_magic().unwrap().clone();
                    let rng = *host.commands.battle().rng();
                    let mut context = imgui::Context::create();
                    context.set_ini_filename(None);
                    context.io_mut().display_size = [800., 600.];
                    context.io_mut().delta_time = 0.016;
                    context.fonts().build_rgba32_texture();
                    let updates = if matches!(phase, "list" | "attack") {
                        2
                    } else {
                        1
                    };
                    for update in 0..updates {
                        assert!(host.advance(0.).unwrap().ui_command.is_none());
                        host.draw_ui(context.frame(), &models);
                        context.render();
                        if kind == "fatal-source" {
                            assert_eq!(
                                host.commands.battle().timeline().paused(),
                                update + 1 < updates,
                            );
                            assert_eq!(
                                host.ui.selected_scene_labels(&host.commands),
                                [false; ACTOR_SLOTS]
                            );
                            assert_eq!(
                                host.ui.selected_source(),
                                (update + 1 < updates).then_some(source)
                            );
                            assert!(host.queued[source].is_none());
                            assert!(host.casts[source].is_none());
                            assert!(
                                !host
                                    .commands
                                    .battle()
                                    .timeline()
                                    .meter(source)
                                    .unwrap()
                                    .held()
                            );
                            assert!(!host.select_defend());
                            if host.ui.is_open() {
                                host.ui.notify_death(source);
                            }
                        } else {
                            assert_eq!(host.ui.selected_source(), Some(source));
                        }
                    }
                    if kind == "fatal-source" {
                        assert!(host.advance(0.).unwrap().ui_command.is_none());
                        assert_eq!(host.ui.selected_source(), Some(other));
                    }
                    assert!(host.blocked().is_none());
                    assert_eq!(host.commands.battle().party_magic().unwrap(), &magic);
                    assert_eq!(*host.commands.battle().rng(), rng);
                    assert_eq!(
                        host.commands
                            .battle()
                            .actor(source)
                            .unwrap()
                            .vitals
                            .current
                            .mp,
                        10000
                    );
                    host.arena.scene.unload();
                }
            }
        }
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH and PAL3_SELECTED_REACTION_COMMAND_ORACLE; no GPU"]
    fn shipped_selected_reaction_commands_preserve_tasks_and_admit_spells() {
        check_shipped_selected_reaction_commands("PAL3_SELECTED_REACTION_COMMAND_ORACLE", 56, None);
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH, published-spell MP and party-casting oracles; no GPU"]
    fn shipped_published_spells_preserve_preparation_after_mp_loss() {
        let callbacks: serde_json::Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_PARTY_CASTING_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        check_shipped_selected_reaction_commands(
            "PAL3_PUBLISHED_SPELL_MP_ORACLE",
            32,
            Some(&callbacks),
        );
    }

    fn check_shipped_selected_reaction_commands(
        variable: &str,
        expected_runs: usize,
        mp_callbacks: Option<&serde_json::Value>,
    ) {
        use crate::openpal3::states::magic::MagicState;
        use radiance_scripting::{
            TextureResolver,
            services::{sprite::SpriteUploader, texture_cache::ImguiTextureCache},
        };
        use std::cell::RefCell;

        struct Textures;
        impl TextureResolver for Textures {
            fn resolve(&mut self, id: i64) -> Option<imgui::TextureId> {
                Some(imgui::TextureId::from(id as usize))
            }
        }
        let native: serde_json::Value =
            serde_json::from_slice(&std::fs::read(std::env::var(variable).unwrap()).unwrap())
                .unwrap();
        let assets = Rc::new(AssetManager::new(
            Rc::new(UnusedFactory),
            Rc::new(packfs::init_virtual_fs(
                std::env::var("PAL3_ASSET_PATH").unwrap(),
                None,
            )),
        ));
        let cache = ImguiTextureCache::new(Rc::new(UnusedFactory));
        let skin = Rc::new(
            super::super::ui_skin::BattleUiSkin::load(
                &assets,
                &SpriteUploader::new(&cache),
                Rc::new(RefCell::new(Textures)),
            )
            .unwrap(),
        );
        let models = std::array::from_fn(|slot| {
            match slot {
                0 => "101",
                4 => "102",
                _ => "B06",
            }
            .to_owned()
        });
        let mut checked = 0;
        let mut compared_frames = 0;
        for size in [[800., 600.], [1200., 700.]] {
            let scale = (size[0] / 800.0_f32).min(size[1] / 600.);
            let canvas = [(size[0] - 800. * scale) / 2., (size[1] - 600. * scale) / 2.];
            let origin = [
                (canvas[0] + 10. * scale).floor(),
                (canvas[1] + 225. * scale).floor(),
            ];
            for case in native["cases"].as_array().unwrap() {
                let source = case["source"].as_u64().unwrap() as usize;
                let spell = case["spell"].as_u64().map(|id| id as u32);
                let notice = case["notice"] == true || case["reaction"] == true;
                let victim_selected = case["victim_selected"] != false;
                let mut host = casting_host(assets.clone(), source);
                host.time = 0.;
                let actors = std::array::from_fn(|slot| {
                    host.commands
                        .battle()
                        .actor(slot)
                        .cloned()
                        .map(|mut actor| {
                            if slot < 5 {
                                actor.vitals.current.hp = 100;
                                actor.vitals.maximum.hp = 100;
                            } else {
                                actor.vitals.current.hp = if slot == 5 { 50 } else { 100 };
                                actor.vitals.maximum.hp = 100;
                            }
                            // The native fixture leaves enemy meter rates zero.
                            actor.attributes.speed = if slot < 5 { 20 } else { -4 };
                            actor
                        })
                });
                let mut battle = BattleState::new(actors, Opening::PartyReady, 6, 0);
                if let Some(spell) = spell {
                    let mut magic = MagicState::default();
                    assert!(magic.learn(source as i32, spell, &assets.stats_data()));
                    let mut value = serde_json::to_value(magic).unwrap();
                    value["learned"][source][spell.to_string()]["level"] = case["rank"].clone();
                    battle = battle.with_party_magic(serde_json::from_value(value).unwrap());
                }
                if case["other_ready"] == false {
                    battle.timeline_mut().set_progress(4 - source, 0, 0, false);
                }
                host.commands = BattleCommands::new(battle);
                host.commands.set_running(true);
                host.enable_trial_casting(&assets).unwrap();
                host.set_ui_skin(skin.clone(), &models).unwrap();
                assert!(host.select_source(source));
                let mut context = imgui::Context::create();
                context.set_ini_filename(None);
                context.io_mut().display_size = size;
                context.io_mut().delta_time = 0.016;
                context.io_mut().config_input_trickle_event_queue = false;
                context.fonts().build_rgba32_texture();
                if spell.is_some() {
                    // The original fixture supplies the remembered Wind tab.
                    assert!(host.ui.open_spells(&host.commands));
                    context
                        .io_mut()
                        .add_mouse_pos_event([canvas[0] + 154. * scale, canvas[1] + 321. * scale]);
                    for index in 0..13 {
                        context.io_mut().add_mouse_button_event(
                            imgui::MouseButton::Left,
                            index == 1 || index == 2,
                        );
                        host.draw_ui(context.frame(), &models);
                        context.render();
                    }
                    host.ui.cancel();
                    assert!(host.select_source(source));
                    host.ui.take_audio();
                }
                let rng = *host.commands.battle().rng();
                let magic = host.commands.battle().party_magic().cloned();
                let mut admitted = Vec::new();
                for (index, frame) in case["steps"].as_array().unwrap().iter().enumerate() {
                    if let Some(change) = frame["hp_change"].as_object() {
                        let victim = change["slot"].as_u64().unwrap() as usize;
                        host.commands
                            .battle_mut_for_test()
                            .mutate_hp_for_test(victim, -10);
                        if notice {
                            host.receive_damage(victim).unwrap();
                        }
                    }
                    if let Some(change) = frame["mp_change"].as_object() {
                        let victim = change["slot"].as_u64().unwrap() as usize;
                        host.commands
                            .battle_mut_for_test()
                            .actor_mut_for_test(victim)
                            .unwrap()
                            .vitals
                            .current
                            .mp = change["amount"].as_i64().unwrap() as i32;
                        assert_eq!(
                            host.commands.validate_player_spell_command(
                                source,
                                spell.unwrap(),
                                SpellTargets::Single(5),
                                &assets.stats_data(),
                            ),
                            Err(CommandError::Spell(
                                super::super::magic::SpellError::InsufficientMp,
                            )),
                            "fresh commands must still require affordable MP",
                        );
                    }
                    let step = host.advance(0.).unwrap();
                    if let Some(result) = step.ui_command {
                        let id = result.unwrap_or_else(|error| {
                            panic!(
                                "source{source} spell{spell:?} {} notice{} selected{} rank{} frame{index}: {error:?}",
                                case["phase"], case["notice"], case["victim_selected"], case["rank"],
                            )
                        });
                        assert_eq!(index, case["published"].as_u64().unwrap() as usize + 1);
                        if let Some(spell) = spell {
                            assert_eq!(host.commands.spell_action(id).unwrap(), (source, spell));
                        }
                        assert_eq!(
                            host.commands.command_targets(id).unwrap(),
                            std::array::from_fn(|slot| slot == 5),
                        );
                        admitted.push(id);
                    }
                    let point = frame["mouse"].as_array().unwrap();
                    let position = if point[0].as_f64().unwrap() > 300. {
                        // The native hit provider supplies no scene hits.
                        [size[0] - 1., 100.]
                    } else {
                        [
                            origin[0] + point[0].as_f64().unwrap() as f32 * scale,
                            origin[1] + point[1].as_f64().unwrap() as f32 * scale,
                        ]
                    };
                    assert!(
                        point[0].as_f64().unwrap() < 300.
                            || !host
                                .arena
                                .target_hits(size, position)
                                .into_iter()
                                .any(|hit| hit)
                    );
                    context.io_mut().add_mouse_pos_event(position);
                    context
                        .io_mut()
                        .add_mouse_button_event(imgui::MouseButton::Left, frame["down"] == true);
                    host.draw_ui(context.frame(), &models);
                    let draw = context.render();
                    assert!(draw.total_vtx_count > 0);
                    let expected = &frame["after_selector"];
                    assert_eq!(
                        host.ui.selected_source(),
                        expected["source"]
                            .as_i64()
                            .and_then(|slot| usize::try_from(slot).ok()),
                        "source{source} spell{spell:?} {} notice{} selected{} rank{} frame{index}",
                        case["phase"],
                        case["notice"],
                        case["victim_selected"],
                        case["rank"],
                    );
                    assert_eq!(
                        host.ui.selected_scene_labels(&host.commands),
                        std::array::from_fn(|slot| expected["labels"][slot] == 1),
                        "labels source{source} spell{spell:?} frame{index}",
                    );
                    let audio = host.ui.take_audio();
                    let mut expected_audio = Vec::new();
                    if index == 0 {
                        expected_audio.push("wa003");
                    }
                    expected_audio.extend(
                        frame["events"]
                            .as_array()
                            .unwrap()
                            .iter()
                            .filter(|event| event["kind"] == "sound")
                            .map(|event| event["name"].as_str().unwrap()),
                    );
                    assert_eq!(
                        audio
                            .iter()
                            .map(|cue| cue.name.as_str())
                            .collect::<Vec<_>>(),
                        expected_audio,
                        "source{source} spell{spell:?} frame{index}",
                    );
                    compared_frames += 1;
                }
                assert_eq!(admitted.len(), 1);
                assert!(host.blocked().is_none());
                if spell.is_some() {
                    assert_eq!(
                        host.commands
                            .battle()
                            .timeline()
                            .meter(source)
                            .unwrap()
                            .preparing,
                        case["rank"] == 0,
                    );
                    assert_eq!(host.casts[source].is_some(), case["rank"] == 3);
                    assert_eq!(host.commands.battle().party_magic(), magic.as_ref());
                } else {
                    assert!(host.melees[source].is_some());
                }
                if notice && victim_selected {
                    let role =
                        RoleController::get_role_controller(host.arena.actor(source).unwrap())
                            .unwrap();
                    assert_eq!(
                        role.inner::<RoleController>().active_animation_name(),
                        "z05"
                    );
                    if spell.is_some() && case["rank"] == 0 {
                        for _ in 0..8 {
                            host.arena.actor(source).unwrap().update(10.);
                            host.arena.actor(source).unwrap().update(0.);
                            host.advance(0.).unwrap();
                        }
                        assert!(host.actor_tasks[source].is_idle());
                        assert!(
                            host.commands
                                .battle()
                                .timeline()
                                .meter(source)
                                .unwrap()
                                .preparing
                        );
                        assert_eq!(
                            role.inner::<RoleController>().active_animation_name(),
                            "z061"
                        );
                    }
                }
                assert_eq!(*host.commands.battle().rng(), rng);
                assert_eq!(
                    host.commands
                        .battle()
                        .actor(source)
                        .unwrap()
                        .vitals
                        .current
                        .mp,
                    if case["empty_mp"] == true { 0 } else { 10000 },
                );
                if case["empty_mp"] == true {
                    use super::super::timeline::READY_THRESHOLD;
                    let native = mp_callbacks.unwrap()["effects"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .find(|callback| {
                            callback["source"] == source
                                && callback["elapsed"] == 0.
                                && callback["idle"] == true
                                && callback["valid_group"] == true
                                && callback["enabled"] == true
                                && callback["affordable"] == false
                                && callback["aborted"] == false
                        })
                        .unwrap();
                    let before = host.commands.battle().actor(5).unwrap().vitals.current.hp;
                    host.cancel_selection();
                    host.commands
                        .battle_mut_for_test()
                        .timeline_mut()
                        .set_progress(4 - source, 0, 0, false);
                    // This composes owned bodies with a supplied preparation threshold,
                    // not the original full UI/manager/model/effect clock.
                    host.commands
                        .battle_mut_for_test()
                        .timeline_mut()
                        .set_progress(source, 0, READY_THRESHOLD, true);
                    let mut effects = 0;
                    let mut animated = false;
                    let mut callback_ended = false;
                    for _ in 0..900 {
                        let step = host.advance(1. / 60.).unwrap();
                        assert!(step.ui_command.is_none());
                        for (slot, cast) in step.casts {
                            assert_eq!(slot, source);
                            animated |= cast.animation_started;
                            if let Some(callback) = cast.callback {
                                callback_ended |= callback.presentation.ended;
                                effects += usize::from(callback.effect.is_some());
                                assert!(!callback.presentation.start_animation);
                                assert!(!callback.presentation.first_visual);
                                assert!(!callback.presentation.second_visual);
                            }
                        }
                        host.arena.scene.update(1. / 60.);
                        if callback_ended && !host.has_pending_presentations() {
                            break;
                        }
                    }
                    assert!(
                        !animated && callback_ended && !host.has_pending_presentations(),
                        "source{source} reaction{notice} other{} animated{animated} effects{effects} callback{callback_ended} blocked{:?} queued{:?} casts{:?} tasks{:?} meter{:?}",
                        case["other_ready"],
                        host.blocked(),
                        host.queued,
                        host.casts.each_ref().map(Option::is_some),
                        host.actor_tasks.each_ref().map(|tasks| tasks.is_idle()),
                        host.commands.battle().timeline().meter(source),
                    );
                    assert_eq!(callback_ended, native["ended"] == true);
                    assert_eq!(effects, native["dispatches"].as_u64().unwrap() as usize);
                    assert_eq!(
                        host.commands.battle().actor(5).unwrap().vitals.current.hp,
                        before,
                    );
                    assert_eq!(
                        host.commands
                            .battle()
                            .actor(source)
                            .unwrap()
                            .vitals
                            .current
                            .mp,
                        0,
                    );
                    assert_eq!(
                        host.commands
                            .battle()
                            .party_magic()
                            .unwrap()
                            .progress(source as i32, 301)
                            .unwrap()
                            .uses,
                        0,
                    );
                    assert!(host.commands.spell_action(admitted[0]).is_err());
                }
                host.arena.scene.unload();
                checked += 1;
            }
        }
        assert_eq!(checked, expected_runs);
        assert_eq!(
            compared_frames,
            if mp_callbacks.is_some() { 1120 } else { 1688 }
        );
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH and PAL3_COMPLETED_GROUP_PACKET_ORACLE; no GPU"]
    fn shipped_completed_group_packets_preserve_masks_and_return_before_publication() {
        use crate::openpal3::states::magic::MagicState;
        use radiance_scripting::{
            TextureResolver,
            services::{sprite::SpriteUploader, texture_cache::ImguiTextureCache},
        };
        use std::cell::RefCell;

        struct Textures;
        impl TextureResolver for Textures {
            fn resolve(&mut self, id: i64) -> Option<imgui::TextureId> {
                Some(imgui::TextureId::from(id as usize))
            }
        }
        let native: serde_json::Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_COMPLETED_GROUP_PACKET_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        let assets = Rc::new(AssetManager::new(
            Rc::new(UnusedFactory),
            Rc::new(packfs::init_virtual_fs(
                std::env::var("PAL3_ASSET_PATH").unwrap(),
                None,
            )),
        ));
        let cache = ImguiTextureCache::new(Rc::new(UnusedFactory));
        let skin = Rc::new(
            super::super::ui_skin::BattleUiSkin::load(
                &assets,
                &SpriteUploader::new(&cache),
                Rc::new(RefCell::new(Textures)),
            )
            .unwrap(),
        );
        let models = std::array::from_fn(|slot| {
            match slot {
                0 => "101",
                4 => "102",
                _ => "B06",
            }
            .to_owned()
        });
        let native_slot = |slot| match slot {
            10 => 8,
            8 => 11,
            _ => slot,
        };
        let mut checked = 0;
        let mut frames = 0;
        for size in [[800., 600.], [1200., 700.]] {
            let scale = (size[0] / 800.0_f32).min(size[1] / 600.);
            let canvas = [(size[0] - 800. * scale) / 2., (size[1] - 600. * scale) / 2.];
            let origin = [
                (canvas[0] + 10. * scale).floor(),
                (canvas[1] + 225. * scale).floor(),
            ];
            for case in native["cases"].as_array().unwrap() {
                let source = case["source"].as_u64().unwrap() as usize;
                let reacting = case["reaction"] == true;
                let rejected = case["kind"] == "all-dead";
                let mut host = casting_host(assets.clone(), source);
                host.time = 0.;
                let actors = std::array::from_fn(|slot| {
                    host.commands
                        .battle()
                        .actor(slot)
                        .cloned()
                        .map(|mut actor| {
                            actor.attributes.speed = if slot < 5 { 20 } else { -4 };
                            actor
                        })
                });
                let mut magic = MagicState::default();
                assert!(magic.learn(source as i32, 321, &assets.stats_data()));
                let mut battle =
                    BattleState::new(actors, Opening::PartyReady, 6, 0).with_party_magic(magic);
                battle.timeline_mut().set_progress(4 - source, 0, 0, false);
                host.commands = BattleCommands::new(battle);
                host.commands.set_running(true);
                host.enable_trial_casting(&assets).unwrap();
                if case["kind"] == "revive" {
                    let actor = host
                        .commands
                        .battle_mut_for_test()
                        .actor_mut_for_test(10)
                        .unwrap();
                    actor.vitals.enabled = false;
                    actor.vitals.current.hp = 0;
                }
                host.set_ui_skin(skin.clone(), &models).unwrap();
                assert!(host.select_source(source));
                let mut context = imgui::Context::create();
                context.set_ini_filename(None);
                context.io_mut().display_size = size;
                context.io_mut().delta_time = 0.016;
                context.io_mut().config_input_trickle_event_queue = false;
                context.fonts().build_rgba32_texture();
                // Supply the native fixture's remembered Earth tab through real input.
                assert!(host.ui.open_spells(&host.commands));
                context
                    .io_mut()
                    .add_mouse_pos_event([canvas[0] + 186. * scale, canvas[1] + 321. * scale]);
                for index in 0..13 {
                    context
                        .io_mut()
                        .add_mouse_button_event(imgui::MouseButton::Left, index == 1 || index == 2);
                    host.draw_ui(context.frame(), &models);
                    context.render();
                }
                host.ui.cancel();
                assert!(host.select_source(source));
                host.ui.take_audio();
                let rng = *host.commands.battle().rng();
                let magic = host.commands.battle().party_magic().cloned();
                let completed = case["completed"].as_u64().unwrap() as usize;
                let steps = case["steps"].as_array().unwrap();
                let reaction_at = reacting.then(|| {
                    steps
                        .iter()
                        .position(|frame| frame["after_selector"]["source_tasks"] == 1)
                        .unwrap()
                });
                let mut published = None;
                for (index, frame) in steps.iter().enumerate() {
                    if reaction_at == Some(index) {
                        host.receive_damage(source).unwrap();
                    }
                    if let Some(changes) = frame["role_changes"].as_object() {
                        for slot in changes["slots"].as_array().unwrap() {
                            let slot = slot.as_u64().unwrap() as usize;
                            let slot = if slot == 8 { 10 } else { slot };
                            let alive = changes["alive"] == true;
                            let actor = host
                                .commands
                                .battle_mut_for_test()
                                .actor_mut_for_test(slot)
                                .unwrap();
                            actor.vitals.enabled = alive;
                            actor.vitals.current.hp = if alive { 100 } else { 0 };
                        }
                    }
                    let report = host.advance(0.).unwrap();
                    assert!(report.ui_command.is_none(), "{} frame{index}", case["kind"]);
                    let point = frame["mouse"].as_array().unwrap();
                    let position = if point[0].as_f64().unwrap() > 300. {
                        [size[0] - 1., 100.]
                    } else {
                        [
                            origin[0] + point[0].as_f64().unwrap() as f32 * scale,
                            origin[1] + point[1].as_f64().unwrap() as f32 * scale,
                        ]
                    };
                    assert!(
                        point[0].as_f64().unwrap() < 300.
                            || !host
                                .arena
                                .target_hits(size, position)
                                .into_iter()
                                .any(|hit| hit)
                    );
                    context.io_mut().add_mouse_pos_event(position);
                    context
                        .io_mut()
                        .add_mouse_button_event(imgui::MouseButton::Left, frame["down"] == true);
                    host.draw_ui(context.frame(), &models);
                    assert!(context.render().total_vtx_count > 0);
                    let expected = &frame["after_selector"];
                    assert_eq!(host.ui.selected_source(), Some(source));
                    assert_eq!(
                        host.ui.selected_scene_labels(&host.commands),
                        std::array::from_fn(|slot| expected["labels"][native_slot(slot)] == 1),
                        "labels source{source} {} reaction{reacting} frame{index}",
                        case["kind"],
                    );
                    let selected = host.ui.selected_scene_actors(&host.commands);
                    for slot in 5..ACTOR_SLOTS {
                        assert_eq!(
                            selected[slot],
                            expected["models"][native_slot(slot)] == 1,
                            "model source{source} {} frame{index} slot{slot}",
                            case["kind"],
                        );
                    }
                    let mut sounds = if index == 0 { vec!["wa003"] } else { vec![] };
                    sounds.extend(
                        frame["events"]
                            .as_array()
                            .unwrap()
                            .iter()
                            .filter(|event| event["kind"] == "sound")
                            .map(|event| event["name"].as_str().unwrap()),
                    );
                    assert_eq!(
                        host.ui
                            .take_audio()
                            .iter()
                            .map(|cue| cue.name.as_str())
                            .collect::<Vec<_>>(),
                        sounds,
                        "audio source{source} {} frame{index}",
                        case["kind"],
                    );
                    if reaction_at.is_some_and(|start| index >= start) {
                        assert!(!host.actor_tasks[source].is_idle());
                        let role =
                            RoleController::get_role_controller(host.arena.actor(source).unwrap())
                                .unwrap();
                        assert_eq!(
                            role.inner::<RoleController>().active_animation_name(),
                            "z05"
                        );
                    }
                    frames += 1;
                    if expected["pending"] == true {
                        assert_eq!(index, completed + 1);
                        published = Some(expected);
                        break;
                    }
                }
                assert_eq!(published.is_none(), rejected);
                let report = host.advance(0.).unwrap();
                if let Some(packet) = published {
                    let id = report.ui_command.unwrap().unwrap_or_else(|error| {
                        panic!(
                            "source{source} {} reaction{reacting}: {error:?}",
                            case["kind"]
                        )
                    });
                    assert_eq!(host.commands.spell_action(id).unwrap(), (source, 321));
                    assert_eq!(
                        host.commands.command_targets(id).unwrap(),
                        std::array::from_fn(|slot| {
                            slot != 8
                                && packet["packet_bytes"][0x1d + native_slot(slot)]
                                    .as_u64()
                                    .is_some_and(|bit| bit != 0)
                        }),
                    );
                } else {
                    assert!(report.ui_command.is_none());
                }
                assert!(host.blocked().is_none());
                assert_eq!(*host.commands.battle().rng(), rng);
                assert_eq!(host.commands.battle().party_magic(), magic.as_ref());
                assert_eq!(
                    host.commands
                        .battle()
                        .actor(source)
                        .unwrap()
                        .vitals
                        .current
                        .mp,
                    10000,
                );
                if reacting {
                    assert!(!host.actor_tasks[source].is_idle());
                }
                host.arena.scene.unload();
                checked += 1;
            }
        }
        assert_eq!((checked, frames), (32, 976));
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH and preparation retirement/model oracles; no GPU"]
    fn shipped_preparation_idle_preserves_default_and_command_ownership() {
        use super::super::timeline::READY_THRESHOLD;
        use crate::openpal3::{scene::RoleAnimationRepeatMode, states::magic::MagicState};

        fn queued_preparation_host(
            assets: Rc<AssetManager>,
            source: usize,
        ) -> Box<BattlePresentationHost> {
            let mut host = casting_host(assets.clone(), source);
            host.time = 0.;
            let mut magic = MagicState::default();
            assert!(magic.learn(source as i32, 301, &assets.stats_data()));
            let actors = std::array::from_fn(|slot| {
                host.commands
                    .battle()
                    .actor(slot)
                    .cloned()
                    .map(|mut actor| {
                        actor.vitals.current.hp = 100;
                        actor.vitals.maximum.hp = 100;
                        actor
                    })
            });
            host.commands = BattleCommands::new(
                BattleState::new(actors, Opening::PartyReady, 6, 0).with_party_magic(magic),
            );
            host.commands.set_running(true);
            host.queue_player_spell_command(source, 301, SpellTargets::Single(5))
                .unwrap();
            host
        }

        let oracle = |name| -> serde_json::Value {
            serde_json::from_slice(&std::fs::read(std::env::var(name).unwrap()).unwrap()).unwrap()
        };
        let retirement = oracle("PAL3_PREPARATION_RETIREMENT_ORACLE");
        let models = oracle("PAL3_PREPARATION_MODEL_FRAME_ORACLE");
        let reactions = oracle("PAL3_PREPARATION_REACTION_MODEL_ORACLE");
        let assets = Rc::new(AssetManager::new(
            Rc::new(UnusedFactory),
            Rc::new(packfs::init_virtual_fs(
                std::env::var("PAL3_ASSET_PATH").unwrap(),
                None,
            )),
        ));
        let mut retired = 0;
        for case in retirement["cases"].as_array().unwrap() {
            let source = case["source"].as_u64().unwrap() as usize;
            let outcome = case["outcome"].as_str().unwrap();
            // Silence is a controlled condition leaf, not a live rendered status;
            // unready commands are rejected before this host admits them.
            if matches!(outcome, "silenced" | "unready") {
                continue;
            }
            let mut host = queued_preparation_host(assets.clone(), source);
            host.advance(0.).unwrap();
            let controller =
                RoleController::get_role_controller(host.arena.actor(source).unwrap()).unwrap();
            let role = controller.inner::<RoleController>();
            assert_eq!(case["initial"]["source_state"], 4);
            assert_eq!(role.active_animation_name(), "z061");
            let playback = host.actor_playback(source).unwrap();
            match outcome {
                "ready" => {
                    host.commands
                        .battle_mut_for_test()
                        .timeline_mut()
                        .set_progress(source, 0, READY_THRESHOLD, true);
                }
                "interrupted" => {
                    host.commands
                        .battle_mut_for_test()
                        .timeline_mut()
                        .set_progress(source, 5750, 0, false);
                }
                "enemies-gone" => {
                    for target in [5, 10] {
                        host.commands
                            .battle_mut_for_test()
                            .actor_mut_for_test(target)
                            .unwrap()
                            .vitals
                            .enabled = false;
                    }
                }
                "fatal" => {
                    host.commands
                        .battle_mut_for_test()
                        .mutate_hp_for_test(source, -200);
                    host.receive_damage(source).unwrap();
                }
                "active" => {}
                _ => panic!("Unknown native retirement control"),
            }
            host.advance(0.).unwrap();
            assert_eq!(
                host.queued[source].is_some(),
                case["final"]["preparation_active"] == true
            );
            assert_eq!(
                host.commands
                    .battle()
                    .timeline()
                    .meter(source)
                    .unwrap()
                    .preparing,
                case["final"]["preparing"] == true,
            );
            match outcome {
                "active" => assert_eq!(host.actor_playback(source).unwrap(), playback),
                "ready" => {
                    assert!(host.casts[source].is_some());
                    assert!(host.preparation_idle_playback[source].is_none());
                }
                "fatal" => {
                    for _ in 0..8 {
                        host.arena.actor(source).unwrap().update(10.);
                        host.arena.actor(source).unwrap().update(0.);
                        host.advance(0.).unwrap();
                    }
                    assert_eq!(role.active_animation_name(), "z18");
                }
                _ => assert_eq!(role.active_animation_name(), "z04"),
            }
            assert!(host.blocked().is_none());
            host.arena.scene.unload();
            retired += 1;
        }
        assert_eq!(retired, 10);
        for case in models["cases"].as_array().unwrap() {
            let source = case["source"].as_u64().unwrap() as usize;
            let mut host = queued_preparation_host(assets.clone(), source);
            host.advance(0.).unwrap();
            let entity = host.arena.actor(source).unwrap();
            let controller = RoleController::get_role_controller(entity.clone()).unwrap();
            let animation = controller.inner::<RoleController>().active_animation();
            let mesh = animation.inner::<AnimatedMeshComponent>();
            assert!(mesh.set_playback_rate(case["rate"].as_f64().unwrap() as f32));
            let playback = host.actor_playback(source).unwrap();
            assert_eq!(case["starts"].as_array().unwrap().len(), 1);
            for frame in case["frames"].as_array().unwrap() {
                assert_eq!(frame["selected"], 34);
                assert_eq!(frame["state"], 1);
                entity.update(case["render_delta"].as_f64().unwrap() as f32);
                entity.update(0.);
                host.advance(0.).unwrap();
                assert_eq!(host.actor_playback(source).unwrap(), playback);
                assert!(!mesh.is_to_hold());
                assert!(!mesh.is_to_end());
            }
            host.arena.scene.unload();
        }
        for case in reactions["cases"].as_array().unwrap() {
            let source = case["source"].as_u64().unwrap() as usize;
            let mut host = queued_preparation_host(assets.clone(), source);
            host.advance(0.).unwrap();
            let controller =
                RoleController::get_role_controller(host.arena.actor(source).unwrap()).unwrap();
            let mut plays = vec!["z061".to_owned()];
            let mut over = None;
            let mut finished = false;
            for frame in 0..240 {
                if frame == 2 {
                    host.commands
                        .battle_mut_for_test()
                        .mutate_hp_for_test(source, -10);
                    host.receive_damage(source).unwrap();
                }
                if frame > 0 {
                    let report = host.advance(0.).unwrap();
                    if report
                        .reactions
                        .iter()
                        .any(|(slot, step)| *slot == source && step.over)
                    {
                        over = Some(frame);
                        assert_eq!(
                            controller.inner::<RoleController>().active_animation_name(),
                            "z05"
                        );
                        assert!(host.preparation_idle_playback[source].is_none());
                    }
                    if report
                        .reactions
                        .iter()
                        .any(|(slot, step)| *slot == source && step.finished)
                    {
                        assert_eq!(frame, over.unwrap() + 1);
                        finished = true;
                    }
                }
                let clip = controller.inner::<RoleController>().active_animation_name();
                if plays.last() != Some(&clip) {
                    plays.push(clip);
                }
                if finished {
                    break;
                }
                host.arena
                    .actor(source)
                    .unwrap()
                    .update(case["render_delta"].as_f64().unwrap() as f32);
            }
            assert!(finished);
            assert_eq!(
                plays,
                case["plays"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|play| play["name"].as_str().unwrap().to_owned())
                    .collect::<Vec<_>>(),
            );
            let native_over = case["completed"].as_u64().unwrap() as usize;
            assert_eq!(case["frames"][native_over]["pose"], 33);
            assert_eq!(case["frames"][native_over + 1]["pose"], 34);
            assert!(host.preparation_idle_playback[source].is_some());
            host.arena.scene.unload();
        }
        for source in [0, 4] {
            let mut host = queued_preparation_host(assets.clone(), source);
            let id = host.queued[source].take().unwrap();
            host.commands.cancel(id).unwrap();
            let other = 4 - source;
            host.queue_defend_command(other).unwrap();
            host.queue_defend_command(source).unwrap();
            host.advance(0.).unwrap();
            for _ in 0..32 {
                for slot in [source, other] {
                    host.arena.actor(slot).unwrap().update(10.);
                    host.arena.actor(slot).unwrap().update(0.);
                }
                host.advance(0.).unwrap();
                if host.guards[source].is_none() && host.guards[other].is_none() {
                    break;
                }
            }
            assert!(host.guard_idle_playback[source].is_some());
            host.commands
                .battle_mut_for_test()
                .timeline_mut()
                .set_progress(other, READY_THRESHOLD, 0, false);
            host.advance(0.).unwrap();
            assert!(host.guard_idle_playback[other].is_none());
            host.commands
                .battle_mut_for_test()
                .timeline_mut()
                .set_progress(source, READY_THRESHOLD, 0, false);
            host.queue_player_spell_command(source, 301, SpellTargets::Single(5))
                .unwrap();
            host.advance(0.).unwrap();
            let controller =
                RoleController::get_role_controller(host.arena.actor(source).unwrap()).unwrap();
            let priority = models["guard_priority"]
                .as_array()
                .unwrap()
                .iter()
                .find(|case| case["source"] == source)
                .unwrap();
            assert_eq!(priority["preparing"], 34);
            assert_eq!(
                controller.inner::<RoleController>().active_animation_name(),
                "z061"
            );
            assert!(
                host.commands
                    .battle()
                    .actor(source)
                    .unwrap()
                    .vitals
                    .defending
            );
            assert!(host.preparation_idle_playback[source].is_some());
            assert!(host.guard_idle_playback[source].is_none());
            host.advance(0.).unwrap();
            host.commands
                .battle_mut_for_test()
                .timeline_mut()
                .cancel_action(source);
            host.advance(0.).unwrap();
            assert_eq!(priority["retired"], 42);
            assert_eq!(
                controller.inner::<RoleController>().active_animation_name(),
                "z141"
            );
            assert!(host.preparation_idle_playback[source].is_none());
            assert!(host.guard_idle_playback[source].is_some());
            host.commands
                .battle_mut_for_test()
                .timeline_mut()
                .set_progress(source, READY_THRESHOLD, 0, false);
            host.advance(0.).unwrap();
            assert_eq!(
                controller.inner::<RoleController>().active_animation_name(),
                "z04"
            );
            assert!(host.guard_idle_playback[source].is_none());
            host.arena.scene.unload();
            for invalidation in [
                "unload",
                "role-replay",
                "mesh-replay",
                "reaction-role-replay",
                "reaction-mesh-replay",
                "finished-reaction-replay",
            ] {
                let mut host = queued_preparation_host(assets.clone(), source);
                host.advance(0.).unwrap();
                let controller =
                    RoleController::get_role_controller(host.arena.actor(source).unwrap()).unwrap();
                if invalidation.contains("reaction") {
                    host.receive_damage(source).unwrap();
                    if invalidation == "finished-reaction-replay" {
                        host.advance(0.).unwrap();
                        for _ in 0..8 {
                            host.arena.actor(source).unwrap().update(10.);
                            host.arena.actor(source).unwrap().update(0.);
                            if host
                                .advance(0.)
                                .unwrap()
                                .reactions
                                .iter()
                                .any(|(slot, step)| *slot == source && step.over)
                            {
                                break;
                            }
                        }
                        assert!(host.actor_tasks[source].is_idle());
                        assert!(host.idle_reactions[source].is_some());
                    }
                    assert!(host.preparation_idle_playback[source].is_none());
                }
                match invalidation {
                    "unload" => host.arena.actor(source).unwrap().unload(),
                    "role-replay" | "reaction-role-replay" | "finished-reaction-replay" => assert!(
                        controller
                            .inner::<RoleController>()
                            .try_play_anim("z061", RoleAnimationRepeatMode::Loop)
                    ),
                    "mesh-replay" | "reaction-mesh-replay" => controller
                        .inner::<RoleController>()
                        .active_animation()
                        .inner::<AnimatedMeshComponent>()
                        .replay_preserving_animation_events(),
                    _ => unreachable!(),
                }
                let before = host.time;
                let meter = *host.commands.battle().timeline().meter(source).unwrap();
                assert!(host.advance(0.016).is_err());
                assert_eq!(host.time, before);
                assert_eq!(
                    *host.commands.battle().timeline().meter(source).unwrap(),
                    meter
                );
                host.arena.scene.unload();
            }
            let mut host = queued_preparation_host(assets.clone(), source);
            let controller =
                RoleController::get_role_controller(host.arena.actor(source).unwrap()).unwrap();
            assert_eq!(
                controller.inner::<RoleController>().active_animation_name(),
                "z04"
            );
            for _ in 0..2 {
                let id = host.actor_tasks[source]
                    .inject(ActorTaskMode::Interrupt, Phase::Reaction(None))
                    .unwrap();
                host.actor_tasks[source].finish(id).unwrap();
            }
            host.advance(0.).unwrap();
            assert_eq!(
                controller.inner::<RoleController>().active_animation_name(),
                "z061"
            );
            assert!(!host.actor_tasks[source].is_idle());
            assert!(!host.actor_idle()[source]);
            host.arena.scene.unload();
        }
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH and fatal Defend/nonfatal selector reaction oracles"]
    fn shipped_fatal_defend_wheel_handoffs_start_only_live_guards() {
        use radiance_scripting::{
            TextureResolver,
            services::{sprite::SpriteUploader, texture_cache::ImguiTextureCache},
        };
        use std::cell::RefCell;

        struct Textures;
        impl TextureResolver for Textures {
            fn resolve(&mut self, id: i64) -> Option<imgui::TextureId> {
                Some(imgui::TextureId::from(id as usize))
            }
        }
        let mut cases = Vec::new();
        for variable in [
            "PAL3_FATAL_DEFEND_WHEEL_ORACLE",
            "PAL3_NONFATAL_SELECTOR_REACTION_ORACLE",
        ] {
            let native: serde_json::Value =
                serde_json::from_slice(&std::fs::read(std::env::var(variable).unwrap()).unwrap())
                    .unwrap();
            cases.extend(native["cases"].as_array().unwrap().iter().cloned());
        }
        let assets = Rc::new(AssetManager::new(
            Rc::new(UnusedFactory),
            Rc::new(packfs::init_virtual_fs(
                std::env::var("PAL3_ASSET_PATH").unwrap(),
                None,
            )),
        ));
        let cache = ImguiTextureCache::new(Rc::new(UnusedFactory));
        let skin = Rc::new(
            super::super::ui_skin::BattleUiSkin::load(
                &assets,
                &SpriteUploader::new(&cache),
                Rc::new(RefCell::new(Textures)),
            )
            .unwrap(),
        );
        let models = std::array::from_fn(|slot| {
            match slot {
                0 => "101",
                4 => "102",
                _ => "B06",
            }
            .to_owned()
        });
        let mut checked = 0;
        for size in [[800., 600.], [1200., 700.]] {
            let scale = (size[0] / 800.0_f32).min(size[1] / 600.);
            let origin = [
                ((size[0] - 800. * scale) / 2. + 10. * scale).floor(),
                ((size[1] - 600. * scale) / 2. + 225. * scale).floor(),
            ];
            for case in &cases {
                let source = case["source"].as_u64().unwrap() as usize;
                let other = case["other"].as_u64().unwrap() as usize;
                let expected_guard = if case["kind"] != "fatal-source" {
                    Some(source)
                } else if case["boundary"] == "pressed" && case["other_ready"] == true {
                    Some(other)
                } else {
                    None
                };
                let mut host = casting_host(assets.clone(), source);
                host.time = 0.;
                let actors = std::array::from_fn(|slot| {
                    host.commands
                        .battle()
                        .actor(slot)
                        .cloned()
                        .map(|mut actor| {
                            if slot < 5 {
                                actor.vitals.current.hp = 100;
                                actor.vitals.maximum.hp = 100;
                            }
                            actor
                        })
                });
                host.commands =
                    BattleCommands::new(BattleState::new(actors, Opening::PartyReady, 6, 0));
                host.commands.set_running(true);
                if case["other_ready"] == false {
                    assert!(
                        host.commands
                            .battle_mut_for_test()
                            .timeline_mut()
                            .set_progress(other, 0, 0, false)
                    );
                }
                host.set_ui_skin(skin.clone(), &models).unwrap();
                assert!(host.select_source(source));
                let rng = *host.commands.battle().rng();
                let mut context = imgui::Context::create();
                context.set_ini_filename(None);
                context.io_mut().display_size = size;
                context.io_mut().delta_time = 0.016;
                context.io_mut().config_input_trickle_event_queue = false;
                context.fonts().build_rgba32_texture();
                let mut admitted = Vec::new();
                for (index, frame) in case["steps"].as_array().unwrap().iter().enumerate() {
                    if let Some(change) = frame["hp_change"].as_object() {
                        let victim = change["slot"].as_u64().unwrap() as usize;
                        host.commands
                            .battle_mut_for_test()
                            .mutate_hp_for_test(victim, change["delta"].as_i64().unwrap() as i32);
                        if matches!(
                            case["kind"].as_str(),
                            Some("nonfatal-source" | "nonfatal-other")
                        ) && case["notice"] != true
                        {
                            // The original selector oracle suppresses nonfatal group6.
                            host.apply_death_presentations().unwrap();
                        } else {
                            host.receive_damage(victim).unwrap();
                        }
                    }
                    let step = host.advance(0.).unwrap();
                    if let Some(command) = step.ui_command {
                        let id = command.unwrap();
                        assert_eq!(index, 6, "{case}");
                        let slot = expected_guard.unwrap();
                        assert_eq!(host.queued[slot], Some(id));
                        admitted.push(id);
                    }
                    let point = frame["mouse"].as_array().unwrap();
                    context.io_mut().add_mouse_pos_event([
                        origin[0] + point[0].as_f64().unwrap() as f32 * scale,
                        origin[1] + point[1].as_f64().unwrap() as f32 * scale,
                    ]);
                    context
                        .io_mut()
                        .add_mouse_button_event(imgui::MouseButton::Left, frame["down"] == true);
                    host.draw_ui(context.frame(), &models);
                    context.render();
                    if case["owned_replay"] == true {
                        assert_eq!(
                            host.ui.selected_source(),
                            frame["after_selector"]["source"]
                                .as_i64()
                                .and_then(|slot| usize::try_from(slot).ok()),
                            "source{source} {} {} ready{} frame{index}",
                            case["boundary"],
                            case["kind"],
                            case["other_ready"],
                        );
                        assert_eq!(
                            host.ui.selected_scene_labels(&host.commands),
                            std::array::from_fn(|slot| {
                                frame["after_selector"]["labels"][slot] == 1
                            }),
                        );
                    }
                    let audio = host.ui.take_audio();
                    if case["owned_replay"] == true {
                        let mut expected = Vec::new();
                        if index == 0 {
                            expected.push("wa003");
                        }
                        expected.extend(
                            frame["events"]
                                .as_array()
                                .unwrap()
                                .iter()
                                .filter(|event| event["kind"] == "sound")
                                .map(|event| event["name"].as_str().unwrap()),
                        );
                        assert_eq!(
                            audio
                                .iter()
                                .map(|cue| cue.name.as_str())
                                .collect::<Vec<_>>(),
                            expected,
                        );
                    }
                    assert!(host.blocked().is_none());
                }
                assert_eq!(admitted.len(), usize::from(expected_guard.is_some()));
                if let Some(slot) = expected_guard {
                    let role = RoleController::get_role_controller(host.arena.actor(slot).unwrap())
                        .unwrap();
                    assert_eq!(
                        role.inner::<RoleController>().active_animation_name(),
                        if case["notice"] == true && case["victim_selected"] == true {
                            "z05"
                        } else {
                            "z14"
                        },
                    );
                    assert!(host.guards[slot].is_some());
                    let mut activations = 0;
                    for _ in 0..8 {
                        host.arena.actor(slot).unwrap().update(10.);
                        host.arena.actor(slot).unwrap().update(0.);
                        let step = host.advance(0.).unwrap();
                        activations += step
                            .guards
                            .iter()
                            .filter(|(source, guard)| *source == slot && guard.activated)
                            .count();
                        if step
                            .guards
                            .iter()
                            .any(|(source, guard)| *source == slot && guard.finished)
                        {
                            break;
                        }
                    }
                    assert_eq!(activations, 1);
                    assert!(host.commands.battle().actor(slot).unwrap().vitals.defending);
                    assert_eq!(
                        role.inner::<RoleController>().active_animation_name(),
                        "z141"
                    );
                }
                for slot in [source, other] {
                    if Some(slot) != expected_guard {
                        assert!(host.queued[slot].is_none());
                        assert!(host.guards[slot].is_none());
                        assert!(!host.commands.battle().actor(slot).unwrap().vitals.defending);
                    }
                    assert_eq!(
                        host.commands
                            .battle()
                            .actor(slot)
                            .unwrap()
                            .vitals
                            .current
                            .mp,
                        10000
                    );
                }
                assert_eq!(*host.commands.battle().rng(), rng);
                host.arena.scene.unload();
                checked += 1;
            }
        }
        assert_eq!(checked, 88);
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH; UI-held real actor owners before admission"]
    fn shipped_ui_selection_rejects_unloaded_owners_before_clocks() {
        use crate::openpal3::states::magic::MagicState;
        use radiance_scripting::{
            TextureResolver,
            services::{sprite::SpriteUploader, texture_cache::ImguiTextureCache},
        };
        use std::cell::RefCell;

        struct Textures;
        impl TextureResolver for Textures {
            fn resolve(&mut self, id: i64) -> Option<imgui::TextureId> {
                Some(imgui::TextureId::from(id as usize))
            }
        }
        let assets = Rc::new(AssetManager::new(
            Rc::new(UnusedFactory),
            Rc::new(packfs::init_virtual_fs(
                std::env::var("PAL3_ASSET_PATH").unwrap(),
                None,
            )),
        ));
        let cache = ImguiTextureCache::new(Rc::new(UnusedFactory));
        let skin = Rc::new(
            super::super::ui_skin::BattleUiSkin::load(
                &assets,
                &SpriteUploader::new(&cache),
                Rc::new(RefCell::new(Textures)),
            )
            .unwrap(),
        );
        let models = std::array::from_fn(|slot| {
            match slot {
                0 => "101",
                4 => "102",
                _ => "B06",
            }
            .to_owned()
        });
        for source in [0, 4] {
            for phase in [
                "acquire",
                "wheel",
                "reaction",
                "reaction-stale",
                "list",
                "attack",
                "single",
                "group",
                "pending-attack",
                "pending-single",
                "pending-group",
                "defend",
            ] {
                for invalidation in ["source", "target"] {
                    if invalidation == "target"
                        && matches!(
                            phase,
                            "acquire" | "wheel" | "reaction" | "reaction-stale" | "list" | "defend"
                        )
                    {
                        continue;
                    }
                    let mut host = casting_host(assets.clone(), source);
                    host.time = 0.;
                    let group = if source == 0 { 316 } else { 321 };
                    let mut magic = MagicState::default();
                    for spell in [301, group] {
                        assert!(magic.learn(source as i32, spell, &assets.stats_data()));
                    }
                    let actors =
                        std::array::from_fn(|slot| host.commands.battle().actor(slot).cloned());
                    host.commands = BattleCommands::new(
                        BattleState::new(actors, Opening::PartyReady, 6, 0).with_party_magic(magic),
                    );
                    host.commands.set_running(true);
                    host.enable_trial_casting(&assets).unwrap();
                    host.set_ui_skin(skin.clone(), &models).unwrap();
                    if phase == "acquire" {
                        host.arena.actor(source).unwrap().unload();
                        assert!(!host.select_source(source));
                        assert!(host.advance(0.016).unwrap().ui_command.is_none());
                        assert_eq!(
                            host.ui.selected_source(),
                            Some(if source == 0 { 4 } else { 0 })
                        );
                        assert!(host.queued[source].is_none());
                        host.arena.scene.unload();
                        continue;
                    }
                    assert!(host.select_source(source));
                    if phase.contains("single") || phase.contains("group") || phase == "list" {
                        assert!(host.ui.open_spells(&host.commands));
                        if phase != "list" {
                            assert!(host.ui.begin_spell(
                                &host.commands,
                                if phase.contains("group") { group } else { 301 }
                            ));
                        }
                    } else if phase.contains("attack") {
                        assert!(host.ui.begin_attack(&host.commands));
                    } else if phase == "defend" {
                        assert!(host.select_defend());
                    }
                    if phase.starts_with("reaction") {
                        host.commands
                            .battle_mut_for_test()
                            .mutate_hp_for_test(source, -10);
                        host.receive_damage(source).unwrap();
                    }
                    let target = if phase.starts_with("pending-") {
                        assert!(host.ui.choose_target(&host.commands, 5));
                        5
                    } else {
                        host.ui
                            .selected_scene_actors(&host.commands)
                            .into_iter()
                            .enumerate()
                            .find(|&(slot, selected)| slot >= 5 && selected)
                            .map_or(5, |(slot, _)| slot)
                    };
                    let magic = host.commands.battle().party_magic().unwrap().clone();
                    let rng = *host.commands.battle().rng();
                    if phase == "reaction-stale" {
                        RoleController::get_role_controller(host.arena.actor(source).unwrap())
                            .unwrap()
                            .inner::<RoleController>()
                            .replay_anim();
                    } else {
                        host.arena
                            .actor(if invalidation == "source" {
                                source
                            } else {
                                target
                            })
                            .unwrap()
                            .unload();
                    }
                    let result = host.advance(0.016);
                    assert_eq!(host.time, 0., "{source}/{phase}/{invalidation}");
                    assert_eq!(host.commands.battle().timeline().time(), 0.);
                    assert!(result.is_err(), "{source}/{phase}/{invalidation}");
                    assert!(host.blocked().is_some());
                    assert!(host.queued[source].is_none());
                    assert!(!host.ui.is_open());
                    assert_eq!(host.commands.battle().party_magic().unwrap(), &magic);
                    assert_eq!(*host.commands.battle().rng(), rng);
                    let meter = host.commands.battle().timeline().meter(source).unwrap();
                    assert_eq!(
                        (meter.ready, meter.action, meter.preparing),
                        (11500, 0, false)
                    );
                    assert_eq!(
                        host.commands
                            .battle()
                            .actor(source)
                            .unwrap()
                            .vitals
                            .current
                            .mp,
                        10000
                    );
                    host.arena.scene.unload();
                }
            }
        }
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH; source/arena unload between admission and startup"]
    fn shipped_deferred_commands_reject_unloaded_owners_before_starting() {
        use crate::openpal3::states::magic::MagicState;

        let assets = Rc::new(AssetManager::new(
            Rc::new(UnusedFactory),
            Rc::new(packfs::init_virtual_fs(
                std::env::var("PAL3_ASSET_PATH").unwrap(),
                None,
            )),
        ));
        for source in [0, 4] {
            for action in ["attack", "defend", "prepare", "instant", "single"] {
                for invalidation in ["source", "target", "arena"] {
                    if (action == "defend" && invalidation == "target")
                        || (action == "single" && invalidation != "target")
                    {
                        continue;
                    }
                    let mut host = casting_host(assets.clone(), source);
                    let spell = if action == "single" {
                        301
                    } else if source == 0 {
                        316
                    } else {
                        321
                    };
                    let mut magic = MagicState::default();
                    assert!(magic.learn(source as i32, spell, &assets.stats_data()));
                    if action == "instant" {
                        let mut value = serde_json::to_value(&magic).unwrap();
                        value["learned"][source][spell.to_string()]["level"] = 3.into();
                        magic = serde_json::from_value(value).unwrap();
                    }
                    let actors =
                        std::array::from_fn(|slot| host.commands.battle().actor(slot).cloned());
                    host.commands = BattleCommands::new(
                        BattleState::new(actors, Opening::PartyReady, 6, 0).with_party_magic(magic),
                    );
                    host.commands.set_running(true);
                    host.enable_trial_casting(&assets).unwrap();
                    assert!(host.select_source(source));
                    assert!(match action {
                        "attack" => host.select_attack_target(5),
                        "defend" => host.select_defend(),
                        _ => host.select_spell_target(spell, 5),
                    });
                    let id = host.advance(0.).unwrap().ui_command.unwrap().unwrap();
                    assert_eq!(host.queued[source], Some(id));
                    let time = host.commands.battle().timeline().time();
                    let magic = host.commands.battle().party_magic().unwrap().clone();
                    let rng = *host.commands.battle().rng();
                    if invalidation == "arena" {
                        host.arena.scene.unload();
                    } else {
                        host.arena
                            .actor(if invalidation == "source" { source } else { 5 })
                            .unwrap()
                            .unload();
                        assert!(host.arena.scene.is_active());
                    }
                    assert!(
                        host.advance(0.016).is_err(),
                        "{source}/{action}/{invalidation}"
                    );
                    assert!(host.blocked().is_some());
                    assert_eq!(host.commands.battle().timeline().time(), time);
                    assert_eq!(host.time, time);
                    assert_eq!(host.queued[source], Some(id));
                    assert_eq!(host.commands.battle().party_magic().unwrap(), &magic);
                    assert_eq!(*host.commands.battle().rng(), rng);
                    let meter = host.commands.battle().timeline().meter(source).unwrap();
                    assert_eq!(
                        (meter.ready, meter.action, meter.preparing),
                        (11500, 0, false)
                    );
                    assert!(host.melees[source].is_none());
                    assert!(host.guards[source].is_none());
                    assert!(host.casts[source].is_none());
                    assert_eq!(
                        host.commands
                            .battle()
                            .actor(source)
                            .unwrap()
                            .vitals
                            .current
                            .mp,
                        10000
                    );
                    host.arena.scene.unload();
                }
            }
        }
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH; original actors and CPU host, not native GPU"]
    fn shipped_disabled_guard_rejects_stale_playback_and_unloaded_owners() {
        let assets = Rc::new(AssetManager::new(
            Rc::new(UnusedFactory),
            Rc::new(packfs::init_virtual_fs(
                std::env::var("PAL3_ASSET_PATH").unwrap(),
                None,
            )),
        ));
        for source in [0, 4] {
            for invalidation in ["role", "mesh", "unload"] {
                let mut host = Box::new(live_admission_host(assets.clone(), source, 0));
                host.queue_defend_command(source).unwrap();
                host.advance(0.).unwrap();
                let entity = host.arena.actor(source).unwrap();
                let controller = RoleController::get_role_controller(entity.clone()).unwrap();
                let role = controller.inner::<RoleController>();
                let actors = std::array::from_fn(|slot| {
                    host.commands
                        .battle()
                        .actor(slot)
                        .cloned()
                        .map(|mut actor| {
                            if slot == source {
                                actor.vitals.enabled = false;
                                actor.vitals.current.hp = 0;
                            }
                            actor
                        })
                });
                *host.commands.battle_mut_for_test() =
                    BattleState::new(actors, Opening::PartyReady, 6, 0);
                match invalidation {
                    "role" => role.replay_anim(),
                    "mesh" => role.active_animation().play(true),
                    "unload" => entity.unload(),
                    _ => unreachable!(),
                }
                assert!(host.advance(0.).is_err(), "{source}/{invalidation}");
                assert!(host.blocked().is_some());
                assert!(
                    !host
                        .commands
                        .battle()
                        .actor(source)
                        .unwrap()
                        .vitals
                        .defending
                );
                host.arena.scene.unload();
            }
        }
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH; real actor clips and CPU host, not native GPU"]
    fn shipped_player_spell_ui_dispatches_z06_and_one_owned_effect() {
        use crate::openpal3::{
            combat::{
                lifecycle::{BattleOutcome, BattleSettings},
                settlement::BattleSettlement,
            },
            states::persistent_state::PersistentState,
        };
        use radiance_scripting::{
            TextureResolver,
            services::{sprite::SpriteUploader, texture_cache::ImguiTextureCache},
        };
        use std::cell::RefCell;

        struct Textures;
        impl TextureResolver for Textures {
            fn resolve(&mut self, id: i64) -> Option<imgui::TextureId> {
                Some(imgui::TextureId::from(id as usize))
            }
        }
        let assets = Rc::new(AssetManager::new(
            Rc::new(UnusedFactory),
            Rc::new(packfs::init_virtual_fs(
                std::env::var("PAL3_ASSET_PATH").unwrap(),
                None,
            )),
        ));
        let data = assets.stats_data();
        let mut host = casting_host(assets.clone(), 0);
        let actors = std::array::from_fn(|slot| {
            host.commands
                .battle()
                .actor(slot)
                .cloned()
                .map(|mut actor| {
                    if slot >= 5 {
                        actor.vitals.current.hp = 1;
                    }
                    actor
                })
        });
        let mut state = PersistentState::new("OpenPAL3".into());
        for role in 0..5 {
            state.party_mut().set_in_team(role, [0, 4].contains(&role));
            while state.stats().character(role).unwrap().level() < 20 {
                assert!(state.stats_mut().advance_level(role, &data));
            }
        }
        assert!(state.magic_mut().learn(0, 316, &data));
        host.commands = BattleCommands::new(
            BattleState::new(actors.clone(), Opening::PartyReady, 6, 0)
                .with_party_magic(state.magic().clone()),
        );
        host.commands.set_running(true);
        host.enable_trial_casting(&assets).unwrap();
        let cache = ImguiTextureCache::new(Rc::new(UnusedFactory));
        let skin = Rc::new(
            super::super::ui_skin::BattleUiSkin::load(
                &assets,
                &SpriteUploader::new(&cache),
                Rc::new(RefCell::new(Textures)),
            )
            .unwrap(),
        );
        let models = std::array::from_fn(|slot| {
            if slot == 0 {
                "101"
            } else if slot == 4 {
                "102"
            } else {
                "B06"
            }
            .to_owned()
        });
        let guard_oracle: Option<serde_json::Value> =
            std::env::var("PAL3_DEFEND_GROUP_DISPATCH_ORACLE")
                .ok()
                .map(|path| serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap());
        let frame_oracle: Option<serde_json::Value> =
            std::env::var("PAL3_DEFEND_OUTER_FRAME_ORACLE")
                .ok()
                .map(|path| serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap());
        let model_oracle: Option<serde_json::Value> =
            std::env::var("PAL3_DEFEND_MODEL_FRAME_ORACLE")
                .ok()
                .map(|path| serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap());
        let disabled_guard_oracle: Option<serde_json::Value> =
            std::env::var("PAL3_DISABLED_GUARD_COMPLETION_ORACLE")
                .ok()
                .map(|path| serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap());
        for (source, early_ready, paused_wheel, overflow, disabled) in [
            (0, false, false, false, false),
            (0, true, false, false, false),
            (4, false, false, false, false),
            (4, true, false, false, false),
            (0, false, true, false, false),
            (4, false, true, false, false),
            (0, false, true, true, false),
            (4, false, true, true, false),
            (0, false, true, true, true),
            (4, false, true, true, true),
        ] {
            let native = guard_oracle.as_ref().map(|oracle| {
                oracle["cases"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|case| {
                        case["source"] == source
                            && case["variant"] == if early_ready { "early_ready" } else { "normal" }
                    })
                    .unwrap()
            });
            let native_model = model_oracle.as_ref().map(|oracle| {
                oracle["cases"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|case| {
                        case["source"] == source
                            && case["paused"] == paused_wheel
                            && case["rate"] == 1.
                            && case["render_delta"] == 0.125
                    })
                    .unwrap()
            });
            let mut guard = Box::new(live_admission_host(assets.clone(), source, 0));
            // These bounded guard oracles install the manager directly in slot0.
            guard.commands.set_player_manager_slot_for_test(0);
            for slot in [0, 4, 5, 10].into_iter().filter(|&slot| slot != source) {
                guard
                    .commands
                    .battle_mut_for_test()
                    .timeline_mut()
                    .set_progress(slot, 0, 0, false);
            }
            guard.set_ui_skin(skin.clone(), &models).unwrap();
            assert!(guard.select_source(source));
            let anchor = guard
                .arena
                .label_anchor(
                    source,
                    guard.commands.battle().actor(source).unwrap().role_id,
                )
                .unwrap();
            assert!(
                guard
                    .ui
                    .scene_label(
                        &guard.commands,
                        &guard.arena.scene.camera(),
                        [800., 600.],
                        source,
                        anchor,
                    )
                    .is_some()
            );
            assert!(
                guard
                    .commands
                    .battle()
                    .timeline()
                    .meter(source)
                    .unwrap()
                    .held()
            );
            assert!(guard.guards[source].is_none());
            let mut context = imgui::Context::create();
            context.set_ini_filename(None);
            context.io_mut().display_size = [800., 600.];
            context.fonts().build_rgba32_texture();
            context.io_mut().add_mouse_pos_event([144., 404.]);
            for (frame, down) in [false, true, true, false, false, false, false]
                .into_iter()
                .enumerate()
            {
                context
                    .io_mut()
                    .add_mouse_button_event(imgui::MouseButton::Left, down);
                guard.draw_ui(context.frame(), &models);
                let draw = context.render();
                let wheel_visible = draw.draw_lists().any(|list| {
                    list.vtx_buffer()
                        .iter()
                        .any(|vertex| vertex.pos == [10., 225.])
                });
                assert_eq!(
                    wheel_visible,
                    frame < 5,
                    "source{source} early{early_ready} paused{paused_wheel} overflow{overflow} disabled{disabled} frame{frame}"
                );
                assert!(guard.guards[source].is_none());
            }
            assert!(
                guard
                    .ui
                    .scene_label(
                        &guard.commands,
                        &guard.arena.scene.camera(),
                        [800., 600.],
                        source,
                        anchor,
                    )
                    .is_some()
            );
            let id = guard
                .advance(if paused_wheel { 0.125 } else { 0. })
                .unwrap()
                .ui_command
                .unwrap()
                .unwrap();
            assert!(guard.guards[source].is_some());
            assert!(!guard.ui.is_open());
            assert!(
                !guard
                    .commands
                    .battle()
                    .timeline()
                    .meter(source)
                    .unwrap()
                    .held()
            );
            assert!(
                guard
                    .ui
                    .scene_label(
                        &guard.commands,
                        &guard.arena.scene.camera(),
                        [800., 600.],
                        source,
                        anchor,
                    )
                    .is_none()
            );
            let entity = guard.arena.actor(source).unwrap();
            assert_eq!(
                RoleController::get_role_controller(entity.clone())
                    .unwrap()
                    .inner::<RoleController>()
                    .active_animation_name(),
                "z14"
            );
            let guard_ready = guard
                .commands
                .battle()
                .timeline()
                .meter(source)
                .unwrap()
                .ready;
            if paused_wheel {
                assert!(guard_ready > 0);
            } else {
                assert_eq!(guard_ready, 0);
            }
            assert!(
                !guard
                    .commands
                    .battle()
                    .actor(source)
                    .unwrap()
                    .vitals
                    .defending
            );
            let other_source = if source == 0 { 4 } else { 0 };
            if paused_wheel {
                guard
                    .commands
                    .battle_mut_for_test()
                    .timeline_mut()
                    .set_progress(other_source, 11500, 0, false);
                assert!(guard.select_source(other_source));
                let step = guard.advance(0.125).unwrap();
                assert!(step.guards.iter().all(|(_, step)| !step.activated));
                assert!(guard.commands.battle().timeline().paused());
                assert!(guard.ui.is_open());
                assert_eq!(
                    guard
                        .commands
                        .battle()
                        .timeline()
                        .meter(source)
                        .unwrap()
                        .ready,
                    guard_ready
                );
                guard.draw_ui(context.frame(), &models);
                context.render();
            }
            if overflow {
                let controller = RoleController::get_role_controller(entity.clone()).unwrap();
                let mesh = controller.inner::<RoleController>().active_animation();
                let component = mesh.inner::<AnimatedMeshComponent>();
                component.set_animation_events(
                    (0..8)
                        .map(|_| {
                            radiance::components::mesh::event::AnimationEvent::new(
                                "over".into(),
                                0.01,
                            )
                        })
                        .collect(),
                );
                entity.update(10.);
                entity.update(0.);
                assert!(component.animation_events_overflowed());
                if disabled {
                    let actors = std::array::from_fn(|slot| {
                        guard
                            .commands
                            .battle()
                            .actor(slot)
                            .cloned()
                            .map(|mut actor| {
                                if slot == source {
                                    actor.vitals.enabled = false;
                                    actor.vitals.current.hp = 0;
                                }
                                actor
                            })
                    });
                    let mut battle = BattleState::new(actors, Opening::PartyReady, 6, 0);
                    std::mem::swap(
                        battle.timeline_mut(),
                        guard.commands.battle_mut_for_test().timeline_mut(),
                    );
                    *guard.commands.battle_mut_for_test() = battle;
                    assert!(guard.advance(0.).unwrap().guards[0].1.activated);
                    assert!(guard.advance(0.).unwrap().guards[0].1.finished);
                    assert!(guard.guards[source].is_none());
                    assert!(guard.blocked().is_none());
                    assert!(guard.ui.is_open());
                    assert!(
                        guard
                            .commands
                            .battle()
                            .timeline()
                            .meter(other_source)
                            .unwrap()
                            .held()
                    );
                    assert_eq!(
                        controller.inner::<RoleController>().active_animation_name(),
                        "z18"
                    );
                    if let Some(oracle) = &disabled_guard_oracle {
                        let native = oracle["cases"]
                            .as_array()
                            .unwrap()
                            .iter()
                            .find(|case| {
                                case["source"] == source
                                    && case["enabled"] == false
                                    && case["queue"] == "drained"
                            })
                            .unwrap();
                        assert_eq!(native["after"]["defending"], true);
                        assert_eq!(native["after"]["tasks"], 0);
                        assert_eq!(native["released"]["protected"], false);
                    }
                    guard.arena.scene.unload();
                    continue;
                }
                assert!(
                    guard
                        .advance(0.)
                        .err()
                        .unwrap()
                        .to_string()
                        .contains("EventQueueOverflow")
                );
                assert!(guard.blocked().is_some());
                assert!(!guard.ui.is_open());
                assert!(
                    !guard
                        .commands
                        .battle()
                        .timeline()
                        .meter(other_source)
                        .unwrap()
                        .held()
                );
                assert!(
                    !guard
                        .commands
                        .battle()
                        .actor(source)
                        .unwrap()
                        .vitals
                        .defending
                );
                assert!(!guard.select_source(other_source));
                assert!(!guard.select_defend());
                assert!(guard.advance(0.).is_err());
                guard.arena.scene.unload();
                continue;
            }
            if early_ready {
                guard
                    .commands
                    .battle_mut_for_test()
                    .timeline_mut()
                    .set_progress(source, 11500, 0, false);
                guard.advance(0.).unwrap();
                assert!(guard.commands.defend_presentation_source(id).is_err());
                assert!(guard.guards[source].is_some());
                assert!(!guard.select_source(source));
                assert!(!guard.ui.is_open());
                assert!(
                    !guard
                        .commands
                        .battle()
                        .actor(source)
                        .unwrap()
                        .vitals
                        .defending
                );
                if let Some(native) = native {
                    assert_eq!(native["frames"][2]["actor"]["command_active"], false);
                    assert_eq!(native["frames"][2]["actor"]["protected"], true);
                    assert_eq!(native["frames"][2]["actor"]["defending"], false);
                }
                guard.draw_ui(context.frame(), &models);
                context.render();
            }
            entity.update(10.);
            entity.update(0.);
            let before_consume = guard
                .commands
                .battle()
                .actor(source)
                .unwrap()
                .vitals
                .defending;
            assert!(!before_consume);
            if let Some(native) = native_model {
                let produced = native["first_over"].as_u64().unwrap() as usize;
                let consumed = native["activated"].as_u64().unwrap() as usize;
                assert_eq!(consumed, produced + 1);
                assert_eq!(
                    native["frames"][produced]["state"]["defending"],
                    before_consume
                );
            }
            assert!(guard.advance(0.).unwrap().guards[0].1.activated);
            assert!(
                guard
                    .commands
                    .battle()
                    .actor(source)
                    .unwrap()
                    .vitals
                    .defending
            );
            if let Some(native) = native {
                assert_eq!(native["frames"][6]["actor"]["defending"], true);
                assert_eq!(native["frames"][6]["actor"]["command_active"], !early_ready);
                assert_eq!(
                    guard.commands.defend_presentation_source(id).is_ok(),
                    !early_ready,
                );
            }
            if let Some(native) = native_model {
                let consumed = native["activated"].as_u64().unwrap() as usize;
                assert_eq!(
                    native["frames"][consumed]["state"]["defending"],
                    guard
                        .commands
                        .battle()
                        .actor(source)
                        .unwrap()
                        .vitals
                        .defending
                );
            }
            guard.draw_ui(context.frame(), &models);
            context.render();
            assert!(guard.advance(0.).unwrap().guards[0].1.finished);
            assert!(guard.guards[source].is_none());
            if let Some(native) = native_model {
                let consumed = native["activated"].as_u64().unwrap() as usize;
                assert_eq!(native["frames"][consumed + 1]["state"]["protected"], false);
            }
            if let Some(native) = native {
                assert_eq!(native["frames"][7]["actor"]["protected"], false);
            }
            assert_eq!(
                RoleController::get_role_controller(entity.clone())
                    .unwrap()
                    .inner::<RoleController>()
                    .active_animation_name(),
                "z141"
            );
            if paused_wheel {
                assert!(guard.commands.battle().timeline().paused());
                assert!(guard.ui.is_open());
                assert!(
                    guard
                        .commands
                        .battle()
                        .timeline()
                        .meter(other_source)
                        .unwrap()
                        .held()
                );
                assert_eq!(
                    guard
                        .commands
                        .battle()
                        .timeline()
                        .meter(source)
                        .unwrap()
                        .ready,
                    guard_ready
                );
                if let Some(oracle) = &frame_oracle {
                    let native = oracle["cases"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .find(|case| {
                            case["source"] == source && case["paused"] == true && case["rate"] == 1.
                        })
                        .unwrap();
                    let frames = native["frames"].as_array().unwrap();
                    assert_eq!(frames[1]["state"]["paused"], true);
                    assert_eq!(frames[3]["state"]["defending"], true);
                    assert_eq!(frames[3]["state"]["tasks"], 0);
                    assert_eq!(frames[4]["state"]["protected"], false);
                    assert_eq!(
                        frames.last().unwrap()["state"]["ready"],
                        frames[0]["state"]["ready"]
                    );
                    assert_eq!(frames.last().unwrap()["state"]["groups"], 0);
                }
                guard
                    .commands
                    .battle_mut_for_test()
                    .timeline_mut()
                    .set_progress(other_source, 0, 0, false);
                guard.cancel_selection();
                guard.advance(0.).unwrap();
                assert!(!guard.ui.is_open());
                assert!(!guard.commands.battle().timeline().paused());
            }
            if !early_ready {
                guard
                    .commands
                    .battle_mut_for_test()
                    .timeline_mut()
                    .set_progress(source, 11500, 0, false);
                guard.advance(0.).unwrap();
                assert!(
                    !guard
                        .commands
                        .battle()
                        .actor(source)
                        .unwrap()
                        .vitals
                        .defending
                );
                assert_eq!(
                    RoleController::get_role_controller(entity)
                        .unwrap()
                        .inner::<RoleController>()
                        .active_animation_name(),
                    "z04"
                );
            }
            guard.arena.scene.unload();
        }
        let resident_oracle: Option<serde_json::Value> =
            std::env::var("PAL3_GUARD_RESIDENT_INTERRUPTION_ORACLE")
                .ok()
                .map(|path| serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap());
        for source in [0, 4] {
            for overflow in [false, true] {
                let mut guard = Box::new(live_admission_host(assets.clone(), source, 0));
                guard.commands.set_player_manager_slot_for_test(0);
                guard.set_ui_skin(skin.clone(), &models).unwrap();
                assert!(guard.select_source(source) && guard.select_defend());
                guard.advance(0.).unwrap();
                let other = if source == 0 { 4 } else { 0 };
                assert!(guard.select_source(other));
                guard.guards[source]
                    .as_mut()
                    .unwrap()
                    .receive_damage(&guard.commands)
                    .unwrap();
                guard.advance(0.).unwrap();
                let entity = guard.arena.actor(source).unwrap();
                let controller = RoleController::get_role_controller(entity.clone()).unwrap();
                let role = controller.inner::<RoleController>();
                assert_eq!(role.active_animation_name(), "z05");
                let mesh = role.active_animation();
                let component = mesh.inner::<AnimatedMeshComponent>();
                component.set_animation_events(
                    (0..if overflow { 8 } else { 2 })
                        .map(|_| {
                            radiance::components::mesh::event::AnimationEvent::new(
                                "over".into(),
                                0.01,
                            )
                        })
                        .collect(),
                );
                entity.update(10.);
                entity.update(0.);
                assert_eq!(component.animation_events_overflowed(), overflow);
                guard.guards[source]
                    .as_mut()
                    .unwrap()
                    .receive_damage(&guard.commands)
                    .unwrap();
                guard.advance(0.).unwrap();
                if overflow {
                    assert!(component.animation_events_overflowed());
                    assert!(
                        guard
                            .advance(0.)
                            .err()
                            .unwrap()
                            .to_string()
                            .contains("EventQueueOverflow")
                    );
                    assert!(!guard.ui.is_open());
                    assert!(
                        !guard
                            .commands
                            .battle()
                            .timeline()
                            .meter(other)
                            .unwrap()
                            .held()
                    );
                } else {
                    let step = guard.advance(0.).unwrap();
                    assert!(
                        step.reactions
                            .iter()
                            .any(|(slot, reaction)| *slot == source && reaction.finished)
                    );
                    assert!(guard.advance(0.).unwrap().guards[0].1.started);
                    assert_eq!(role.active_animation_name(), "z14");
                    assert!(
                        !guard
                            .commands
                            .battle()
                            .actor(source)
                            .unwrap()
                            .vitals
                            .defending
                    );
                    assert!(guard.ui.is_open());
                    assert!(
                        guard
                            .commands
                            .battle()
                            .timeline()
                            .meter(other)
                            .unwrap()
                            .held()
                    );
                    if let Some(oracle) = &resident_oracle {
                        let native = oracle["repeated"]
                            .as_array()
                            .unwrap()
                            .iter()
                            .find(|case| case["source"] == source && case["retained"] == 2)
                            .unwrap();
                        assert_eq!(native["rewinds"][0]["unread"], 1);
                        assert_eq!(native["plays"][2]["action"], "z14");
                        assert_eq!(native["frames"][4]["state"]["defending"], false);
                    }
                }
                guard.arena.scene.unload();
            }
        }
        for source in [0, 4] {
            for invalidation in ["role", "mesh", "unload"] {
                let mut melee = Box::new(live_admission_host(assets.clone(), source, 0));
                melee.set_ui_skin(skin.clone(), &models).unwrap();
                melee.queue_attack(source, 5).unwrap();
                melee.advance(0.).unwrap();
                let other = 4 - source;
                assert!(melee.select_source(other));
                assert!(
                    melee
                        .commands
                        .battle()
                        .timeline()
                        .meter(other)
                        .unwrap()
                        .held()
                );
                let entity = melee.arena.actor(source).unwrap();
                let controller = RoleController::get_role_controller(entity.clone()).unwrap();
                let role = controller.inner::<RoleController>();
                match invalidation {
                    "role" => role.replay_anim(),
                    "mesh" => role.active_animation().play(true),
                    "unload" => entity.unload(),
                    _ => unreachable!(),
                }
                let step = melee.advance(0.).unwrap();
                assert!(
                    step.melees
                        .iter()
                        .any(|(slot, step)| *slot == source && step.cancelled)
                );
                assert!(melee.blocked().is_some());
                assert_eq!(melee.ui.selected_source(), None, "{source}/{invalidation}");
                assert!(
                    !melee
                        .commands
                        .battle()
                        .timeline()
                        .meter(other)
                        .unwrap()
                        .held()
                );
                assert!(!melee.commands.battle().timeline().running());
                melee.arena.scene.unload();
            }
        }
        for source in [0, 4] {
            let mut fatal = Box::new(live_admission_host_with_hp(assets.clone(), source, 0, 1));
            fatal.set_ui_skin(skin.clone(), &models).unwrap();
            fatal.queue_defend_command(source).unwrap();
            fatal.advance(0.).unwrap();
            let other = 4 - source;
            assert!(fatal.select_source(other));
            while fatal
                .commands
                .battle()
                .actor(source)
                .unwrap()
                .vitals
                .current
                .hp
                > 0
            {
                fatal
                    .commands
                    .battle_mut_for_test()
                    .resolve_physical(5, source)
                    .unwrap();
            }
            fatal.receive_damage(source).unwrap();
            assert!(fatal.guards[source].is_none());
            fatal.advance(0.).unwrap();
            assert_eq!(fatal.ui.selected_source(), Some(other));
            assert!(
                fatal
                    .commands
                    .battle()
                    .timeline()
                    .meter(other)
                    .unwrap()
                    .held()
            );
            assert!(fatal.blocked().is_none());
            fatal.arena.scene.unload();
        }
        host.set_ui_skin(skin, &models).unwrap();
        let mut context = imgui::Context::create();
        context.set_ini_filename(None);
        context.io_mut().display_size = [800., 600.];
        context.fonts().build_rgba32_texture();
        context.io_mut().add_mouse_pos_event([799., 100.]);
        host.set_turns_allowed(false);
        host.draw_ui(context.frame(), &models);
        context.render();
        assert_eq!(host.ui.selected_source(), None);
        assert!(host.ui.take_audio().is_empty());
        host.set_turns_allowed(true);
        host.draw_ui(context.frame(), &models);
        context.render();
        assert_eq!(host.ui.selected_source(), None);
        assert!(host.ui.take_audio().is_empty());
        assert!(host.advance(0.).unwrap().ui_command.is_none());
        assert_eq!(host.ui.selected_source(), Some(0));
        for index in 0..2 {
            host.draw_ui(context.frame(), &models);
            context.render();
            assert_eq!(host.ui.selected_source(), Some(0));
            assert!(host.commands.battle().timeline().meter(0).unwrap().held());
            assert!(host.commands.ready_actors().any(|slot| slot == 0));
            assert_eq!(
                host.ui
                    .take_audio()
                    .iter()
                    .map(|cue| cue.name.as_str())
                    .collect::<Vec<_>>(),
                if index == 0 { vec!["wa003"] } else { vec![] },
            );
            assert!(host.ui.take_pending().is_none());
        }
        for stage in 0..4 {
            for round_limit in [false, true] {
                assert!(host.select_source(0));
                if stage >= 1 {
                    assert!(host.ui.open_spells(&host.commands));
                }
                if stage >= 2 {
                    assert!(host.ui.begin_spell(&host.commands, 316));
                }
                if stage >= 3 {
                    assert!(host.ui.choose_target(&host.commands, 5));
                }
                host.draw_ui(context.frame(), &models);
                context.render();
                let resources = host.commands.battle().actor(0).unwrap().vitals.current;
                host.set_turns_allowed(round_limit);
                host.round_limit_reached = round_limit;
                let step = host.advance(0.).unwrap();
                assert!(step.ui_command.is_none());
                assert!(step.casts.is_empty());
                assert_eq!(host.ui.selected_source(), None);
                assert!(!host.commands.battle().timeline().meter(0).unwrap().held());
                assert_eq!(
                    host.commands.battle().actor(0).unwrap().vitals.current,
                    resources
                );
                assert_eq!(host.commands.battle().party_magic().unwrap(), state.magic());
                host.ui.take_audio();
                host.set_turns_allowed(true);
                host.round_limit_reached = false;
            }
        }
        for unavailable in ["unready", "removed", "busy"] {
            for pending in [false, true] {
                assert!(host.select_source(0));
                assert!(host.ui.open_spells(&host.commands));
                assert!(host.ui.begin_spell(&host.commands, 316));
                if pending {
                    assert!(host.ui.choose_target(&host.commands, 5));
                }
                host.draw_ui(context.frame(), &models);
                context.render();
                match unavailable {
                    "unready" => {
                        host.commands
                            .battle_mut_for_test()
                            .timeline_mut()
                            .reset_progress(0);
                    }
                    "removed" => {
                        let changed = std::array::from_fn(|slot| {
                            actors[slot].clone().map(|mut actor| {
                                if slot == 0 {
                                    actor.vitals.removed = true;
                                }
                                actor
                            })
                        });
                        let mut changed = BattleState::new(changed, Opening::PartyReady, 6, 0)
                            .with_party_magic(state.magic().clone());
                        changed.timeline_mut().hold_actor(0, true);
                        *host.commands.battle_mut_for_test() = changed;
                    }
                    "busy" => {
                        assert!(host.actor_tasks[0].acquire(9000, true));
                        let task = host.actor_tasks[0]
                            .push(9000, ActorTaskMode::Append, Phase::Reaction(None))
                            .unwrap();
                        host.actor_tasks[0].finish(task).unwrap();
                        assert!(!host.actor_idle()[0]);
                    }
                    _ => unreachable!(),
                }
                let resources = host.commands.battle().actor(0).unwrap().vitals.current;
                let step = host.advance(0.).unwrap();
                assert!(step.ui_command.is_none());
                assert!(step.casts.is_empty());
                assert_eq!(host.ui.selected_source(), None);
                assert!(!host.commands.battle().timeline().meter(0).unwrap().held());
                assert_eq!(
                    host.commands.battle().actor(0).unwrap().vitals.current,
                    resources
                );
                assert_eq!(host.commands.battle().party_magic().unwrap(), state.magic());
                if unavailable == "busy" {
                    assert_eq!(
                        host.actor_tasks[0].owner(),
                        Some((9000, true)),
                        "selection cancellation must not release another actor-task owner"
                    );
                    host.actor_tasks[0].release(9000).unwrap();
                    assert!(host.actor_idle()[0]);
                }
                host.ui.take_audio();
                host.commands = BattleCommands::new(
                    BattleState::new(actors.clone(), Opening::PartyReady, 6, 0)
                        .with_party_magic(state.magic().clone()),
                );
                host.commands.set_running(true);
            }
        }
        for (source, spell, missing_targets) in
            [(4, false, true), (0, true, true), (0, true, false)]
        {
            assert!(host.select_source(source));
            assert!(
                host.commands
                    .battle()
                    .timeline()
                    .meter(source)
                    .unwrap()
                    .held()
            );
            assert!(
                !host
                    .commands
                    .battle()
                    .timeline()
                    .meter(4 - source)
                    .unwrap()
                    .held()
            );
            assert!(if spell {
                host.select_spell_target(316, 5)
            } else {
                host.select_attack_target(5)
            });
            let changed = std::array::from_fn(|slot| {
                actors[slot].clone().map(|mut actor| {
                    if missing_targets && slot >= 5 {
                        actor.vitals.removed = true;
                    } else if !missing_targets && slot == source {
                        actor.unsupported_equipment = true;
                    }
                    actor
                })
            });
            let mut changed = BattleState::new(changed, Opening::PartyReady, 6, 0)
                .with_party_magic(state.magic().clone());
            changed.timeline_mut().hold_actor(source, true);
            *host.commands.battle_mut_for_test() = changed;
            let step = host.advance(0.).unwrap();
            assert!(step.ui_command.unwrap().is_err());
            assert!(step.casts.is_empty());
            assert_eq!(host.ui.selected_source(), Some(source));
            assert!(
                host.commands
                    .battle()
                    .timeline()
                    .meter(source)
                    .unwrap()
                    .held()
            );
            assert!(!host.ui.selecting_scene_target());
            assert!(host.ui.take_pending().is_none());
            assert_eq!(
                host.ui
                    .take_audio()
                    .iter()
                    .map(|cue| cue.name.as_str())
                    .collect::<Vec<_>>(),
                if spell { vec!["wa003"] } else { vec![] },
            );
            for index in 0..2 {
                host.draw_ui(context.frame(), &models);
                let draw = context.render();
                let [left, top, right, bottom] = if spell {
                    super::super::spell_selection::PANEL
                } else {
                    super::super::ui_skin::COMMAND_PANEL
                };
                assert!(
                    draw.draw_lists()
                        .any(|list| list.vtx_buffer().windows(4).any(|quad| {
                            quad.iter().map(|vertex| vertex.pos).eq([
                                [left, top],
                                [right, top],
                                [right, bottom],
                                [left, bottom],
                            ])
                        }))
                );
                assert_eq!(host.ui.selected_source(), Some(source));
                assert_eq!(
                    host.ui
                        .take_audio()
                        .iter()
                        .map(|cue| cue.name.as_str())
                        .collect::<Vec<_>>(),
                    if !spell && index == 0 {
                        vec!["wa003"]
                    } else {
                        vec![]
                    },
                );
            }
            assert!(host.commands.ready_actors().any(|slot| slot == source));
            assert_eq!(
                host.commands
                    .battle()
                    .actor(source)
                    .unwrap()
                    .vitals
                    .current
                    .mp,
                actors[source].as_ref().unwrap().vitals.current.mp,
            );
            assert_eq!(host.commands.battle().party_magic().unwrap(), state.magic());
            host.commands = BattleCommands::new(
                BattleState::new(actors.clone(), Opening::PartyReady, 6, 0)
                    .with_party_magic(state.magic().clone()),
            );
            host.commands.set_running(true);
            host.cancel_selection();
        }
        assert!(host.select_source(0));
        host.set_turns_allowed(false);
        host.draw_ui(context.frame(), &models);
        context.render();
        assert_eq!(host.ui.selected_source(), None);
        assert!(!host.commands.battle().timeline().meter(0).unwrap().held());
        host.set_turns_allowed(true);
        assert!(host.select_source(0));
        assert!(host.ui.open_spells(&host.commands));
        assert!(host.ui.begin_spell(&host.commands, 316));
        assert_eq!(
            host.ui.selected_scene_actors(&host.commands),
            std::array::from_fn(|slot| [5, 10].contains(&slot)),
        );
        for size in [[800., 600.], [1200., 900.], [1200., 700.], [800., 900.]] {
            context.io_mut().display_size = size;
            context
                .io_mut()
                .add_mouse_pos_event([size[0] - 1., size[1] - 1.]);
            super::super::camera::configure_projection(
                &mut host.arena.scene.camera_mut(),
                size[0] / size[1],
            )
            .unwrap();
            host.draw_ui(context.frame(), &models);
            let draw = context.render();
            let mut labels = Vec::new();
            for slot in [5, 10] {
                let actor = host.commands.battle().actor(slot).unwrap();
                let anchor = host.arena.label_anchor(slot, actor.role_id).unwrap();
                let (text, baseline) = host
                    .ui
                    .scene_label(
                        &host.commands,
                        &host.arena.scene.camera(),
                        size,
                        slot,
                        anchor,
                    )
                    .unwrap();
                assert_eq!(text, format!("1/{}", actor.vitals.maximum.hp));
                assert!(
                    draw.draw_lists()
                        .any(|list| list.vtx_buffer().iter().any(|vertex| {
                            vertex.col == [255; 4]
                                && vertex.pos[0] >= baseline[0] as f32
                                && vertex.pos[0] < baseline[0] as f32 + 10. * text.len() as f32
                                && vertex.pos[1] >= baseline[1] as f32 - 20.
                                && vertex.pos[1] <= baseline[1] as f32
                        })),
                    "group target {slot} label missing at {size:?}"
                );
                labels.push(baseline);
            }
            assert_ne!(labels[0], labels[1]);
            assert!(host.ui.take_pending().is_none());
            assert!(host.commands.ready_actors().any(|slot| slot == 0));
        }
        drop(context);
        // This single-cast control supplies no input for another ready party source.
        host.time = host.commands.battle().timeline().time();
        assert!(
            host.commands
                .battle_mut_for_test()
                .timeline_mut()
                .set_progress(4, 0, 0, false)
        );
        assert!(host.select_spell_target(316, 5));
        assert!(!host.select_spell_target(316, 5));
        let mp = host.commands.battle().actor(0).unwrap().vitals.current.mp;
        let hp = host.commands.battle().actor(5).unwrap().vitals.current.hp;
        let mut effects = 0;
        let mut animated = false;
        let mut admitted = false;
        for _ in 0..1800 {
            let step = host.advance(1. / 60.).unwrap();
            if let Some(result) = step.ui_command {
                assert!(result.is_ok(), "{result:?}");
                admitted = true;
            }
            for (source, cast) in step.casts {
                assert_eq!(source, 0);
                animated |= cast.animation_started;
                effects += usize::from(
                    cast.callback
                        .is_some_and(|callback| callback.effect.is_some()),
                );
                if cast.animation_started {
                    let controller =
                        RoleController::get_role_controller(host.arena.actor(0).unwrap()).unwrap();
                    assert_eq!(
                        controller.inner::<RoleController>().active_animation_name(),
                        "z06"
                    );
                }
            }
            host.arena.scene.update(1. / 60.);
            if admitted && !host.has_pending_presentations() {
                break;
            }
        }
        assert!(admitted && animated);
        assert!(!host.has_pending_presentations());
        assert_eq!(effects, 1);
        assert_eq!(
            host.commands.battle().actor(0).unwrap().vitals.current.mp,
            mp - data.magic(316).unwrap().mp_cost
        );
        assert!(host.commands.battle().actor(5).unwrap().vitals.current.hp < hp);
        assert_eq!(
            host.commands
                .battle()
                .party_magic()
                .unwrap()
                .progress(0, 316)
                .unwrap()
                .uses,
            1
        );
        assert_eq!(
            host.commands.battle().actor(10).unwrap().vitals.current.hp,
            0
        );
        assert_eq!(state.magic().progress(0, 316).unwrap().uses, 0);
        let mut terminal = BattleTerminal::new(BattleSettings::default());
        assert_eq!(
            terminal.select(
                host.commands.battle(),
                TerminalSignals {
                    rounds: host.commands.rounds(),
                    blocking_hit_group: host.trial_terminal_blocked(),
                    victory_group_active: false,
                    active_presentations: 0,
                }
            ),
            Some(TerminalPhase::Victory)
        );
        BattleSettlement::prepare(
            host.commands.battle(),
            &state,
            &data,
            BattleOutcome::Victory,
            true,
        )
        .unwrap()
        .commit(&mut state)
        .unwrap();
        let restored: PersistentState =
            serde_json::from_str(&serde_json::to_string(&state).unwrap()).unwrap();
        assert_eq!(restored.magic(), state.magic());
        assert_eq!(restored.magic().progress(0, 316).unwrap().uses, 1);
        host.arena.scene.unload();
    }

    #[test]
    #[ignore = "requires original assets via PAL3_ASSET_PATH"]
    fn shipped_blank_wheel_input_preserves_source_hold_without_dispatch_or_entry_replay() {
        use radiance_scripting::{
            TextureResolver,
            services::{sprite::SpriteUploader, texture_cache::ImguiTextureCache},
        };
        use std::cell::RefCell;

        struct Textures;
        impl TextureResolver for Textures {
            fn resolve(&mut self, id: i64) -> Option<imgui::TextureId> {
                Some(imgui::TextureId::from(id as usize))
            }
        }
        let assets = Rc::new(AssetManager::new(
            Rc::new(UnusedFactory),
            Rc::new(packfs::init_virtual_fs(
                std::env::var("PAL3_ASSET_PATH").unwrap(),
                None,
            )),
        ));
        let cache = ImguiTextureCache::new(Rc::new(UnusedFactory));
        let skin = Rc::new(
            super::super::ui_skin::BattleUiSkin::load(
                &assets,
                &SpriteUploader::new(&cache),
                Rc::new(RefCell::new(Textures)),
            )
            .unwrap(),
        );
        let models = std::array::from_fn(|slot| {
            match slot {
                0 => "101",
                4 => "102",
                _ => "B06",
            }
            .to_owned()
        });
        for source in [0, 4] {
            for size in [[800., 600.], [1200., 900.], [1200., 700.], [800., 900.]] {
                let mut wheel = Box::new(live_admission_host(assets.clone(), source, 0));
                wheel.set_ui_skin(skin.clone(), &models).unwrap();
                assert!(wheel.select_source(source));
                let resources = wheel
                    .commands
                    .battle()
                    .actor(source)
                    .unwrap()
                    .vitals
                    .current;
                let mut context = imgui::Context::create();
                context.set_ini_filename(None);
                context.io_mut().display_size = size;
                context.io_mut().config_input_trickle_event_queue = false;
                context.fonts().build_rgba32_texture();
                let scale = (size[0] / 800.).min(size[1] / 600.);
                context.io_mut().add_mouse_pos_event([
                    ((size[0] - 800. * scale) / 2. + 10. * scale).floor() + 208. * scale,
                    ((size[1] - 600. * scale) / 2. + 225. * scale).floor() + 30. * scale,
                ]);
                for down in [false, true, true, false, false, true, false, false] {
                    context
                        .io_mut()
                        .add_mouse_button_event(imgui::MouseButton::Left, down);
                    wheel.draw_ui(context.frame(), &models);
                    context.render();
                    assert_eq!(wheel.ui.selected_source(), Some(source));
                    assert!(
                        wheel
                            .commands
                            .battle()
                            .timeline()
                            .meter(source)
                            .unwrap()
                            .held()
                    );
                    let step = wheel.advance(0.).unwrap();
                    assert!(step.ui_command.is_none());
                    assert!(
                        step.melees.is_empty() && step.guards.is_empty() && step.casts.is_empty()
                    );
                    assert_eq!(
                        wheel
                            .commands
                            .battle()
                            .actor(source)
                            .unwrap()
                            .vitals
                            .current,
                        resources
                    );
                    assert!(wheel.blocked().is_none());
                }
                assert_eq!(
                    wheel.ui.take_audio(),
                    [super::super::audio_playback::AudioCue {
                        name: "wa003".into()
                    }]
                );
                wheel.arena.scene.unload();
            }
        }
    }

    #[test]
    #[ignore = "requires original assets via PAL3_ASSET_PATH"]
    fn shipped_live_ui_revalidates_target_invulnerability_before_admission() {
        let assets = Rc::new(AssetManager::new(
            Rc::new(crate::openpal3::scene::mechanism_tests::UnusedFactory),
            Rc::new(packfs::init_virtual_fs(
                std::env::var("PAL3_ASSET_PATH").unwrap(),
                None,
            )),
        ));
        let mut host = Box::new(live_admission_host(assets, 0, 0));
        assert!(host.select_source(0));
        assert!(!host.commands.battle().timeline().meter(0).unwrap().held());
        assert!(host.select_attack_target(5));
        let actors = std::array::from_fn(|slot| {
            host.commands
                .battle()
                .actor(slot)
                .cloned()
                .map(|mut actor| {
                    if slot == 5 {
                        actor.vitals.invulnerable = true;
                    }
                    actor
                })
        });
        host.commands = BattleCommands::new(BattleState::new(actors, Opening::PartyReady, 1, 0));
        host.commands.set_running(true);
        let step = host.advance(0.).unwrap();
        assert_eq!(
            step.ui_command,
            Some(Err(CommandError::Attack(
                super::super::battle::AttackError::InvalidTarget
            )))
        );
        assert!(!step.melees.iter().any(|(slot, _)| *slot == 0));
        assert!(host.commands.ready_actors().any(|slot| slot == 0));
        assert!(!host.command_ui().is_open());
        assert!(host.select_source(0));
        assert!(!host.select_attack_target(5));
        host.cancel_selection();
        assert!(
            host.queue_attack(0, 5).is_ok(),
            "system admission still supports invulnerable targets"
        );
        host.arena.scene.unload();
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH; real actors and physical UI, not native GPU"]
    fn shipped_spell_target_frames_defer_owned_cast_and_repaint_cancel() {
        use crate::openpal3::states::magic::MagicState;
        use radiance_scripting::{
            TextureResolver,
            services::{sprite::SpriteUploader, texture_cache::ImguiTextureCache},
        };
        use std::cell::RefCell;

        struct Textures;
        impl TextureResolver for Textures {
            fn resolve(&mut self, id: i64) -> Option<imgui::TextureId> {
                Some(imgui::TextureId::from(id as usize))
            }
        }
        let assets = Rc::new(AssetManager::new(
            Rc::new(UnusedFactory),
            Rc::new(packfs::init_virtual_fs(
                std::env::var("PAL3_ASSET_PATH").unwrap(),
                None,
            )),
        ));
        let cache = ImguiTextureCache::new(Rc::new(UnusedFactory));
        let skin = Rc::new(
            super::super::ui_skin::BattleUiSkin::load(
                &assets,
                &SpriteUploader::new(&cache),
                Rc::new(RefCell::new(Textures)),
            )
            .unwrap(),
        );
        let models = std::array::from_fn(|slot| {
            match slot {
                0 => "101",
                4 => "102",
                _ => "B06",
            }
            .to_owned()
        });
        for size in [[800., 600.], [1200., 900.], [1200., 700.], [800., 900.]] {
            for source in [0, 4] {
                'variants: for (canceled, other_ready, rank, manager_slot, fault) in [
                    (false, false, 0, 0, None),
                    (false, true, 0, 0, None),
                    (true, true, 0, 0, None),
                    (false, false, 3, 0, None),
                    (false, true, 3, 0, None),
                    (false, false, 0, 1, None),
                    (false, true, 0, 1, None),
                    (true, true, 0, 1, None),
                    (false, false, 3, 1, None),
                    (false, true, 3, 1, None),
                    (false, false, 0, 1, Some((2, true))),
                    (false, false, 0, 1, Some((2, false))),
                    (false, false, 0, 1, Some((3, true))),
                    (false, false, 0, 1, Some((3, false))),
                ] {
                    let other = if source == 0 { 4 } else { 0 };
                    let spell = if source == 0 { 316 } else { 321 };
                    let mut host = casting_host(assets.clone(), source);
                    host.time = 0.;
                    let mut magic = MagicState::default();
                    assert!(magic.learn(source as i32, spell, &assets.stats_data()));
                    let mut value = serde_json::to_value(&magic).unwrap();
                    value["learned"][source][spell.to_string()]["level"] = rank.into();
                    magic = serde_json::from_value(value).unwrap();
                    let actors =
                        std::array::from_fn(|slot| host.commands.battle().actor(slot).cloned());
                    let mut battle =
                        BattleState::new(actors, Opening::PartyReady, 6, 0).with_party_magic(magic);
                    if !other_ready {
                        assert!(battle.timeline_mut().set_progress(other, 0, 0, false));
                    }
                    host.commands = BattleCommands::new(battle);
                    if manager_slot == 0 {
                        host.commands.set_player_manager_slot_for_test(0);
                    }
                    host.commands.set_running(true);
                    host.enable_trial_casting(&assets).unwrap();
                    host.set_ui_skin(skin.clone(), &models).unwrap();
                    assert!(host.select_source(source));
                    assert!(host.ui.open_spells(&host.commands));
                    let scale = (size[0] / 800.0_f32).min(size[1] / 600.);
                    let canvas = [(size[0] - 800. * scale) / 2., (size[1] - 600. * scale) / 2.];
                    let mut context = imgui::Context::create();
                    context.set_ini_filename(None);
                    context.io_mut().display_size = size;
                    context.io_mut().delta_time = 0.016;
                    context.io_mut().config_input_trickle_event_queue = false;
                    context.fonts().build_rgba32_texture();
                    if source == 4 {
                        context.io_mut().add_mouse_pos_event([
                            canvas[0] + 186. * scale,
                            canvas[1] + 321. * scale,
                        ]);
                        for frame in 0..13 {
                            context.io_mut().add_mouse_button_event(
                                imgui::MouseButton::Left,
                                frame == 1 || frame == 2,
                            );
                            host.draw_ui(context.frame(), &models);
                            context.render();
                            assert!(host.ui.take_pending().is_none());
                        }
                    }
                    context
                        .io_mut()
                        .add_mouse_pos_event([canvas[0] + 141. * scale, canvas[1] + 366. * scale]);
                    for (frame, down) in [false, true, true, false, false].into_iter().enumerate() {
                        context
                            .io_mut()
                            .add_mouse_button_event(imgui::MouseButton::Left, down);
                        host.draw_ui(context.frame(), &models);
                        context.render();
                        if frame == 2 || frame == 3 {
                            assert_eq!(
                                host.ui.selected_scene_actors(&host.commands),
                                [false; ACTOR_SLOTS]
                            );
                            assert!(host.ui.selected_scene_labels(&host.commands)[source]);
                        }
                        if frame == 4 {
                            assert_eq!(
                                host.ui.selected_scene_actors(&host.commands),
                                std::array::from_fn(|slot| [5, 10].contains(&slot))
                            );
                        }
                        assert!(host.ui.take_pending().is_none());
                    }
                    let target_dead = manager_slot == 1 && other_ready;
                    if target_dead {
                        let hp = host.commands.battle().actor(10).unwrap().vitals.current.hp;
                        let target = host
                            .commands
                            .battle_mut_for_test()
                            .actor_mut_for_test(10)
                            .unwrap();
                        target.vitals.enabled = false;
                        target.vitals.current.hp = 0;
                        host.draw_ui(context.frame(), &models);
                        context.render();
                        assert_eq!(
                            host.ui.selected_scene_actors(&host.commands),
                            std::array::from_fn(|slot| slot == 5)
                        );
                        assert!(host.ui.take_pending().is_none());
                        if canceled {
                            let target = host
                                .commands
                                .battle_mut_for_test()
                                .actor_mut_for_test(10)
                                .unwrap();
                            target.vitals.enabled = true;
                            target.vitals.current.hp = hp;
                            host.draw_ui(context.frame(), &models);
                            context.render();
                            assert_eq!(
                                host.ui.selected_scene_actors(&host.commands),
                                std::array::from_fn(|slot| [5, 10].contains(&slot))
                            );
                        }
                    }
                    context.io_mut().add_mouse_pos_event([size[0] - 1., 100.]);
                    for frame in 0..4 {
                        context.io_mut().add_mouse_button_event(
                            if canceled {
                                imgui::MouseButton::Right
                            } else {
                                imgui::MouseButton::Left
                            },
                            frame == 1 || frame == 2,
                        );
                        host.draw_ui(context.frame(), &models);
                        let draw = context.render();
                        if let Some((_, source_lost)) = fault.filter(|(at, _)| *at == frame) {
                            let time = host.time;
                            let clock = host.commands.battle().timeline().time();
                            let magic = host.commands.battle().party_magic().unwrap().clone();
                            let rng = *host.commands.battle().rng();
                            host.arena
                                .actor(if source_lost { source } else { 10 })
                                .unwrap()
                                .unload();
                            assert!(host.advance(0.016).is_err());
                            assert_eq!(host.time, time);
                            assert_eq!(host.commands.battle().timeline().time(), clock);
                            assert!(host.blocked().is_some());
                            assert!(host.queued[source].is_none());
                            assert!(host.casts[source].is_none());
                            assert_eq!(host.commands.battle().party_magic().unwrap(), &magic);
                            assert_eq!(*host.commands.battle().rng(), rng);
                            assert_eq!(
                                host.commands
                                    .battle()
                                    .actor(source)
                                    .unwrap()
                                    .vitals
                                    .current
                                    .mp,
                                10000
                            );
                            host.arena.scene.unload();
                            continue 'variants;
                        }
                        if frame == 2 {
                            assert_eq!(
                                host.ui.selected_scene_labels(&host.commands),
                                [false; ACTOR_SLOTS]
                            );
                            assert!(host.advance(0.).unwrap().ui_command.is_none());
                            assert!(host.casts[source].is_none());
                            assert_eq!(
                                host.commands
                                    .battle()
                                    .actor(source)
                                    .unwrap()
                                    .vitals
                                    .current
                                    .mp,
                                10000
                            );
                        }
                        if frame == 3 && canceled {
                            let origin =
                                [canvas[0] + 2. * scale, canvas[1] + 278. * scale].map(f32::floor);
                            assert!(draw.draw_lists().any(|list| {
                                list.vtx_buffer().iter().any(|vertex| {
                                    (vertex.pos[0] - origin[0]).abs() < 0.1
                                        && (vertex.pos[1] - origin[1]).abs() < 0.1
                                })
                            }));
                            assert!(host.ui.selected_scene_labels(&host.commands)[source]);
                        }
                    }
                    let step = host.advance(0.016).unwrap();
                    if canceled {
                        assert!(step.ui_command.is_none());
                        assert!(host.casts[source].is_none());
                        assert!(
                            host.commands
                                .battle()
                                .timeline()
                                .meter(source)
                                .unwrap()
                                .held()
                        );
                    } else {
                        let id = step.ui_command.unwrap().unwrap();
                        assert_eq!(host.commands.spell_action(id).unwrap(), (source, spell));
                        assert_eq!(
                            host.commands.command_targets(id).unwrap(),
                            std::array::from_fn(|slot| slot == 5 || (slot == 10 && !target_dead))
                        );
                        if manager_slot == 1 {
                            let meter = host.commands.battle().timeline().meter(source).unwrap();
                            assert_eq!(
                                (meter.ready, meter.action, meter.preparing, meter.held()),
                                (11500, 0, false, true),
                            );
                            assert!(host.casts[source].is_none());
                            host.draw_ui(context.frame(), &models);
                            context.render();
                            assert_eq!(host.ui.selected_source(), None);
                            assert!(host.advance(0.016).unwrap().ui_command.is_none());
                        }
                        if rank == 3 {
                            let meter = host.commands.battle().timeline().meter(source).unwrap();
                            assert_eq!(
                                (meter.ready, meter.action, meter.preparing, meter.held()),
                                (0, 0, false, true),
                                "instant cast initialization holds the source and resets both meters"
                            );
                            assert!(host.casts[source].is_some());
                            host.draw_ui(context.frame(), &models);
                            context.render();
                            let selected = (manager_slot == 1 && other_ready).then_some(other);
                            assert_eq!(host.ui.selected_source(), selected);
                            assert_eq!(
                                host.ui.selected_scene_labels(&host.commands),
                                std::array::from_fn(|slot| selected == Some(slot))
                            );
                            assert_eq!(
                                host.commands.battle().timeline().paused(),
                                selected.is_some()
                            );
                            assert_eq!(
                                host.commands
                                    .battle()
                                    .timeline()
                                    .meter(other)
                                    .unwrap()
                                    .held(),
                                selected.is_some()
                            );
                            assert!(host.ui.take_pending().is_none());
                            assert!(host.advance(0.016).unwrap().ui_command.is_none());
                            assert_eq!(host.ui.selected_source(), other_ready.then_some(other));
                            assert_eq!(host.commands.battle().timeline().paused(), other_ready);
                            assert!(host.casts[source].is_some());
                            host.arena.scene.unload();
                            continue;
                        }
                        assert!(
                            host.commands
                                .battle()
                                .timeline()
                                .meter(source)
                                .unwrap()
                                .preparing
                        );
                        assert!(
                            !host
                                .commands
                                .battle()
                                .timeline()
                                .meter(source)
                                .unwrap()
                                .held()
                        );
                        let action = host
                            .commands
                            .battle()
                            .timeline()
                            .meter(source)
                            .unwrap()
                            .action;
                        assert_eq!(action == 0, manager_slot == 1 && other_ready);
                        for _ in 0..2 {
                            host.draw_ui(context.frame(), &models);
                            context.render();
                            assert_eq!(
                                host.ui.selected_source(),
                                (manager_slot == 1 && other_ready).then_some(other),
                                "consuming the command cannot rescan another ready source"
                            );
                            assert_eq!(
                                host.commands
                                    .battle()
                                    .timeline()
                                    .meter(other)
                                    .unwrap()
                                    .held(),
                                manager_slot == 1 && other_ready,
                            );
                        }
                        assert!(host.advance(0.016).unwrap().ui_command.is_none());
                        let next_action = host
                            .commands
                            .battle()
                            .timeline()
                            .meter(source)
                            .unwrap()
                            .action;
                        if other_ready {
                            assert_eq!(
                                next_action, action,
                                "the new source must pause preparation before this update's meter tick"
                            );
                        } else {
                            assert!(next_action > action);
                        }
                        assert_eq!(host.ui.selected_source(), other_ready.then_some(other));
                        assert_eq!(host.commands.battle().timeline().paused(), other_ready);
                        host.draw_ui(context.frame(), &models);
                        context.render();
                        assert_eq!(host.ui.selected_source(), other_ready.then_some(other));
                        assert_eq!(
                            host.commands
                                .battle()
                                .timeline()
                                .meter(other)
                                .unwrap()
                                .held(),
                            other_ready
                        );
                    }
                    host.arena.scene.unload();
                }
            }
        }
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH; real guard/cast actors and CPU host, not native GPU"]
    fn shipped_guard_retirement_defers_only_an_earlier_spell_cast() {
        use crate::openpal3::states::magic::MagicState;

        let assets = Rc::new(AssetManager::new(
            Rc::new(UnusedFactory),
            Rc::new(packfs::init_virtual_fs(
                std::env::var("PAL3_ASSET_PATH").unwrap(),
                None,
            )),
        ));
        for source in [0, 4] {
            for rank in [0, 3] {
                for expire_guard in [false, true] {
                    let mut host = casting_host(assets.clone(), source);
                    host.time = 0.;
                    let other = if source == 0 { 4 } else { 0 };
                    let spell = if source == 0 { 316 } else { 321 };
                    let mut magic = MagicState::default();
                    assert!(magic.learn(source as i32, spell, &assets.stats_data()));
                    let mut value = serde_json::to_value(&magic).unwrap();
                    value["learned"][source][spell.to_string()]["level"] = rank.into();
                    let actors =
                        std::array::from_fn(|slot| host.commands.battle().actor(slot).cloned());
                    host.commands = BattleCommands::new(
                        BattleState::new(actors, Opening::PartyReady, 6, 0)
                            .with_party_magic(serde_json::from_value(value).unwrap()),
                    );
                    host.commands.set_running(true);
                    host.queue_defend_command(other).unwrap();
                    host.advance(0.).unwrap();
                    assert!(host.guards[other].is_some());
                    let targets = super::super::spell_selection::targets(
                        host.commands.battle(),
                        assets.stats_data().magic(spell).unwrap().target_mode,
                        5,
                    )
                    .unwrap();
                    let id = host
                        .queue_player_spell_command(source, spell, targets)
                        .unwrap();
                    if rank == 0 {
                        host.advance(0.).unwrap();
                        assert!(host.casts[source].is_none());
                        host.commands
                            .battle_mut_for_test()
                            .timeline_mut()
                            .set_progress(source, 0, super::super::timeline::READY_THRESHOLD, true);
                    }
                    // Exercise the host's real guard-expiry path without
                    // manufacturing another command update before this one.
                    host.turns_allowed = !expire_guard;
                    host.advance(0.016).unwrap();
                    assert_eq!(host.casts[source].is_some(), !expire_guard);
                    if expire_guard {
                        assert_eq!(host.queued[source], Some(id));
                        assert_eq!(
                            RoleController::get_role_controller(host.arena.actor(source).unwrap())
                                .unwrap()
                                .inner::<RoleController>()
                                .active_animation_name(),
                            "z04",
                        );
                        assert!(host.preparation_idle_playback[source].is_none());
                        let meter = host.commands.battle().timeline().meter(source).unwrap();
                        assert_eq!(
                            (meter.ready, meter.action, meter.preparing, meter.held()),
                            (0, super::super::timeline::READY_THRESHOLD, true, false)
                        );
                        host.advance(0.016).unwrap();
                    }
                    assert!(host.casts[source].is_some());
                    assert_eq!(host.queued[source], None);
                    let meter = host.commands.battle().timeline().meter(source).unwrap();
                    assert_eq!(
                        (meter.ready, meter.action, meter.preparing, meter.held()),
                        (0, 0, false, true)
                    );
                    host.arena.scene.unload();
                }
            }
        }
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH and PAL3_COMBINED_ACTION_ORACLE"]
    fn shipped_combined_attack_stays_gated_in_the_physical_wheel_and_core() {
        use super::super::ui_skin::BattleUiSkin;
        use radiance_scripting::{
            TextureResolver,
            services::{sprite::SpriteUploader, texture_cache::ImguiTextureCache},
        };
        use std::cell::RefCell;

        struct Textures;
        impl TextureResolver for Textures {
            fn resolve(&mut self, id: i64) -> Option<imgui::TextureId> {
                Some(imgui::TextureId::from(id as usize))
            }
        }
        let assets = Rc::new(AssetManager::new(
            Rc::new(UnusedFactory),
            Rc::new(packfs::init_virtual_fs(
                std::env::var("PAL3_ASSET_PATH").unwrap(),
                None,
            )),
        ));
        let data = assets.stats_data();
        let native: serde_json::Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_COMBINED_ACTION_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        let controls = native["controls"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|case| case["candidate"] == 508 && case["action"] == 0)
            .collect::<Vec<_>>();
        assert_eq!(controls.len(), 20);
        let base = live_admission_host(assets.clone(), 0, 0);
        let battle = |case: &serde_json::Value| {
            let actors = std::array::from_fn(|slot| {
                if slot >= 5 {
                    return base.commands.battle().actor(slot).cloned();
                }
                let expected = &case["actors"][slot];
                if expected["present"] != true {
                    return None;
                }
                let mut actor = base.commands.battle().actor(0).unwrap().clone();
                actor.role_id = Some(expected["role"].as_u64().unwrap() as u32);
                actor.formation = expected["formation"].as_i64().unwrap() as i32;
                actor.weapon_subtype = expected["weapon"].as_u64().unwrap() as u8;
                actor.poison.active = std::array::from_fn(|i| expected["poison"][i] == true);
                let conditions = expected["conditions"].as_array().unwrap();
                actor.cannot_evade = conditions[13] == true;
                actor.double_damage = conditions[18] == true;
                actor.reflect = conditions[19] == true;
                actor.physical_barrier = conditions[20] == true;
                actor.magic_barrier = conditions[21] == true;
                actor.vitals.invulnerable = conditions[22] == true;
                actor.poison_immune = conditions[25] == true;
                actor.vitals.enabled = expected["alive"] == true;
                if !actor.vitals.enabled {
                    actor.vitals.current.hp = 0;
                }
                Some(actor)
            });
            BattleState::new(actors, Opening::PartyReady, 1, 0).with_combined_actions(&data)
        };
        for case in native["controls"].as_array().unwrap() {
            let unowned_condition = if case["kind"] == "wrong-condition" {
                let rule = data
                    .combined_actions()
                    .iter()
                    .find(|rule| case["candidate"] == rule.id)
                    .unwrap();
                let condition = rule.conditions[case["participant"].as_u64().unwrap() as usize];
                (0..26).contains(&condition)
                    && battle(case)
                        .actor(case["source"].as_u64().unwrap() as usize)
                        .unwrap()
                        .native_condition(condition + 1)
                        .is_none()
            } else {
                false
            };
            assert_eq!(
                battle(case).unsupported_action_redirect(
                    case["source"].as_u64().unwrap() as usize,
                    case["action"].as_u64().unwrap() as u32,
                ),
                (case["eligible"] == true || unowned_condition)
                    .then_some(case["candidate"].as_u64().unwrap() as u32),
                "{case}"
            );
        }
        let cache = ImguiTextureCache::new(Rc::new(UnusedFactory));
        let skin = Rc::new(
            BattleUiSkin::load(
                &assets,
                &SpriteUploader::new(&cache),
                Rc::new(RefCell::new(Textures)),
            )
            .unwrap(),
        );
        let models = std::array::from_fn(|slot| if slot < 5 { "101" } else { "B06" }.to_owned());
        for case in controls
            .iter()
            .filter(|case| case["kind"] == "eligible" || case["kind"] == "wrong-condition")
        {
            for size in [[800., 600.], [1200., 900.], [1200., 700.], [800., 900.]] {
                let mut host = Box::new(live_admission_host(assets.clone(), 0, 0));
                host.commands = BattleCommands::new(battle(case));
                host.commands.set_running(true);
                host.ui
                    .set_skin(skin.clone(), &host.commands, &models)
                    .unwrap();
                assert!(host.select_source(0));
                let mut context = imgui::Context::create();
                context.set_ini_filename(None);
                context.io_mut().display_size = size;
                context.io_mut().delta_time = 0.016;
                context.io_mut().config_input_trickle_event_queue = false;
                context.fonts().build_rgba32_texture();
                let scale = (size[0] / 800.).min(size[1] / 600.);
                let origin = [
                    ((size[0] - 800. * scale) / 2. + 10. * scale).floor(),
                    ((size[1] - 600. * scale) / 2. + 225. * scale).floor(),
                ];
                for frame in 0..7 {
                    context.io_mut().mouse_pos =
                        [origin[0] + 76. * scale, origin[1] + 179. * scale];
                    context.io_mut().mouse_down[0] = (1..=2).contains(&frame);
                    host.draw_ui(context.frame(), &models);
                    context.render();
                    assert!(host.ui.take_pending().is_none());
                }
                let eligible = case["eligible"] == true;
                assert!(host.ui.selecting_scene_target());
                let result = host
                    .commands
                    .queue_attack_with_markers(0, 5, AttackMarkers::NATIVE);
                assert!(result.is_ok());
                let meter = host.commands.battle().timeline().meter(0).unwrap();
                assert_eq!((meter.ready, meter.action, meter.held()), (11500, 0, true));
                assert!(host.melees.iter().all(Option::is_none));
                assert_eq!(
                    host.commands.battle().actor(5).unwrap().vitals.current.hp,
                    10000
                );
                let id = result.unwrap();
                let events = host.commands.advance_to(0.).unwrap();
                if eligible {
                    assert_eq!(
                        events,
                        vec![CommandEvent::CombinedReady {
                            id,
                            source: 0,
                            combined_id: 508,
                        }]
                    );
                } else {
                    assert!(matches!(
                        events.as_slice(),
                        [CommandEvent::Started { id: started, .. }] if *started == id
                    ));
                }
            }
        }
    }

    #[test]
    #[ignore = "requires original assets via PAL3_ASSET_PATH"]
    fn shipped_scene_clicks_use_active_actor_boxes_and_defer_last_eligible_overlap() {
        use super::super::ui_skin::BattleUiSkin;
        use crate::openpal3::scene::mechanism_tests::UnusedFactory;
        use radiance::math::{Mat44, Vec3};
        use radiance_scripting::{
            TextureResolver,
            services::{sprite::SpriteUploader, texture_cache::ImguiTextureCache},
        };
        use std::cell::RefCell;

        struct Textures;
        impl TextureResolver for Textures {
            fn resolve(&mut self, id: i64) -> Option<imgui::TextureId> {
                Some(imgui::TextureId::from(id as usize))
            }
        }
        let assets = Rc::new(AssetManager::new(
            Rc::new(UnusedFactory),
            Rc::new(packfs::init_virtual_fs(
                std::env::var("PAL3_ASSET_PATH").unwrap(),
                None,
            )),
        ));
        let cache = ImguiTextureCache::new(Rc::new(UnusedFactory));
        let skin = Rc::new(
            BattleUiSkin::load(
                &assets,
                &SpriteUploader::new(&cache),
                Rc::new(RefCell::new(Textures)),
            )
            .unwrap(),
        );
        let models = std::array::from_fn(|slot| {
            if slot == 0 {
                "101"
            } else if slot == 4 {
                "102"
            } else {
                "B06"
            }
            .to_owned()
        });
        for size in [[800., 600.], [1200., 900.], [1200., 700.], [800., 900.]] {
            'variants: for (source, invulnerable, other_ready, manager_slot, fatal_at) in [
                (0, false, false, 0, None),
                (0, false, true, 0, None),
                (0, true, false, 0, None),
                (0, true, true, 0, None),
                (4, false, false, 0, None),
                (4, false, true, 0, None),
                (4, true, false, 0, None),
                (4, true, true, 0, None),
                (0, false, false, 1, None),
                (0, false, true, 1, None),
                (0, true, false, 1, None),
                (0, true, true, 1, None),
                (4, false, false, 1, None),
                (4, false, true, 1, None),
                (4, true, false, 1, None),
                (4, true, true, 1, None),
                (0, false, false, 1, Some((2, false))),
                (0, false, true, 1, Some((2, false))),
                (4, false, false, 1, Some((2, false))),
                (4, false, true, 1, Some((2, false))),
                (0, false, false, 1, Some((3, false))),
                (0, false, true, 1, Some((3, false))),
                (4, false, false, 1, Some((3, false))),
                (4, false, true, 1, Some((3, false))),
                (0, false, false, 1, Some((2, true))),
                (0, false, true, 1, Some((2, true))),
                (4, false, false, 1, Some((2, true))),
                (4, false, true, 1, Some((2, true))),
                (0, false, false, 1, Some((3, true))),
                (0, false, true, 1, Some((3, true))),
                (4, false, false, 1, Some((3, true))),
                (4, false, true, 1, Some((3, true))),
            ] {
                let other = if source == 0 { 4 } else { 0 };
                let mut host = Box::new(live_admission_host(assets.clone(), source, 0));
                if invulnerable {
                    let actors = std::array::from_fn(|slot| {
                        host.commands
                            .battle()
                            .actor(slot)
                            .cloned()
                            .map(|mut actor| {
                                if slot == 10 {
                                    actor.vitals.invulnerable = true;
                                }
                                actor
                            })
                    });
                    host.commands =
                        BattleCommands::new(BattleState::new(actors, Opening::PartyReady, 1, 0));
                    host.commands.set_running(true);
                }
                if manager_slot == 0 {
                    host.commands.set_player_manager_slot_for_test(0);
                }
                if !other_ready {
                    host.commands
                        .battle_mut_for_test()
                        .timeline_mut()
                        .set_progress(other, 0, 0, false);
                }
                super::super::camera::configure_projection(
                    &mut host.arena.scene.camera_mut(),
                    size[0] / size[1],
                )
                .unwrap();
                let entity = host.arena.actor(5).unwrap();
                let position = entity.transform().borrow().position();
                let role = RoleController::get_role_controller(entity.clone()).unwrap();
                let (min, max) = role.inner::<RoleController>().collision_bounds().unwrap();
                let center = Vec3::new(
                    (min.x + max.x) * 0.5 + 2.,
                    (min.y + max.y) * 0.5 - 1.,
                    (min.z + max.z) * 0.5,
                );
                let world = Vec3::crossed_mat(&center, entity.transform().borrow().matrix());
                let camera_position = host.arena.scene.camera().transform().position();
                let direction = Vec3::normalized(&Vec3::sub(&world, &camera_position));
                let enemy_rest = host
                    .arena
                    .actor(10)
                    .unwrap()
                    .transform()
                    .borrow()
                    .position();
                host.arena
                    .actor(10)
                    .unwrap()
                    .transform()
                    .borrow_mut()
                    .set_position(&Vec3::new(
                        position.x + direction.x * 100.,
                        position.y + direction.y * 100.,
                        position.z + direction.z * 100.,
                    ));
                let mouse = {
                    let camera = host.arena.scene.camera();
                    let eye =
                        Vec3::crossed_mat(&world, &Mat44::inversed(camera.transform().matrix()));
                    let projection = camera.projection_matrix();
                    [
                        (1. + projection[0][0] * eye.x / -eye.z) * size[0] * 0.5,
                        (1. - projection[1][1] * eye.y / -eye.z) * size[1] * 0.5,
                    ]
                };
                assert!(
                    mouse[0] > 0. && mouse[0] < size[0] && mouse[1] > 0. && mouse[1] < size[1],
                    "{mouse:?}"
                );
                host.set_ui_skin(skin.clone(), &models).unwrap();
                assert!(host.select_source(source));
                let source_actor = host.commands.battle().actor(source).unwrap();
                let anchor = host
                    .arena
                    .label_anchor(source, source_actor.role_id)
                    .unwrap();
                let (source_text, source_label_position) = host
                    .ui
                    .scene_label(
                        &host.commands,
                        &host.arena.scene.camera(),
                        size,
                        source,
                        anchor,
                    )
                    .unwrap();
                assert_eq!(
                    source_text,
                    format!(
                        "{}/{}",
                        source_actor.vitals.current.hp, source_actor.vitals.maximum.hp
                    ),
                );
                let mut context = imgui::Context::create();
                context.set_ini_filename(None);
                context.io_mut().display_size = size;
                context.io_mut().config_input_trickle_event_queue = false;
                context.fonts().build_rgba32_texture();
                let scale = (size[0] / 800.).min(size[1] / 600.);
                context.io_mut().add_mouse_pos_event([
                    ((size[0] - 800. * scale) / 2. + 10. * scale).floor() + 76. * scale,
                    ((size[1] - 600. * scale) / 2. + 225. * scale).floor() + 179. * scale,
                ]);
                for (index, down) in [false, true, true, false, false, false, false]
                    .into_iter()
                    .enumerate()
                {
                    context
                        .io_mut()
                        .add_mouse_button_event(imgui::MouseButton::Left, down);
                    host.draw_ui(context.frame(), &models);
                    let draw = context.render();
                    if index == 5 {
                        assert_eq!(
                            host.ui.selected_scene_actors(&host.commands),
                            [false; ACTOR_SLOTS]
                        );
                        assert!(host.ui.selected_scene_labels(&host.commands)[source]);
                        let [x, y] = source_label_position.map(|value| value as f32);
                        assert!(
                            draw.draw_lists().any(|list| {
                                list.vtx_buffer().iter().any(|vertex| {
                                    vertex.col == [255; 4]
                                        && vertex.pos[0] >= x
                                        && vertex.pos[0] <= x + source_text.len() as f32 * 10.
                                        && vertex.pos[1] >= y - 20.
                                        && vertex.pos[1] <= y
                                })
                            }),
                            "opening source label must paint without model112 selection"
                        );
                    }
                    assert!(host.ui.take_pending().is_none());
                }
                if !invulnerable {
                    context.io_mut().add_mouse_pos_event(mouse);
                    host.draw_ui(context.frame(), &models);
                    context.render();
                    assert!(host.ui.selected_scene_actors(&host.commands)[10]);
                    let empty_mouse = [size[0] - 1., 0.];
                    let hits = host.arena.target_hits(size, empty_mouse);
                    assert!(!hits[5] && !hits[10]);
                    context.io_mut().add_mouse_pos_event(empty_mouse);
                    let hp = host.commands.battle().actor(10).unwrap().vitals.current.hp;
                    let target = host
                        .commands
                        .battle_mut_for_test()
                        .actor_mut_for_test(10)
                        .unwrap();
                    target.vitals.enabled = false;
                    target.vitals.current.hp = 0;
                    host.draw_ui(context.frame(), &models);
                    context.render();
                    assert_eq!(
                        host.ui.selected_scene_actors(&host.commands),
                        [false; ACTOR_SLOTS]
                    );
                    assert_eq!(
                        host.ui.selected_scene_labels(&host.commands),
                        [false; ACTOR_SLOTS]
                    );
                    host.draw_ui(context.frame(), &models);
                    context.render();
                    assert!(host.ui.selected_scene_actors(&host.commands)[5]);
                    let target = host
                        .commands
                        .battle_mut_for_test()
                        .actor_mut_for_test(10)
                        .unwrap();
                    target.vitals.enabled = true;
                    target.vitals.current.hp = hp;
                    host.draw_ui(context.frame(), &models);
                    context.render();
                    assert!(host.ui.selected_scene_actors(&host.commands)[5]);
                    assert!(!host.ui.selected_scene_actors(&host.commands)[10]);
                    assert!(host.ui.take_pending().is_none());
                }
                context.io_mut().add_mouse_pos_event(mouse);
                for (index, down) in [false, true, true, false].into_iter().enumerate() {
                    context.io_mut().add_mouse_button_event(
                        if fatal_at.is_some_and(|(_, canceled)| canceled) {
                            imgui::MouseButton::Right
                        } else {
                            imgui::MouseButton::Left
                        },
                        down,
                    );
                    host.draw_ui(context.frame(), &models);
                    context.render();
                    if fatal_at.is_some_and(|(at, _)| at == index) {
                        let rng = *host.commands.battle().rng();
                        let mp = host
                            .commands
                            .battle()
                            .actor(source)
                            .unwrap()
                            .vitals
                            .current
                            .mp;
                        host.commands
                            .battle_mut_for_test()
                            .mutate_hp_for_test(source, -10000);
                        host.receive_damage(source).unwrap();
                        assert_eq!(
                            host.ui.selected_scene_labels(&host.commands),
                            [false; ACTOR_SLOTS]
                        );
                        let updates = if index == 2 { 2 } else { 1 };
                        for update in 0..updates {
                            assert!(host.advance(0.).unwrap().ui_command.is_none());
                            host.draw_ui(context.frame(), &models);
                            context.render();
                            assert_eq!(
                                host.ui.selected_source(),
                                (update + 1 < updates).then_some(source),
                                "fatal source{source} at{index}, update{update}"
                            );
                            assert_eq!(
                                host.commands.battle().timeline().paused(),
                                update + 1 < updates,
                            );
                            assert!(
                                !host
                                    .commands
                                    .battle()
                                    .timeline()
                                    .meter(source)
                                    .unwrap()
                                    .held()
                            );
                            assert!(host.queued[source].is_none());
                            assert!(host.melees[source].is_none());
                        }
                        assert!(host.advance(0.).unwrap().ui_command.is_none());
                        assert_eq!(host.ui.selected_source(), other_ready.then_some(other));
                        assert_eq!(*host.commands.battle().rng(), rng);
                        assert_eq!(
                            host.commands
                                .battle()
                                .actor(source)
                                .unwrap()
                                .vitals
                                .current
                                .mp,
                            mp
                        );
                        assert!(host.blocked().is_none());
                        host.arena.scene.unload();
                        continue 'variants;
                    }
                    if index < 2 {
                        let slot = if invulnerable { 5 } else { 10 };
                        assert_eq!(
                            host.ui.selected_scene_actors(&host.commands),
                            std::array::from_fn(|index| index == slot)
                        );
                        let role = host.commands.battle().actor(slot).unwrap().role_id;
                        if slot == 10 {
                            assert!(host.arena.label_anchor(slot, role).is_none());
                        }
                        let entity = host.arena.actor(slot).unwrap();
                        let position = entity.transform().borrow().position();
                        if slot == 10 {
                            entity.transform().borrow_mut().set_position(&enemy_rest);
                        }
                        let anchor = host.arena.label_anchor(slot, role).unwrap();
                        let label = host
                            .ui
                            .scene_label(
                                &host.commands,
                                &host.arena.scene.camera(),
                                size,
                                slot,
                                anchor,
                            )
                            .unwrap();
                        assert_eq!(label.0, skin.role_name(role.unwrap()).unwrap());
                        assert_ne!(label.0, models[slot]);
                        host.ui.advance_party(&host.commands, 0., 0.).unwrap();
                        assert_eq!(
                            host.ui
                                .scene_label(
                                    &host.commands,
                                    &host.arena.scene.camera(),
                                    size,
                                    slot,
                                    anchor,
                                )
                                .unwrap(),
                            label,
                            "zero effective delta must preserve the label",
                        );
                        entity.transform().borrow_mut().set_position(&position);
                    } else {
                        assert_eq!(
                            host.ui.selected_scene_actors(&host.commands),
                            [false; ACTOR_SLOTS]
                        );
                    }
                    assert!(
                        host.commands.ready_actors().any(|slot| slot == source),
                        "drawing must not spend the turn"
                    );
                    if index == 2 {
                        assert!(host.advance(0.).unwrap().ui_command.is_none());
                    }
                }
                let step = host.advance(0.).unwrap();
                let id = step.ui_command.unwrap().unwrap();
                if manager_slot == 1 {
                    assert_eq!(
                        host.commands.melee_presentation_slots(id),
                        Err(CommandError::NotStarted)
                    );
                    let meter = host.commands.battle().timeline().meter(source).unwrap();
                    assert_eq!(
                        (meter.ready, meter.action, meter.preparing, meter.held()),
                        (11500, 0, false, true)
                    );
                    assert!(host.melees[source].is_none());
                    host.draw_ui(context.frame(), &models);
                    context.render();
                    assert_eq!(host.ui.selected_source(), None);
                    assert!(host.advance(0.).unwrap().ui_command.is_none());
                }
                assert_eq!(
                    host.commands.melee_presentation_slots(id).unwrap(),
                    (source, if invulnerable { 5 } else { 10 })
                );
                let meter = host.commands.battle().timeline().meter(source).unwrap();
                assert_eq!(
                    (meter.ready, meter.action, meter.preparing, meter.held()),
                    (0, 0, false, true)
                );
                assert!(host.melees[source].is_some());
                for _ in 0..2 {
                    host.draw_ui(context.frame(), &models);
                    context.render();
                    assert_eq!(
                        host.ui.selected_source(),
                        (manager_slot == 1 && other_ready).then_some(other)
                    );
                    assert!(host.ui.take_pending().is_none());
                }
                host.advance(0.016).unwrap();
                assert_eq!(host.ui.selected_source(), other_ready.then_some(other));
                assert_eq!(host.commands.battle().timeline().paused(), other_ready);
                host.draw_ui(context.frame(), &models);
                context.render();
                assert!(host.ui.take_pending().is_none());
                let meter = host.commands.battle().timeline().meter(source).unwrap();
                assert_eq!(
                    (meter.ready, meter.action, meter.preparing, meter.held()),
                    (0, 0, false, true)
                );
                assert_eq!(
                    host.commands.battle().actor(5).unwrap().vitals.current.hp,
                    10000
                );
                assert_eq!(
                    host.commands.battle().actor(10).unwrap().vitals.current.hp,
                    10000
                );
                host.arena.scene.unload();
            }
        }
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH and PAL3_STATUS_ALPHA_ORACLE; controlled alpha backend"]
    fn shipped_defeat_opacity_matches_native_prefix_and_both_ending_admission_paths() {
        let native: serde_json::Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_STATUS_ALPHA_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        let assets = Rc::new(AssetManager::new(
            crate::openpal3::scene::alpha_test_factory(),
            Rc::new(packfs::init_virtual_fs(
                std::env::var("PAL3_ASSET_PATH").unwrap(),
                None,
            )),
        ));
        let mut checked = 0;
        for case in native["terminal_prefixes"].as_array().unwrap() {
            let actors = case["actors"].as_array().unwrap();
            if case["phase"] != 2
                || case["blocking"] != false
                || (0..ACTOR_SLOTS).any(|slot| {
                    actors[slot]["present"].as_bool().unwrap() != [0, 4, 5, 10].contains(&slot)
                })
            {
                continue;
            }
            let defeat = case["phase_after"] == 7;
            for manual in [false, true] {
                if manual && !defeat {
                    continue;
                }
                let mut host = Box::new(live_admission_host(assets.clone(), 0, 0));
                host.set_turns_allowed(false);
                let state = std::array::from_fn(|slot| {
                    host.commands
                        .battle()
                        .actor(slot)
                        .cloned()
                        .map(|mut actor| {
                            actor.vitals.enabled = actors[slot]["enabled"].as_bool().unwrap();
                            actor.vitals.removed = actors[slot]["removed"].as_bool().unwrap();
                            actor.vitals.invulnerable =
                                actors[slot]["invulnerable"].as_bool().unwrap();
                            actor.vitals.current.hp = if actor.vitals.enabled { 100 } else { 0 };
                            actor
                        })
                });
                host.commands =
                    BattleCommands::new(BattleState::new(state, Opening::EnemiesReady, 1, 0));
                for (slot, item) in [(0, 6603), (4, 82001)] {
                    super::super::weapons::attach(
                        &assets,
                        &host.arena.scene,
                        slot,
                        host.arena.actor(slot).unwrap(),
                        assets.stats_data().item(item).unwrap(),
                    )
                    .unwrap();
                }
                let playbacks = std::array::from_fn::<_, ACTOR_SLOTS, _>(|slot| {
                    host.arena.actor(slot).map(|entity| {
                        let controller = RoleController::get_role_controller(entity).unwrap();
                        let role = controller.inner::<RoleController>();
                        assert!(role.set_model_alpha(Some(0.2)));
                        role.playback_id()
                    })
                });
                let mut terminal = BattleTerminal::new(Default::default());
                if manual {
                    assert_eq!(
                        terminal.select(
                            host.commands.battle(),
                            TerminalSignals {
                                rounds: 0,
                                blocking_hit_group: false,
                                victory_group_active: false,
                                active_presentations: 0,
                            },
                        ),
                        Some(TerminalPhase::Defeat)
                    );
                    host.begin_ending(&assets, &terminal, None, EndingMusicState::default())
                        .unwrap();
                } else {
                    let step = host.advance_trial(0., &mut terminal).unwrap();
                    assert!(step.cleanup_audio.is_empty());
                }
                assert_eq!(
                    terminal.phase(),
                    if defeat {
                        TerminalPhase::Defeat
                    } else {
                        TerminalPhase::Fighting
                    }
                );
                for slot in [0, 4, 5, 10] {
                    let controller =
                        RoleController::get_role_controller(host.arena.actor(slot).unwrap())
                            .unwrap();
                    let role = controller.inner::<RoleController>();
                    let request = case["requests"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .find(|request| request["slot"] == slot);
                    let expected = request.map_or(Some(0.2), |request| {
                        request["enabled"]
                            .as_bool()
                            .unwrap()
                            .then(|| request["alpha"].as_f64().unwrap() as f32)
                    });
                    assert_eq!(role.model_alpha(), expected, "{slot}/{case}");
                    assert_eq!(Some(role.playback_id()), playbacks[slot]);
                }
                if defeat && !manual {
                    let controller =
                        RoleController::get_role_controller(host.arena.actor(0).unwrap()).unwrap();
                    let role = controller.inner::<RoleController>();
                    assert!(role.set_model_alpha(Some(0.12)));
                    host.begin_ending(&assets, &terminal, None, EndingMusicState::default())
                        .unwrap();
                    assert_eq!(role.model_alpha(), Some(0.12), "Cleanup must run only once");
                }
                host.arena.scene.unload();
                checked += 1;
            }
        }
        assert_eq!(checked, 12);
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH and PAL3_GUARD_ENDING_ORACLE; controlled terminal inputs"]
    fn shipped_held_guard_handoffs_match_native_without_admitting_inflight_or_stale_owners() {
        use crate::openpal3::{
            combat::{
                lifecycle::{BattleOutcome, BattleSettings},
                settlement::BattleSettlement,
            },
            states::persistent_state::PersistentState,
        };
        let native: serde_json::Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_GUARD_ENDING_ORACLE").unwrap()).unwrap(),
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
        let mut saved = PersistentState::new("OpenPAL3".into());
        for slot in [0, 4] {
            saved.party_mut().set_in_team(slot as i32, true);
            saved
                .stats_mut()
                .apply_battle_progress(slot, data.experience_threshold(20), 20)
                .unwrap();
        }
        for case in native["cases"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|case| case["age"] == 12)
        {
            let source = case["source"].as_u64().unwrap() as usize;
            let victory = case["victory"].as_bool().unwrap();
            for stage in [
                "held",
                "unstarted",
                "pose",
                "stale_role",
                "stale_mesh",
                "stale_after_admission",
            ] {
                let mut host = Box::new(live_admission_host(assets.clone(), source, 0));
                let entity = host.arena.actor(source).unwrap();
                let controller = RoleController::get_role_controller(entity.clone()).unwrap();
                let role = controller.inner::<RoleController>();
                let id = host.queue_defend_command(source).unwrap();
                if stage != "unstarted" {
                    host.advance(0.).unwrap();
                    assert_eq!(role.active_animation_name(), "z14");
                    if stage != "pose" {
                        entity.update(10.);
                        entity.update(0.);
                        assert!(host.advance(0.).unwrap().guards[0].1.activated);
                        assert!(host.advance(0.).unwrap().guards[0].1.finished);
                        assert_eq!(role.active_animation_name(), "z141");
                        assert_eq!(case["before"]["defending"], true);
                        assert!(!case["before"]["protected"].as_bool().unwrap());
                    }
                }
                // Match the oracle's synthetic terminal HP/enabled inputs,
                // preserving the existing command and its released guard idle.
                let actors = std::array::from_fn(|slot| {
                    host.commands
                        .battle()
                        .actor(slot)
                        .cloned()
                        .map(|mut actor| {
                            if (slot < 5) != victory {
                                actor.vitals.enabled = false;
                                actor.vitals.current.hp = 0;
                            }
                            actor
                        })
                });
                *host.commands.battle_mut_for_test() =
                    BattleState::new(actors, Opening::EnemiesReady, 1, 0);
                let mut terminal = BattleTerminal::new(BattleSettings::default());
                terminal
                    .select(
                        host.commands.battle(),
                        TerminalSignals {
                            rounds: 0,
                            blocking_hit_group: false,
                            victory_group_active: false,
                            active_presentations: 0,
                        },
                    )
                    .unwrap();
                let settlement = BattleSettlement::prepare(
                    host.commands.battle(),
                    &saved,
                    &data,
                    if victory {
                        BattleOutcome::Victory
                    } else {
                        BattleOutcome::Defeat
                    },
                    true,
                )
                .unwrap();
                if stage == "stale_role" {
                    role.replay_anim();
                } else if stage == "stale_mesh" {
                    role.active_animation().play(true);
                }
                let playback = role.playback_id();
                let admitted = host.begin_ending(
                    &assets,
                    &terminal,
                    victory.then_some(settlement.report()),
                    EndingMusicState::default(),
                );
                if matches!(stage, "unstarted" | "stale_role" | "stale_mesh")
                    || (stage == "pose" && !victory)
                {
                    assert!(admitted.is_err(), "{source}/{victory}/{stage}");
                    assert!(host.ending.is_none());
                    assert_eq!(role.playback_id(), playback);
                    host.arena.scene.unload();
                    continue;
                }
                admitted.unwrap();
                assert_eq!(role.playback_id(), playback);
                if stage == "pose" {
                    let step = host.advance(0.).unwrap();
                    assert!(
                        step.guards
                            .iter()
                            .any(|(slot, g)| *slot == source && g.finished && g.cancelled)
                    );
                    assert!(host.guards[source].is_none());
                    assert!(
                        !host
                            .commands
                            .battle()
                            .actor(source)
                            .unwrap()
                            .vitals
                            .defending
                    );
                    assert_eq!(role.active_animation_name(), "z20");
                    host.arena.scene.unload();
                    continue;
                }
                if stage == "stale_after_admission" {
                    role.active_animation().play(true);
                    assert!(host.advance(0.).is_err());
                    assert_eq!(role.playback_id(), playback);
                    assert_eq!(role.active_animation_name(), "z141");
                    assert!(host.blocked().is_some());
                    host.arena.scene.unload();
                    continue;
                }
                host.advance(0.).unwrap();
                assert_eq!(
                    host.commands
                        .battle()
                        .actor(source)
                        .unwrap()
                        .vitals
                        .defending,
                    case["frames"][0]["commands"]["defending"]
                        .as_bool()
                        .unwrap(),
                );
                assert!(
                    host.commands.cancel(id).is_err(),
                    "expired command must be gone"
                );
                let native_clips: Vec<_> = case["events"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter(|event| {
                        event[0].as_i64().unwrap() >= case["age"].as_i64().unwrap() + 2
                            && event[1] == "select"
                    })
                    .map(|event| event[2].as_str().unwrap())
                    .collect();
                assert_eq!(role.active_animation_name(), native_clips[0]);
                assert_eq!(
                    role.playback_id(),
                    playback + 1,
                    "no intermediate idle clip"
                );
                if victory {
                    entity.update(10.);
                    entity.update(0.);
                    for _ in 0..3 {
                        host.advance(0.).unwrap();
                    }
                    assert_eq!(role.active_animation_name(), *native_clips.last().unwrap());
                }
                assert!(host.blocked().is_none());
                host.arena.scene.unload();
            }
        }
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH; original actors and CPU host, not native GPU"]
    fn shipped_fatal_guard_releases_owner_without_rearming_or_losing_reaction_events() {
        let assets = Rc::new(AssetManager::new(
            crate::openpal3::scene::alpha_test_factory(),
            Rc::new(packfs::init_virtual_fs(
                std::env::var("PAL3_ASSET_PATH").unwrap(),
                None,
            )),
        ));
        let oracle: Option<serde_json::Value> = std::env::var("PAL3_GUARD_RESIDENT_FATAL_ORACLE")
            .ok()
            .map(|path| serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap());
        for source in [0, 4] {
            for state in [
                "pose",
                "reaction",
                "retained",
                "overflow",
                "stale_role",
                "stale_mesh",
                "unload",
            ] {
                let mut host = Box::new(live_admission_host_with_hp(assets.clone(), source, 0, 1));
                host.queue_defend_command(source).unwrap();
                host.advance(0.).unwrap();
                let entity = host.arena.actor(source).unwrap();
                let controller = RoleController::get_role_controller(entity.clone()).unwrap();
                let role = controller.inner::<RoleController>();
                if state != "pose" {
                    host.receive_damage(source).unwrap();
                    host.advance(0.).unwrap();
                    assert_eq!(role.active_animation_name(), "z05");
                }
                let mesh = role.active_animation();
                let component = mesh.inner::<AnimatedMeshComponent>();
                if matches!(state, "retained" | "overflow") {
                    component.set_animation_events(
                        (0..if state == "overflow" { 8 } else { 2 })
                            .map(|_| {
                                radiance::components::mesh::event::AnimationEvent::new(
                                    "over".into(),
                                    0.01,
                                )
                            })
                            .collect(),
                    );
                    entity.update(10.);
                    entity.update(0.);
                }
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
                        .resolve_physical(5, source)
                        .unwrap();
                }
                if matches!(state, "stale_role" | "stale_mesh" | "unload") {
                    match state {
                        "stale_role" => role.replay_anim(),
                        "stale_mesh" => role.active_animation().play(true),
                        "unload" => entity.unload(),
                        _ => unreachable!(),
                    }
                    assert!(host.advance(0.).is_err());
                    assert!(host.blocked().is_some());
                    assert!(host.guards[source].is_some());
                    host.arena.scene.unload();
                    continue;
                }
                let playback = host.actor_playback(source).unwrap();
                host.receive_damage(source).unwrap();
                assert!(host.guards[source].is_none(), "{source}/{state}");
                assert!(host.actor_tasks[source].owner().is_none());
                assert_eq!(host.actor_playback(source).unwrap(), playback);
                assert!(host.commands.battle().actor(source).unwrap().vitals.enabled);
                host.advance(0.).unwrap();
                assert_eq!(role.active_animation_name(), "z05");
                if state == "overflow" {
                    assert!(component.animation_events_overflowed());
                    assert!(
                        host.advance(0.)
                            .err()
                            .unwrap()
                            .to_string()
                            .contains("EventQueueOverflow")
                    );
                    assert!(host.blocked().is_some());
                } else {
                    if state == "retained" {
                        assert!(
                            host.advance(0.)
                                .unwrap()
                                .reactions
                                .iter()
                                .any(|(slot, reaction)| *slot == source && reaction.over)
                        );
                    }
                    for _ in 0..600 {
                        host.advance(1. / 60.).unwrap();
                        entity.update(1. / 60.);
                        assert_ne!(role.active_animation_name(), "z14");
                        if host.actor_tasks[source].is_idle()
                            && host.idle_reactions[source].is_none()
                        {
                            break;
                        }
                    }
                    assert!(host.actor_tasks[source].is_idle());
                    assert!(host.idle_reactions[source].is_none());
                    assert_eq!(role.active_animation_name(), "z18");
                    assert!(host.blocked().is_none());
                    if let Some(oracle) = &oracle {
                        let native = oracle["cases"]
                            .as_array()
                            .unwrap()
                            .iter()
                            .find(|case| {
                                case["source"] == source
                                    && case["delta"] == -200
                                    && case["reacting"] == (state != "pose")
                                    && case["prefill"] == false
                                    && case["paused"] == false
                            })
                            .unwrap();
                        assert_eq!(native["plays"].as_array().unwrap().len(), 2);
                        assert_eq!(
                            native["frames"].as_array().unwrap().last().unwrap()["state"]["tasks"],
                            0
                        );
                    }
                }
                assert!(
                    !host
                        .commands
                        .battle()
                        .actor(source)
                        .unwrap()
                        .vitals
                        .defending
                );
                host.arena.scene.unload();
            }
        }
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH; original actors with controlled alpha backend, not native GPU"]
    fn shipped_fatal_damage_restores_opacity_before_normalization_and_reaction() {
        let assets = Rc::new(AssetManager::new(
            crate::openpal3::scene::alpha_test_factory(),
            Rc::new(packfs::init_virtual_fs(
                std::env::var("PAL3_ASSET_PATH").unwrap(),
                None,
            )),
        ));
        for victim in [0, 4, 5, 10] {
            let mut host = Box::new(live_admission_host(assets.clone(), victim, 0));
            let killer = if victim < 5 { 5 } else { 0 };
            let entity = host.arena.actor(victim).unwrap();
            let controller = RoleController::get_role_controller(entity.clone()).unwrap();
            let role = controller.inner::<RoleController>();
            assert!(role.set_model_alpha(Some(0.5)));
            host.commands
                .battle_mut_for_test()
                .resolve_physical(killer, victim)
                .unwrap();
            assert!(
                host.commands
                    .battle()
                    .actor(victim)
                    .unwrap()
                    .vitals
                    .current
                    .hp
                    > 0
            );
            host.receive_damage(victim).unwrap();
            host.advance(0.).unwrap();
            assert_eq!(role.model_alpha(), Some(0.5));
            while host
                .commands
                .battle()
                .actor(victim)
                .unwrap()
                .vitals
                .current
                .hp
                > 0
            {
                host.commands
                    .battle_mut_for_test()
                    .resolve_physical(killer, victim)
                    .unwrap();
            }

            assert!(host.commands.battle().actor(victim).unwrap().vitals.enabled);
            assert_eq!(role.model_alpha(), Some(0.5));
            let playback = host.actor_playback(victim).unwrap();
            host.receive_damage(victim).unwrap();
            assert_eq!(role.model_alpha(), None);
            assert_eq!(host.actor_playback(victim).unwrap(), playback);
            assert!(host.commands.battle().actor(victim).unwrap().vitals.enabled);
            for _ in 0..600 {
                host.advance(1. / 60.).unwrap();
                host.arena.scene.update(1. / 60.);
                assert_eq!(role.model_alpha(), None);
                if host.actor_tasks[victim].is_idle() && host.idle_reactions[victim].is_none() {
                    break;
                }
            }
            assert!(host.actor_tasks[victim].is_idle() && host.idle_reactions[victim].is_none());
            assert_eq!(
                role.active_animation_name(),
                if victim < 5 { "z18" } else { "z1" }
            );
            host.arena.scene.unload();
        }
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH and PAL3_VICTORY_OPACITY_ORACLE; controlled renderer"]
    fn shipped_victory_opacity_matches_native_and_is_not_restarted_by_ending_admission() {
        use crate::openpal3::{
            combat::{
                lifecycle::{BattleOutcome, BattleSettings},
                settlement::BattleSettlement,
            },
            states::persistent_state::PersistentState,
        };
        let native: serde_json::Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_VICTORY_OPACITY_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        let assets = Rc::new(AssetManager::new(
            crate::openpal3::scene::alpha_test_factory(),
            Rc::new(packfs::init_virtual_fs(
                std::env::var("PAL3_ASSET_PATH").unwrap(),
                None,
            )),
        ));
        let data = assets.stats_data();
        let mut saved = PersistentState::new("OpenPAL3".into());
        for slot in [0, 4] {
            saved.party_mut().set_in_team(slot as i32, true);
            saved
                .stats_mut()
                .apply_battle_progress(slot, data.experience_threshold(20), 20)
                .unwrap();
        }
        let mut checked = 0;
        for case in native["cases"].as_array().unwrap() {
            let initial = case["alpha"].as_f64().unwrap() as f32;
            if ![-0.25, 0.44, 1.].contains(&initial)
                || case["start"] != 0.
                || case["cancel"] != true
            {
                continue;
            }
            for manual in [false, true] {
                let ending_supported =
                    !case["removed"].as_bool().unwrap() || !case["enabled"].as_bool().unwrap();
                if manual && !ending_supported {
                    continue;
                }
                let mut host = Box::new(live_admission_host(assets.clone(), 0, 0));
                host.set_turns_allowed(false);
                host.time = 0.;
                let state = std::array::from_fn(|slot| {
                    host.commands
                        .battle()
                        .actor(slot)
                        .cloned()
                        .map(|mut actor| {
                            actor.vitals.invulnerable =
                                slot != 0 || case["invulnerable"].as_bool().unwrap();
                            if slot == 0 {
                                actor.vitals.enabled = case["enabled"].as_bool().unwrap();
                                actor.vitals.current.hp =
                                    if actor.vitals.enabled { 10000 } else { 0 };
                                actor.vitals.removed = case["removed"].as_bool().unwrap();
                            }
                            actor
                        })
                });
                host.commands =
                    BattleCommands::new(BattleState::new(state, Opening::EnemiesReady, 1, 0));
                for (slot, item) in [(0, 6603), (4, 82001)] {
                    super::super::weapons::attach(
                        &assets,
                        &host.arena.scene,
                        slot,
                        host.arena.actor(slot).unwrap(),
                        data.item(item).unwrap(),
                    )
                    .unwrap();
                }
                for slot in [0, 4, 5, 10] {
                    let controller =
                        RoleController::get_role_controller(host.arena.actor(slot).unwrap())
                            .unwrap();
                    assert!(
                        controller
                            .inner::<RoleController>()
                            .set_model_alpha((initial != 1.).then_some(initial))
                    );
                }
                let mut terminal = BattleTerminal::new(BattleSettings {
                    max_rounds: 0,
                    ..Default::default()
                });
                if manual {
                    terminal
                        .select(
                            host.commands.battle(),
                            TerminalSignals {
                                rounds: 0,
                                blocking_hit_group: false,
                                victory_group_active: false,
                                active_presentations: 0,
                            },
                        )
                        .unwrap();
                } else {
                    let step = host.advance_trial(0., &mut terminal).unwrap();
                    assert_eq!(
                        step.cleanup_audio,
                        vec![
                            AudioCue {
                                name: "wd020".into()
                            };
                            2
                        ]
                    );
                }
                assert_eq!(terminal.phase(), TerminalPhase::Victory);
                let settlement = BattleSettlement::prepare(
                    host.commands.battle(),
                    &saved,
                    &data,
                    BattleOutcome::Victory,
                    true,
                )
                .unwrap();
                let controller =
                    RoleController::get_role_controller(host.arena.actor(0).unwrap()).unwrap();
                let role = controller.inner::<RoleController>();
                for (index, frame) in case["frames"].as_array().unwrap().iter().enumerate() {
                    if ending_supported && ((manual && index == 0) || (!manual && index == 2)) {
                        host.begin_ending(
                            &assets,
                            &terminal,
                            Some(settlement.report()),
                            EndingMusicState::default(),
                        )
                        .unwrap();
                        assert!(host.advance(f64::NAN).is_err());
                    }
                    for slot in [0, 4, 5, 10] {
                        assert_eq!(
                            host.commands
                                .battle()
                                .actor(slot)
                                .unwrap()
                                .vitals
                                .invulnerable,
                            slot >= 5
                        );
                    }
                    let now = frame["now"].as_f64().unwrap() as f32;
                    let step = host.advance(f64::from(now) - f64::from(host.time)).unwrap();
                    assert_eq!(
                        step.cleanup_audio,
                        if manual && index == 0 {
                            vec![
                                AudioCue {
                                    name: "wd020".into()
                                };
                                2
                            ]
                        } else {
                            Vec::new()
                        }
                    );
                    assert_eq!(
                        role.model_alpha(),
                        frame["alpha"].as_f64().map(|v| v as f32),
                        "{manual}/{case}"
                    );
                    assert_eq!(
                        host.victory_opacity.as_ref().unwrap()[0]
                            .as_ref()
                            .is_some_and(ActorOpacityRestore::active),
                        frame["active"].as_bool().unwrap()
                    );
                    for slot in [5, 10] {
                        let controller =
                            RoleController::get_role_controller(host.arena.actor(slot).unwrap())
                                .unwrap();
                        assert_eq!(
                            controller.inner::<RoleController>().model_alpha(),
                            (initial != 1.).then_some(initial)
                        );
                    }
                }
                host.arena.scene.unload();
                checked += 1;
            }
        }
        assert_eq!(checked, 42);
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH; original actors with controlled alpha backend, not native GPU"]
    fn shipped_fatal_marker_resets_body_opacity_in_the_same_host_update() {
        let assets = Rc::new(AssetManager::new(
            crate::openpal3::scene::alpha_test_factory(),
            Rc::new(packfs::init_virtual_fs(
                std::env::var("PAL3_ASSET_PATH").unwrap(),
                None,
            )),
        ));
        for victim in [0, 4, 5, 10] {
            let mut host = Box::new(live_admission_host_with_hp(assets.clone(), victim, 0, 1));
            let killer = if victim < 5 { 5 } else { 0 };
            let entity = host.arena.actor(victim).unwrap();
            let controller = RoleController::get_role_controller(entity).unwrap();
            let role = controller.inner::<RoleController>();
            assert!(role.set_model_alpha(Some(0.5)));
            let id = host
                .commands
                .queue_attack_with_markers(killer, victim, AttackMarkers::NATIVE)
                .unwrap();
            host.queued[killer] = Some(id);
            let mut died = false;
            for _ in 0..600 {
                let report = host.advance(1. / 60.).unwrap();
                if host
                    .commands
                    .battle()
                    .actor(victim)
                    .unwrap()
                    .vitals
                    .current
                    .hp
                    == 0
                {
                    assert!(report.melees.iter().any(|(_, step)| {
                        step.hits
                            .iter()
                            .any(|hit| hit.recipient == Some(victim) && hit.hp_change < 0)
                    }));
                    assert_eq!(role.model_alpha(), None);
                    died = true;
                    break;
                }
                assert_eq!(role.model_alpha(), Some(0.5));
                host.arena.scene.update(1. / 60.);
            }
            assert!(died, "No actual fatal animation marker for slot {victim}");
            host.arena.scene.unload();
        }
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
                    // This oracle supplies only over, not authored work messages.
                    RoleController::get_role_controller(entity.clone())
                        .unwrap()
                        .inner::<RoleController>()
                        .active_animation()
                        .inner::<AnimatedMeshComponent>()
                        .set_animation_events(vec![
                            radiance::components::mesh::event::AnimationEvent::new(
                                "over".into(),
                                0.,
                            ),
                        ]);
                    entity.update(10.);
                    entity.update(0.);
                }
                let step = cast
                    .advance(
                        &mut host.commands,
                        expected["now"].as_f64().unwrap() as f32,
                        [true; ACTOR_SLOTS],
                        &data,
                        false,
                    )
                    .unwrap();
                // This older oracle polls 514ae0 after its group/actor scans,
                // rather than reproducing 513060's full root-first frame.
                host.commands
                    .advance_to(expected["now"].as_f64().unwrap() as f32)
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
    #[ignore = "requires PAL3_ASSET_PATH and PAL3_CAMERA_SPELL_NAME_ORACLE"]
    fn shipped_camera_records_control_owned_casting_banners_without_reopening_finished_names() {
        use common::store_ext::StoreExt2;
        use fileformats::pal3::camera::CameraCatalog;
        use radiance_scripting::{
            TextureResolver,
            services::{sprite::SpriteUploader, texture_cache::ImguiTextureCache},
        };
        use std::cell::RefCell;

        struct Textures;
        impl TextureResolver for Textures {
            fn resolve(&mut self, id: i64) -> Option<imgui::TextureId> {
                Some(imgui::TextureId::from(id as usize))
            }
        }
        let native: serde_json::Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_CAMERA_SPELL_NAME_ORACLE").unwrap()).unwrap(),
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
        let catalog = CameraCatalog::read(
            &assets
                .vfs()
                .read_to_end("/basedata/basedata/cbdata/flexcam.dat")
                .unwrap(),
        )
        .unwrap();
        let ordinary = catalog.group(0).unwrap()[0];
        let suppressed = catalog.group(20).unwrap()[0];
        let cache = ImguiTextureCache::new(Rc::new(UnusedFactory));
        let skin = Rc::new(
            super::super::ui_skin::BattleUiSkin::load(
                &assets,
                &SpriteUploader::new(&cache),
                Rc::new(RefCell::new(Textures)),
            )
            .unwrap(),
        );
        let models = std::array::from_fn(|slot| {
            match slot {
                0 => "101",
                4 => "102",
                _ => "B06",
            }
            .to_owned()
        });
        for source in [0, 4, 5, 10] {
            let mut final_rng = None;
            for case in native["cases"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|case| case["source"] == source)
            {
                for native_skin in [false, true] {
                    let mut host = casting_host(assets.clone(), source);
                    if source < 5 {
                        let actors =
                            std::array::from_fn(|slot| host.commands.battle().actor(slot).cloned());
                        let mut magic = crate::openpal3::states::magic::MagicState::default();
                        assert!(magic.learn(source as i32, 301, &data));
                        host.commands = BattleCommands::new(
                            BattleState::new(actors, Opening::PartyReady, 1, 0)
                                .with_party_magic(magic),
                        );
                        host.commands.set_running(true);
                        for slot in 0..5 {
                            if slot != source {
                                host.commands
                                    .battle_mut_for_test()
                                    .timeline_mut()
                                    .set_progress(slot, 0, 0, false);
                            }
                        }
                    }
                    if native_skin {
                        host.set_ui_skin(skin.clone(), &models).unwrap();
                    }
                    let variant = case["variant"].as_str().unwrap();
                    host.entry = EntryCamera::new(if case["frames"][0]["suppressed"] == true {
                        suppressed
                    } else {
                        ordinary
                    })
                    .unwrap();
                    host.entry
                        .update_camera(&mut host.arena.scene.camera_mut(), host.time - 2.)
                        .unwrap();
                    assert!(
                        host.entry
                            .update_camera(&mut host.arena.scene.camera_mut(), host.time)
                            .unwrap()
                    );
                    let spell = if source < 5 { 301 } else { 207 };
                    let id = if source < 5 {
                        host.commands
                            .queue_player_spell(source, spell, SpellTargets::Single(5), &data)
                            .unwrap()
                    } else {
                        let profile = EnemyAiProfile::from_role(data.combat_role(706).unwrap());
                        host.commands
                            .queue_enemy_spell(
                                source,
                                &profile,
                                spell,
                                SpellTargets::Single(0),
                                &data,
                            )
                            .unwrap()
                    };
                    host.queued[source] = Some(id);
                    let initial_mp = host
                        .commands
                        .battle()
                        .actor(source)
                        .unwrap()
                        .vitals
                        .current
                        .mp;
                    let mut context = imgui::Context::create();
                    context.set_ini_filename(None);
                    context.fonts().build_rgba32_texture();
                    let mut admitted = None;
                    let mut switched = false;
                    let mut effects = 0;
                    let mut shows = 0;
                    let mut hides = 0;
                    let mut checked = [false; 2];
                    for _ in 0..1200 {
                        if admitted.is_some_and(|start| host.time - start >= 0.25) && !switched {
                            if matches!(variant, "hidden_late" | "restore_after_hidden") {
                                host.entry = EntryCamera::new(if variant == "hidden_late" {
                                    suppressed
                                } else {
                                    ordinary
                                })
                                .unwrap();
                                host.entry
                                    .update_camera(
                                        &mut host.arena.scene.camera_mut(),
                                        host.time - 2.,
                                    )
                                    .unwrap();
                                assert!(
                                    host.entry
                                        .update_camera(
                                            &mut host.arena.scene.camera_mut(),
                                            host.time
                                        )
                                        .unwrap()
                                );
                            }
                            switched = true;
                        }
                        let step = host.advance(1. / 60.).unwrap();
                        for (_, cast) in &step.casts {
                            if cast.name.show || cast.name.finished {
                                admitted.get_or_insert(host.time);
                            }
                            shows += usize::from(cast.name.show);
                            hides += usize::from(cast.name.hide);
                            effects += usize::from(
                                cast.callback.as_ref().is_some_and(|c| c.effect.is_some()),
                            );
                        }
                        let sample = usize::from(switched);
                        if admitted.is_some() && !checked[sample] {
                            let expected = case["frames"][if switched { 2 } else { 0 }]["widgets"]
                                [usize::from(source >= 5)]["visible"]
                                .as_bool()
                                .unwrap();
                            let rng = *host.commands.battle().rng();
                            for size in [[800., 600.], [1200., 900.], [1200., 700.], [800., 900.]] {
                                context.io_mut().display_size = size;
                                for _ in 0..2 {
                                    host.ui.draw_spell_names(context.frame(), Some(&data));
                                    let painted = context.render().total_vtx_count > 0;
                                    assert_eq!(
                                        painted, expected,
                                        "{source}/{variant}/{native_skin}"
                                    );
                                }
                            }
                            assert_eq!(*host.commands.battle().rng(), rng);
                            checked[sample] = true;
                        }
                        host.arena.scene.update(1. / 60.);
                        if !host.has_pending_presentations()
                            && host.commands.spell_action(id).is_err()
                        {
                            break;
                        }
                    }
                    assert_eq!(checked, [true; 2]);
                    assert_eq!(effects, 1);
                    assert_eq!(shows, usize::from(case["frames"][0]["suppressed"] == false));
                    assert_eq!(hides, shows);
                    assert!(!host.has_pending_presentations());
                    assert!(host.commands.spell_action(id).is_err());
                    assert!(
                        !host
                            .commands
                            .battle()
                            .timeline()
                            .meter(source)
                            .unwrap()
                            .held()
                    );
                    assert_eq!(
                        host.commands
                            .battle()
                            .actor(source)
                            .unwrap()
                            .vitals
                            .current
                            .mp,
                        initial_mp - data.magic(spell).unwrap().mp_cost,
                    );
                    let rng = *host.commands.battle().rng();
                    assert_eq!(*final_rng.get_or_insert(rng), rng);
                    host.ui.draw_spell_names(context.frame(), Some(&data));
                    assert_eq!(context.render().total_vtx_count, 0);
                    host.arena.scene.unload();
                }
            }
        }
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH and PAL3_CAMERA_SPELL_NAME_ORACLE"]
    fn shipped_ending_camera_preserves_the_previous_name_flag_until_after_the_group_scan() {
        use super::super::{ending_music::EndingMusicState, timeline::READY_THRESHOLD};
        use common::store_ext::StoreExt2;
        use fileformats::pal3::camera::CameraCatalog;

        let native: serde_json::Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_CAMERA_SPELL_NAME_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        let expected = &native["selection_before_first_name"];
        let assets = Rc::new(AssetManager::new(
            Rc::new(UnusedFactory),
            Rc::new(packfs::init_virtual_fs(
                std::env::var("PAL3_ASSET_PATH").unwrap(),
                None,
            )),
        ));
        let data = assets.stats_data();
        let catalog = CameraCatalog::read(
            &assets
                .vfs()
                .read_to_end("/basedata/basedata/cbdata/flexcam.dat")
                .unwrap(),
        )
        .unwrap();
        let mut host = casting_host(assets.clone(), 5);
        host.entry = EntryCamera::new(catalog.group(20).unwrap()[0]).unwrap();
        host.entry
            .update_camera(&mut host.arena.scene.camera_mut(), 0.)
            .unwrap();
        let profile = EnemyAiProfile::from_role(data.combat_role(706).unwrap());
        let id = host
            .commands
            .queue_enemy_spell(5, &profile, 207, SpellTargets::Single(0), &data)
            .unwrap();
        host.commands.advance_to(0.).unwrap();
        host.commands
            .battle_mut_for_test()
            .timeline_mut()
            .set_progress(5, 0, READY_THRESHOLD, true);
        host.commands.advance_to(0.).unwrap();
        host.casts[5] = Some(
            CastingPresentation::new(
                &mut host.commands,
                id,
                host.arena.actor(5).unwrap(),
                ActorTaskQueue::default(),
                0.,
                &assets.combat_effect_links(),
                &data,
            )
            .unwrap(),
        );
        // Supply ending admission while an already-ready cast awaits its first group scan.
        host.ending = Some(
            BattleEndingHost::new_defeat(&assets, &host.arena, 0., EndingMusicState::default())
                .unwrap(),
        );
        assert!(
            host.ending
                .as_ref()
                .unwrap()
                .suppresses_spell_names()
                .is_none()
        );
        let first = host.advance(1. / 60.).unwrap();
        let cast = &first.casts[0].1;
        assert_eq!(cast.name.finished, expected["name_finished"] == true);
        assert!(!cast.name.show && !cast.name.hide);
        assert_eq!(
            host.ending.as_ref().unwrap().suppresses_spell_names(),
            expected["after"].as_u64().map(|value| value != 0),
        );
        let second = host.advance(1. / 60.).unwrap();
        assert!(
            second
                .casts
                .iter()
                .all(|(_, cast)| !cast.name.show && !cast.name.hide)
        );
        host.arena.scene.unload();
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH, PAL3_CASTING_MP_BOUNDARY_ORACLE and PAL3_CASTING_ROOT_COMPLETION_ORACLE; real models and native/fallback UI"]
    fn shipped_casting_host_draws_and_retires_native_spell_names() {
        use radiance_scripting::{
            TextureResolver,
            services::{sprite::SpriteUploader, texture_cache::ImguiTextureCache},
        };
        use std::cell::RefCell;

        let native: serde_json::Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_CASTING_MP_BOUNDARY_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        let root_native: serde_json::Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_CASTING_ROOT_COMPLETION_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        struct Textures;
        impl TextureResolver for Textures {
            fn resolve(&mut self, id: i64) -> Option<imgui::TextureId> {
                Some(imgui::TextureId::from(id as usize))
            }
        }
        let assets = Rc::new(AssetManager::new(
            Rc::new(UnusedFactory),
            Rc::new(packfs::init_virtual_fs(
                std::env::var("PAL3_ASSET_PATH").unwrap(),
                None,
            )),
        ));
        let data = assets.stats_data();
        let cache = ImguiTextureCache::new(Rc::new(UnusedFactory));
        let skin = Rc::new(
            super::super::ui_skin::BattleUiSkin::load(
                &assets,
                &SpriteUploader::new(&cache),
                Rc::new(RefCell::new(Textures)),
            )
            .unwrap(),
        );
        let models = std::array::from_fn(|slot| {
            match slot {
                0 => "101",
                4 => "102",
                _ => "B06",
            }
            .to_owned()
        });
        for source in [0, 4, 5, 10] {
            let root_case = root_native["cases"]
                .as_array()
                .unwrap()
                .iter()
                .find(|case| case["source"] == source && case["command_slot"] == 2)
                .unwrap();
            for (trial, native_skin, mp_mode) in [
                (false, false, "normal"),
                (true, false, "normal"),
                (false, true, "normal"),
                (true, true, "normal"),
                (false, false, "recovered_before_start"),
                (false, true, "recovered_before_start"),
                (false, false, "recovered_after_rejection"),
                (false, true, "recovered_after_rejection"),
                (false, false, "lost_after_start"),
                (false, true, "lost_after_start"),
            ]
            .into_iter()
            .filter(|(_, _, mode)| source < 5 || *mode == "normal")
            {
                let mut host = casting_host(assets.clone(), source);
                if source < 5 {
                    let actors =
                        std::array::from_fn(|slot| host.commands.battle().actor(slot).cloned());
                    let mut magic = crate::openpal3::states::magic::MagicState::default();
                    assert!(magic.learn(source as i32, 301, &data));
                    host.commands = BattleCommands::new(
                        BattleState::new(actors, Opening::PartyReady, 1, 0).with_party_magic(magic),
                    );
                    host.commands.set_running(true);
                    for slot in 0..5 {
                        if slot != source {
                            host.commands
                                .battle_mut_for_test()
                                .timeline_mut()
                                .set_progress(slot, 0, 0, false);
                        }
                    }
                }
                if native_skin {
                    host.set_ui_skin(skin.clone(), &models).unwrap();
                }
                let id = if source < 5 {
                    host.commands
                        .queue_player_spell(source, 301, SpellTargets::Single(5), &data)
                        .unwrap()
                } else {
                    let profile = EnemyAiProfile::from_role(data.combat_role(706).unwrap());
                    host.commands
                        .queue_enemy_spell(source, &profile, 207, SpellTargets::Single(0), &data)
                        .unwrap()
                };
                host.queued[source] = Some(id);
                if matches!(
                    mp_mode,
                    "recovered_before_start" | "recovered_after_rejection"
                ) {
                    host.commands
                        .battle_mut_for_test()
                        .actor_mut_for_test(source)
                        .unwrap()
                        .vitals
                        .current
                        .mp = 0;
                }
                let before_hp = host.commands.battle().actor(5).unwrap().vitals.current.hp;
                let mut context = imgui::Context::create();
                context.set_ini_filename(None);
                context.io_mut().display_size = [800., 600.];
                context.fonts().build_rgba32_texture();
                let mut shown = None;
                let mut hidden = false;
                let mut finished = false;
                let mut changed_mp = false;
                let mut animations = 0;
                let mut effects = 0;
                let mut group_completed = false;
                for _ in 0..1200 {
                    let step = host.advance(1. / 60.).unwrap();
                    for (_, cast) in &step.casts {
                        if cast.finished {
                            assert!(!group_completed);
                            group_completed = true;
                            assert_eq!(
                                host.commands.spell_action(id).is_ok(),
                                root_case["frames"][1]["groups"]["command_active"]
                                    .as_bool()
                                    .unwrap(),
                            );
                            assert_eq!(
                                host.commands
                                    .battle()
                                    .timeline()
                                    .meter(source)
                                    .unwrap()
                                    .held(),
                                root_case["frames"][1]["groups"]["held"].as_bool().unwrap(),
                            );
                            assert!(host.casts[source].is_none());
                            assert!(host.actor_tasks[source].owner().is_none());
                        }
                        if cast.name.show {
                            assert!(shown.replace(host.time).is_none());
                            if mp_mode == "recovered_before_start" {
                                assert!(cast.callback.is_none());
                                host.commands
                                    .battle_mut_for_test()
                                    .actor_mut_for_test(source)
                                    .unwrap()
                                    .vitals
                                    .current
                                    .mp = 10000;
                                changed_mp = true;
                            }
                        }
                        if cast.name.hide {
                            assert!(!hidden);
                            hidden = true;
                        }
                        animations += usize::from(cast.animation_started);
                        if let Some(callback) = &cast.callback {
                            effects += usize::from(callback.effect.is_some());
                            if mp_mode == "recovered_after_rejection" && callback.presentation.ended
                            {
                                assert!(!changed_mp && !callback.presentation.start_animation);
                                host.commands
                                    .battle_mut_for_test()
                                    .actor_mut_for_test(source)
                                    .unwrap()
                                    .vitals
                                    .current
                                    .mp = 10000;
                                changed_mp = true;
                            }
                            if mp_mode == "lost_after_start"
                                && callback.presentation.start_animation
                            {
                                assert!(!changed_mp && callback.effect.is_none());
                                host.commands
                                    .battle_mut_for_test()
                                    .actor_mut_for_test(source)
                                    .unwrap()
                                    .vitals
                                    .current
                                    .mp = 0;
                                changed_mp = true;
                            }
                        }
                    }
                    let ui = context.frame();
                    if trial {
                        host.draw_trial_ui(ui, &models);
                    } else {
                        host.draw_ui(ui, &models);
                    }
                    let draw = context.render();
                    let visible = draw.total_vtx_count > 0
                        && draw.draw_lists().any(|list| {
                            if native_skin {
                                list.vtx_buffer().windows(4).any(|vertices| {
                                    vertices[0].pos == [300., 30.]
                                        && vertices[2].pos == [461., 87.]
                                        && vertices[0].uv == [0., 1. - 56.5 / 64.]
                                        && vertices[2].uv == [160.5 / 256., 1.]
                                })
                            } else {
                                list.vtx_buffer().iter().any(|vertex| {
                                    (308. ..480.).contains(&vertex.pos[0])
                                        && (38. ..58.).contains(&vertex.pos[1])
                                })
                            }
                        });
                    assert_eq!(
                        visible,
                        shown.is_some_and(|start| f64::from(host.time) - f64::from(start) <= 1.),
                        "source{source}, trial{trial}, native{native_skin}, mp{mp_mode}, t{}",
                        host.time
                    );
                    host.arena.scene.update(1. / 60.);
                    if !host.has_pending_presentations() && shown.is_some() {
                        if host.commands.spell_action(id).is_ok() {
                            assert!(group_completed);
                            continue;
                        }
                        assert_eq!(
                            host.commands
                                .battle()
                                .timeline()
                                .meter(source)
                                .unwrap()
                                .held(),
                            root_case["frames"][2]["root"]["held"].as_bool().unwrap(),
                        );
                        finished = true;
                        break;
                    }
                }
                assert!(
                    finished && hidden && shown.is_some() && group_completed,
                    "source{source}, trial{trial}, shown{shown:?}, hidden{hidden}, finished{finished}, t{}",
                    host.time
                );
                assert!(host.casts[source].is_none());
                assert!(host.commands.spell_action(id).is_err());
                if mp_mode != "normal" {
                    assert!(changed_mp);
                    let expected = native["cases"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .find(|case| case["source"] == source && case["variant"] == mp_mode)
                        .unwrap()["frames"]
                        .as_array()
                        .unwrap()
                        .last()
                        .unwrap();
                    assert_eq!(
                        animations,
                        expected["animations"].as_u64().unwrap() as usize
                    );
                    assert_eq!(effects, expected["dispatches"].as_u64().unwrap() as usize);
                    let rejected = mp_mode == "recovered_after_rejection";
                    assert_eq!(
                        host.commands
                            .battle()
                            .party_magic()
                            .unwrap()
                            .progress(source as i32, 301)
                            .unwrap()
                            .uses,
                        u8::from(!rejected)
                    );
                    assert_eq!(
                        host.commands
                            .battle()
                            .actor(source)
                            .unwrap()
                            .vitals
                            .current
                            .mp,
                        if rejected {
                            10000
                        } else if mp_mode == "lost_after_start" {
                            0
                        } else {
                            10000 - data.magic(301).unwrap().mp_cost
                        }
                    );
                    if rejected {
                        assert_eq!(
                            host.commands.battle().actor(5).unwrap().vitals.current.hp,
                            before_hp
                        );
                    }
                }
                host.arena.scene.unload();
            }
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
                        if !host.has_pending_presentations()
                            && host.commands.spell_action(id).is_err()
                        {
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

    #[test]
    #[ignore = "requires local PAL3 assets and PAL3_LIVE_GROUP_OWNER_ORACLE"]
    fn live_group_scheduler_matches_native_order_ownership_retention_and_auto_release() {
        use super::super::group_scheduler::GroupState;

        let oracle: serde_json::Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_LIVE_GROUP_OWNER_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        let assets = Rc::new(AssetManager::new(
            Rc::new(UnusedFactory),
            Rc::new(packfs::init_virtual_fs(
                std::env::var("PAL3_ASSET_PATH").unwrap(),
                None,
            )),
        ));

        for case in oracle["order_cases"].as_array().unwrap() {
            let retire_before_start = case["retire_before_start"].as_bool().unwrap();
            let expected_actor4_slot = case["actor4_group_slot"].as_u64().unwrap() as usize;
            let mut host = Box::new(live_admission_host(assets.clone(), 0, 0));
            while !host.advance(1. / 60.).unwrap().entry_finished {
                host.arena.scene.update(1. / 60.);
            }
            for _ in 0..600 {
                if [0, 4, 5]
                    .into_iter()
                    .all(|slot| host.commands.ready_actors().any(|ready| ready == slot))
                {
                    break;
                }
                host.advance(1. / 60.).unwrap();
                host.arena.scene.update(1. / 60.);
            }
            assert!(
                [0, 4, 5]
                    .into_iter()
                    .all(|slot| host.commands.ready_actors().any(|ready| ready == slot))
            );

            // Arrange root-slot order to test both retire_before_start (actor5 in slot 0,
            // actor0 in slot 1, later actor4 in slot 2) and start_before_retire (free slot 0
            // precedes actor5 in slot 2 so later actor4 enters slot 0 before actor5 retires).
            // Start actor5 slightly ahead of actor0 so actor5 finishes while actor0 is still active.
            let (id5, id0) = if retire_before_start {
                let id5 = host.queue_attack(5, 0).unwrap();
                for _ in 0..45 {
                    host.advance(1. / 60.).unwrap();
                    host.arena.scene.update(1. / 60.);
                }
                let id0 = host.queue_attack(0, 5).unwrap();
                (id5, id0)
            } else {
                let p0 = host.commands.queue_attack(4, 5).unwrap();
                let p1 = host.commands.queue_attack(0, 5).unwrap();
                let id5 = host.queue_attack(5, 0).unwrap();
                host.commands.cancel(p0).unwrap();
                host.commands.cancel(p1).unwrap();
                for _ in 0..45 {
                    host.advance(1. / 60.).unwrap();
                    host.arena.scene.update(1. / 60.);
                }
                let hole = host.commands.queue_attack(4, 5).unwrap();
                let id0 = host.queue_attack(0, 5).unwrap();
                host.commands.cancel(hole).unwrap();
                (id5, id0)
            };

            let step = host.advance(1. / 60.).unwrap();
            host.arena.scene.update(1. / 60.);
            let g5 = *host.command_groups.get(&id5).unwrap();
            let g0 = *host.command_groups.get(&id0).unwrap();
            assert_eq!(g5.slot, 0, "actor5 should own group slot 0");
            assert_eq!(g0.slot, 1, "actor0 should own group slot 1");
            // Global group-slot scan order: slot 0 (actor 5) dispatches BEFORE slot 1 (actor 0).
            let dispatch_actors: Vec<usize> = step.melees.iter().map(|(slot, _)| *slot).collect();
            assert_eq!(dispatch_actors, vec![5, 0], "{case}");
            // Actor task owner is group.generation, NOT ActionId::task_owner().
            let m5 = host.melees[5].as_ref().unwrap();
            let m0 = host.melees[0].as_ref().unwrap();
            assert_eq!(
                m5.actor_tasks_owner(),
                Some((u64::from(g5.generation), true))
            );
            assert_eq!(
                m0.actor_tasks_owner(),
                Some((u64::from(g0.generation), true))
            );
            assert_ne!(m5.task_owner(), id5.task_owner());
            assert_ne!(m0.task_owner(), id0.task_owner());

            // Advance until actor 5's melee finishes its group while actor 0 is still running.
            let mut actor5_finished = false;
            for _ in 0..600 {
                let step = host.advance(1. / 60.).unwrap();
                host.arena.scene.update(1. / 60.);
                if step.melees.iter().any(|(slot, s)| *slot == 5 && s.finished) {
                    actor5_finished = true;
                    break;
                }
            }
            assert!(actor5_finished, "actor5 melee did not finish");
            // Non-auto-release retention: finished melee group stays allocated in slot 0 until root poll!
            assert!(
                host.groups.is_allocated(g5),
                "finished melee must remain allocated before root poll"
            );
            assert_eq!(host.groups.state(g5), Some(GroupState::Finished));
            assert!(
                host.melees[0].is_some(),
                "actor0 should still be running in slot 1"
            );

            // Queue actor 4 now; on the next root scan, retire_before_start determines whether
            // actor 4 reuses group slot 0 or takes group slot 2.
            let id4 = host.queue_attack(4, 5).unwrap();
            let step = host.advance(1. / 60.).unwrap();
            host.arena.scene.update(1. / 60.);
            let g4 = *host.command_groups.get(&id4).unwrap();
            assert_eq!(g4.slot, expected_actor4_slot, "{case}");
            assert!(
                !host.groups.is_allocated(g5),
                "root poll must retire finished actor5 group"
            );
            let expected_actors = if retire_before_start {
                vec![4, 0]
            } else {
                vec![0, 4]
            };
            let actual_actors: Vec<usize> = step.melees.iter().map(|(slot, _)| *slot).collect();
            assert_eq!(actual_actors, expected_actors, "{case}");
            let m4 = host.melees[4].as_ref().unwrap();
            assert_eq!(
                m4.actor_tasks_owner(),
                Some((u64::from(g4.generation), true))
            );
            assert_ne!(m4.task_owner(), id4.task_owner());
            host.arena.scene.unload();
        }

        for case in oracle["guard_cases"].as_array().unwrap() {
            let source = case["source"].as_u64().unwrap() as usize;
            let mut host = Box::new(live_admission_host(assets.clone(), source, 0));
            while !host.advance(1. / 60.).unwrap().entry_finished {
                host.arena.scene.update(1. / 60.);
            }
            for _ in 0..600 {
                if host.commands.ready_actors().any(|ready| ready == source) {
                    break;
                }
                host.advance(1. / 60.).unwrap();
                host.arena.scene.update(1. / 60.);
            }
            let id = host.queue_defend_command(source).unwrap();
            host.advance(1. / 60.).unwrap();
            host.arena.scene.update(1. / 60.);
            let guard_group = *host.command_groups.get(&id).unwrap();
            assert_eq!(guard_group.slot, 0);
            let guard = host.guards[source].as_ref().unwrap();
            assert_eq!(
                guard.actor_tasks_owner(),
                Some((u64::from(guard_group.generation), true))
            );
            assert_ne!(u64::from(guard_group.generation), id.task_owner());

            let mut finished = false;
            for _ in 0..600 {
                let step = host.advance(1. / 60.).unwrap();
                host.arena.scene.update(1. / 60.);
                if step
                    .guards
                    .iter()
                    .any(|(slot, s)| *slot == source && s.finished)
                {
                    finished = true;
                    break;
                }
            }
            assert!(finished, "guard did not finish for source {source}");
            // Guard group19 has auto_release=true: immediately retired on completion!
            assert!(!host.groups.is_allocated(guard_group));
            assert_eq!(host.groups.active_count(), 0);
            assert!(!host.command_groups.contains_key(&id));
            host.arena.scene.unload();
        }
    }

    #[test]
    #[ignore = "requires shipped PAL3 assets in PAL3_ASSET_PATH"]
    fn live_resource_feedback_binds_global_scan_shared_rng_stacking_and_ui_draw() {
        use super::super::group_scheduler::GroupState;

        let assets = Rc::new(AssetManager::new(
            Rc::new(UnusedFactory),
            Rc::new(packfs::init_virtual_fs(
                std::env::var("PAL3_ASSET_PATH").unwrap(),
                None,
            )),
        ));
        let names: [String; ACTOR_SLOTS] = std::array::from_fn(|_| String::new());
        let mut host = Box::new(live_admission_host(assets.clone(), 0, 1));
        while !host.advance(1. / 60.).unwrap().entry_finished {
            host.arena.scene.update(1. / 60.);
        }
        for _ in 0..600 {
            if host.commands.ready_actors().any(|ready| ready == 0) {
                break;
            }
            host.advance(1. / 60.).unwrap();
            host.arena.scene.update(1. / 60.);
        }

        // Queue melee attack from actor 0 -> enemy 5 (occupies group slot 0).
        let attack_id = host.queue_attack(0, 5).unwrap();
        host.advance(1. / 60.).unwrap();
        host.arena.scene.update(1. / 60.);
        let melee_group = *host.command_groups.get(&attack_id).unwrap();
        assert_eq!(melee_group.slot, 0);

        // Advance until melee hit publishes HP feedback into later slot 1 and executes it in the same scan.
        let mut hit_step = None;
        let mut feedback_group = None;
        for _ in 0..600 {
            let rng_before = host.commands.rng_mut().draws();
            let step = host.advance(1. / 60.).unwrap();
            host.arena.scene.update(1. / 60.);
            if let Some((slot, _)) = host
                .feedbacks
                .iter()
                .enumerate()
                .find(|(_, fb)| fb.is_some())
            {
                assert!(
                    slot > melee_group.slot,
                    "expected later-slot feedback allocation after melee slot 0, got {slot}"
                );
                assert!(
                    !host.feedback_draws.is_empty(),
                    "same-scan later-slot feedback must draw on the hit scan"
                );
                assert!(
                    host.commands.rng_mut().draws() > rng_before,
                    "live feedback must consume shared BattleCommands/BattleState CombatRng"
                );
                assert!(
                    host.feedback_offsets[5] > 0.0,
                    "same-scan feedback must stack target actor feedback offset"
                );
                feedback_group = host.groups.running_at(slot).map(|(id, _)| id);
                hit_step = Some(step);
                break;
            }
        }
        assert!(
            hit_step.is_some(),
            "melee attack never published HP feedback"
        );
        let fb_id = feedback_group.expect("published feedback must be a running LiveGroup");
        assert!(host.feedback_draws[0].text.starts_with('-'));

        // Live ImGui draw_controls must render the floating feedback text onto the background draw list.
        let mut ctx = imgui::Context::create();
        ctx.set_ini_filename(None);
        ctx.io_mut().display_size = [800.0, 600.0];
        ctx.fonts().build_rgba32_texture();
        // Warm up ImGui's first-frame window layout before comparing vertex counts.
        {
            let ui = ctx.frame();
            host.draw_controls(ui, &names, true);
            let _ = ctx.render();
        }
        let draw_vertices_with_feedback: usize = {
            let ui = ctx.frame();
            host.draw_controls(ui, &names, true);
            ctx.render()
                .draw_lists()
                .map(|list| list.vtx_buffer().len())
                .sum()
        };
        let saved_draws = std::mem::take(&mut host.feedback_draws);
        let draw_vertices_without_feedback: usize = {
            let ui = ctx.frame();
            host.draw_controls(ui, &names, true);
            ctx.render()
                .draw_lists()
                .map(|list| list.vtx_buffer().len())
                .sum()
        };
        host.feedback_draws = saved_draws;
        assert!(
            draw_vertices_with_feedback > draw_vertices_without_feedback,
            "floating feedback text must emit ImGui draw vertices ({draw_vertices_with_feedback} vs {draw_vertices_without_feedback})"
        );

        // Subsequent frame decays feedback_offsets via native 503cf0 rate (0.04 * dt).
        let offset_before_decay = host.feedback_offsets[5];
        host.advance(1. / 60.).unwrap();
        host.arena.scene.update(1. / 60.);
        assert!(
            host.feedback_offsets[5] < offset_before_decay,
            "feedback offset must decay each frame"
        );

        // Advance past native 2.0s HP damage duration so feedback finishes and auto-retires on the next scan.
        for _ in 0..180 {
            host.advance(1. / 60.).unwrap();
            host.arena.scene.update(1. / 60.);
            if !host.groups.is_allocated(fb_id) {
                break;
            }
        }
        assert!(
            !host.groups.is_allocated(fb_id),
            "finished feedback group must auto-retire on next scan"
        );
        assert_eq!(host.groups.state(fb_id), Some(GroupState::Finished));
        assert!(host.feedbacks[fb_id.slot].is_none());
        assert!(host.feedback_draws.is_empty());

        // Earlier-hole deferral check: occupy slot 0, put melee in slot 1, free slot 0, and verify
        // feedback published into slot 0 defers to the next scan.
        let mut hole_host = Box::new(live_admission_host(assets, 0, 1));
        while !hole_host.advance(1. / 60.).unwrap().entry_finished {
            hole_host.arena.scene.update(1. / 60.);
        }
        for _ in 0..600 {
            if hole_host.commands.ready_actors().any(|ready| ready == 0) {
                break;
            }
            hole_host.advance(1. / 60.).unwrap();
            hole_host.arena.scene.update(1. / 60.);
        }
        let dummy_slot0 = hole_host
            .groups
            .allocate(19, Some([0; 11]), false, &mut hole_host.commands)
            .unwrap();
        assert_eq!(dummy_slot0.slot, 0);
        let hole_attack = hole_host.queue_attack(0, 5).unwrap();
        hole_host.advance(1. / 60.).unwrap();
        hole_host.arena.scene.update(1. / 60.);
        let hole_melee_group = *hole_host.command_groups.get(&hole_attack).unwrap();
        assert_eq!(hole_melee_group.slot, 1);
        assert!(hole_host.groups.retire(dummy_slot0));

        let mut deferred_verified = false;
        for _ in 0..600 {
            hole_host.advance(1. / 60.).unwrap();
            hole_host.arena.scene.update(1. / 60.);
            if hole_host.feedbacks[0].is_some() {
                assert!(
                    hole_host.feedback_draws.is_empty(),
                    "feedback allocated into earlier hole slot 0 during slot 1 melee must defer to next scan"
                );
                hole_host.advance(1. / 60.).unwrap();
                hole_host.arena.scene.update(1. / 60.);
                assert!(
                    !hole_host.feedback_draws.is_empty(),
                    "deferred slot 0 feedback must execute on the next scan"
                );
                deferred_verified = true;
                break;
            }
        }
        assert!(
            deferred_verified,
            "earlier-hole feedback deferral did not trigger"
        );

        hole_host.arena.scene.unload();
        host.arena.scene.unload();
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH; original actors and CPU host, not native GPU"]
    fn live_ending_ui_renders_victory_banner_exp_gains_rewards_and_defeat_fade() {
        use std::cell::RefCell;

        use radiance_scripting::services::{
            sprite::SpriteUploader, texture_cache::ImguiTextureCache,
            texture_resolver::TextureResolver,
        };

        use crate::openpal3::{
            combat::{
                camera::Ending,
                ending_gains::Gain,
                lifecycle::{BattleOutcome, BattleSettings},
                settlement::BattleSettlement,
                timeline::Opening,
            },
            states::persistent_state::PersistentState,
        };

        struct Textures;
        impl TextureResolver for Textures {
            fn resolve(&mut self, id: i64) -> Option<imgui::TextureId> {
                Some(imgui::TextureId::from(id as usize))
            }
        }

        let assets = Rc::new(AssetManager::new(
            Rc::new(UnusedFactory),
            Rc::new(packfs::init_virtual_fs(
                std::env::var("PAL3_ASSET_PATH").unwrap(),
                None,
            )),
        ));
        let data = assets.stats_data();
        let cache = ImguiTextureCache::new(Rc::new(UnusedFactory));
        let skin = Rc::new(
            super::super::ui_skin::BattleUiSkin::load(
                &assets,
                &SpriteUploader::new(&cache),
                Rc::new(RefCell::new(Textures)),
            )
            .unwrap(),
        );
        let models = std::array::from_fn(|slot| if slot == 0 { "101" } else { "B06" }.to_owned());

        for victory in [true, false] {
            let mut host = live_admission_host(assets.clone(), 0, 0);
            host.set_ui_skin(skin.clone(), &models).unwrap();
            let actors = std::array::from_fn(|slot| {
                host.commands
                    .battle()
                    .actor(slot)
                    .cloned()
                    .map(|mut actor| {
                        if (slot < 5) != victory {
                            actor.vitals.enabled = false;
                            actor.vitals.current.hp = 0;
                        }
                        actor
                    })
            });
            *host.commands.battle_mut_for_test() =
                BattleState::new(actors, Opening::PartyReady, 6, 0);
            let mut saved = PersistentState::new("PAL3".to_owned());
            for slot in 0..5 {
                let in_team = host.commands.battle().actor(slot).is_some();
                saved.party_mut().set_in_team(slot as i32, in_team);
                if in_team {
                    saved
                        .stats_mut()
                        .apply_battle_progress(slot, data.experience_threshold(20), 20)
                        .unwrap();
                }
            }
            let mut terminal = BattleTerminal::new(BattleSettings::default());
            terminal
                .select(
                    host.commands.battle(),
                    TerminalSignals {
                        rounds: 1,
                        blocking_hit_group: false,
                        victory_group_active: false,
                        active_presentations: 0,
                    },
                )
                .unwrap();
            let settlement = BattleSettlement::prepare(
                host.commands.battle(),
                &saved,
                &data,
                if victory {
                    BattleOutcome::Victory
                } else {
                    BattleOutcome::Defeat
                },
                true,
            )
            .unwrap();
            let mut report = settlement.report().clone();
            if victory {
                report.money_gained = 120;
                report.items.push((6101, 1));
                report.gains.push(Gain::Level { role: 0, level: 2 });
            }
            host.begin_ending(
                &assets,
                &terminal,
                victory.then_some(&report),
                EndingMusicState::default(),
            )
            .unwrap();
            assert!(host.ending_ui.is_some());

            let mut context = imgui::Context::create();
            context.set_ini_filename(None);
            context.io_mut().display_size = [800.0, 600.0];
            context.fonts().build_rgba32_texture();

            let mut saw_banner_draw = false;
            let mut saw_rewards_draw = false;
            let mut saw_gain_draw = false;
            let mut saw_reward_notice_draw = false;
            let mut saw_fade_draw = false;
            for frame in 0..160 {
                let press = frame > 5 && frame % 12 == 0;
                let step = host
                    .advance_with_ending_input(
                        0.2,
                        EndingUiInput {
                            pressed: press,
                            ..Default::default()
                        },
                        false,
                    )
                    .unwrap();
                let now = host.time;
                if victory {
                    let _ = host.advance_ending_rows_to(now).unwrap();
                    host.advance_ending_gauges(0.2).unwrap();
                }
                let ui = context.frame();
                host.draw_ui(ui, &models);
                let draw = context.render();

                if let Some(ending) = &step.ending {
                    match &ending.group {
                        super::super::ending_presentation::EndingGroupStep::Victory(g) => {
                            for event in &g.events {
                                match event {
                                    super::super::ending_group::VictoryEvent::Ui(ui_step) => {
                                        if ui_step.banner == Some((Ending::Victory, true)) {
                                            assert!(draw.total_vtx_count > 0);
                                            saw_banner_draw = true;
                                        }
                                        if ui_step.show_rewards {
                                            assert!(draw.total_vtx_count > 0);
                                            saw_rewards_draw = true;
                                        }
                                        if ui_step.fade.is_some_and(|rgba| rgba[3] > 0) {
                                            assert!(draw.total_vtx_count > 0);
                                            saw_fade_draw = true;
                                        }
                                    }
                                    super::super::ending_group::VictoryEvent::Gain { .. } => {
                                        assert!(draw.total_vtx_count > 0);
                                        saw_gain_draw = true;
                                    }
                                    super::super::ending_group::VictoryEvent::Reward { .. } => {
                                        assert!(draw.total_vtx_count > 0);
                                        saw_reward_notice_draw = true;
                                    }
                                    super::super::ending_group::VictoryEvent::Music(_) => {}
                                }
                            }
                            if !g.active {
                                break;
                            }
                        }
                        super::super::ending_presentation::EndingGroupStep::Defeat(g) => {
                            for event in &g.events {
                                if let super::super::ending_group::EndingEvent::Ui(ui_step) = event
                                {
                                    if ui_step.banner == Some((Ending::Defeat, true)) {
                                        assert!(draw.total_vtx_count > 0);
                                        saw_banner_draw = true;
                                    }
                                    if ui_step.fade.is_some_and(|rgba| rgba[3] > 0) {
                                        assert!(draw.total_vtx_count > 0);
                                        saw_fade_draw = true;
                                    }
                                }
                            }
                            if !g.active {
                                break;
                            }
                        }
                    }
                }
            }
            assert!(saw_banner_draw, "victory={victory} never rendered banner");
            assert!(saw_fade_draw, "victory={victory} never rendered fade");
            if victory {
                assert!(saw_rewards_draw, "victory never rendered EXP/rewards panel");
                assert!(saw_gain_draw, "victory never rendered gain notice");
                assert!(
                    saw_reward_notice_draw,
                    "victory never rendered reward notice"
                );
            }
            assert!(host.blocked().is_none());
            host.arena.scene.unload();
        }
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH; no GPU"]
    fn shipped_live_casting_binds_effect_world_and_gates_unsupported_kinds() {
        let assets = Rc::new(AssetManager::new(
            Rc::new(UnusedFactory),
            Rc::new(packfs::init_virtual_fs(
                std::env::var("PAL3_ASSET_PATH").unwrap(),
                None,
            )),
        ));
        let mut host = casting_host(assets.clone(), 5);
        assert!(host.effect_world().is_some());
        let anchors = host.arena.visual_anchors();
        assert!(anchors.party_lineup.iter().all(|v| v.is_finite()));
        assert!(anchors.enemy_reference.iter().all(|v| v.is_finite()));
        assert!(anchors.actor_rest[0].is_some());
        assert!(anchors.actor_rest[5].is_some());

        // Exercise EffectRuntime directly against real shipped catalog entries:
        // sentinel (-1), supported (Callback/Audio/Quad), gated unsupported kind, and unknown ID.
        let catalog = assets.combat_effect_catalog();
        let data = assets.stats_data();
        let spell = data.magic(301).unwrap();
        let mut runtime = EffectRuntime::new(catalog.clone(), 0.).unwrap();
        let mut supported_id = None;
        let mut unsupported_id = None;
        for id in 0..1024 {
            match EffectPlan::prepare(&catalog, id) {
                Ok(_) if supported_id.is_none() => supported_id = Some(id),
                Err(EffectWorldError::Playback(PlaybackError::UnsupportedKind))
                    if unsupported_id.is_none() =>
                {
                    unsupported_id = Some(id)
                }
                _ => {}
            }
            if supported_id.is_some() && unsupported_id.is_some() {
                break;
            }
        }
        let supported_id = supported_id.expect("shipped catalog has supported effects");
        let unsupported_id = unsupported_id.expect("shipped catalog has unsupported effects");

        let make_stage = |effect_id| fileformats::pal3::effect_link::EffectStage {
            effect_id,
            start_time: 0.,
            position: [0.; 3],
            position_flags: [0, 0, 1, 0],
        };
        assert_eq!(
            runtime
                .spawn_stage(anchors, make_stage(-1), 5, Some(0), spell)
                .unwrap(),
            None
        );
        let group = runtime
            .spawn_stage(anchors, make_stage(supported_id), 5, Some(0), spell)
            .unwrap()
            .expect("supported effect must spawn");
        assert!(runtime.world.group_active(group).unwrap());
        assert_eq!(
            runtime
                .spawn_stage(anchors, make_stage(unsupported_id), 5, Some(0), spell)
                .unwrap(),
            None,
            "unsupported effect kinds must stay gated without faulting"
        );
        assert!(
            runtime
                .spawn_stage(anchors, make_stage(999_999), 5, Some(0), spell)
                .is_err(),
            "unknown effect IDs must fail closed"
        );
        for tick in 1..=600 {
            runtime.world.advance_to(tick as f32 / 60.).unwrap();
        }
        assert!(!runtime.world.group_active(group).unwrap());

        // Exercise live BattlePresentationHost casting through emitted visuals.
        let role_id = host.commands.battle().actor(5).unwrap().role_id.unwrap();
        let enemy_spell = EnemyAiProfile::from_role(data.combat_role(role_id).unwrap())
            .spells
            .into_iter()
            .find(|&id| id != 0)
            .expect("enemy role has an authored spell");
        let mut saw_visuals = false;
        let mut finished = false;
        host.queue_enemy_spell_for_test(5, enemy_spell);
        for _ in 0..1200 {
            host.arena.scene.update(1. / 60.);
            let step = host.advance(1. / 60.).unwrap();
            for (slot, cast) in &step.casts {
                if *slot == 5 {
                    if !cast.visuals.is_empty() {
                        saw_visuals = true;
                    }
                    if cast.finished {
                        finished = true;
                    }
                }
            }
            if finished {
                break;
            }
        }
        assert!(saw_visuals, "live enemy cast must emit visual stages");
        assert!(finished, "live enemy cast must complete cleanly");
        assert!(host.blocked().is_none());
        host.arena.scene.unload();
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH; no GPU"]
    fn shipped_victory_cancels_active_party_guard_into_victory_pose_while_defeat_stays_gated() {
        use super::super::{
            lifecycle::{BattleOutcome, BattleSettings, BattleTerminal, TerminalSignals},
            settlement::BattleSettlement,
        };
        let assets = Rc::new(AssetManager::new(
            Rc::new(UnusedFactory),
            Rc::new(packfs::init_virtual_fs(
                std::env::var("PAL3_ASSET_PATH").unwrap(),
                None,
            )),
        ));
        let data = assets.stats_data();
        for (source, victory) in [(0, true), (4, true), (0, false)] {
            let mut host = live_admission_host(assets.clone(), source, 0);
            let actors = std::array::from_fn(|slot| host.commands.battle().actor(slot).cloned());
            host.commands =
                BattleCommands::new(BattleState::new(actors, Opening::PartyReady, 1, 0));
            host.commands.set_running(true);
            for slot in 0..ACTOR_SLOTS {
                if slot != source {
                    host.commands
                        .battle_mut_for_test()
                        .timeline_mut()
                        .set_progress(slot, 0, 0, false);
                }
            }
            host.queue_defend_command(source).unwrap();
            // Advance until group19 starts z14 (in-flight guard pose).
            for _ in 0..60 {
                let step = host.advance(1. / 60.).unwrap();
                if step
                    .guards
                    .iter()
                    .any(|(slot, g)| *slot == source && g.started)
                {
                    break;
                }
            }
            assert!(host.guards[source].is_some());
            let entity = host.arena.actor(source).unwrap();
            let controller = RoleController::get_role_controller(entity.clone()).unwrap();
            let role = controller.inner::<RoleController>();
            assert_eq!(role.active_animation_name(), "z14");

            // Kill enemies (victory) or party (defeat) while group19 is active.
            for slot in 0..ACTOR_SLOTS {
                let kill = if victory { slot >= 5 } else { slot < 5 };
                if kill && host.commands.battle().actor(slot).is_some() {
                    let hp = host
                        .commands
                        .battle()
                        .actor(slot)
                        .unwrap()
                        .vitals
                        .current
                        .hp;
                    host.commands
                        .battle_mut_for_test()
                        .mutate_hp_for_test(slot, -hp);
                }
            }
            host.commands.normalize_resources();
            let mut terminal = BattleTerminal::new(BattleSettings::default());
            terminal
                .select(
                    host.commands.battle(),
                    TerminalSignals {
                        rounds: 0,
                        blocking_hit_group: false,
                        victory_group_active: false,
                        active_presentations: 0,
                    },
                )
                .unwrap();
            let mut saved =
                crate::openpal3::states::persistent_state::PersistentState::new("PAL3".into());
            for slot in 0..5 {
                let in_team = host.commands.battle().actor(slot).is_some();
                saved.party_mut().set_in_team(slot as i32, in_team);
                if in_team {
                    saved
                        .stats_mut()
                        .apply_battle_progress(slot, data.experience_threshold(20), 20)
                        .unwrap();
                }
            }
            let settlement = BattleSettlement::prepare(
                host.commands.battle(),
                &saved,
                &data,
                if victory {
                    BattleOutcome::Victory
                } else {
                    BattleOutcome::Defeat
                },
                true,
            )
            .unwrap();
            let admitted = host.begin_ending(
                &assets,
                &terminal,
                victory.then_some(settlement.report()),
                EndingMusicState::default(),
            );
            if !victory {
                assert!(admitted.is_err(), "defeat must keep in-flight guard gated");
                assert!(host.ending.is_none());
                host.arena.scene.unload();
                continue;
            }
            admitted.unwrap();
            let step = host.advance(0.).unwrap();
            assert!(
                step.guards
                    .iter()
                    .any(|(slot, g)| *slot == source && g.finished && g.cancelled)
            );
            assert!(host.guards[source].is_none());
            assert!(host.guard_idle_playback[source].is_none());
            assert!(
                !host
                    .commands
                    .battle()
                    .actor(source)
                    .unwrap()
                    .vitals
                    .defending
            );
            assert_eq!(role.active_animation_name(), "z20");
            assert!(host.blocked().is_none());
            host.arena.scene.unload();
        }
    }

    #[test]
    #[ignore = "requires shipped PAL3 assets via PAL3_ASSET_PATH"]
    fn shipped_trial_ui_enables_native_defend_and_hides_fallback_debug_window_with_skin() {
        use std::cell::RefCell;

        use radiance_scripting::services::{
            sprite::SpriteUploader, texture_cache::ImguiTextureCache,
            texture_resolver::TextureResolver,
        };

        struct Textures;
        impl TextureResolver for Textures {
            fn resolve(&mut self, id: i64) -> Option<imgui::TextureId> {
                Some(imgui::TextureId::from(id as usize))
            }
        }

        let assets = Rc::new(AssetManager::new(
            Rc::new(UnusedFactory),
            Rc::new(packfs::init_virtual_fs(
                std::env::var("PAL3_ASSET_PATH").unwrap(),
                None,
            )),
        ));
        let cache = ImguiTextureCache::new(Rc::new(UnusedFactory));
        let skin = Rc::new(
            super::super::ui_skin::BattleUiSkin::load(
                &assets,
                &SpriteUploader::new(&cache),
                Rc::new(RefCell::new(Textures)),
            )
            .unwrap(),
        );
        let models = std::array::from_fn(|slot| if slot == 0 { "101" } else { "B06" }.to_owned());

        // 1) Without native skin, draw_trial_ui still draws the fallback window
        //    (always_auto_resize ImGui windows emit vertices on frame 2).
        let mut noskin = live_admission_host(assets.clone(), 0, 0);
        noskin.enable_trial_casting(&assets).unwrap();
        let mut ctx = imgui::Context::create();
        ctx.set_ini_filename(None);
        ctx.fonts().build_rgba32_texture();
        ctx.io_mut().display_size = [800., 600.];
        ctx.io_mut().delta_time = 1. / 60.;
        let ui = ctx.frame();
        noskin.draw_trial_ui(ui, &models);
        let _ = ctx.render();
        let ui = ctx.frame();
        noskin.draw_trial_ui(ui, &models);
        let noskin_draw = ctx.render();
        assert!(
            noskin_draw.total_vtx_count > 0,
            "no-skin trial host must still draw fallback window"
        );
        drop(ctx);
        noskin.arena.scene.unload();

        // 2) With native skin, draw_trial_ui omits the fallback debug window
        //    and enables the native Defend command-wheel button (button[8]).
        let mut host = live_admission_host(assets.clone(), 0, 0);
        host.enable_trial_casting(&assets).unwrap();
        host.set_ui_skin(skin.clone(), &models).unwrap();
        assert!(host.guard_supported(0));
        assert!(host.select_source(0));

        // Frame 0 hovers Defend with draw_ui as baseline; frames 1..=2 hold the mouse
        // down and frames 3..=4 release it (SpellMouse lags physical input by 1 frame,
        // matching native 402a90). Every native-skin draw_trial_ui frame must match
        // draw_ui's draw-list count (no extra "PAL3 spell trial" debug window).
        let mut ctx = imgui::Context::create();
        ctx.set_ini_filename(None);
        ctx.fonts().build_rgba32_texture();
        ctx.io_mut().display_size = [800., 600.];
        ctx.io_mut().delta_time = 1. / 60.;
        ctx.io_mut().config_input_trickle_event_queue = false;
        ctx.io_mut().mouse_pos = [144., 401.];
        let ui = ctx.frame();
        host.draw_ui(ui, &models);
        let baseline_lists = ctx.render().draw_lists_count();

        for frame in 1..=5 {
            ctx.io_mut().mouse_pos = [144., 401.];
            ctx.io_mut().mouse_down[0] = (1..=2).contains(&frame);
            let ui = ctx.frame();
            host.draw_trial_ui(ui, &models);
            let draw = ctx.render();
            if frame <= 3 {
                assert_eq!(
                    draw.draw_lists_count(),
                    baseline_lists,
                    "native-skin draw_trial_ui must not emit an extra fallback ImGui debug window"
                );
            }
        }

        let step = host.advance(1. / 60.).unwrap();
        assert!(matches!(step.ui_command, Some(Ok(_))));
        let mut entered_guard = false;
        for _ in 0..120 {
            host.advance(1. / 60.).unwrap();
            host.arena.scene.update(1. / 60.);
            if host.guard_idle_playback[0].is_some()
                && host.commands.battle().actor(0).unwrap().vitals.defending
            {
                entered_guard = true;
                break;
            }
        }
        assert!(
            entered_guard,
            "clicking native Defend in draw_trial_ui must execute group19 into z141 guard"
        );
        assert!(host.blocked().is_none());
        host.arena.scene.unload();
    }

    #[test]
    #[ignore = "requires shipped PAL3 assets via PAL3_ASSET_PATH"]
    fn shipped_trial_native_wheel_flee_prepares_rolls_and_displays_banner() {
        use std::cell::RefCell;

        use radiance_scripting::services::{
            sprite::SpriteUploader, texture_cache::ImguiTextureCache,
            texture_resolver::TextureResolver,
        };

        struct Textures;
        impl TextureResolver for Textures {
            fn resolve(&mut self, id: i64) -> Option<imgui::TextureId> {
                Some(imgui::TextureId::from(id as usize))
            }
        }
        let assets = Rc::new(AssetManager::new(
            Rc::new(UnusedFactory),
            Rc::new(packfs::init_virtual_fs(
                std::env::var("PAL3_ASSET_PATH").unwrap(),
                None,
            )),
        ));
        let cache = ImguiTextureCache::new(Rc::new(UnusedFactory));
        let skin = Rc::new(
            super::super::ui_skin::BattleUiSkin::load(
                &assets,
                &SpriteUploader::new(&cache),
                Rc::new(RefCell::new(Textures)),
            )
            .unwrap(),
        );
        let models = std::array::from_fn(|slot| if slot == 0 { "101" } else { "B06" }.to_owned());
        let mut host = live_admission_host(assets.clone(), 0, 0);
        host.commands
            .battle_mut_for_test()
            .actor_mut_for_test(0)
            .unwrap()
            .attributes
            .speed = 20;
        for slot in 1..ACTOR_SLOTS {
            host.commands
                .battle_mut_for_test()
                .timeline_mut()
                .set_progress(slot, 0, 0, false);
        }
        host.enable_trial_casting(&assets).unwrap();
        host.set_ui_skin(skin.clone(), &models).unwrap();
        host.set_no_flee(true);
        assert!(host.select_source(0));

        // Native wheel origin [10, 225] + Flee button[6] center [113, 215] = [123, 440].
        let mut ctx = imgui::Context::create();
        ctx.set_ini_filename(None);
        ctx.fonts().build_rgba32_texture();
        ctx.io_mut().display_size = [800., 600.];
        ctx.io_mut().delta_time = 1. / 60.;
        ctx.io_mut().config_input_trickle_event_queue = false;
        for frame in 0..=5 {
            ctx.io_mut().mouse_pos = [123., 440.];
            ctx.io_mut().mouse_down[0] = (1..=2).contains(&frame);
            let ui = ctx.frame();
            host.draw_trial_ui(ui, &models);
            ctx.render();
        }
        let step = host.advance(1. / 60.).unwrap();
        assert!(matches!(step.ui_command, Some(Ok(_))));
        assert!(!step.escaped);

        let mut saw_fail_banner = false;
        for _ in 0..450 {
            let step = host.advance(1. / 60.).unwrap();
            assert!(!step.escaped);
            host.arena.scene.update(1. / 60.);
            if host
                .ui
                .visible_banner_captions()
                .iter()
                .any(|caption| {
                    matches!(caption, Some(super::super::spell_name::BannerCaption::Text(text)) if *text == host.flee_labels.1)
                })
            {
                saw_fail_banner = true;
                break;
            }
        }
        assert!(
            saw_fail_banner,
            "failed native Flee must show lang.txt FleeFail banner on [CBUI+0x430]"
        );

        // Now allow flee with guaranteed positive chance and verify FleeSuccess + escaped.
        host.set_no_flee(false);
        {
            let hero = host
                .commands
                .battle_mut_for_test()
                .actor_mut_for_test(0)
                .unwrap();
            hero.level = 50;
            hero.attributes.luck = 50;
        }
        for slot in 1..ACTOR_SLOTS {
            host.commands
                .battle_mut_for_test()
                .timeline_mut()
                .set_progress(slot, 0, 0, false);
        }
        host.commands
            .battle_mut_for_test()
            .timeline_mut()
            .set_progress(0, super::super::timeline::READY_THRESHOLD, 0, false);
        assert!(host.select_source(0));
        for frame in 0..=5 {
            ctx.io_mut().mouse_pos = [123., 440.];
            ctx.io_mut().mouse_down[0] = (1..=2).contains(&frame);
            let ui = ctx.frame();
            host.draw_trial_ui(ui, &models);
            ctx.render();
        }
        let step = host.advance(1. / 60.).unwrap();
        assert!(matches!(step.ui_command, Some(Ok(_))));

        let mut escaped = false;
        let mut saw_success_banner = false;
        for _ in 0..450 {
            let step = host.advance(1. / 60.).unwrap();
            host.arena.scene.update(1. / 60.);
            if step.escaped {
                escaped = true;
            }
            if host
                .ui
                .visible_banner_captions()
                .iter()
                .any(|caption| {
                    matches!(caption, Some(super::super::spell_name::BannerCaption::Text(text)) if *text == host.flee_labels.0)
                })
            {
                saw_success_banner = true;
            }
            if escaped && saw_success_banner {
                break;
            }
        }
        assert!(escaped, "successful native Flee must report step.escaped");
        assert!(
            saw_success_banner,
            "successful native Flee must show lang.txt FleeSuccess banner on [CBUI+0x430]"
        );
        assert!(host.blocked().is_none());
        host.arena.scene.unload();
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH"]
    fn shipped_trial_native_wheel_ai_window_toggles_confirms_and_auto_attacks() {
        use crate::openpal3::{
            combat::{timeline::READY_THRESHOLD, ui_skin::BattleUiSkin},
            scene::mechanism_tests::UnusedFactory,
        };
        use radiance::imgui::TextureResolver;
        use radiance_scripting::services::{
            sprite::SpriteUploader, texture_cache::ImguiTextureCache,
        };
        use std::cell::RefCell;

        struct Textures;
        impl TextureResolver for Textures {
            fn resolve(&mut self, id: i64) -> Option<imgui::TextureId> {
                Some(imgui::TextureId::from(id as usize))
            }
        }

        let assets = Rc::new(AssetManager::new(
            Rc::new(UnusedFactory),
            Rc::new(packfs::init_virtual_fs(
                std::env::var("PAL3_ASSET_PATH").unwrap(),
                None,
            )),
        ));
        let cache = ImguiTextureCache::new(Rc::new(UnusedFactory));
        let skin = Rc::new(
            BattleUiSkin::load(
                &assets,
                &SpriteUploader::new(&cache),
                Rc::new(RefCell::new(Textures)),
            )
            .unwrap(),
        );
        let models = std::array::from_fn(|slot| if slot == 0 { "101" } else { "B06" }.to_owned());
        let mut host = live_admission_host(assets.clone(), 0, 0);
        for slot in 1..ACTOR_SLOTS {
            host.commands
                .battle_mut_for_test()
                .timeline_mut()
                .set_progress(slot, 0, 0, false);
        }
        host.enable_trial_casting(&assets).unwrap();
        host.set_ui_skin(skin, &models).unwrap();
        let actor0 = host.commands.battle().actor(0).unwrap();
        assert!(!actor0.ai.enabled);
        host.commands
            .battle_mut_for_test()
            .timeline_mut()
            .set_progress(0, READY_THRESHOLD, 0, false);
        assert!(host.select_source(0));

        let mut ctx = imgui::Context::create();
        ctx.set_ini_filename(None);
        ctx.fonts().build_rgba32_texture();
        ctx.io_mut().display_size = [800., 600.];
        ctx.io_mut().delta_time = 1. / 60.;
        ctx.io_mut().config_input_trickle_event_queue = false;
        let click_at =
            |ctx: &mut imgui::Context, host: &mut BattlePresentationHost, pos: [f32; 2]| {
                for frame in 0..=5 {
                    ctx.io_mut().mouse_pos = pos;
                    ctx.io_mut().mouse_down[0] = (1..=2).contains(&frame);
                    let ui = ctx.frame();
                    host.draw_ui(ui, &models);
                    ctx.render();
                }
            };

        // 1) Click native wheel button[5] ("ai"): origin [10, 225] + center [42, 144] = [52, 369].
        click_at(&mut ctx, &mut host, [52., 369.]);
        assert!(
            host.ui.selecting_ai(),
            "clicking native wheel button[5] must open CBAIWindow"
        );
        assert_eq!(
            host.ui.ai_toggles(),
            [false, false, false, false, true, false]
        );

        // 2) Click master AI toggle (`0xdb`): AI_WINDOW_PANEL [14, 316] + center [114.5, 110.5] = [128.5, 426.5].
        click_at(&mut ctx, &mut host, [128.5, 426.5]);
        assert_eq!(
            host.ui.ai_toggles(),
            [true, false, false, false, true, true],
            "enabling master AI must also force Attack toggle ON"
        );

        // 3) Click OK button (`0xdc`): AI_WINDOW_PANEL [14, 316] + center [81, 140] = [95, 456].
        click_at(&mut ctx, &mut host, [95., 456.]);
        assert!(!host.ui.selecting_ai());

        // Advance host: SetAi is applied and ready AI-controlled actor 0 automatically queues Attack.
        host.advance(1. / 60.).unwrap();
        let ai = host.commands.battle().actor(0).unwrap().ai;
        assert!(ai.enabled && ai.attack && !ai.negative);
        assert!(
            host.queued[0].is_some() || !host.actor_idle()[0],
            "ready party actor with AI enabled + attack ON must auto-queue a basic attack"
        );
        assert!(host.blocked().is_none());
        host.arena.scene.unload();
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH; exercises native command-wheel button[4] (Lineup) drag/drop and arena repositioning"]
    fn shipped_trial_native_wheel_lineup_window_swaps_formation_and_updates_arena() {
        use radiance_scripting::{
            TextureResolver,
            services::{sprite::SpriteUploader, texture_cache::ImguiTextureCache},
        };
        use std::cell::RefCell;

        struct Textures;
        impl TextureResolver for Textures {
            fn resolve(&mut self, id: i64) -> Option<imgui::TextureId> {
                Some(imgui::TextureId::from(id as usize))
            }
        }
        let assets = Rc::new(AssetManager::new(
            Rc::new(UnusedFactory),
            Rc::new(packfs::init_virtual_fs(
                std::env::var("PAL3_ASSET_PATH").unwrap(),
                None,
            )),
        ));
        let mut host = live_admission_host(assets.clone(), 0, 0);
        assert!(
            host.commands
                .battle_mut_for_test()
                .swap_party_formation(0, 1)
        );
        let cache = ImguiTextureCache::new(Rc::new(UnusedFactory));
        let skin = Rc::new(
            super::super::ui_skin::BattleUiSkin::load(
                &assets,
                &SpriteUploader::new(&cache),
                Rc::new(RefCell::new(Textures)),
            )
            .unwrap(),
        );
        let models = std::array::from_fn(|slot| {
            match slot {
                0 => "101",
                4 => "102",
                _ => "B06",
            }
            .to_owned()
        });
        host.set_ui_skin(skin, &models).unwrap();
        let names = std::array::from_fn(|slot| format!("r{slot}"));
        let mut ctx = imgui::Context::create();
        ctx.set_ini_filename(None);
        ctx.io_mut().display_size = [800., 600.];
        ctx.io_mut().config_input_trickle_event_queue = false;
        ctx.fonts().build_rgba32_texture();

        let initial_formation = host.commands.battle().actor(0).unwrap().formation;
        let initial_pos = host.arena.rest_positions[0].unwrap();
        let target_formation = if initial_formation == 6 { 1 } else { 6 };

        // Select ready actor 0 on the native wheel.
        host.advance(1. / 60.).unwrap();
        assert_eq!(host.ui.selected_source(), Some(0));

        let draw_frame = |ctx: &mut imgui::Context,
                          host: &mut BattlePresentationHost,
                          pos: [f32; 2],
                          left_down: bool,
                          right_down: bool| {
            ctx.io_mut().mouse_pos = pos;
            ctx.io_mut().mouse_down[0] = left_down;
            ctx.io_mut().mouse_down[1] = right_down;
            ctx.io_mut().delta_time = 1. / 60.;
            host.draw_ui(ctx.frame(), &names);
            ctx.render();
        };

        // 1) Click native wheel button[4] ("lineup"): origin [10, 225] + center [42, 215] = [52, 440].
        for frame in 0..=5 {
            draw_frame(
                &mut ctx,
                &mut host,
                [52., 440.],
                (1..=2).contains(&frame),
                false,
            );
        }
        assert!(
            host.ui.selecting_lineup(),
            "clicking native wheel button[4] must open CBLineupWindow"
        );

        // 2) Drag actor 0 from its initial formation slot rect to target_formation slot rect and release.
        let src_rect = super::super::ui_skin::LINEUP_SLOT_RECTS[(initial_formation - 1) as usize];
        let dst_rect = super::super::ui_skin::LINEUP_SLOT_RECTS[(target_formation - 1) as usize];
        let panel = super::super::ui_skin::LINEUP_WINDOW_PANEL;
        let src_pt = [
            panel[0] + (src_rect[0] + src_rect[2]) * 0.5,
            panel[1] + (src_rect[1] + src_rect[3]) * 0.5,
        ];
        let dst_pt = [
            panel[0] + (dst_rect[0] + dst_rect[2]) * 0.5,
            panel[1] + (dst_rect[1] + dst_rect[3]) * 0.5,
        ];
        draw_frame(&mut ctx, &mut host, src_pt, false, false);
        draw_frame(&mut ctx, &mut host, src_pt, true, false);
        draw_frame(&mut ctx, &mut host, src_pt, true, false);
        draw_frame(&mut ctx, &mut host, dst_pt, true, false);
        for _ in 0..3 {
            draw_frame(&mut ctx, &mut host, dst_pt, false, false);
        }

        // Advance host: SetLineup updates actor.formation and repositions the arena entity.
        host.advance(1. / 60.).unwrap();
        assert_eq!(
            host.commands.battle().actor(0).unwrap().formation,
            target_formation
        );
        let updated_pos = host.arena.rest_positions[0].unwrap();
        assert_ne!(
            (updated_pos.x, updated_pos.z),
            (initial_pos.x, initial_pos.z),
            "arena rest position must update after Lineup formation swap"
        );
        assert!(
            host.ui.selecting_lineup(),
            "CBLineupWindow must stay open after swap until right-click cancel"
        );

        // 3) Right-click cancels CBLineupWindow back to actor 0's command wheel.
        for frame in 0..=5 {
            draw_frame(&mut ctx, &mut host, dst_pt, false, (1..=2).contains(&frame));
        }
        assert!(!host.ui.selecting_lineup());
        assert_eq!(host.ui.selected_source(), Some(0));
        assert!(host.blocked().is_none());
        host.arena.scene.unload();
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH; exercises native command-wheel button[7] (Protect) window open/toggle/confirm"]
    fn shipped_trial_native_wheel_protect_window_requires_center_formation_and_updates_target() {
        use radiance_scripting::{
            TextureResolver,
            services::{sprite::SpriteUploader, texture_cache::ImguiTextureCache},
        };
        use std::cell::RefCell;

        struct Textures;
        impl TextureResolver for Textures {
            fn resolve(&mut self, id: i64) -> Option<imgui::TextureId> {
                Some(imgui::TextureId::from(id as usize))
            }
        }
        let assets = Rc::new(AssetManager::new(
            Rc::new(UnusedFactory),
            Rc::new(packfs::init_virtual_fs(
                std::env::var("PAL3_ASSET_PATH").unwrap(),
                None,
            )),
        ));
        let mut host = live_admission_host(assets.clone(), 0, 0);
        // Add a live heroine in slot 1 (Xuejian) with favorability and place hero in formation 1 initially.
        {
            use crate::openpal3::{
                combat::battle::PhysicalActor,
                states::stats::{Attributes, Resources},
            };
            let battle = host.commands.battle_mut_for_test();
            battle.actor_mut_for_test(0).unwrap().formation = 1;
            let mut xuejian = PhysicalActor::new(
                5,
                Attributes {
                    hp: 100,
                    ..Attributes::default()
                },
                Resources {
                    hp: 10,
                    qi: 0,
                    mp: 10,
                },
            );
            xuejian.formation = 2;
            xuejian.favor = 80;
            battle.set_actor_for_test(1, Some(xuejian));
        }
        let cache = ImguiTextureCache::new(Rc::new(UnusedFactory));
        let skin = Rc::new(
            super::super::ui_skin::BattleUiSkin::load(
                &assets,
                &SpriteUploader::new(&cache),
                Rc::new(RefCell::new(Textures)),
            )
            .unwrap(),
        );
        let models = std::array::from_fn(|slot| {
            match slot {
                0 => "101",
                1 => "104",
                4 => "102",
                _ => "B06",
            }
            .to_owned()
        });
        host.set_ui_skin(skin, &models).unwrap();
        let names = std::array::from_fn(|slot| format!("r{slot}"));
        let mut ctx = imgui::Context::create();
        ctx.set_ini_filename(None);
        ctx.io_mut().display_size = [800., 600.];
        ctx.io_mut().delta_time = 1. / 60.;
        ctx.io_mut().config_input_trickle_event_queue = false;
        ctx.fonts().build_rgba32_texture();
        host.advance(1. / 60.).unwrap();
        assert_eq!(host.ui.selected_source(), Some(0));

        let draw_frame = |ctx: &mut imgui::Context,
                          host: &mut BattlePresentationHost,
                          pos: [f32; 2],
                          left: bool,
                          right: bool| {
            let io = ctx.io_mut();
            io.add_mouse_pos_event(pos);
            io.add_mouse_button_event(imgui::MouseButton::Left, left);
            io.add_mouse_button_event(imgui::MouseButton::Right, right);
            host.draw_ui(ctx.frame(), &names);
            ctx.render();
        };
        let click_at =
            |ctx: &mut imgui::Context, host: &mut BattlePresentationHost, pos: [f32; 2]| {
                for frame in 0..=5 {
                    draw_frame(ctx, host, pos, (1..=2).contains(&frame), false);
                }
            };

        // 1) With hero in formation 1 (not center 6), clicking button[7] (Protect) must NOT open CBProtectWindow.
        // COMMAND_PANEL [10, 225] + protect rect [90, 121, 136, 167] center [113, 144] = [123, 369].
        let wheel_protect = [123., 369.];
        draw_frame(&mut ctx, &mut host, [0., 0.], false, false);
        click_at(&mut ctx, &mut host, wheel_protect);
        assert!(
            !host.ui.selecting_protect(),
            "Protect button[7] must be disabled when hero is not in center formation 6"
        );

        // 2) Move hero to center formation 6; clicking button[7] opens CBProtectWindow.
        assert!(host.commands.swap_party_formation(0, 6));
        click_at(&mut ctx, &mut host, wheel_protect);
        assert!(
            host.ui.selecting_protect(),
            "clicking native wheel button[7] in formation 6 must open CBProtectWindow"
        );

        // 3) Click heroine row 0 (slot 1 Xuejian): PROTECT_WINDOW_PANEL [10, 271] + [37, 57, 69, 89] center [53, 73] = [63, 344].
        click_at(&mut ctx, &mut host, [63., 344.]);
        assert_eq!(host.ui.protect_choice(), Some(1));

        // 4) Click OK button (`0x11a`): PROTECT_WINDOW_PANEL [10, 271] + [68, 170, 160, 196] center [114, 183] = [124, 454].
        click_at(&mut ctx, &mut host, [124., 454.]);
        assert!(!host.ui.selecting_protect());
        host.advance(1. / 60.).unwrap();
        assert_eq!(host.commands.protect_target(), Some(1));
        assert!(host.commands.battle().can_protect_role(1));
        assert!(host.blocked().is_none());
        host.arena.scene.unload();
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH"]
    fn shipped_trial_native_wheel_skill_window_opens_hovers_and_cancels() {
        use radiance_scripting::{
            TextureResolver,
            services::{sprite::SpriteUploader, texture_cache::ImguiTextureCache},
        };
        use std::cell::RefCell;

        struct Textures;
        impl TextureResolver for Textures {
            fn resolve(&mut self, id: i64) -> Option<imgui::TextureId> {
                Some(imgui::TextureId::from(id as usize))
            }
        }
        let assets = Rc::new(AssetManager::new(
            Rc::new(UnusedFactory),
            Rc::new(packfs::init_virtual_fs(
                std::env::var("PAL3_ASSET_PATH").unwrap(),
                None,
            )),
        ));
        let mut host = live_admission_host(assets.clone(), 0, 0);
        // Teach hero (slot 0) a shipped `kind == 0` skill (4101 飞龙探云手).
        let data = assets.stats_data();
        assert!(
            host.commands
                .battle_mut_for_test()
                .party_magic_mut_for_test()
                .learn(0, 4101, &data)
        );
        host.ui.enable_player_spells(data);

        let cache = ImguiTextureCache::new(Rc::new(UnusedFactory));
        let skin = Rc::new(
            super::super::ui_skin::BattleUiSkin::load(
                &assets,
                &SpriteUploader::new(&cache),
                Rc::new(RefCell::new(Textures)),
            )
            .unwrap(),
        );
        let models = std::array::from_fn(|slot| {
            match slot {
                0 => "101",
                4 => "102",
                _ => "B06",
            }
            .to_owned()
        });
        host.set_ui_skin(skin, &models).unwrap();
        let names = std::array::from_fn(|slot| format!("r{slot}"));
        let mut ctx = imgui::Context::create();
        ctx.set_ini_filename(None);
        ctx.io_mut().display_size = [800., 600.];
        ctx.io_mut().delta_time = 1. / 60.;
        ctx.io_mut().config_input_trickle_event_queue = false;
        ctx.fonts().build_rgba32_texture();
        host.advance(1. / 60.).unwrap();
        assert_eq!(host.ui.selected_source(), Some(0));

        let draw_frame = |ctx: &mut imgui::Context,
                          host: &mut BattlePresentationHost,
                          pos: [f32; 2],
                          left: bool,
                          right: bool| {
            let io = ctx.io_mut();
            io.add_mouse_pos_event(pos);
            io.add_mouse_button_event(imgui::MouseButton::Left, left);
            io.add_mouse_button_event(imgui::MouseButton::Right, right);
            host.draw_ui(ctx.frame(), &names);
            assert!(ctx.render().total_vtx_count > 0);
        };
        let click_at =
            |ctx: &mut imgui::Context, host: &mut BattlePresentationHost, pos: [f32; 2]| {
                for frame in 0..=5 {
                    draw_frame(ctx, host, pos, (1..=2).contains(&frame), false);
                }
            };

        // Wheel button[1] ("skill"): COMMAND_PANEL [10, 225] + button [57, 97, 103, 143] -> center [90, 345].
        click_at(&mut ctx, &mut host, [90., 345.]);
        assert!(host.ui.selecting_skill());
        assert_eq!(host.ui.skill_description(), "");

        // Hover row 0 in CBSkillList: SKILL_PANEL [5, 237] + SKILL_LIST [39, 110] + (50, 12) = [94, 359].
        draw_frame(&mut ctx, &mut host, [94., 359.], false, false);
        draw_frame(&mut ctx, &mut host, [94., 359.], false, false);
        assert!(
            !host.ui.skill_description().is_empty(),
            "hovering 4101 must populate its `$`-stripped description"
        );

        // Right-click cancels CBSkillList and returns to the command wheel.
        draw_frame(&mut ctx, &mut host, [94., 359.], false, true);
        draw_frame(&mut ctx, &mut host, [94., 359.], false, true);
        draw_frame(&mut ctx, &mut host, [94., 359.], false, false);
        assert!(!host.ui.selecting_skill());
        assert!(host.blocked().is_none());
        host.arena.scene.unload();
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH"]
    fn shipped_trial_native_wheel_item_window_switches_tabs_hovers_and_cancels() {
        use crate::openpal3::states::inventory::InventoryState;
        use radiance_scripting::{
            TextureResolver,
            services::{sprite::SpriteUploader, texture_cache::ImguiTextureCache},
        };
        use std::cell::RefCell;

        struct Textures;
        impl TextureResolver for Textures {
            fn resolve(&mut self, id: i64) -> Option<imgui::TextureId> {
                Some(imgui::TextureId::from(id as usize))
            }
        }
        let assets = Rc::new(AssetManager::new(
            Rc::new(UnusedFactory),
            Rc::new(packfs::init_virtual_fs(
                std::env::var("PAL3_ASSET_PATH").unwrap(),
                None,
            )),
        ));
        let mut host = live_admission_host(assets.clone(), 0, 0);
        let data = assets.stats_data();
        let mut inventory = InventoryState::default();
        // Add one shipped recovery item (category 1, HP > 0) and one shipped attack item (category 2).
        let recover_id = data
            .items()
            .find(|def| super::super::spell_selection::item_matches_tab(0, def))
            .expect("shipped PAL3 GDB must have a recovery item")
            .id;
        let attack_id = data
            .items()
            .find(|def| super::super::spell_selection::item_matches_tab(1, def))
            .expect("shipped PAL3 GDB must have an attack item")
            .id;
        inventory.add_stack(recover_id, 3);
        inventory.add_stack(attack_id, 2);
        host.ui.enable_player_spells(data);
        host.ui.set_inventory(inventory);

        let cache = ImguiTextureCache::new(Rc::new(UnusedFactory));
        let skin = Rc::new(
            super::super::ui_skin::BattleUiSkin::load(
                &assets,
                &SpriteUploader::new(&cache),
                Rc::new(RefCell::new(Textures)),
            )
            .unwrap(),
        );
        let models = std::array::from_fn(|slot| {
            match slot {
                0 => "101",
                4 => "102",
                _ => "B06",
            }
            .to_owned()
        });
        host.set_ui_skin(skin, &models).unwrap();
        let names = std::array::from_fn(|slot| format!("r{slot}"));
        let mut ctx = imgui::Context::create();
        ctx.set_ini_filename(None);
        ctx.io_mut().display_size = [800., 600.];
        ctx.io_mut().delta_time = 1. / 60.;
        ctx.io_mut().config_input_trickle_event_queue = false;
        ctx.fonts().build_rgba32_texture();
        host.advance(1. / 60.).unwrap();
        assert_eq!(host.ui.selected_source(), Some(0));

        let draw_frame = |ctx: &mut imgui::Context,
                          host: &mut BattlePresentationHost,
                          pos: [f32; 2],
                          left: bool,
                          right: bool| {
            let io = ctx.io_mut();
            io.add_mouse_pos_event(pos);
            io.add_mouse_button_event(imgui::MouseButton::Left, left);
            io.add_mouse_button_event(imgui::MouseButton::Right, right);
            host.draw_ui(ctx.frame(), &names);
            assert!(ctx.render().total_vtx_count > 0);
        };
        let click_at =
            |ctx: &mut imgui::Context, host: &mut BattlePresentationHost, pos: [f32; 2]| {
                for frame in 0..=5 {
                    draw_frame(ctx, host, pos, (1..=2).contains(&frame), false);
                }
            };

        // Wheel button[3] ("item"): COMMAND_PANEL [10, 225] + button [56, 208, 102, 254] -> center [89, 456].
        click_at(&mut ctx, &mut host, [89., 456.]);
        assert!(host.ui.selecting_item());
        assert_eq!(host.ui.item_tab(), 0);

        // Hover row 0 in CBItemList: ITEM_PANEL [6, 278] + ITEM_LIST [39, 78] + (50, 12) = [95, 368].
        draw_frame(&mut ctx, &mut host, [95., 368.], false, false);
        draw_frame(&mut ctx, &mut host, [95., 368.], false, false);
        assert!(
            !host.ui.item_description().is_empty(),
            "hovering shipped recovery item must populate its `$`-stripped description"
        );

        // Click tab 1 ("attack"): ITEM_PANEL [6, 278] + tab1 [72, 27, 104, 59] -> [94, 321].
        click_at(&mut ctx, &mut host, [94., 321.]);
        assert_eq!(host.ui.item_tab(), 1);
        assert_eq!(host.ui.item_description(), "");

        // Right-click cancels CBItemList and returns to the command wheel.
        draw_frame(&mut ctx, &mut host, [95., 368.], false, true);
        draw_frame(&mut ctx, &mut host, [95., 368.], false, true);
        draw_frame(&mut ctx, &mut host, [95., 368.], false, false);
        assert!(!host.ui.selecting_item());
        assert!(host.blocked().is_none());
        host.arena.scene.unload();
    }
}

impl PresentationHostStep {
    pub fn play_motion_audio(
        &self,
        state: &mut crate::openpal3::states::global_state::GlobalState,
    ) -> std::io::Result<()> {
        for cue in &self.cleanup_audio {
            cue.play(state)?;
        }
        for cue in &self.effect_audio {
            cue.play(state)?;
        }
        for (_, melee) in &self.melees {
            melee.play_motion_audio(state)?;
        }
        for (_, reaction) in &self.reactions {
            reaction.play_audio(state)?;
        }
        Ok(())
    }
}

struct EffectRuntime {
    catalog: std::rc::Rc<fileformats::pal3::effect::EffectCatalog>,
    plans: std::collections::HashMap<i32, Result<std::rc::Rc<EffectPlan>, EffectWorldError>>,
    ids: EffectGroupIds,
    world: EffectWorld,
}

impl EffectRuntime {
    fn new(
        catalog: std::rc::Rc<fileformats::pal3::effect::EffectCatalog>,
        now: f32,
    ) -> Result<Self> {
        Ok(Self {
            catalog,
            plans: std::collections::HashMap::new(),
            ids: EffectGroupIds::default(),
            world: EffectWorld::new(now)
                .map_err(|error| anyhow::anyhow!("Cannot initialize effect world: {error:?}"))?,
        })
    }

    fn spawn_stage(
        &mut self,
        anchors: &SpellVisualAnchors,
        stage: fileformats::pal3::effect_link::EffectStage,
        source: usize,
        target: Option<usize>,
        spell: &fileformats::pal3::gdb::MagicDefinition,
    ) -> Result<Option<u32>> {
        let Some(positioned) = anchors
            .position_stage(stage, source, target, spell)
            .map_err(|error| anyhow::anyhow!("Invalid spell visual anchor: {error:?}"))?
        else {
            return Ok(None);
        };
        let plan = self.plans.entry(positioned.effect_id).or_insert_with(|| {
            EffectPlan::prepare(&self.catalog, positioned.effect_id).map(std::rc::Rc::new)
        });
        let plan = match plan {
            Ok(plan) => plan.clone(),
            // Unsupported effect kinds (particles, meshes, etc.) stay gated
            // rather than fabricating output or blocking casting.
            Err(EffectWorldError::Playback(PlaybackError::UnsupportedKind)) => return Ok(None),
            Err(error) => bail!("Invalid spell effect {}: {error:?}", positioned.effect_id),
        };
        let group = self
            .world
            .start(&mut self.ids, plan, positioned.position)
            .map_err(|error| {
                anyhow::anyhow!(
                    "Cannot start spell effect {}: {error:?}",
                    positioned.effect_id
                )
            })?;
        Ok(Some(group))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LiveGroup {
    Melee { slot: usize, id: ActionId },
    Guard { slot: usize, id: ActionId },
    Cast { slot: usize, id: ActionId },
    Feedback { slot: usize, kind: FeedbackKind },
}

fn project_world_to_ndc(camera: &radiance::scene::Camera, point: [f32; 3]) -> [f32; 2] {
    let anchor = radiance::math::Vec3::new(point[0], point[1], point[2]);
    let world = camera.transform().matrix();
    let delta = radiance::math::Vec3::sub(&anchor, &camera.transform().position());
    let local: [f32; 3] = std::array::from_fn(|axis| {
        (f64::from(delta.x) * f64::from(world[0][axis])
            + f64::from(delta.y) * f64::from(world[1][axis])
            + f64::from(delta.z) * f64::from(world[2][axis])) as f32
    });
    if local.iter().any(|v| !v.is_finite()) || local[2].abs() < f32::EPSILON {
        return [f32::NAN, f32::NAN];
    }
    let projection = camera.projection_matrix();
    std::array::from_fn(|axis| {
        (-f64::from(local[axis]) / f64::from(local[2]) * f64::from(projection[axis][axis])) as f32
    })
}

fn publish_feedback_group(
    groups: &mut GroupScheduler<LiveGroup>,
    feedbacks: &mut [Option<ResourceFeedback>; 256],
    root: &mut dyn GroupRoot,
    slot: usize,
    notice: ResourceNotice,
    now: f32,
) -> bool {
    let kind = match notice.kind {
        FeedbackKind::Number { .. } => 6,
        FeedbackKind::Money { .. } => 8,
    };
    let mut packet = [0u32; 11];
    packet[0] = 0x103;
    packet[2] = slot as u32;
    packet[3] = slot as u32;
    packet[10] = 1;
    let Some(group_id) = groups.allocate(kind, Some(packet), true, root) else {
        return false;
    };
    if groups
        .register(
            group_id,
            GroupCallback::Function(LiveGroup::Feedback {
                slot,
                kind: notice.kind,
            }),
            0.,
            notice.duration,
            root,
        )
        .is_none()
    {
        groups.retire(group_id);
        return false;
    }
    assert!(groups.start(group_id, now));
    feedbacks[group_id.slot] = Some(ResourceFeedback::new(notice.kind, now, notice.duration));
    true
}

/// Actual arena/animation driver for supported ordinary presentations.
/// It neither owns the adventure scene stack nor publishes a battle outcome.
/// Casting without cosmetic VFX is available only through explicit trial admission.
pub struct BattlePresentationHost {
    arena: BattleArena,
    commands: BattleCommands,
    groups: GroupScheduler<LiveGroup>,
    command_groups: std::collections::HashMap<ActionId, GroupId>,
    feedbacks: Box<[Option<ResourceFeedback>; 256]>,
    feedback_offsets: [f32; ACTOR_SLOTS],
    feedback_draws: Vec<FloatingFeedback>,
    feedback_viewport: [u32; 2],
    money_suffix: String,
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
    effects: Option<EffectRuntime>,
    actor_tasks: [ActorTaskQueue<Phase>; ACTOR_SLOTS],
    reaction_playback: [Option<(u64, u64)>; ACTOR_SLOTS],
    idle_reactions: [Option<HitReaction>; ACTOR_SLOTS],
    guard_idle_playback: [Option<(u64, u64)>; ACTOR_SLOTS],
    preparation_idle_playback: [Option<(u64, u64)>; ACTOR_SLOTS],
    ending: Option<BattleEndingHost>,
    ending_ui: Option<super::trial_result::EndingUiOverlays>,
    blocked: Option<String>,
    ui: BattleUi,
    flee_supported: bool,
    no_flee: bool,
    flee_labels: (String, String),
    flee_banner: Option<(usize, String, f32, super::spell_name::SpellName)>,
    turns_allowed: bool,
    round_limit_reached: bool,
    defeat_opacity_restored: bool,
    victory_opacity: Option<[Option<ActorOpacityRestore>; 5]>,
    pending_cleanup_audio: Vec<AudioCue>,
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
            groups: GroupScheduler::default(),
            command_groups: std::collections::HashMap::new(),
            feedbacks: Box::new(std::array::from_fn(|_| None)),
            feedback_offsets: [0.; ACTOR_SLOTS],
            feedback_draws: Vec::new(),
            feedback_viewport: [800, 600],
            money_suffix: "文".to_string(),
            entry,
            entry_finished: false,
            time,
            queued: [None; ACTOR_SLOTS],
            melees: std::array::from_fn(|_| None),
            guards: std::array::from_fn(|_| None),
            casts: std::array::from_fn(|_| None),
            trial_casting: None,
            effects: None,
            actor_tasks: std::array::from_fn(|_| ActorTaskQueue::default()),
            reaction_playback: [None; ACTOR_SLOTS],
            idle_reactions: std::array::from_fn(|_| None),
            guard_idle_playback: [None; ACTOR_SLOTS],
            preparation_idle_playback: [None; ACTOR_SLOTS],
            ending: None,
            ending_ui: None,
            blocked: None,
            ui: BattleUi::default(),
            flee_supported: false,
            no_flee: false,
            flee_labels: ("逃跑成功".to_string(), "逃跑失败".to_string()),
            flee_banner: None,
            turns_allowed: true,
            round_limit_reached: false,
            defeat_opacity_restored: false,
            victory_opacity: None,
            pending_cleanup_audio: Vec::new(),
        })
    }

    pub fn arena(&self) -> &BattleArena {
        &self.arena
    }

    /// Native `0x4f8f14..0x4f8f98`: installs the 3D MV3 entity for a summoned enemy
    /// (`7378` / `7395`) into `slot` (`5..=10`) and clears stale per-slot presentation state.
    pub fn install_summoned_enemy(
        &mut self,
        slot: usize,
        entity: crosscom::ComRc<radiance::comdef::IEntity>,
    ) -> Result<()> {
        self.arena.replace_enemy_actor(slot, entity)?;
        self.queued[slot] = None;
        self.melees[slot] = None;
        self.guards[slot] = None;
        self.casts[slot] = None;
        self.reaction_playback[slot] = None;
        self.idle_reactions[slot] = None;
        self.guard_idle_playback[slot] = None;
        self.actor_tasks[slot] = ActorTaskQueue::default();
        Ok(())
    }

    /// Native `0x4f2e1f -> 0x5136d0 + 0x4f8fa0 -> 0x4f8bb0(slot, role_id)`:
    /// transforms boss `738` in `slot` into `739`, cancels its queued/active
    /// commands, and replaces its 3D entity and per-slot presentation state.
    pub fn apply_boss_transform(
        &mut self,
        slot: usize,
        role_id: u32,
        data: &crate::openpal3::loaders::stats::StatsData,
        entity: crosscom::ComRc<radiance::comdef::IEntity>,
    ) -> Result<()> {
        self.commands.cancel_actor_commands(slot);
        self.commands
            .battle_mut()
            .apply_boss_transform(slot, role_id, data)
            .ok_or_else(|| anyhow::anyhow!("Cannot transform boss slot {slot} into {role_id}"))?;
        self.install_summoned_enemy(slot, entity)
    }

    pub fn set_flee_supported(&mut self, supported: bool) {
        self.flee_supported = supported;
    }

    pub fn set_no_flee(&mut self, no_flee: bool) {
        self.no_flee = no_flee;
    }

    pub(crate) fn load_flee_labels(
        &mut self,
        assets: &crate::openpal3::asset_manager::AssetManager,
    ) {
        use common::store_ext::StoreExt2;
        if let Ok(text) = assets
            .vfs()
            .read_to_end_from_gbk("/basedata/basedata/datascript/lang.txt")
        {
            if let (Ok(success), Ok(fail)) = (
                super::ending_rewards::notice_label(&text, "FleeSuccess"),
                super::ending_rewards::notice_label(&text, "FleeFail"),
            ) {
                self.flee_labels = (success, fail);
            }
        }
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
                    1 => super::magic::SpellTargets::Single(source),
                    2 => super::magic::SpellTargets::Group(std::array::from_fn(|slot| {
                        slot >= 5 && actors[slot].is_some()
                    })),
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
        if self.commands.battle().party_magic().is_some() {
            self.ui.enable_player_spells(data.clone());
        }
        self.flee_supported = true;
        self.load_flee_labels(assets);
        self.effects = Some(EffectRuntime::new(
            assets.combat_effect_catalog(),
            self.time,
        )?);
        self.trial_casting = Some((data, links));
        Ok(())
    }

    pub(crate) fn set_inventory(
        &mut self,
        inventory: crate::openpal3::states::inventory::InventoryState,
    ) {
        self.ui.set_inventory(inventory);
    }

    pub fn effect_world(&self) -> Option<&EffectWorld> {
        self.effects.as_ref().map(|runtime| &runtime.world)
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
        let selected = self.ui.select_source(&self.commands, source);
        self.sync_selection_hold();
        selected && self.ui.selected_source() == Some(source)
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

    pub fn select_spell_target(&mut self, spell: u32, target: usize) -> bool {
        self.trial_casting.is_some()
            && self.ui.open_spells(&self.commands)
            && self.ui.begin_spell(&self.commands, spell)
            && self.ui.choose_target(&self.commands, target)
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
        self.sync_selection_hold();
    }

    fn sync_selection_hold(&mut self) {
        if !self
            .commands
            .set_selection_source(self.ui.native_selected_source())
        {
            self.ui.cancel();
            self.commands.set_selection_source(None);
        }
    }

    pub(crate) fn set_ui_skin(
        &mut self,
        skin: std::rc::Rc<super::ui_skin::BattleUiSkin>,
        models: &[String; ACTOR_SLOTS],
    ) -> Result<()> {
        self.ui.set_skin(skin, &self.commands, models)?;
        self.sync_selection_hold();
        Ok(())
    }

    pub fn draw_ui(&mut self, ui: &imgui::Ui, names: &[String; ACTOR_SLOTS]) {
        self.draw_controls(ui, names, true);
    }

    pub fn play_ui_audio(
        &mut self,
        state: &mut crate::openpal3::states::global_state::GlobalState,
    ) -> std::io::Result<()> {
        for cue in self.ui.take_audio() {
            cue.play(state)?;
        }
        Ok(())
    }

    pub(crate) fn draw_trial_ui(&mut self, ui: &imgui::Ui, names: &[String; ACTOR_SLOTS]) {
        if self.trial_casting.is_some() && self.ui.skin().is_none() {
            ui.window("PAL3 spell trial")
                .always_auto_resize(true)
                .build(|| {
                    ui.text("Experimental spell presentation");
                    ui.text("Spell audio is active; GPU VFX and tint are not rendered.");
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
        self.draw_controls(ui, names, true);
    }

    fn draw_controls(&mut self, ui: &imgui::Ui, names: &[String; ACTOR_SLOTS], allow_defend: bool) {
        if !self.entry_finished || self.blocked.is_some() || !self.arena.scene.is_active() {
            self.cancel_selection();
            return;
        }
        if self.ending.is_some() {
            self.cancel_selection();
            self.ui.clear_speech_bubble();
            self.ui.draw_feedbacks(ui, &self.feedback_draws);
            if let (Some(ending), Some(overlays)) = (&self.ending, &self.ending_ui) {
                let result = overlays.draw(ui, ending.victory_presentation());
                let _ = self.guard_result(result);
            }
            return;
        }
        if !self.turns_allowed || self.round_limit_reached {
            self.cancel_selection();
            return;
        }
        let guard_supported = allow_defend
            && self
                .ui
                .selected_source()
                .is_some_and(|source| self.guard_supported(source));
        self.ui.set_flee_supported(self.flee_supported);
        let scene_hits = self.ui.selecting_scene_target().then(|| {
            self.arena
                .target_hits(ui.io().display_size, ui.io().mouse_pos)
        });
        let source_cancelled = self.ui.draw_with_actor_idle(
            ui,
            &self.commands,
            names,
            self.selector_actor_idle(),
            guard_supported,
            scene_hits,
        );
        let [display_w, display_h] = ui.io().display_size;
        if display_w.is_finite() && display_h.is_finite() && display_w >= 1. && display_h >= 1. {
            self.feedback_viewport = [display_w as u32, display_h as u32];
        }
        self.ui.draw_spell_names(
            ui,
            self.trial_casting.as_ref().map(|(data, _)| data.as_ref()),
        );
        self.ui.draw_speech_bubble(ui);
        self.ui.draw_feedbacks(ui, &self.feedback_draws);
        self.sync_selection_hold();
        if source_cancelled {
            self.commands.set_paused(self.round_limit_reached);
        }
        for (slot, selected) in self
            .ui
            .selected_scene_labels(&self.commands)
            .into_iter()
            .enumerate()
        {
            if !selected {
                continue;
            }
            let role = self
                .commands
                .battle()
                .actor(slot)
                .and_then(|actor| actor.role_id);
            if let Some(anchor) = self.arena.label_anchor(slot, role) {
                self.ui.draw_scene_label(
                    ui,
                    &self.commands,
                    &self.arena.scene.camera(),
                    slot,
                    anchor,
                );
            }
        }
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
            if self.actor_playback(slot).is_err() {
                return false;
            }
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

    fn selector_actor_idle(&self) -> [bool; ACTOR_SLOTS] {
        let mut idle = self.actor_idle();
        // Retain an existing selector through owned damage tasks, not new-source acquisition.
        if let Some(source) = self.ui.selected_source() {
            if self.has_valid_unowned_reaction(source) {
                idle[source] = true;
            }
        }
        idle
    }

    fn has_valid_unowned_reaction(&self, source: usize) -> bool {
        self.reaction_playback[source].is_some()
            && self.actor_tasks[source].owner().is_none()
            && self.actor_tasks[source]
                .tasks()
                .iter()
                .all(|task| matches!(task.payload, Phase::Reaction(_)))
            && self.validate_reaction_playback(source).is_ok()
    }

    pub fn entry_finished(&self) -> bool {
        self.entry_finished
    }

    pub fn time(&self) -> f32 {
        self.time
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
            signals.active_presentations += self
                .victory_opacity
                .iter()
                .flatten()
                .flatten()
                .filter(|restore| restore.active())
                .count() as i32;
            signals
        })
    }

    /// The native terminal selector supplies the phase, not a caller-chosen
    /// victory. Verified post-attack party returns, enemy reactions, and active
    /// party guard presentations (cancelled by victory 0x4f8af0 -> 0x4fcd50)
    /// may overlap victory; other physical/casting ownership and defeat-side
    /// in-flight group19 ownership must drain first.
    pub fn begin_ending(
        &mut self,
        assets: &crate::openpal3::asset_manager::AssetManager,
        terminal: &BattleTerminal,
        report: Option<&SettlementReport>,
        music: EndingMusicState,
    ) -> Result<()> {
        let pending_returns = self.pending_returns();
        let active_party_guards: [Option<ActionId>; 5] =
            std::array::from_fn(|slot| self.guards[slot].as_ref().map(GuardPresentation::id));
        let pending_guards: [bool; 5] = active_party_guards.map(|id| id.is_some());
        let pending_handoffs: [bool; 5] =
            std::array::from_fn(|slot| pending_returns[slot] || pending_guards[slot]);
        let unsupported_pending =
            self.has_pending_presentations()
                && (terminal.phase() != TerminalPhase::Victory
                    || self.queued.iter().any(Option::is_some)
                    || self.guards[5..].iter().any(Option::is_some)
                    || self.casts.iter().any(Option::is_some)
                    || self.melees.iter().enumerate().any(|(slot, melee)| {
                        melee.is_some() && (slot >= 5 || !pending_returns[slot])
                    })
                    || (0..5).any(|slot| {
                        !self.actor_tasks[slot].is_idle() || self.idle_reactions[slot].is_some()
                    }));
        let unowned_defends = if terminal.phase() == TerminalPhase::Victory {
            self.commands
                .has_unowned_defend_presentations(&active_party_guards)
        } else {
            self.commands.has_pending_defend_presentations()
        };
        if !self.entry_finished
            || self.blocked.is_some()
            || unowned_defends
            || unsupported_pending
            || self.ending.is_some()
            || !self.arena.scene.is_active()
            || terminal.outcome().is_some()
        {
            bail!("Physical arena is not ready for ending ownership");
        }
        for slot in 0..ACTOR_SLOTS {
            self.validate_guard_idle(slot)?;
            self.validate_preparation_idle(slot)?;
            if let Some(guard) = &self.guards[slot] {
                guard.validate_for_ending(&self.commands)?;
            }
        }
        let ending = match (terminal.phase(), report) {
            (TerminalPhase::Victory, Some(report)) => BattleEndingHost::new_victory_with_handoffs(
                assets,
                &self.arena,
                self.commands.battle(),
                report,
                self.time,
                music,
                pending_handoffs,
                std::array::from_fn(|slot| {
                    !pending_guards[slot]
                        && self.guard_idle_playback[slot].is_some()
                        && self
                            .commands
                            .battle()
                            .actor(slot)
                            .is_some_and(|a| a.vitals.defending)
                }),
            )?,
            (TerminalPhase::Defeat, None) => {
                BattleEndingHost::new_defeat(assets, &self.arena, self.time, music)?
            }
            _ => bail!("Unsupported or unstaged terminal ending"),
        };
        if terminal.phase() == TerminalPhase::Victory {
            self.prepare_victory_cleanup()?;
            for guard in self.guards[..5].iter_mut().flatten() {
                guard.cancel();
            }
        } else {
            self.restore_defeat_opacity()?;
        }
        self.ending = Some(ending);
        self.ending_ui = self.ui.skin().map(|skin| skin.result_overlays());
        self.preparation_idle_playback = [None; ACTOR_SLOTS];
        if terminal.phase() == TerminalPhase::Victory {
            self.guard_idle_playback = [None; ACTOR_SLOTS];
        }
        self.cancel_selection();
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

    fn pending_ending_handoffs(&self) -> [bool; 5] {
        let returns = self.pending_returns();
        std::array::from_fn(|slot| returns[slot] || self.guards[slot].is_some())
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

    fn queue_flee_command(&mut self, source: usize) -> Result<ActionId, CommandError> {
        if source >= 5
            || !self.flee_supported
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
        let id = self.commands.queue_flee(source)?;
        self.queued[source] = Some(id);
        Ok(id)
    }

    fn queue_player_item_command(
        &mut self,
        source: usize,
        item: u32,
        targets: super::magic::SpellTargets,
    ) -> Result<ActionId, CommandError> {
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
        let (Some(inventory), Some(data)) = (self.ui.inventory_ref(), self.ui.spell_data_ref())
        else {
            return Err(CommandError::UnsupportedPresentation);
        };
        let id = self
            .commands
            .queue_player_item(source, item, targets, inventory, data)?;
        self.queued[source] = Some(id);
        Ok(id)
    }

    fn queue_player_skill_command(
        &mut self,
        source: usize,
        skill: u32,
        targets: super::magic::SpellTargets,
    ) -> Result<ActionId, CommandError> {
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
        let Some(data) = self.ui.spell_data_ref() else {
            return Err(CommandError::UnsupportedPresentation);
        };
        let inventory = self.ui.inventory_ref();
        let id = self
            .commands
            .queue_player_skill(source, skill, targets, inventory, data)?;
        self.queued[source] = Some(id);
        Ok(id)
    }

    fn queue_magic_sword_command(&mut self, source: usize) -> Result<ActionId, CommandError> {
        if source != 0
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
        let Some(data) = self.ui.spell_data_ref() else {
            return Err(CommandError::UnsupportedPresentation);
        };
        let id = self.commands.queue_magic_sword(source, data)?;
        self.queued[source] = Some(id);
        Ok(id)
    }

    fn queue_player_spell_command(
        &mut self,
        source: usize,
        spell: u32,
        targets: super::magic::SpellTargets,
    ) -> Result<ActionId, CommandError> {
        if source >= 5
            || !self.entry_finished
            || self.blocked.is_some()
            || self.ending.is_some()
            || !self.turns_allowed
            || self.round_limit_reached
            || !self.arena.scene.is_active()
            || (!self.actor_idle()[source] && !self.has_valid_unowned_reaction(source))
            || self.queued[source].is_some()
            || self.melees[source].is_some()
            || self.guards[source].is_some()
            || self.casts[source].is_some()
        {
            return Err(CommandError::NotReady);
        }
        let (data, links) = self
            .trial_casting
            .as_ref()
            .ok_or(CommandError::UnsupportedPresentation)?;
        BattleUi::validate_spell_packet(&self.commands, source, spell, targets, data)?;
        let link = links
            .get(spell)
            .ok_or(CommandError::UnsupportedPresentation)?;
        if !(SpellTiming {
            first_visual: link.stages[0].start_time,
            second_visual: link.stages[1].start_time,
            effect: link.effect_time,
        })
        .valid()
        {
            return Err(CommandError::UnsupportedPresentation);
        }
        let controller = self
            .arena
            .actor(source)
            .and_then(RoleController::get_role_controller)
            .ok_or(CommandError::UnsupportedPresentation)?;
        let clips = self.commands.battle().action_clips();
        if !controller
            .inner::<RoleController>()
            .prepare_anim(clips.magic_wait)
        {
            return Err(CommandError::UnsupportedPresentation);
        }
        CastingAnimation::new(controller, clips.magic)
            .map_err(|_| CommandError::UnsupportedPresentation)?;
        let id = self
            .commands
            .queue_player_spell_packet(source, spell, targets, data)?;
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

    /// Called once before the owner ticks the arena scene with the same clock.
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
        let update_party = self.entry_finished && self.ending.is_none();
        let result = self.advance_frame(now, delta_sec, input, manage_music, terminal);
        let mut report = self.guard_result(result)?;
        if self.entry_finished && self.ending.is_none() {
            let delta = if update_party { delta_sec as f32 } else { 0. };
            let result = self.ui.advance_party(&self.commands, delta, now);
            self.guard_result(result)?;
        }
        report.cleanup_audio = std::mem::take(&mut self.pending_cleanup_audio);
        report.boss_transforms = self.commands.battle_mut().take_pending_boss_transforms();
        Ok(report)
    }

    fn guard_result<T>(&mut self, result: Result<T>) -> Result<T> {
        if let Err(error) = &result {
            self.blocked = Some(error.to_string());
            self.commands.set_active(false);
            self.commands.set_running(false);
            self.cancel_selection();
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
        let ui_owners = self.ui.required_actor_owners(&self.commands);
        for slot in 0..ACTOR_SLOTS {
            self.validate_guard_idle(slot)?;
            self.validate_preparation_idle(slot)?;
            if ui_owners[slot]
                && (self.ui.selected_source() == Some(slot)
                    || self.commands.battle().actor(slot).is_some_and(|actor| {
                        actor.vitals.enabled && !actor.vitals.removed && actor.vitals.current.hp > 0
                    }))
            {
                self.actor_playback(slot)
                    .context("Invalidated UI actor owner")?;
                self.validate_reaction_playback(slot)
                    .context("Invalidated UI reaction owner")?;
            }
            if let Some(id) = self.queued[slot] {
                self.actor_playback(slot)
                    .context("Invalidated queued actor owner")?;
                self.validate_reaction_playback(slot)?;
                if let Some(reaction) = &self.idle_reactions[slot] {
                    reaction.validate(self.commands.battle())?;
                }
                let targets = self.commands.command_targets(id).map_err(|error| {
                    anyhow::anyhow!("Invalid queued command targets: {error:?}")
                })?;
                for (target, selected) in targets.into_iter().enumerate() {
                    if selected
                        && self.commands.battle().actor(target).is_some_and(|actor| {
                            actor.vitals.enabled
                                && !actor.vitals.removed
                                && actor.vitals.current.hp > 0
                        })
                    {
                        self.actor_playback(target)
                            .context("Invalidated queued target owner")?;
                    }
                }
            }
        }
        self.time = now;
        let mut report = PresentationHostStep::default();
        if self.ending.is_some() {
            let events = self.commands.advance_to(now).map_err(|error| {
                anyhow::anyhow!("Cannot advance ending battle clock: {error:?}")
            })?;
            if events
                .iter()
                .any(|event| !matches!(event, CommandEvent::DefendEnded { .. }))
            {
                bail!("Unexpected physical command after ending admission");
            }
            // Mode change expires the scalar command, not the held model clip.
            // Victory takes that clip directly; defeat runs the normal idle fallback.
            for slot in 0..ACTOR_SLOTS {
                self.restore_expired_guard_idle(slot)?;
            }
            report.entry_finished = true;
            self.advance_presentations(delta_sec, &mut report)?;
            if self.blocked.is_some() {
                return Ok(report);
            }
            let pending_handoffs = self.pending_ending_handoffs();
            let ending_step = self
                .ending
                .as_mut()
                .unwrap()
                .advance_to_with_pending_returns(
                    now,
                    self.commands.battle(),
                    input,
                    manage_music,
                    pending_handoffs,
                )?;
            if let Some(overlays) = &mut self.ending_ui {
                match &ending_step.group {
                    super::ending_presentation::EndingGroupStep::Victory(group_step) => {
                        if let Some(group) = self
                            .ending
                            .as_ref()
                            .and_then(BattleEndingHost::victory_presentation)
                        {
                            overlays.apply_victory(group, &group_step.events)?;
                        }
                    }
                    super::ending_presentation::EndingGroupStep::Defeat(group_step) => {
                        overlays.apply_defeat(&group_step.events);
                    }
                }
            }
            report.ending = Some(ending_step);
            return Ok(report);
        }
        if !self.entry_finished {
            self.cancel_selection();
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
        let mut items = self
            .commands
            .advance_before_player_manager_items(now)
            .map_err(|error| anyhow::anyhow!("Cannot advance early battle commands: {error:?}"))?;
        self.ui.begin_command_frame();
        if !self.turns_allowed || self.round_limit_reached {
            self.cancel_selection();
        } else {
            self.ui
                .select_ready_source(&self.commands, self.actor_idle());
        }
        if self.ui.native_selected_source().is_some() {
            self.ui
                .cancel_unavailable_source(&self.commands, self.selector_actor_idle());
            self.sync_selection_hold();
        }
        if let Some(command) = self.ui.take_pending() {
            match command {
                BattleUiCommand::SetAi { source, strategy } => {
                    self.commands.set_actor_ai(source, strategy);
                }
                BattleUiCommand::SetLineup { role, formation } => {
                    if self.commands.swap_party_formation(role, formation) {
                        self.arena.sync_party_formations(self.commands.battle());
                    }
                }
                BattleUiCommand::SetProtect { target, .. } => {
                    self.commands.set_protect_target(target);
                }
                _ => {
                    let result = match command {
                        BattleUiCommand::Attack { source, target } => {
                            BattleUi::validate_attack_selection(&self.commands, source, target)
                                .and_then(|_| self.queue_attack_command(source, target))
                        }
                        BattleUiCommand::Defend { source } => self.queue_defend_command(source),
                        BattleUiCommand::Flee { source } => self.queue_flee_command(source),
                        BattleUiCommand::Spell {
                            source,
                            spell,
                            targets,
                        } => self.queue_player_spell_command(source, spell, targets),
                        BattleUiCommand::Item {
                            source,
                            item,
                            targets,
                        } => self.queue_player_item_command(source, item, targets),
                        BattleUiCommand::Skill {
                            source,
                            skill,
                            targets,
                        } => self.queue_player_skill_command(source, skill, targets),
                        BattleUiCommand::MagicSword { source } => {
                            self.queue_magic_sword_command(source)
                        }
                        BattleUiCommand::SetAi { .. }
                        | BattleUiCommand::SetLineup { .. }
                        | BattleUiCommand::SetProtect { .. } => {
                            unreachable!()
                        }
                    };
                    if result.is_err() && self.turns_allowed && !self.round_limit_reached {
                        self.ui.restore_rejected_command(
                            &self.commands,
                            command,
                            self.actor_idle(),
                        );
                    }
                    report.ui_command = Some(result);
                }
            }
        }
        if self.turns_allowed && !self.round_limit_reached && !self.ui.is_open() {
            let idle = self.actor_idle();
            // Native `0x513925`/`0x513938`/`0x513a7c`/`0x513a8b` -> `0x513ab8`:
            // Hold (state 14) and Sleep (state 17) skip ready turns and reset ATB.
            let skip_ready: Vec<usize> = self
                .commands
                .ready_actors()
                .filter(|&slot| {
                    idle[slot]
                        && self
                            .commands
                            .battle()
                            .actor(slot)
                            .is_some_and(|actor| actor.skips_turn())
                })
                .collect();
            for slot in skip_ready {
                self.commands.skip_incapacitated_turn(slot);
            }
            let ai_ready: Vec<usize> = self
                .commands
                .ready_actors()
                .filter(|&slot| {
                    slot < 5
                        && idle[slot]
                        && self.commands.battle().actor(slot).is_some_and(|actor| {
                            !actor.skips_turn()
                                && !actor.unsupported_turn_effects
                                && (actor.ai.enabled || actor.chaos || actor.double_damage)
                        })
                })
                .collect();
            for source in ai_ready {
                let choice = super::ai::choose_player_ai_action(
                    self.commands.battle(),
                    source,
                    self.ui.inventory_ref(),
                    self.ui.spell_data_ref().map(|v| &**v),
                );
                match choice {
                    Some(super::ai::PlayerAiAction::Attack { target }) => {
                        let _ = self.queue_attack_command(source, target);
                    }
                    Some(super::ai::PlayerAiAction::Spell { spell_id, targets }) => {
                        let _ = self.queue_player_spell_command(source, spell_id, targets);
                    }
                    Some(super::ai::PlayerAiAction::Skill { skill_id, targets }) => {
                        let _ = self.queue_player_skill_command(source, skill_id, targets);
                    }
                    Some(super::ai::PlayerAiAction::Item { item_id, targets }) => {
                        let _ = self.queue_player_item_command(source, item_id, targets);
                    }
                    Some(super::ai::PlayerAiAction::Defend) => {
                        let _ = self.queue_defend_command(source);
                    }
                    None => {}
                }
            }
        }
        self.sync_selection_hold();
        self.commands
            .set_paused(self.ui.is_open() || self.round_limit_reached);
        items.extend(
            self.commands
                .expire_defends_for_mode(self.turns_allowed)
                .into_iter()
                .map(RootScanItem::Event),
        );
        items.extend(
            self.commands
                .advance_after_player_manager_items(now)
                .map_err(|error| anyhow::anyhow!("Cannot advance battle clock: {error:?}"))?,
        );
        let mut expired_guards = vec![];
        for item in items {
            let event = match item {
                RootScanItem::Completed(id) => {
                    self.retire_command_group(id);
                    continue;
                }
                RootScanItem::Event(event) => event,
            };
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
                    let group_id = self.allocate_live_group(
                        11,
                        source,
                        false,
                        5,
                        id,
                        LiveGroup::Melee { slot: source, id },
                    )?;
                    let tasks = std::mem::take(&mut self.actor_tasks[source]);
                    let melee = match self.arena.start_melee_with_tasks_and_owner(
                        &mut self.commands,
                        id,
                        u64::from(group_id.generation),
                        tasks,
                    ) {
                        Ok(melee) => melee,
                        Err(error) => {
                            self.retire_command_group(id);
                            return Err(error);
                        }
                    };
                    self.melees[source] = Some(melee);
                    self.idle_reactions[source] = None;
                    self.reaction_playback[source] = None;
                    self.guard_idle_playback[source] = None;
                    self.preparation_idle_playback[source] = None;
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
                    let group_id = self.allocate_live_group(
                        19,
                        source,
                        true,
                        3,
                        id,
                        LiveGroup::Guard { slot: source, id },
                    )?;
                    let tasks = std::mem::take(&mut self.actor_tasks[source]);
                    let guard = match GuardPresentation::new_with_owner(
                        &self.commands,
                        id,
                        u64::from(group_id.generation),
                        self.arena.actor(source).context("Missing guard entity")?,
                        tasks,
                    ) {
                        Ok(guard) => guard,
                        Err(error) => {
                            self.retire_command_group(id);
                            return Err(error);
                        }
                    };
                    self.guards[source] = Some(guard);
                    self.idle_reactions[source] = None;
                    self.reaction_playback[source] = None;
                    self.guard_idle_playback[source] = None;
                    self.preparation_idle_playback[source] = None;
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
                    let group_id = self.allocate_live_group(
                        14,
                        source,
                        false,
                        7,
                        id,
                        LiveGroup::Cast { slot: source, id },
                    )?;
                    let (data, links) = self.trial_casting.as_ref().unwrap();
                    let cast = match CastingPresentation::new_with_owner(
                        &mut self.commands,
                        id,
                        u64::from(group_id.generation),
                        self.arena.actor(source).context("Missing casting entity")?,
                        std::mem::take(&mut self.actor_tasks[source]),
                        now,
                        links,
                        data,
                    ) {
                        Ok(cast) => cast,
                        Err(error) => {
                            self.retire_command_group(id);
                            return Err(error);
                        }
                    };
                    self.casts[source] = Some(cast);
                    self.queued[source] = None;
                    self.idle_reactions[source] = None;
                    self.reaction_playback[source] = None;
                    self.guard_idle_playback[source] = None;
                    self.preparation_idle_playback[source] = None;
                }
                CommandEvent::SpellCancelled { id, .. } if self.queued.contains(&Some(id)) => {
                    let source = self
                        .queued
                        .iter()
                        .position(|queued| *queued == Some(id))
                        .unwrap();
                    self.queued[source] = None;
                }
                CommandEvent::FleePreparing { id, source } if self.queued[source] == Some(id) => {}
                CommandEvent::FleeReady { id, source } if self.queued[source] == Some(id) => {
                    self.queued[source] = None;
                    let escaped = self
                        .commands
                        .resolve_flee(id, false, self.no_flee)
                        .map_err(|error| anyhow::anyhow!("Flee resolution failed: {error:?}"))?;
                    // Native 0x500ef9 -> 0x5024d0: 3.0s (0x40400000) banner on [CBUI+0x430].
                    if let Some((prev_source, prev_text, prev_start, mut prev_banner)) =
                        self.flee_banner.take()
                    {
                        let step = prev_banner.advance(now, prev_start, 3.0, true, false);
                        self.ui.apply_banner_text(prev_source, &prev_text, step);
                    }
                    let caption = if escaped {
                        self.flee_labels.0.clone()
                    } else {
                        self.flee_labels.1.clone()
                    };
                    let mut banner = super::spell_name::SpellName::default();
                    let step = banner.advance(now, now, 3.0, false, false);
                    self.ui.apply_banner_text(source, &caption, step);
                    if !step.finished {
                        self.flee_banner = Some((source, caption, now, banner));
                    }
                    if escaped {
                        report.escaped = true;
                        self.commands.set_running(false);
                    }
                }
                CommandEvent::FleeCancelled { id, source } if self.queued[source] == Some(id) => {
                    self.queued[source] = None;
                }
                CommandEvent::ItemReady { id, source } if self.queued[source] == Some(id) => {
                    self.queued[source] = None;
                    let data = self
                        .ui
                        .spell_data_ref()
                        .cloned()
                        .ok_or_else(|| anyhow::anyhow!("Item resolution missing StatsData"))?;
                    let inventory = self
                        .ui
                        .inventory_mut()
                        .ok_or_else(|| anyhow::anyhow!("Item resolution missing inventory"))?;
                    let visible = std::array::from_fn(|slot| self.arena.actor(slot).is_some());
                    let groups = &mut self.groups;
                    let feedbacks = &mut self.feedbacks;
                    let item_report = self
                        .commands
                        .resolve_player_item_command_with_notices(
                            id,
                            inventory,
                            &data,
                            visible,
                            |root, target, notice| {
                                publish_feedback_group(groups, feedbacks, root, target, notice, now)
                            },
                        )
                        .map_err(|error| anyhow::anyhow!("Item resolution failed: {error:?}"))?;
                    if !super::battle::is_spirit_bead(item_report.item_id) {
                        report.consumed_items.push(item_report.item_id);
                    }
                    if item_report.formations_shuffled {
                        self.arena.sync_party_formations(self.commands.battle());
                    }
                    if item_report.flee_requested {
                        if let Some((prev_source, prev_text, prev_start, mut prev_banner)) =
                            self.flee_banner.take()
                        {
                            let step = prev_banner.advance(now, prev_start, 3.0, true, false);
                            self.ui.apply_banner_text(prev_source, &prev_text, step);
                        }
                        let escaped = !self.no_flee;
                        let caption = if escaped {
                            report.escaped = true;
                            self.flee_labels.0.clone()
                        } else {
                            self.flee_labels.1.clone()
                        };
                        let mut banner = super::spell_name::SpellName::default();
                        let step = banner.advance(now, now, 3.0, false, false);
                        self.ui.apply_banner_text(source, &caption, step);
                        if !step.finished {
                            self.flee_banner = Some((source, caption, now, banner));
                        }
                    } else if let Some(def) = data.item(item_report.item_id) {
                        if let Some((prev_source, prev_text, prev_start, mut prev_banner)) =
                            self.flee_banner.take()
                        {
                            let step = prev_banner.advance(now, prev_start, 3.0, true, false);
                            self.ui.apply_banner_text(prev_source, &prev_text, step);
                        }
                        let caption = def.name.clone();
                        let mut banner = super::spell_name::SpellName::default();
                        let step = banner.advance(now, now, 3.0, false, false);
                        self.ui.apply_banner_text(source, &caption, step);
                        if !step.finished {
                            self.flee_banner = Some((source, caption, now, banner));
                        }
                    }
                    self.apply_death_presentations()?;
                }
                CommandEvent::ItemCancelled { id, source } if self.queued[source] == Some(id) => {
                    self.queued[source] = None;
                }
                CommandEvent::SkillReady { id, source } if self.queued[source] == Some(id) => {
                    self.queued[source] = None;
                    let data = self
                        .ui
                        .spell_data_ref()
                        .cloned()
                        .ok_or_else(|| anyhow::anyhow!("Skill resolution missing StatsData"))?;
                    let visible = std::array::from_fn(|slot| self.arena.actor(slot).is_some());
                    let inventory = self.ui.inventory_ref().cloned();
                    let groups = &mut self.groups;
                    let feedbacks = &mut self.feedbacks;
                    let skill_report = self
                        .commands
                        .resolve_player_skill_command_with_notices(
                            id,
                            inventory.as_ref(),
                            &data,
                            visible,
                            |root, target, notice| {
                                publish_feedback_group(groups, feedbacks, root, target, notice, now)
                            },
                        )
                        .map_err(|error| anyhow::anyhow!("Skill resolution failed: {error:?}"))?;
                    if let Some(item_id) = skill_report.consumed_item_id {
                        if let Some(inv) = self.ui.inventory_mut() {
                            inv.remove_one(item_id);
                        }
                        report.consumed_items.push(item_id);
                    }
                    for &(item_id, count) in &skill_report.stolen_items {
                        if let Some(inv) = self.ui.inventory_mut() {
                            inv.add_stack(item_id, count);
                        }
                        report.stolen_items.push((item_id, count));
                    }
                    if let Some(def) = data.magic(skill_report.skill_id) {
                        if let Some((prev_source, prev_text, prev_start, mut prev_banner)) =
                            self.flee_banner.take()
                        {
                            let step = prev_banner.advance(now, prev_start, 3.0, true, false);
                            self.ui.apply_banner_text(prev_source, &prev_text, step);
                        }
                        let caption = def.name.clone();
                        let mut banner = super::spell_name::SpellName::default();
                        let step = banner.advance(now, now, 3.0, false, false);
                        self.ui.apply_banner_text(source, &caption, step);
                        if !step.finished {
                            self.flee_banner = Some((source, caption, now, banner));
                        }
                    }
                    self.apply_death_presentations()?;
                }
                CommandEvent::SkillCancelled { id, source } if self.queued[source] == Some(id) => {
                    self.queued[source] = None;
                }
                CommandEvent::MagicSwordReady { id, source } if self.queued[source] == Some(id) => {
                    self.queued[source] = None;
                    let data = self.ui.spell_data_ref().cloned().ok_or_else(|| {
                        anyhow::anyhow!("Magic Sword resolution missing StatsData")
                    })?;
                    let visible = std::array::from_fn(|slot| self.arena.actor(slot).is_some());
                    let groups = &mut self.groups;
                    let feedbacks = &mut self.feedbacks;
                    let skill_report = self
                        .commands
                        .resolve_magic_sword_command_with_notices(
                            id,
                            &data,
                            visible,
                            |root, target, notice| {
                                publish_feedback_group(groups, feedbacks, root, target, notice, now)
                            },
                        )
                        .map_err(|error| {
                            anyhow::anyhow!("Magic Sword resolution failed: {error:?}")
                        })?;
                    if let Some(def) = data.magic(skill_report.skill_id) {
                        if let Some((prev_source, prev_text, prev_start, mut prev_banner)) =
                            self.flee_banner.take()
                        {
                            let step = prev_banner.advance(now, prev_start, 3.0, true, false);
                            self.ui.apply_banner_text(prev_source, &prev_text, step);
                        }
                        let caption = def.name.clone();
                        let mut banner = super::spell_name::SpellName::default();
                        let step = banner.advance(now, now, 3.0, false, false);
                        self.ui.apply_banner_text(source, &caption, step);
                        if !step.finished {
                            self.flee_banner = Some((source, caption, now, banner));
                        }
                    }
                    self.apply_death_presentations()?;
                }
                CommandEvent::MagicSwordCancelled { id, source }
                    if self.queued[source] == Some(id) =>
                {
                    self.queued[source] = None;
                }
                CommandEvent::CombinedReady {
                    id,
                    source,
                    combined_id,
                } if self.queued[source] == Some(id) => {
                    self.queued[source] = None;
                    let data = self.ui.spell_data_ref().cloned().ok_or_else(|| {
                        anyhow::anyhow!("Combined action resolution missing StatsData")
                    })?;
                    let visible = std::array::from_fn(|slot| self.arena.actor(slot).is_some());
                    let groups = &mut self.groups;
                    let feedbacks = &mut self.feedbacks;
                    self.commands
                        .resolve_combined_action_command_with_notices(
                            id,
                            &data,
                            visible,
                            |root, target, notice| {
                                publish_feedback_group(groups, feedbacks, root, target, notice, now)
                            },
                        )
                        .map_err(|error| {
                            anyhow::anyhow!("Combined action resolution failed: {error:?}")
                        })?;
                    if let Some(rule) = data
                        .combined_actions()
                        .iter()
                        .find(|rule| rule.id == combined_id && !rule.name.is_empty())
                    {
                        if let Some((prev_source, prev_text, prev_start, mut prev_banner)) =
                            self.flee_banner.take()
                        {
                            let step = prev_banner.advance(now, prev_start, 3.0, true, false);
                            self.ui.apply_banner_text(prev_source, &prev_text, step);
                        }
                        let caption = rule.name.clone();
                        let mut banner = super::spell_name::SpellName::default();
                        let step = banner.advance(now, now, 3.0, false, false);
                        self.ui.apply_banner_text(source, &caption, step);
                        if !step.finished {
                            self.flee_banner = Some((source, caption, now, banner));
                        }
                    }
                    self.apply_death_presentations()?;
                }
                _ => bail!("Unexpected command in physical presentation host"),
            }
        }
        if let Some((source, text, start, mut banner)) = self.flee_banner.take() {
            let step = banner.advance(now, start, 3.0, false, false);
            self.ui.apply_banner_text(source, &text, step);
            if !step.finished {
                self.flee_banner = Some((source, text, start, banner));
            }
        }
        for source in expired_guards {
            self.restore_expired_guard_idle(source)?;
        }
        if let Some(terminal) = terminal {
            // Native context/terminal update precedes group14 timed packets.
            self.accept_rendered_turns(&mut report)?;
            if let Some(phase) = terminal.select(
                self.commands.battle(),
                TerminalSignals {
                    rounds: self.commands.rounds(),
                    blocking_hit_group: self.trial_terminal_blocked(),
                    victory_group_active: false,
                    active_presentations: 0,
                },
            ) {
                if phase == TerminalPhase::Defeat {
                    self.restore_defeat_opacity()?;
                } else if phase == TerminalPhase::Victory {
                    self.prepare_victory_cleanup()?;
                }
                report.entry_finished = true;
                return Ok(report);
            }
            self.advance_presentations(delta_sec, &mut report)?;
            if report.escaped {
                terminal.select_flee();
            }
        } else {
            self.advance_presentations(delta_sec, &mut report)?;
            self.accept_rendered_turns(&mut report)?;
        }
        report.entry_finished = true;
        Ok(report)
    }

    pub(super) fn flee_banner_active(&self) -> bool {
        self.flee_banner.is_some()
    }

    fn prepare_victory_cleanup(&mut self) -> Result<()> {
        if self.victory_opacity.is_some() {
            return Ok(());
        }
        let mut restores = std::array::from_fn(|_| None);
        for (slot, restore) in restores.iter_mut().enumerate() {
            if self
                .commands
                .battle()
                .actor(slot)
                .is_some_and(|actor| actor.vitals.enabled)
            {
                *restore = Some(ActorOpacityRestore::new(
                    self.arena
                        .actor(slot)
                        .context("Missing victory opacity actor")?,
                    self.time,
                )?);
            }
        }
        self.pending_cleanup_audio = victory_cleanup_cues(self.commands.battle());
        // Native 0x4f8af0 clears condition23 even when already absent or disabled.
        self.commands.clear_victory_invulnerability();
        for slot in 0..5 {
            if let Some(entity) = self.arena.actor(slot) {
                apply_heading(&mut entity.transform().borrow_mut(), rest_yaw(slot));
            }
        }
        self.victory_opacity = Some(restores);
        Ok(())
    }

    fn restore_defeat_opacity(&mut self) -> Result<()> {
        if self.defeat_opacity_restored {
            return Ok(());
        }
        // Native 0x4f7a83 tests presence only, after selecting defeat phase7.
        for slot in 0..ACTOR_SLOTS {
            if let Some(actor) = self.commands.battle().actor(slot) {
                restore_status_opacity(
                    &self.arena.actor(slot).context("Missing defeat actor")?,
                    actor.vitals.invulnerable,
                )?;
            }
        }
        self.defeat_opacity_restored = true;
        Ok(())
    }

    fn accept_rendered_turns(&mut self, report: &mut PresentationHostStep) -> Result<()> {
        if self.blocked.is_none() {
            let visible = std::array::from_fn(|slot| self.arena.actor(slot).is_some());
            let gates = TurnGates {
                actor_idle: self.actor_idle(),
                ui_open: self.ui.is_open(),
                external_mode_allows_turns: self.turns_allowed,
            };
            let now = self.time;
            let groups = &mut self.groups;
            let feedbacks = &mut self.feedbacks;
            let turns = self
                .commands
                .accept_turns_with_notices(gates, visible, |root, target, notice| {
                    publish_feedback_group(groups, feedbacks, root, target, notice, now)
                })
                .map_err(|error| anyhow::anyhow!("Cannot accept rendered actor turn: {error:?}"))?;
            self.round_limit_reached |= turns.round_limit_reached;
            self.apply_death_presentations()?;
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
        // Native 4fc0a0 scans groups before 5054f0 publishes a new camera flag.
        let names_suppressed = self
            .ending
            .as_ref()
            .and_then(|ending| ending.suppresses_spell_names())
            .unwrap_or_else(|| self.entry.suppresses_spell_names());
        self.apply_death_presentations()?;
        for slot in 0..ACTOR_SLOTS {
            if self.melees[slot]
                .as_ref()
                .is_none_or(|melee| melee.death_released())
                && self.guards[slot].is_none()
                && self.casts[slot].is_none()
            {
                self.advance_unowned(slot, report)?;
            }
        }
        // Native 4fca80 scans groups in ascending group-slot order (0..256),
        // not actor-slot order. Clearing the text queue precedes 4fca80, and
        // scanning live slots preserves same-scan later-slot execution vs
        // deferred earlier-hole callbacks.
        self.feedback_draws.clear();
        let visible = std::array::from_fn(|slot| self.arena.actor(slot).is_some());
        for group_slot in 0..256 {
            if self.groups.retire_if_finished_at(group_slot).is_some() {
                self.feedbacks[group_slot] = None;
                continue;
            }
            let Some((group_id, live)) = self.groups.running_at(group_slot) else {
                continue;
            };
            match live {
                LiveGroup::Cast { slot, .. } => {
                    if self.casts[slot].is_none() {
                        continue;
                    }
                    // Earlier physical markers in this scan may have killed this
                    // caster. Publish that state before admitting a timed packet.
                    for (slot, disabled) in
                        self.commands.normalize_resources().into_iter().enumerate()
                    {
                        report.disabled[slot] |= disabled;
                    }
                    let at_rest = self.at_rest()?;
                    let current = self.casts[slot].as_mut().unwrap();
                    let target = current.target();
                    let (data, _) = self
                        .trial_casting
                        .as_ref()
                        .context("Missing casting data")?;
                    let now = self.time;
                    let groups = &mut self.groups;
                    let feedbacks = &mut self.feedbacks;
                    let mut step = current.advance_with_notices(
                        &mut self.commands,
                        now,
                        at_rest,
                        data,
                        names_suppressed,
                        visible,
                        |root, target, notice| {
                            publish_feedback_group(groups, feedbacks, root, target, notice, now)
                        },
                    )?;
                    if !step.visuals.is_empty()
                        && let Some(effects) = &mut self.effects
                    {
                        let spell = data.magic(step.spell_id).context("Unknown spell visual")?;
                        for &stage in &step.visuals {
                            effects.spawn_stage(
                                self.arena.visual_anchors(),
                                stage,
                                slot,
                                target,
                                spell,
                            )?;
                        }
                    }
                    self.ui.advance_spell_name(slot, step.spell_id, step.name);
                    if let Some(reaction) = step.reaction.take() {
                        report.reactions.push((slot, reaction));
                    }
                    if step.finished {
                        self.actor_tasks[slot] = current.take_tasks();
                        self.casts[slot] = None;
                        self.groups.complete_group(group_id, 0);
                    }
                    self.apply_death_presentations()?;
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
                    for (slot, disabled) in
                        self.commands.normalize_resources().into_iter().enumerate()
                    {
                        report.disabled[slot] |= disabled;
                    }
                    for target in recipients {
                        self.receive_damage(target)?;
                    }
                    report.casts.push((slot, step));
                }
                LiveGroup::Guard { slot, id } => {
                    let Some(current) = &mut self.guards[slot] else {
                        continue;
                    };
                    let mut step = current.advance(&mut self.commands)?;
                    if let Some(reaction) = step.reaction.take() {
                        report.reactions.push((slot, reaction));
                    }
                    if step.finished {
                        self.actor_tasks[slot] = current.take_tasks();
                        self.guards[slot] = None;
                        self.groups.complete_group(group_id, 0);
                        self.command_groups.remove(&id);
                        if !step.cancelled {
                            self.guard_idle_playback[slot] = Some(self.actor_playback(slot)?);
                        }
                    }
                    report.guards.push((slot, step));
                }
                LiveGroup::Melee { slot, id } => {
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
                    let now = self.time;
                    let groups = &mut self.groups;
                    let feedbacks = &mut self.feedbacks;
                    let steal_data = self.ui.spell_data_ref().cloned();
                    let steal_inventory = self.ui.inventory_mut().zip(steal_data.as_deref());
                    let step = current.advance_with_notices(
                        &mut self.commands,
                        delta_sec,
                        true,
                        || false,
                        visible,
                        |root, target, notice| {
                            publish_feedback_group(groups, feedbacks, root, target, notice, now)
                        },
                        steal_inventory,
                    )?;
                    for hit in &step.hits {
                        if let Some(item_id) = hit.stolen_player_item {
                            report.stolen_player_items.push(item_id);
                        }
                    }
                    if step.cancelled {
                        self.blocked = Some(
                            step.failure
                                .clone()
                                .unwrap_or_else(|| "Invalidated melee presentation".into()),
                        );
                        self.commands.set_active(false);
                        self.commands.set_running(false);
                    }
                    if step.released_reaction.is_some()
                        || (step.finished && !current.death_released())
                    {
                        self.actor_tasks[slot] = current.take_tasks();
                    }
                    if step.cancelled {
                        self.melees[slot] = None;
                        self.retire_command_group(id);
                    } else if step.finished {
                        self.melees[slot] = None;
                        self.groups.complete_group(group_id, 0);
                    }
                    if step.cancelled {
                        self.cancel_selection();
                    }
                    self.apply_death_presentations()?;
                    report.melees.push((slot, step));
                    if self.blocked.is_some() {
                        break;
                    }
                }
                LiveGroup::Feedback { slot, kind } => {
                    let Some(feedback) = self.feedbacks[group_slot].as_mut() else {
                        continue;
                    };
                    let anchor = match kind {
                        FeedbackKind::Number { .. } => self
                            .arena
                            .actor(slot)
                            .map(|entity| entity.transform().borrow().position())
                            .or(self.arena.rest_positions[slot]),
                        FeedbackKind::Money { .. } => {
                            self.arena.rest_positions[slot].or_else(|| {
                                self.arena
                                    .actor(slot)
                                    .map(|entity| entity.transform().borrow().position())
                            })
                        }
                    };
                    if let Some(pos) = anchor {
                        let camera = self.arena.scene.camera();
                        if let Some(draw) = feedback.advance(
                            self.time,
                            [pos.x, pos.y, pos.z],
                            &mut self.feedback_offsets[slot],
                            self.commands.rng_mut(),
                            |world| project_world_to_ndc(&camera, world),
                            self.feedback_viewport,
                        ) {
                            self.feedback_draws.push(FloatingFeedback {
                                slot,
                                text: kind.text(&self.money_suffix),
                                position: draw.position,
                                color: draw.color,
                            });
                        }
                    }
                    if feedback.finished() {
                        self.groups.finish_first_callback(group_id, 0);
                    }
                }
            }
        }
        // Native 503cf0 decays stacking offsets after the group scan.
        decay_offsets(&mut self.feedback_offsets, delta_sec);
        if let Some(effects) = &mut self.effects {
            let cues = effects
                .world
                .advance_to(self.time)
                .map_err(|error| anyhow::anyhow!("Effect world failed: {error:?}"))?;
            report.effect_audio.extend(cues);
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
                        sound: reaction.sound,
                        footstep_volume: reaction.footstep_volume,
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
                if let Some(recipient) = self.melees[slot]
                    .as_mut()
                    .filter(|melee| !melee.death_released())
                {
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
        for restore in self.victory_opacity.iter_mut().flatten().flatten() {
            restore.advance_to(self.time, false)?;
        }
        Ok(())
    }

    fn receive_damage(&mut self, slot: usize) -> Result<()> {
        self.apply_death_presentations()?;
        if let Some(recipient) = self.melees[slot]
            .as_mut()
            .filter(|melee| !melee.death_released())
        {
            recipient.receive_damage(&self.commands)
        } else if let Some(recipient) = &mut self.guards[slot] {
            recipient.receive_damage(&self.commands)
        } else if let Some(recipient) = &mut self.casts[slot] {
            recipient.receive_damage(&self.commands)
        } else {
            self.queue_reaction(slot)
        }
    }

    fn allocate_live_group(
        &mut self,
        kind: i32,
        source: usize,
        auto_release: bool,
        callbacks: usize,
        action_id: ActionId,
        payload: LiveGroup,
    ) -> Result<GroupId> {
        let mut packet = [0u32; 11];
        packet[2] = source as u32;
        let group_id = self
            .groups
            .allocate(kind, Some(packet), auto_release, &mut self.commands)
            .context("Presentation group pool exhausted")?;
        for index in 0..callbacks {
            let callback = if index + 1 == callbacks {
                GroupCallback::ActorReturn(payload)
            } else {
                GroupCallback::Function(payload)
            };
            self.groups
                .register(group_id, callback, -1., 0., &mut self.commands)
                .context("Cannot register live presentation callback")?;
        }
        assert!(self.groups.start(group_id, self.time));
        self.command_groups.insert(action_id, group_id);
        Ok(group_id)
    }

    fn retire_command_group(&mut self, id: ActionId) {
        if let Some(group_id) = self.command_groups.remove(&id) {
            self.groups.retire(group_id);
        }
    }

    fn apply_death_presentations(&mut self) -> Result<()> {
        for (slot, died) in self.commands.take_deaths().into_iter().enumerate() {
            if died {
                self.ui.notify_death(slot);
                if let Some(guard) = &mut self.guards[slot] {
                    let guard_id = guard.id();
                    guard.cancel_for_death(&mut self.commands)?;
                    self.actor_tasks[slot] = guard.take_tasks();
                    self.guards[slot] = None;
                    self.retire_command_group(guard_id);
                }
                restore_death_opacity(&self.arena.actor(slot).context("Missing death actor")?)?;
            }
        }
        Ok(())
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

    fn restore_expired_guard_idle(&mut self, source: usize) -> Result<()> {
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
                && !role.try_play_anim(idle, crate::openpal3::scene::RoleAnimationRepeatMode::Loop)
            {
                bail!("Cannot restore expired guard idle");
            }
            self.guard_idle_playback[source] = None;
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

    fn validate_preparation_idle(&self, slot: usize) -> Result<()> {
        if self.preparation_idle_playback[slot]
            .is_some_and(|playback| self.actor_playback(slot).ok() != Some(playback))
        {
            bail!("Invalidated preparation idle playback");
        }
        Ok(())
    }

    fn advance_preparation_idle(
        &mut self,
        slot: usize,
        report: &mut PresentationHostStep,
    ) -> Result<bool> {
        let preparing = slot < 5
            && self.queued[slot].is_some_and(|id| self.commands.is_spell_preparing(id))
            && self.commands.battle().actor(slot).is_some_and(|actor| {
                actor.vitals.enabled && !actor.vitals.removed && actor.vitals.current.hp > 0
            });
        if !preparing && self.preparation_idle_playback[slot].is_none() {
            return Ok(false);
        }
        self.validate_preparation_idle(slot)?;
        self.validate_guard_idle(slot)?;
        if let Some(reaction) = &self.idle_reactions[slot] {
            reaction.validate(self.commands.battle())?;
        }
        let controller = RoleController::get_role_controller(
            self.arena
                .actor(slot)
                .context("Missing preparation actor")?,
        )
        .context("Missing preparation controller")?;
        let role = controller.inner::<RoleController>();
        let clips = self.commands.battle().action_clips();
        let clip = if preparing {
            clips.magic_wait
        } else {
            super::reaction_presentation::idle_clip_with(
                clips,
                slot,
                self.commands.battle().actor(slot).unwrap(),
            )
        };
        if role.active_animation_name() != clip
            && !role.try_play_anim(clip, crate::openpal3::scene::RoleAnimationRepeatMode::Loop)
        {
            bail!("Cannot select preparation default {clip}");
        }
        self.preparation_idle_playback[slot] = if preparing {
            Some(self.actor_playback(slot)?)
        } else {
            None
        };
        self.guard_idle_playback[slot] = if !preparing && clip == clips.defence {
            Some(self.actor_playback(slot)?)
        } else {
            None
        };
        if self.idle_reactions[slot].take().is_some() {
            report.reactions.push((
                slot,
                ReactionStep {
                    finished: true,
                    ..Default::default()
                },
            ));
        }
        Ok(true)
    }

    fn queue_reaction(&mut self, slot: usize) -> Result<()> {
        self.validate_reaction_playback(slot)?;
        self.validate_guard_idle(slot)?;
        self.validate_preparation_idle(slot)?;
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
        self.preparation_idle_playback[slot] = None;
        Ok(())
    }

    fn advance_unowned(&mut self, slot: usize, report: &mut PresentationHostStep) -> Result<()> {
        if self.actor_tasks[slot].is_idle() {
            if self.advance_preparation_idle(slot, report)? {
                return Ok(());
            }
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
        // A callback that finishes this scan does not select a default until
        // the next scan; already-finished allocated tasks do permit it.
        if event.dispatched.is_none() {
            self.advance_preparation_idle(slot, report)?;
        }
        self.reaction_playback[slot] = if self.actor_tasks[slot].is_idle() {
            None
        } else {
            Some(self.actor_playback(slot)?)
        };
        Ok(())
    }
}
