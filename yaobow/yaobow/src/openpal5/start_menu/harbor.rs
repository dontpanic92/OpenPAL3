use anyhow::{Context, Result};
use crosscom::ComRc;
use radiance::comdef::{IArmatureComponent, IArmatureComponentExt, IEntity, IEntityExt, ISceneExt};
use radiance::components::collision::bake_entity_collider;
use radiance::components::mesh::skinned_mesh::AnimKeyFrame;
use radiance::math::{Transform, Vec3};
use radiance::utils::ray_casting::{AARayDirection, RayCaster};
use shared::loaders::anm::load_anm;
use shared::openpal5::{asset_loader::AssetLoader, scene::Pal5Scene};

mod encore;
mod patrol;
mod script;
mod ship_effects;

const SHIP_HANDLE: u32 = 527;

#[derive(Debug)]
struct Placement {
    npc: i32,
    handle: u32,
    xz: [f32; 2],
    height: Option<f32>,
    face: Option<[f32; 2]>,
    animation: Option<i32>,
    scale: f32,
    attachment: Option<(u8, u32)>,
    head_turn: Option<[f32; 2]>,
}

const DOCK_MODEL: &str = "/Model/BuildingP5W/jianzhu/jz_mingzhou_matou.dff";
// Start above the actors' deck and stairs, but below the roofs. The map
// heightfield at these positions is the seabed, not the walking surface.
const DOCK_RAY_START: f32 = 200.;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ShipPhase {
    Docked,
    Sailing,
}

impl ShipPhase {
    fn animation(self) -> i32 {
        match self {
            Self::Docked => 0,
            Self::Sailing => 1,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum HarborTimerEvent {
    Wave,
    Ship(ShipPhase),
}

struct HarborTimer {
    event: HarborTimerEvent,
    elapsed: f32,
}

impl HarborTimer {
    fn new(event: HarborTimerEvent) -> Self {
        Self { event, elapsed: 0. }
    }

    fn advance(&mut self, dt: f32, delays: [f32; 3]) -> bool {
        self.elapsed += dt;
        let delay = match self.event {
            HarborTimerEvent::Wave => delays[0],
            HarborTimerEvent::Ship(ShipPhase::Docked) => delays[1],
            HarborTimerEvent::Ship(ShipPhase::Sailing) => delays[2],
        };
        self.elapsed >= delay
    }

    fn rearm(&mut self) -> HarborTimerEvent {
        self.elapsed = 0.;
        self.event = match self.event {
            HarborTimerEvent::Ship(ShipPhase::Docked) => HarborTimerEvent::Ship(ShipPhase::Sailing),
            HarborTimerEvent::Ship(ShipPhase::Sailing) => HarborTimerEvent::Ship(ShipPhase::Docked),
            HarborTimerEvent::Wave => HarborTimerEvent::Wave,
        };
        self.event
    }
}

pub(super) struct HarborTimers {
    timers: [HarborTimer; 2],
    delays: [f32; 3],
}

impl HarborTimers {
    fn new(delays: [f32; 3]) -> Self {
        Self {
            timers: [
                HarborTimer::new(HarborTimerEvent::Wave),
                HarborTimer::new(HarborTimerEvent::Ship(ShipPhase::Docked)),
            ],
            delays,
        }
    }

    pub(super) fn update(&mut self, dt: f32) -> Option<HarborTimerEvent> {
        // The native scan ends at the first expiry; its callback re-arms at the tail.
        let index = self
            .timers
            .iter_mut()
            .position(|timer| timer.advance(dt.max(0.), self.delays))?;
        let event = self.timers[index].rearm();
        if index == 0 {
            self.timers.swap(0, 1);
        }
        Some(event)
    }
}

struct HarborShip {
    armature: ComRc<IArmatureComponent>,
    docked: Vec<Vec<AnimKeyFrame>>,
    sailing: Vec<Vec<AnimKeyFrame>>,
    phase: ShipPhase,
    effects: Option<ship_effects::ShipEffects>,
}

impl HarborShip {
    fn load(loader: &AssetLoader, entity: &ComRc<IEntity>, npc: i32) -> Result<Self> {
        let (model_id, _) = loader.npc_model(npc).context("missing ship model")?;
        let clip = |phase: ShipPhase| {
            load_animation(loader, model_id, phase.animation())?.with_context(|| {
                format!(
                    "ship model {model_id} has no animation {}",
                    phase.animation()
                )
            })
        };
        Ok(Self {
            armature: actor_armature(entity).context("ship model has no armature")?,
            docked: clip(ShipPhase::Docked)?,
            sailing: clip(ShipPhase::Sailing)?,
            phase: ShipPhase::Docked,
            effects: None,
        })
    }

    fn update(&mut self, dt: f32, switch_to: Option<ShipPhase>) {
        if let Some(phase) = switch_to {
            self.phase = phase;
            let clip = match phase {
                ShipPhase::Docked => &self.docked,
                ShipPhase::Sailing => &self.sailing,
            };
            play_animation(&self.armature, clip.clone(), phase == ShipPhase::Docked);
            if let Some(effects) = &mut self.effects {
                effects.restart(phase);
            }
            log::debug!(
                "PAL5Q title harbor: ship 527 {phase:?}, switched to animation {}",
                phase.animation()
            );
        } else if let Some(effects) = &mut self.effects {
            effects.update(self.phase, dt);
        }
    }
}

fn dock_collider(map: &Pal5Scene) -> Option<RayCaster> {
    let dock = map
        .scene
        .entities()
        .into_iter()
        .find(|entity| entity.name().eq_ignore_ascii_case(DOCK_MODEL))?;
    dock.update_world_transform(&Transform::new());
    let mut collider = RayCaster::new();
    bake_entity_collider(&mut collider, &dock);
    Some(collider)
}

fn dock_height(dock: &RayCaster, x: f32, z: f32) -> Option<f32> {
    let origin = Vec3::new(x, DOCK_RAY_START, z);
    dock.cast_aaray(&origin, AARayDirection::NY)
        .map(|distance| origin.y - distance)
}

pub(super) struct HarborActors {
    ship: Option<HarborShip>,
    patrol: Option<patrol::HarborPatrol>,
    head_turns: Vec<encore::HeadTurn>,
    delays: [f32; 3],
}

impl HarborActors {
    pub(super) fn timers(&self) -> HarborTimers {
        HarborTimers::new(self.delays)
    }

    pub(super) fn update(&mut self, dt: f32, ship_phase: Option<ShipPhase>) {
        self.head_turns.retain_mut(|turn| !turn.update(dt));
        if let Some(ship) = &mut self.ship {
            ship.update(dt, ship_phase);
        }
        if let Some(patrol) = &mut self.patrol
            && let Err(error) = patrol.update(dt)
        {
            log::warn!("PAL5Q title harbor: dock patrol stopped: {error:#}");
            self.patrol = None;
        }
    }
}

pub(super) fn stage(
    loader: &AssetLoader,
    map: &Pal5Scene,
    map_id: i32,
    cycle: u32,
) -> Result<HarborActors> {
    let script_id = loader
        .map_script_id(map_id)
        .with_context(|| format!("no script for map {map_id}"))?;
    let cast = script::load(loader.vfs(), map_id, script_id, cycle, None)?;
    Ok(stage_cast(loader, map, cast))
}

fn stage_cast(loader: &AssetLoader, map: &Pal5Scene, cast: script::Cast) -> HarborActors {
    let dock = dock_collider(map);
    let mut ship = None;
    let mut worker = None;
    let mut head_turns = Vec::new();
    let mut loaded = 0;
    for placement in &cast.actors {
        match load_actor(loader, dock.as_ref(), placement) {
            Ok(entity) => {
                if placement.handle == SHIP_HANDLE {
                    match HarborShip::load(loader, &entity, placement.npc) {
                        Ok(mut staged) => {
                            match ship_effects::ShipEffects::load(
                                loader,
                                &entity,
                                cast.wakes,
                                cast.passenger,
                            ) {
                                Ok(effects) => staged.effects = Some(effects),
                                Err(error) => log::warn!(
                                    "PAL5Q title harbor: ship effects unavailable: {error:#}"
                                ),
                            }
                            ship = Some(staged);
                        }
                        Err(error) => {
                            log::warn!("PAL5Q title harbor: ship cycle unavailable: {error:#}")
                        }
                    }
                } else if placement.handle == patrol::HANDLE {
                    worker = Some((entity.clone(), placement.npc));
                }
                if let Some(target) = placement.head_turn {
                    if let Some(turn) = encore::HeadTurn::new(&entity, target) {
                        head_turns.push(turn);
                    } else {
                        log::warn!(
                            "PAL5Q title harbor: NPC {} is missing head bone 115",
                            placement.npc
                        );
                    }
                }
                map.scene.add_entity(entity);
                loaded += 1;
            }
            Err(error) => log::warn!(
                "PAL5Q title harbor: NPC {} (handle {}) unavailable: {error:#}",
                placement.npc,
                placement.handle
            ),
        }
    }
    log::info!(
        "PAL5Q title harbor: staged {loaded}/{} scripted actors",
        cast.actors.len(),
    );
    let patrol =
        worker.zip(dock).and_then(|((entity, npc), dock)| {
            match patrol::HarborPatrol::load(loader, entity, dock, npc, cast.route) {
                Ok(patrol) => Some(patrol),
                Err(error) => {
                    log::warn!("PAL5Q title harbor: dock patrol unavailable: {error:#}");
                    None
                }
            }
        });
    HarborActors {
        ship,
        patrol,
        head_turns,
        delays: cast.delays,
    }
}

fn load_actor(
    loader: &AssetLoader,
    dock: Option<&RayCaster>,
    placement: &Placement,
) -> Result<ComRc<IEntity>> {
    let (model_id, scale) = loader
        .npc_model(placement.npc)
        .context("missing NPC model")?;
    let [x, z] = placement.xz;
    let y = placement
        .height
        .or_else(|| dock_height(dock?, x, z))
        .with_context(|| format!("no dock surface at {x}, {z}"))?;
    let is_ship = matches!(placement.handle, SHIP_HANDLE | 528);
    let entity = if is_ship {
        loader.load_role_model(model_id as u32)?
    } else {
        loader.load_harbor_pedestrian(model_id as u32)?
    };
    {
        let transform = entity.transform();
        let mut transform = transform.borrow_mut();
        transform.set_position(&Vec3::new(x, y, z));
        if let Some([at_x, at_z]) = placement.face {
            // PAL5 actors face local +Z; look_at points local -Z at its target.
            transform.look_at(&Vec3::new(2. * x - at_x, y, 2. * z - at_z));
        }
        transform.scale_local(&Vec3::scalar_mul(placement.scale, &scale));
    }

    let animation_id = placement.animation.unwrap_or(if is_ship { 0 } else { 200 });
    if let Some(animation) = load_animation(loader, model_id, animation_id)? {
        let armature = actor_armature(&entity).with_context(|| {
            format!("no armature for animation {animation_id} on model {model_id}")
        })?;
        // The ship's role record repeats clip 0 indefinitely, but plays clip 1 once.
        let looping = placement.animation.is_none()
            || (is_ship && animation_id == ShipPhase::Docked.animation());
        play_animation(&armature, animation, looping);
        if !is_ship && let Some(shadow) = shared::openpal5::shadow::build_actor_shadow(loader) {
            entity.attach(shadow);
        }
    } else if placement.animation.is_some() {
        anyhow::bail!("missing animation {animation_id} for role model {model_id}");
    }
    if let Some((socket, model)) = placement.attachment {
        let anchor = super::super::context::socket_anchor(&entity, socket);
        match loader.load_attachment_model(model) {
            Ok(model) => anchor.attach(model),
            Err(error) => log::warn!("PAL5Q title harbor: attachment {model}: {error:#}"),
        }
    }
    Ok(entity)
}

fn load_animation(
    loader: &AssetLoader,
    model_id: i32,
    animation_id: i32,
) -> Result<Option<Vec<Vec<AnimKeyFrame>>>> {
    let Some(path) = loader.animation_path(model_id, animation_id) else {
        return Ok(None);
    };
    let animation = load_anm(loader.vfs(), format!("/Model/{path}"))
        .with_context(|| format!("loading animation {animation_id} ({path})"))?;
    anyhow::ensure!(
        !animation.is_empty(),
        "empty animation {animation_id} ({path})"
    );
    Ok(Some(animation))
}

fn actor_armature(entity: &ComRc<IEntity>) -> Option<ComRc<IArmatureComponent>> {
    entity
        .get_component(IArmatureComponent::uuid())?
        .query_interface::<IArmatureComponent>()
}

fn play_animation(
    armature: &ComRc<IArmatureComponent>,
    animation: Vec<Vec<AnimKeyFrame>>,
    looping: bool,
) {
    armature.set_animation(animation, vec![]);
    armature.set_looping(looping);
    armature.set_hold_end(!looping);
    armature.play();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    fn cast_choices() -> impl Iterator<Item = (u32, u32)> {
        (1..=2)
            .map(|choice| (1, choice))
            .chain((1..=7).map(|choice| (2, choice)))
    }

    #[cfg(windows)]
    fn read_cast(vfs: &mini_fs::MiniFs, script_id: u32, cycle: u32, choice: u32) -> script::Cast {
        script::load(vfs, 9999, script_id, cycle, Some(choice))
            .unwrap_or_else(|error| panic!("cycle {cycle}, cast {choice}: {error:#}"))
    }

    #[test]
    fn ship_departs_after_eighteen_seconds_then_returns_after_168() {
        use HarborTimerEvent::{Ship, Wave};
        let mut timers = HarborTimers::new([1., 18., 168.]);
        assert_eq!(timers.update(1.), Some(Wave));
        assert_eq!(timers.update(17.75), Some(Wave));
        assert_eq!(timers.update(0.25), Some(Ship(ShipPhase::Sailing)));
        assert_eq!(timers.update(1.), Some(Wave));
        assert_eq!(timers.update(167.75), Some(Wave));
        assert_eq!(timers.update(0.25), Some(Ship(ShipPhase::Docked)));
    }

    #[test]
    fn ship_timer_expires_on_the_retail_elapsed_time_boundary() {
        let mut timer = HarborTimer::new(HarborTimerEvent::Ship(ShipPhase::Docked));
        for _ in 0..1635 {
            assert!(!timer.advance(0.011, [1., 18., 168.]));
        }
        assert!(timer.advance(0.015_245_438, [1., 18., 168.]));
    }

    #[test]
    fn wave_timer_expires_on_the_retail_elapsed_time_boundary() {
        let mut timers = HarborTimers::new([1., 18., 168.]);
        for _ in 0..98 {
            assert_eq!(timers.update(0.01), None);
        }
        assert_eq!(timers.update(0.020_000_637), Some(HarborTimerEvent::Wave));
    }

    #[test]
    fn first_expiry_skips_later_timers_and_rearms_at_the_tail() {
        use HarborTimerEvent::{Ship, Wave};
        let mut timers = HarborTimers::new([1., 18., 168.]);
        assert_eq!(timers.update(190.), Some(Wave));
        assert_eq!(timers.update(0.), None);
        assert_eq!(timers.update(190.), Some(Ship(ShipPhase::Sailing)));
        assert_eq!(timers.update(0.), None);
        assert_eq!(timers.update(190.), Some(Wave));
        assert_eq!(timers.update(0.), None);
        assert_eq!(timers.update(190.), Some(Ship(ShipPhase::Docked)));
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "requires PAL5Q_ASSET_PATH, Vulkan and OpenAL"]
    fn installed_harbor_loads_all_casts() {
        let root = std::env::var("PAL5Q_ASSET_PATH").unwrap();
        let game = shared::GameType::PAL5Q;
        let vfs = std::rc::Rc::new(super::super::create_menu_vfs(&root, game));
        let mut platform = radiance::application::Platform::new();
        let engine = radiance::radiance::create_radiance_engine(&mut platform, Default::default())
            .expect("hidden title rendering engine");
        let loader = AssetLoader::new(engine.rendering_component_factory(), vfs, game);
        let map = Pal5Scene::load(&loader, "jiemian").unwrap();
        assert!(map.scene.lighting().fog.is_none());
        let dock = dock_collider(&map).expect("retail harbor dock mesh");
        let script_id = loader.map_script_id(9999).unwrap();
        let mut signatures = std::collections::HashSet::new();
        let mut effect_configs = std::collections::HashSet::new();
        let mut effect_cases = Vec::new();
        for (cycle, choice) in cast_choices() {
            let cast = read_cast(loader.vfs(), script_id, cycle, choice);
            let signature: Vec<_> = cast.actors.iter().map(|actor| actor.npc).collect();
            assert!(
                signatures.insert(signature),
                "duplicate cast {cycle}/{choice}"
            );
            assert_eq!(cast.route.is_empty(), cycle != 1);
            let main_ship = cast
                .actors
                .iter()
                .find(|actor| actor.handle == SHIP_HANDLE)
                .unwrap();
            if effect_configs.insert((cast.wakes, cast.passenger)) {
                let ship = load_actor(&loader, Some(&dock), main_ship).unwrap();
                effect_cases.push((ship, cast.wakes, cast.passenger));
            }
            for placement in &cast.actors {
                let entity = load_actor(&loader, Some(&dock), placement).unwrap_or_else(|error| {
                    panic!("cast {cycle}/{choice}, NPC {}: {error:#}", placement.npc)
                });
                if placement.handle == SHIP_HANDLE {
                    assert_ship_cycle(&loader, &entity, placement.npc, cast.delays);
                }
                let position = entity.transform().borrow().position();
                assert_eq!([position.x, position.z], placement.xz);
                if let Some(height) = placement.height {
                    assert_eq!(position.y, height);
                } else if cycle == 1 {
                    let expected = if placement.handle == patrol::HANDLE {
                        168.12
                    } else {
                        137.4
                    };
                    assert!(
                        (position.y - expected).abs() < 0.3,
                        "NPC {}: {position:?}",
                        placement.npc
                    );
                }
                if let Some(target) = placement.head_turn {
                    encore::assert_head_turn(&entity, target);
                }
                if let Some((socket, model)) = placement.attachment {
                    let anchor = super::super::super::context::socket_anchor(&entity, socket);
                    let model_path = loader
                        .index
                        .get(&model)
                        .unwrap()
                        .file_path
                        .to_string()
                        .replace('\\', "/");
                    assert!(
                        anchor
                            .children()
                            .iter()
                            .any(|child| child.name().ends_with(&model_path)),
                        "cast {cycle}/{choice}, NPC {} has no attached model {model_path}",
                        placement.npc,
                    );
                }
            }
        }
        ship_effects::assert_installed_playback(&loader, effect_cases);
        let cast = read_cast(loader.vfs(), script_id, 1, 1);
        let worker_xz = cast
            .actors
            .iter()
            .find(|actor| actor.handle == patrol::HANDLE)
            .unwrap()
            .xz;
        let route = cast.route.clone();
        let mut harbor = stage_cast(&loader, &map, cast);
        assert!(
            harbor
                .ship
                .as_ref()
                .is_some_and(|ship| ship.effects.is_some())
        );
        assert!(harbor.patrol.is_some(), "staged dock worker needs a patrol");
        let worker = map
            .scene
            .entities()
            .into_iter()
            .find(|entity| {
                let p = entity.transform().borrow().position();
                [p.x, p.z] == worker_xz
            })
            .expect("staged dock worker");
        let mut dwell_points: Vec<_> = route
            .iter()
            .filter(|(_, dwell)| *dwell > 0.)
            .map(|&(point, dwell)| (point, dwell, 0, 0))
            .collect();
        assert!(!dwell_points.is_empty());
        let turnaround = route
            .iter()
            .find(|&&(point, dwell)| {
                dwell == 0. && route.iter().filter(|&&(other, _)| point == other).count() == 1
            })
            .unwrap()
            .0;
        let mut turnaround_visits = 0;
        for _ in 0..500 {
            harbor.update(0.109, None);
            let position = worker.transform().borrow().position();
            let xz = [position.x, position.z];
            turnaround_visits += usize::from(xz == turnaround);
            for (point, _, frames, longest) in &mut dwell_points {
                if xz == *point {
                    *frames += 1;
                    *longest = (*longest).max(*frames);
                } else {
                    *frames = 0;
                }
            }
            assert!((120.0..200.0).contains(&position.y), "{position:?}");
            assert!(harbor.patrol.is_some(), "dock worker stopped patrolling");
        }
        assert!(
            turnaround_visits >= 2,
            "the zero-dwell waypoint must snap exactly on each loop"
        );
        for (point, dwell, _, frames) in dwell_points {
            assert_eq!(
                frames,
                (dwell / 0.109).ceil() as usize + 1,
                "dwell at {point:?}"
            );
        }
    }

    #[cfg(windows)]
    fn assert_ship_cycle(
        loader: &AssetLoader,
        entity: &ComRc<IEntity>,
        npc: i32,
        delays: [f32; 3],
    ) {
        use radiance::components::mesh::skinned_mesh::ArmatureComponent;

        let mut ship = HarborShip::load(loader, entity, npc).unwrap();
        let armature = ship.armature.clone();
        let armature = armature.inner::<ArmatureComponent>();
        assert!((armature.animation_length() - 3.333).abs() < 0.001);
        assert!(armature.animation_looping());
        let mut timers = HarborTimers::new(delays);
        for (delay, expected) in [
            (delays[1], ShipPhase::Sailing),
            (delays[2], ShipPhase::Docked),
        ] {
            assert_eq!(timers.update(delays[0]), Some(HarborTimerEvent::Wave));
            let Some(HarborTimerEvent::Ship(phase)) = timers.update(delay) else {
                panic!("expected the ship phase callback");
            };
            assert_eq!(phase, expected);
            ship.update(delay, Some(phase));
            if phase == ShipPhase::Sailing {
                assert!((armature.animation_length() - 156.2).abs() < 0.001);
                assert_eq!(armature.animation_tick(), 0.);
                assert!(!armature.animation_looping());
            }
        }
        assert!((armature.animation_length() - 3.333).abs() < 0.001);
        assert!(armature.animation_looping());
    }
}
