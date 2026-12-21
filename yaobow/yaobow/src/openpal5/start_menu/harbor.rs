use anyhow::{Context, Result};
use crosscom::ComRc;
use radiance::comdef::{IArmatureComponent, IArmatureComponentExt, IEntity, IEntityExt, ISceneExt};
use radiance::components::collision::bake_entity_collider;
use radiance::components::mesh::skinned_mesh::AnimKeyFrame;
use radiance::math::{Transform, Vec3};
use radiance::utils::ray_casting::{AARayDirection, RayCaster};
use rand::Rng;
use shared::loaders::anm::load_anm;
use shared::openpal5::{asset_loader::AssetLoader, scene::Pal5Scene};

mod encore;
mod patrol;
mod ship_effects;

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

const fn pedestrian(npc: i32, handle: u32, xz: [f32; 2], face: [f32; 2]) -> Placement {
    Placement {
        npc,
        handle,
        xz,
        height: None,
        face: Some(face),
        animation: None,
        scale: 1.,
        attachment: None,
        head_turn: None,
    }
}

// Initial staging from map 9999's jiemian script.
const SHIPS: [Placement; 2] = [
    Placement {
        npc: 3149,
        handle: 527,
        xz: [7180., 4245.],
        height: Some(-40.),
        face: None,
        animation: Some(0),
        scale: 1.,
        attachment: None,
        head_turn: None,
    },
    Placement {
        npc: 3149,
        handle: 528,
        xz: [98., 5439.],
        height: Some(-34.),
        face: None,
        animation: Some(1),
        scale: 1.,
        attachment: None,
        head_turn: None,
    },
];
const FIRST_CYCLE: [Placement; 3] = [
    pedestrian(3241, 441, [7906., 3595.], [7899., 3645.]),
    pedestrian(3242, 442, [7899., 3645.], [7906., 3595.]),
    pedestrian(
        patrol::NPC_ID,
        patrol::HANDLE,
        [7384., 3364.],
        [7812., 4813.],
    ),
];
const CROWD_A: [Placement; 6] = [
    Placement {
        height: Some(129.),
        ..pedestrian(5152, 511, [7907., 3092.], [7907., 2646.])
    },
    pedestrian(3239, 439, [7841., 3144.], [8266., 3281.]),
    pedestrian(3240, 440, [7789., 3152.], [8266., 3281.]),
    pedestrian(3243, 443, [7804., 3188.], [8266., 3281.]),
    pedestrian(3244, 444, [7741., 3194.], [8266., 3281.]),
    pedestrian(3245, 445, [7750., 3236.], [8266., 3281.]),
];
const CROWD_B: [Placement; 4] = [
    pedestrian(5153, 512, [7905., 3156.], [7905., 3101.]),
    pedestrian(3243, 443, [7804., 3188.], [8266., 3281.]),
    pedestrian(3244, 444, [7741., 3194.], [8266., 3281.]),
    pedestrian(3245, 445, [7750., 3236.], [7741., 3194.]),
];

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

    fn delay(self) -> f32 {
        match self {
            Self::Docked => 18.,
            Self::Sailing => 168.,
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

    fn advance(&mut self, dt: f32) -> bool {
        self.elapsed += dt;
        let delay = match self.event {
            HarborTimerEvent::Wave => 1.,
            HarborTimerEvent::Ship(phase) => phase.delay(),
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

pub(super) struct HarborTimers([HarborTimer; 2]);

impl HarborTimers {
    pub(super) fn new() -> Self {
        Self([
            HarborTimer::new(HarborTimerEvent::Wave),
            HarborTimer::new(HarborTimerEvent::Ship(ShipPhase::Docked)),
        ])
    }

    pub(super) fn update(&mut self, dt: f32) -> Option<HarborTimerEvent> {
        // The native scan ends at the first expiry; its callback re-arms at the tail.
        let index = self
            .0
            .iter_mut()
            .position(|timer| timer.advance(dt.max(0.)))?;
        let event = self.0[index].rearm();
        if index == 0 {
            self.0.swap(0, 1);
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
    fn load(loader: &AssetLoader, entity: &ComRc<IEntity>) -> Result<Self> {
        let (model_id, _) = loader
            .npc_model(SHIPS[0].npc)
            .context("missing ship model")?;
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
}

impl HarborActors {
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

pub(super) fn stage(loader: &AssetLoader, map: &Pal5Scene, cycle: u32) -> HarborActors {
    let crowds: &[&[Placement]] = if cycle == 1 {
        &[&CROWD_A, &CROWD_B]
    } else {
        &encore::CASTS
    };
    let choice = rand::thread_rng().gen_range(0..crowds.len());
    stage_cast(loader, map, cycle, choice, crowds[choice])
}

fn stage_cast(
    loader: &AssetLoader,
    map: &Pal5Scene,
    cycle: u32,
    choice: usize,
    crowd: &[Placement],
) -> HarborActors {
    let fixed: &[Placement] = if cycle == 1 { &FIRST_CYCLE } else { &[] };
    let dock = dock_collider(map);
    let mut ship = None;
    let mut worker = None;
    let mut head_turns = Vec::new();
    let mut loaded = 0;
    for placement in SHIPS.iter().chain(fixed).chain(crowd) {
        match load_actor(loader, dock.as_ref(), placement) {
            Ok(entity) => {
                if placement.handle == SHIPS[0].handle {
                    match HarborShip::load(loader, &entity) {
                        Ok(mut staged) => {
                            match ship_effects::ShipEffects::load(loader, &entity, cycle, choice) {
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
                    worker = Some(entity.clone());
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
        "PAL5Q title harbor: staged {loaded}/{} actors (cycle {cycle}, crowd {})",
        SHIPS.len() + fixed.len() + crowd.len(),
        choice + 1
    );
    let patrol = worker.zip(dock).and_then(|(entity, dock)| {
        match patrol::HarborPatrol::load(loader, entity, dock) {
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
    let is_ship = placement.npc == SHIPS[0].npc;
    let entity = if is_ship {
        let path = loader
            .index
            .get(&(model_id as u32))
            .with_context(|| format!("missing role model {model_id}"))?
            .file_path
            .to_string();
        loader.load_model(&path)?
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

    let animation_id = placement.animation.unwrap_or(200);
    if let Some(animation) = load_animation(loader, model_id, animation_id)? {
        let armature = actor_armature(&entity)
            .with_context(|| {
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

    #[test]
    fn ship_departs_after_eighteen_seconds_then_returns_after_168() {
        use HarborTimerEvent::{Ship, Wave};
        let mut timers = HarborTimers::new();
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
            assert!(!timer.advance(0.011));
        }
        assert!(timer.advance(0.015_245_438));
    }

    #[test]
    fn wave_timer_expires_on_the_retail_elapsed_time_boundary() {
        let mut timers = HarborTimers::new();
        for _ in 0..98 {
            assert_eq!(timers.update(0.01), None);
        }
        assert_eq!(timers.update(0.020_000_637), Some(HarborTimerEvent::Wave));
    }

    #[test]
    fn first_expiry_skips_later_timers_and_rearms_at_the_tail() {
        use HarborTimerEvent::{Ship, Wave};
        let mut timers = HarborTimers::new();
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
        ship_effects::assert_installed_playback(&loader, || {
            load_actor(&loader, Some(&dock), &SHIPS[0]).unwrap()
        });
        for placement in SHIPS
            .iter()
            .chain(&FIRST_CYCLE)
            .chain(&CROWD_A)
            .chain(&CROWD_B)
        {
            let entity = load_actor(&loader, Some(&dock), placement)
                .unwrap_or_else(|error| panic!("NPC {}: {error:#}", placement.npc));
            if placement.handle == SHIPS[0].handle {
                use radiance::components::mesh::skinned_mesh::ArmatureComponent;

                let mut ship = HarborShip::load(&loader, &entity).unwrap();
                let armature = ship.armature.clone();
                let armature = armature.inner::<ArmatureComponent>();
                assert!((armature.animation_length() - 3.333).abs() < 0.001);
                assert!(armature.animation_looping());
                let mut timers = HarborTimers::new();
                for (delay, expected) in [(18., ShipPhase::Sailing), (168., ShipPhase::Docked)] {
                    assert_eq!(timers.update(1.), Some(HarborTimerEvent::Wave));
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
            let position = entity.transform().borrow().position();
            assert_eq!([position.x, position.z], placement.xz);
            if let Some(height) = placement.height {
                assert_eq!(position.y, height);
            } else {
                let expected = if placement.handle == patrol::HANDLE {
                    168.12
                } else {
                    137.4
                };
                assert!(
                    (position.y - expected).abs() < 0.3,
                    "NPC {} landed at {} instead of on the dock near {expected}",
                    placement.npc,
                    position.y
                );
            }
        }
        for (index, cast) in encore::CASTS.iter().enumerate() {
            for placement in *cast {
                let entity = load_actor(&loader, Some(&dock), placement).unwrap_or_else(|error| {
                    panic!("later cast {} NPC {}: {error:#}", index + 1, placement.npc)
                });
                let position = entity.transform().borrow().position();
                assert_eq!([position.x, position.z], placement.xz);
                if let Some(height) = placement.height {
                    assert_eq!(position.y, height);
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
                        "later cast {} NPC {} has no attached model {model_path}",
                        index + 1,
                        placement.npc,
                    );
                }
            }
        }
        let mut harbor = stage(&loader, &map, 1);
        assert!(
            harbor
                .ship
                .as_ref()
                .is_some_and(|ship| ship.effects.is_some())
        );
        assert!(harbor.patrol.is_some(), "staged dock worker needs a patrol");
        let worker_xz = FIRST_CYCLE
            .iter()
            .find(|placement| placement.handle == patrol::HANDLE)
            .unwrap()
            .xz;
        let worker = map
            .scene
            .entities()
            .into_iter()
            .find(|entity| {
                let p = entity.transform().borrow().position();
                [p.x, p.z] == worker_xz
            })
            .expect("staged dock worker");
        let dwell_points = [[7555., 3359.], [7384., 3359.]];
        let mut dwell_frames = [0; 2];
        let mut longest_dwell = [0; 2];
        let mut reached_north_end = false;
        let mut eastbound_crossings = 0;
        let mut was_west = true;
        for _ in 0..500 {
            harbor.update(0.109, None);
            let position = worker.transform().borrow().position();
            let xz = [position.x, position.z];
            reached_north_end |= xz == [7555., 3247.];
            for (index, point) in dwell_points.iter().enumerate() {
                if xz == *point {
                    dwell_frames[index] += 1;
                    longest_dwell[index] = longest_dwell[index].max(dwell_frames[index]);
                } else {
                    dwell_frames[index] = 0;
                }
            }
            assert!((120.0..200.0).contains(&position.y), "{position:?}");
            if position.x < 7400. {
                was_west = true;
            } else if position.x > 7500. && was_west {
                eastbound_crossings += 1;
                was_west = false;
            }
            assert!(harbor.patrol.is_some(), "dock worker stopped patrolling");
        }
        assert!(
            reached_north_end,
            "the zero-dwell waypoint must snap exactly"
        );
        assert_eq!(
            longest_dwell,
            [20, 20],
            "each authored dwell must keep the worker on the exact waypoint"
        );
        assert!(eastbound_crossings >= 2);
    }
}
