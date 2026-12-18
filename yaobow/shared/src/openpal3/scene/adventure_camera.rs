use radiance::{math::Vec3, scene::Camera};

pub(super) struct AdventureCamera {
    target: Vec3,
    yaw: f32,
    yaw_remaining: f32,
    town: bool,
}

impl AdventureCamera {
    pub(super) fn new(position: Vec3, town: bool) -> Self {
        Self {
            target: Self::anchor(position, town),
            yaw: if town {
                f32::from_bits(0x3f14848b)
            } else {
                f32::from_bits(0xbf6b3e12)
            },
            yaw_remaining: 0.,
            town,
        }
    }

    fn anchor(mut position: Vec3, town: bool) -> Vec3 {
        if town {
            position.y += 32.;
        }
        position
    }

    pub(super) fn advance(
        &mut self,
        position: Vec3,
        bounds: Option<(Vec3, Vec3)>,
        delta: f32,
        turn: Option<f32>,
        stick: f32,
    ) {
        let anchor = Self::anchor(position, self.town);
        let offset = Vec3::sub(&self.target, &anchor);
        let distance = offset.norm();
        // 41c280 approaches a radius of 20, not the actor position itself.
        if distance > 0.05 {
            let step = (20. - distance) * 4.6 * delta;
            let next = Vec3::add(&self.target, &Vec3::scalar_mul(step / distance, &offset));
            self.target = if Vec3::dot(&offset, &Vec3::sub(&next, &anchor)) <= 0. {
                anchor
            } else {
                next
            };
        }

        if let Some((min, max)) = bounds.filter(|_| self.town) {
            self.target.x = self.target.x.min(max.x - 120.).max(min.x + 120.);
            self.target.z = self.target.z.min(max.z - 120.).max(min.z + 120.);
        }

        if !self.town {
            if let Some(turn) = turn {
                self.yaw_remaining = turn;
            }
            self.yaw += stick * delta * 1.5;
        }
        let turn_step = self.yaw_remaining * delta * 32.;
        if turn_step.abs() >= self.yaw_remaining.abs() {
            self.yaw += self.yaw_remaining;
            self.yaw_remaining = 0.;
        } else {
            self.yaw += turn_step;
            self.yaw_remaining -= turn_step;
        }
    }

    fn eye(&self) -> Vec3 {
        let (pitch, distance) = if self.town {
            (-0.34_f32, 688.)
        } else {
            (-0.53, 1144.)
        };
        let (sin_pitch, cos_pitch) = pitch.sin_cos();
        let (sin_yaw, cos_yaw) = self.yaw.sin_cos();
        Vec3::add(
            &self.target,
            &Vec3::new(
                -sin_yaw * cos_pitch * distance,
                -sin_pitch * distance,
                cos_yaw * cos_pitch * distance,
            ),
        )
    }

    fn fov_degrees(&self) -> f32 {
        if self.town { 24.05 } else { 26. }
    }

    pub(super) fn apply(&self, camera: &mut Camera) {
        let horizontal = self.fov_degrees().to_radians();
        let aspect = camera.aspect();
        if aspect.is_finite() && aspect > 0. {
            let fov43 = if aspect > 1. {
                horizontal / (0.75 * aspect)
            } else {
                2. * ((horizontal * 0.5).tan() / aspect).atan()
            };
            camera.set_fov43(fov43);
        }
        camera
            .transform_mut()
            .set_position(&self.eye())
            .look_at(&self.target);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn follow_moves_towards_twenty_units_and_snaps_on_large_overshoot() {
        let origin = Vec3::new_zeros();
        let arrival = Vec3::new(100., 0., 0.);
        let mut follow = AdventureCamera::new(origin, false);
        follow.advance(arrival, None, 1. / 60., Some(0.08), 0.);
        assert!((follow.target.x - 6.133333).abs() < 1e-5);
        assert!((follow.yaw_remaining - 0.03733333).abs() < 1e-6);
        follow.advance(arrival, None, 1., None, 0.);
        assert_eq!(follow.target.x, arrival.x);
        assert_eq!(follow.yaw_remaining, 0.);
    }

    #[test]
    fn town_raises_and_clips_the_target_without_manual_turning() {
        let position = Vec3::new(-245., 100., 435.);
        let bounds = (Vec3::new(-300., 0., -400.), Vec3::new(300., 0., 500.));
        let mut follow = AdventureCamera::new(position, true);
        let yaw = follow.yaw;
        follow.advance(position, Some(bounds), 1. / 60., Some(0.08), 1.);
        assert_eq!(
            (follow.target.x, follow.target.y, follow.target.z),
            (-180., 132., 380.)
        );
        assert_eq!(follow.yaw, yaw);
    }

    #[test]
    #[ignore = "requires PAL3_CAMERA_ORACLE from the original camera routines"]
    fn follow_matches_original_presets_and_frame_motion() {
        let cases: serde_json::Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_CAMERA_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        for case in cases.as_array().unwrap() {
            let vector = |key| {
                let [x, y, z]: [f32; 3] = serde_json::from_value(case[key].clone()).unwrap();
                Vec3::new(x, y, z)
            };
            let float = |key| case[key].as_f64().unwrap() as f32;
            let town = case["kind"] == 1;
            let anchor = vector("anchor");
            let mut follow = AdventureCamera::new(anchor, town);
            assert!((follow.fov_degrees() - float("fov")).abs() < 1e-5);
            assert!(
                Vec3::sub(&follow.eye(), &vector("initial_eye")).norm() < 0.001,
                "{case}"
            );
            follow.target = vector("current");
            follow.yaw_remaining = float("turn");
            follow.advance(
                anchor,
                Some((vector("minimum"), vector("maximum"))),
                float("dt"),
                None,
                0.,
            );
            assert!(
                Vec3::sub(&follow.target, &vector("target")).norm() < 0.001,
                "{case}"
            );
            assert!(
                Vec3::sub(&follow.eye(), &vector("eye")).norm() < 0.001,
                "{case}"
            );
            assert!((follow.yaw - float("yaw")).abs() < 1e-6, "{case}");
            assert!(
                (follow.yaw_remaining - float("yaw_remaining")).abs() < 1e-6,
                "{case}"
            );
        }
    }
}
