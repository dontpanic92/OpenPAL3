use super::{actor_armature, dock_height, load_animation, play_animation};
use anyhow::{Context, Result};
use crosscom::ComRc;
use radiance::comdef::{IArmatureComponent, IEntity, IEntityExt};
use radiance::components::mesh::skinned_mesh::AnimKeyFrame;
use radiance::math::Vec3;
use radiance::utils::ray_casting::RayCaster;
use shared::openpal5::asset_loader::AssetLoader;

pub(super) const HANDLE: u32 = 455;
pub(super) const NPC_ID: i32 = 3255;
const WALK_SPEED: f32 = 30.;
const ARRIVAL_RADIUS: f32 = 1.;
const WAIT_EPSILON: f32 = 0.001;

// Patrol type 0 wraps through all authored entries, including the repeated endpoint.
const ROUTE: [([f32; 2], f32); 7] = [
    ([7384., 3364.], 0.),
    ([7384., 3359.], 0.),
    ([7555., 3359.], 2.),
    ([7555., 3247.], 0.),
    ([7555., 3359.], 0.),
    ([7384., 3359.], 2.),
    ([7384., 3364.], 0.),
];

#[derive(Default)]
struct RouteCursor {
    next: usize,
    wait: f32,
}

enum Step {
    Move { xz: [f32; 2], target: [f32; 2] },
    Arrive { xz: [f32; 2], idle: bool },
    Hold,
}

impl RouteCursor {
    fn update(&mut self, [x, z]: [f32; 2], dt: f32) -> Step {
        let dt = dt.max(0.);
        if self.wait > WAIT_EPSILON {
            self.wait -= dt;
            return Step::Hold;
        }

        let (target, dwell) = ROUTE[self.next];
        let dx = target[0] - x;
        let dz = target[1] - z;
        let distance = dx.hypot(dz);
        if distance <= ARRIVAL_RADIUS {
            self.next = (self.next + 1) % ROUTE.len();
            self.wait = dwell;
            return Step::Arrive {
                xz: target,
                idle: dwell > 0.,
            };
        }
        let fraction = (dt * WALK_SPEED / distance).min(1.);
        Step::Move {
            xz: [x + dx * fraction, z + dz * fraction],
            target,
        }
    }
}

pub(super) struct HarborPatrol {
    entity: ComRc<IEntity>,
    armature: ComRc<IArmatureComponent>,
    scale: Vec3,
    idle: Vec<Vec<AnimKeyFrame>>,
    walk: Vec<Vec<AnimKeyFrame>>,
    dock: RayCaster,
    cursor: RouteCursor,
    walking: bool,
}

impl HarborPatrol {
    pub(super) fn load(
        loader: &AssetLoader,
        entity: ComRc<IEntity>,
        dock: RayCaster,
    ) -> Result<Self> {
        let (model_id, scale) = loader
            .npc_model(NPC_ID)
            .context("missing dock worker model")?;
        let clip = |id| {
            load_animation(loader, model_id, id)?
                .with_context(|| format!("dock worker model {model_id} has no animation {id}"))
        };
        Ok(Self {
            armature: actor_armature(&entity).context("dock worker has no armature")?,
            entity,
            scale,
            idle: clip(200)?,
            walk: clip(201)?,
            dock,
            cursor: RouteCursor::default(),
            walking: false,
        })
    }

    pub(super) fn update(&mut self, dt: f32) -> Result<()> {
        let position = self.entity.transform().borrow().position();
        let ([x, z], target) = match self.cursor.update([position.x, position.z], dt) {
            Step::Hold => {
                self.set_walking(false);
                return Ok(());
            }
            Step::Arrive { xz, idle } => {
                if idle {
                    self.set_walking(false);
                }
                (xz, None)
            }
            Step::Move { xz, target } => (xz, Some(target)),
        };
        let Some(y) = dock_height(&self.dock, x, z) else {
            self.set_walking(false);
            anyhow::bail!("no dock surface at {x}, {z}");
        };
        if target.is_some() {
            self.set_walking(true);
        }
        let transform = self.entity.transform();
        let mut transform = transform.borrow_mut();
        transform.set_position(&Vec3::new(x, y, z));
        if let Some([target_x, target_z]) = target {
            transform
                .look_at(&Vec3::new(
                    x + position.x - target_x,
                    y,
                    z + position.z - target_z,
                ))
                .scale_local(&self.scale);
        }
        Ok(())
    }

    fn set_walking(&mut self, walking: bool) {
        if self.walking != walking {
            self.walking = walking;
            let clip = if walking { &self.walk } else { &self.idle };
            play_animation(&self.armature, clip.clone(), true);
            log::debug!(
                "PAL5Q title harbor: dock worker {}",
                if walking { "walking" } else { "paused" }
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn patrol_advances_in_order_and_wraps_at_the_repeated_endpoint() {
        let mut cursor = RouteCursor::default();
        let arrive = |step, target| {
            assert!(matches!(step, Step::Arrive { xz, idle: false } if xz == target));
        };
        arrive(cursor.update(ROUTE[0].0, 0.), ROUTE[0].0);
        let Step::Move { xz, target } = cursor.update(ROUTE[0].0, 0.1) else {
            panic!("expected to move toward the second point");
        };
        assert_eq!(xz, [7384., 3361.]);
        assert_eq!(target, ROUTE[1].0);
        arrive(cursor.update(ROUTE[1].0, 0.), ROUTE[1].0);
        assert_eq!(cursor.next, 2);

        cursor.next = ROUTE.len() - 1;
        arrive(cursor.update(ROUTE[0].0, 0.), ROUTE[0].0);
        assert_eq!(cursor.next, 0);
        arrive(cursor.update(ROUTE[0].0, 0.), ROUTE[0].0);
        assert_eq!(cursor.next, 1);
    }

    #[test]
    fn patrol_pauses_at_the_authored_turns_without_spending_dwell_on_the_arrival_frame() {
        for next in [2, 5] {
            let mut cursor = RouteCursor { next, wait: 0. };
            let [x, z] = ROUTE[next].0;
            let position = [x - 0.5, z];
            assert!(matches!(
                cursor.update(position, 0.25),
                Step::Arrive { xz, idle: true } if xz == [x, z]
            ));
            let position = [x, z];
            assert!(matches!(cursor.update(position, 1.75), Step::Hold));
            assert!(matches!(cursor.update(position, 0.25), Step::Hold));
            assert!(matches!(cursor.update(position, 0.1), Step::Move { .. }));
        }
    }
}
