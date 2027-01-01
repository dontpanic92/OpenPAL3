use radiance::math::{Mat44, Transform, Vec3};

use crate::GameType;

#[derive(Default)]
pub(super) struct HeadWatch {
    pub target: Option<Vec3>,
    angles: [f32; 3],
    last_request: [f32; 3],
}

impl HeadWatch {
    pub fn is_active(&self) -> bool {
        self.target.is_some() || self.angles != [0.; 3]
    }

    /// Outer `None` means no pose edit; inner `None` removes the rotation layer.
    pub fn tick(&mut self, game: GameType, head: Vec3, heading: f32) -> Option<Option<Mat44>> {
        let desired = if let Some(target) = self.target {
            if let Some(mut desired) = watch_angles(game, head, heading, target) {
                if game == GameType::SWDCF {
                    for (angle, previous) in desired.iter_mut().zip(&mut self.last_request) {
                        if (*angle - *previous).abs() < 1. {
                            *angle = *previous;
                        } else {
                            *previous = *angle;
                        }
                    }
                }
                desired
            } else {
                self.target = None;
                [0.; 3]
            }
        } else {
            [0.; 3]
        };
        let previous = self.angles;
        for (angle, target) in self.angles.iter_mut().zip(desired) {
            // Retail moves one sixth of the remaining angle per model update.
            *angle += (target - *angle) / 6.;
            if (target - *angle).abs() <= 1. {
                *angle = target;
            }
        }
        if self.angles == previous {
            return None;
        }
        if self.angles == [0.; 3] {
            return Some(None);
        }
        let [x, y, z] = self.angles.map(f32::to_radians);
        let mut rotation = Transform::new();
        rotation
            .rotate_axis_angle_local(&Vec3::BACK, z)
            .rotate_axis_angle_local(&Vec3::UP, y)
            .rotate_axis_angle_local(&Vec3::EAST, x);
        Some(Some(*rotation.matrix()))
    }
}

pub(super) fn watch_move_point(
    game: GameType,
    mode: i32,
    root: Vec3,
    head_y: f32,
    heading: f32,
) -> Vec3 {
    let classic = game == GameType::SWD5;
    match mode {
        1 | 2 => {
            let angle = if classic { 30. } else { 40. };
            let offset = if mode == 1 { angle } else { -angle };
            let (sin, cos) = (heading + offset).to_radians().sin_cos();
            Vec3::new(root.x + 10. * sin, head_y, root.z + 10. * cos)
        }
        3 | 4 if !classic => {
            let x = (((heading + 90.) % 360.) * 0.01745).cos();
            let z = (((heading + 270.) % 360.) * 0.01745).sin();
            let y = if mode == 3 { 5. } else { -5. };
            Vec3::new(root.x - 10. * x, head_y + y, root.z - 10. * z)
        }
        _ => Vec3::new_zeros(),
    }
}

fn watch_angles(game: GameType, head: Vec3, heading: f32, target: Vec3) -> Option<[f32; 3]> {
    let delta = Vec3::sub(&target, &head);
    if delta.norm2() > 200. * 200. {
        return None;
    }
    let yaw = super::scene::shortest_angle_diff(
        heading,
        super::scene::swd_heading_deg(game, head, target) as f32,
    );
    if yaw.abs() > 140. {
        return None;
    }
    let (sin, cos) = heading.to_radians().sin_cos();
    let direction = Vec3::normalized(&delta);
    let side = direction.x * cos - direction.z * sin;
    let lateral = 90. * side.clamp(-0.5, 0.5);
    let y = side.abs() * lateral.abs();
    let z = -(1. - side.abs()) * lateral;
    Some([yaw.clamp(-60., 60.), y.min(20.), z.clamp(-20., 20.)])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn move_modes_build_fixed_points_from_role_heading_and_head_height() {
        let root = Vec3::new(1., 2., 3.);
        for (game, turn) in [
            (GameType::SWD5, 30f32),
            (GameType::SWDHC, 40.),
            (GameType::SWDCF, 40.),
        ] {
            for (mode, sign) in [(1, 1.), (2, -1.)] {
                let target = watch_move_point(game, mode, root, 6., 90.);
                let angle = (90. + turn * sign).to_radians();
                assert!((target.x - (1. + 10. * angle.sin())).abs() < 1e-5);
                assert_eq!(target.y, 6.);
                assert!((target.z - (3. + 10. * angle.cos())).abs() < 1e-5);
            }
        }
        let up = watch_move_point(GameType::SWDHC, 3, root, 6., 0.);
        let down = watch_move_point(GameType::SWDCF, 4, root, 6., 0.);
        assert_eq!((up.y, down.y), (11., 1.));
        assert!(up.z > 12.99 && down.z > 12.99);
    }

    #[test]
    fn watch_eases_and_releases_without_overshoot() {
        let origin = Vec3::new_zeros();
        let mut watch = HeadWatch {
            target: Some(Vec3::new(10., 0., 0.)),
            ..Default::default()
        };
        assert!(matches!(
            watch.tick(GameType::SWD5, origin, 0.),
            Some(Some(_))
        ));
        assert_eq!(watch.angles, [10., 20. / 6., 0.]);
        for _ in 0..30 {
            watch.tick(GameType::SWD5, origin, 0.);
        }
        assert_eq!(watch.angles, [60., 20., 0.]);
        watch.target = None;
        watch.tick(GameType::SWD5, origin, 0.);
        assert_eq!(watch.angles[0], 50.);
        assert!((0..30).any(|_| matches!(watch.tick(GameType::SWD5, origin, 0.), Some(None))));
        assert!(watch.tick(GameType::SWD5, origin, 0.).is_none());
        watch.target = Some(Vec3::new(0., 0., -10.));
        assert!(watch.tick(GameType::SWD5, origin, 0.).is_none());
        assert!(watch.target.is_none());
    }
}
