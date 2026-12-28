use std::rc::Rc;

use crosscom::ComRc;
use radiance::{
    comdef::{IEntity, IEntityExt},
    math::{Transform, Vec3},
};

use super::{
    actor::{Pal4ActorAnimationConfig, Pal4ActorAnimationController},
    asset_loader::AssetLoader,
    scene::actor_animation_controller,
};

pub(super) struct FieldPet {
    pub entity: ComRc<IEntity>,
    height: f32,
    moving: bool,
}

impl FieldPet {
    pub(super) fn load(
        loader: &Rc<AssetLoader>,
        leader: &ComRc<IEntity>,
        leader_diameter: f32,
    ) -> anyhow::Result<Self> {
        let entity = loader.load_actor("PAL4Pet", "339", None)?;
        actor_animation_controller(&entity)
            .expect("loaded PAL4 pet lacks an animation controller")
            .inner::<Pal4ActorAnimationController>()
            .initialize_authored_default_animation()?;
        let mut pet = Self {
            entity,
            height: leader_diameter,
            moving: false,
        };
        pet.reanchor(leader, pet.height);
        Ok(pet)
    }

    pub(super) fn reanchor(&mut self, leader: &ComRc<IEntity>, height: f32) {
        self.height = height;
        let leader_transform = leader.transform();
        let leader_transform = leader_transform.borrow();
        let pos = leader_transform.position();
        self.entity
            .transform()
            .borrow_mut()
            .set_matrix(*leader_transform.matrix())
            .set_position(&Vec3::new(pos.x, pos.y + height, pos.z));
        self.entity.update_world_transform(&Transform::new());
    }

    pub(super) fn follow(
        &mut self,
        leader: &ComRc<IEntity>,
        leader_radius: f32,
        speed_cap: f32,
        delta: f32,
    ) {
        if !leader.enabled() || !delta.is_finite() || delta <= 0. {
            return;
        }
        let target = leader.transform().borrow().position();
        let transform = self.entity.transform();
        let mut transform = transform.borrow_mut();
        let pos = transform.position();
        let dx = target.x - pos.x;
        let dz = target.z - pos.z;
        let distance = (dx * dx + dz * dz).sqrt();
        let moving = distance > leader_radius;
        if moving {
            let dy = target.y + self.height - pos.y;
            let length = (distance * distance + dy * dy).sqrt();
            let dz_normalized = (dz / length).clamp(-1., 1.);
            let yaw = dz_normalized.acos().copysign(dx);
            let step = (20. * (distance - leader_radius)).clamp(1., speed_cap) * delta / length;
            transform
                .clear_rotation()
                .rotate_axis_angle_local(&Vec3::UP, yaw)
                .set_position(&Vec3::new(
                    pos.x + dx * step,
                    pos.y + dy * step,
                    pos.z + dz * step,
                ));
        }
        drop(transform);
        if moving {
            self.entity.update_world_transform(&Transform::new());
        }
        if self.moving != moving {
            self.moving = moving;
            actor_animation_controller(&self.entity)
                .expect("loaded PAL4 pet lacks an animation controller")
                .inner::<Pal4ActorAnimationController>()
                .play_action(
                    if moving { "C02" } else { "C01" },
                    Pal4ActorAnimationConfig::Looping,
                );
        }
    }
}
