use crosscom::ComRc;
use radiance::comdef::{IArmatureComponentExt, IEntity, IHAnimBoneComponent};
use radiance::components::mesh::skinned_mesh::{HAnimBoneComponent, IHAnimBoneComponentExt};
use radiance::math::{Mat44, Quaternion, Vec3};

use super::{Placement, actor_armature, pedestrian};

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

const fn acting(npc: i32, handle: u32, xz: [f32; 2], face: [f32; 2], animation: i32) -> Placement {
    Placement {
        animation: Some(animation),
        ..pedestrian(npc, handle, xz, face)
    }
}

pub(super) const CASTS: [&[Placement]; 7] = [
    &[
        acting(1, 601, [8092., 3445.], [8988., 3339.], 249),
        acting(2, 602, [8092., 3477.], [8988., 3339.], 249),
    ],
    &[
        acting(7, 607, [7864., 3153.], [7850., 3118.], 232),
        acting(8, 608, [7841., 3133.], [7924., 3139.], 232),
        pedestrian(12, 612, [7919., 3625.], [7841., 3133.]),
        pedestrian(22, 622, [7890., 3625.], [7841., 3133.]),
        pedestrian(34, 634, [7563., 3351.], [7864., 3153.]),
        pedestrian(27, 627, [7911., 3656.], [7841., 3133.]),
    ],
    &[
        acting(3, 603, [7936., 3107.], [7926., 3133.], 231),
        acting(21, 621, [7926., 3133.], [7936., 3107.], 228),
        acting(17, 617, [7833., 3147.], [7926., 3133.], 208),
        pedestrian(19, 619, [7673., 3217.], [7926., 3133.]),
        pedestrian(20, 620, [7683., 3244.], [7926., 3133.]),
        pedestrian(304, 704, [7645., 3232.], [7683., 3244.]),
    ],
    &[
        Placement {
            height: Some(127.),
            head_turn: Some([40., -20.]),
            ..acting(9, 609, [7985., 3122.], [8502., 3126.], 214)
        },
        Placement {
            head_turn: Some([15., 25.]),
            ..acting(10, 610, [7986., 3100.], [7985., 3122.], 225)
        },
        pedestrian(3304, 714, [8038., 3495.], [7986., 3100.]),
        pedestrian(3305, 715, [8075., 3456.], [7986., 3100.]),
    ],
    &[
        pedestrian(6, 606, [7760., 3202.], [7563., 3588.]),
        pedestrian(224, 624, [7740., 3182.], [7563., 3588.]),
        pedestrian(29, 629, [7563., 3588.], [7054., 4367.]),
    ],
    &[
        pedestrian(4, 604, [7679., 3217.], [7659., 3237.]),
        acting(5, 605, [7777., 3191.], [7479., 2892.], 250),
        pedestrian(278, 678, [7659., 3237.], [7679., 3217.]),
        Placement {
            face: None,
            height: Some(135.),
            scale: 1.15,
            ..pedestrian(123, 723, [7795., 3176.], [0., 0.])
        },
    ],
    &[
        acting(1, 601, [8133., 3470.], [7895., 3637.], 245),
        acting(2, 602, [8120., 3460.], [8625., 3677.], 212),
        acting(3, 603, [7895., 3637.], [8133., 3470.], 211),
        Placement {
            height: Some(154.),
            head_turn: Some([-45., 0.]),
            ..acting(4, 604, [7723., 3186.], [8145., 2759.], 214)
        },
        Placement {
            height: Some(497.),
            attachment: Some((107, 6201)),
            ..acting(5, 605, [8091., 3312.], [8161., 4312.], 221)
        },
        acting(6, 606, [7777., 3199.], [7872., 3115.], 216),
        acting(9, 609, [7872., 3115.], [7717., 3219.], 212),
        acting(10, 610, [7836., 3160.], [7717., 3219.], 211),
        Placement {
            height: Some(165.),
            ..pedestrian(358, 658, [7756., 3146.], [7975., 3107.])
        },
    ],
];
