use crosscom::ComRc;
use radiance::comdef::{IArmatureComponentExt, IEntity, IHAnimBoneComponent};
use radiance::components::mesh::skinned_mesh::{HAnimBoneComponent, IHAnimBoneComponentExt};
use radiance::math::{Mat44, Quaternion, Vec3};

use super::actor_armature;

const HEAD_BONE_ID: u32 = 115;
const TURN_DEGREES_PER_SECOND: f32 = 180.;

pub(super) struct HeadTurn {
    bone: ComRc<IHAnimBoneComponent>,
    target: [f32; 2],
    fraction: f32,
}

impl HeadTurn {
    pub(super) fn new(actor: &ComRc<IEntity>, target: [f32; 2]) -> Option<Self> {
        let (_, bone) = head_bone(actor)?;
        Some(Self {
            bone,
            target,
            fraction: 0.,
        })
    }
}

fn head_bone(actor: &ComRc<IEntity>) -> Option<(ComRc<IEntity>, ComRc<IHAnimBoneComponent>)> {
    actor_armature(actor)?
        .bones()
        .into_iter()
        .find_map(|entity| {
            let bone = entity
                .get_component(IHAnimBoneComponent::uuid())?
                .query_interface::<IHAnimBoneComponent>()?;
            (bone.bone_id() == HEAD_BONE_ID).then_some((entity, bone))
        })
}

#[cfg(all(test, windows))]
pub(super) fn assert_head_turn(actor: &ComRc<IEntity>, target: [f32; 2]) {
    use radiance::comdef::IEntityExt;

    let same = |a: &Mat44, b: &Mat44| (0..4).all(|row| a[row] == b[row]);
    let mut turn = HeadTurn::new(actor, target).expect("retail head bone 115");
    let (head, _) = head_bone(actor).unwrap();
    actor.load();
    actor.update(0.);
    let actor_before = actor.transform().borrow().matrix().clone();
    let before = head.transform().borrow().matrix().clone();
    let child = head.children().into_iter().next();
    let child_before = child.as_ref().map(|child| child.world_transform());
    assert!(!turn.update(0.1));
    actor.update(0.);
    let partial = head.transform().borrow().matrix().clone();
    assert!(!same(&before, &partial), "head did not start turning");
    assert!(turn.update(1.));
    actor.update(0.);
    let after = head.transform().borrow().matrix().clone();
    assert!(!same(&after, &partial), "head did not finish turning");
    assert!(same(actor.transform().borrow().matrix(), &actor_before));
    for row in 0..3 {
        assert_eq!(before[row][3], after[row][3]);
    }
    if let Some((child, before)) = child.zip(child_before) {
        assert!(!same(child.world_transform().matrix(), before.matrix()));
    }
    actor.update(0.);
    assert!(same(head.transform().borrow().matrix(), &after));
    actor.unload();
}

impl HeadTurn {
    pub(super) fn update(&mut self, dt: f32) -> bool {
        let [x, y] = self.target;
        let distance = x.hypot(y);
        if (1. - self.fraction) * distance < 5. {
            self.fraction = 1.;
        } else {
            self.fraction = (self.fraction + dt * TURN_DEGREES_PER_SECOND / distance).min(1.);
        }
        let first = Quaternion::from_axis_angle(&Vec3::EAST, (x * self.fraction).to_radians())
            .to_rotate_matrix();
        // Retail post-composes the clip quaternion about +X, then about +Y rotated by that X turn.
        let axis = Vec3::crossed_mat(&Vec3::UP, &first);
        let second =
            Quaternion::from_axis_angle(&axis, (y * self.fraction).to_radians()).to_rotate_matrix();
        self.bone
            .inner::<HAnimBoneComponent>()
            .set_local_rotation_offset(Mat44::multiplied(&first, &second));
        self.fraction == 1.
    }
}
