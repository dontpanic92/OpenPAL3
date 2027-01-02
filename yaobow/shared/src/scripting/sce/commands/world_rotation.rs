use super::camera_control::camera_scene;
use crate::{
    openpal3::scene::ScnScene,
    scripting::sce::{SceCommand, SceState},
};
use crosscom::ComRc;
use radiance::radiance::UiManager;
use radiance::{comdef::ISceneManager, math::Vec3};

#[derive(Clone, Debug)]
pub(crate) struct SceCommandWorldRotation {
    target: Vec3,
    duration: f32,
    easing: i32,
    inverse: bool,
    elapsed: Option<f32>,
    finished: bool,
}

impl SceCommandWorldRotation {
    pub(crate) fn rotate(target: Vec3, duration: f32, easing: i32) -> Self {
        Self {
            target,
            duration,
            easing,
            inverse: false,
            elapsed: None,
            finished: false,
        }
    }

    pub(crate) fn inverse(target: Vec3) -> Self {
        Self {
            target,
            duration: 5.,
            easing: 1,
            inverse: true,
            elapsed: None,
            finished: false,
        }
    }

    fn rotation(&self, elapsed: f32) -> Vec3 {
        let t = if self.duration <= 0. {
            1.
        } else {
            (elapsed / self.duration).clamp(0., 1.)
        };
        let blend = (1. - (t * std::f32::consts::PI).cos()) * 0.5;
        match self.easing {
            0 => Vec3::scalar_mul(1. - blend, &self.target),
            1 => Vec3::scalar_mul(blend, &self.target),
            _ => self.target,
        }
    }

    fn done(&self, elapsed: f32) -> bool {
        self.duration <= 0. || elapsed >= self.duration
    }
}

impl SceCommand for SceCommandWorldRotation {
    fn update(
        &mut self,
        manager: ComRc<ISceneManager>,
        _ui: &UiManager,
        state: &mut SceState,
        delta: f32,
    ) -> bool {
        let Some((scene, player)) = camera_scene(&manager, state) else {
            return true;
        };
        let scene = scene.inner::<ScnScene>();
        if self.finished {
            scene.set_world_rotation(player, Vec3::new_zeros());
            return true;
        }
        let elapsed = if let Some(elapsed) = self.elapsed {
            if state.fast_forward() {
                self.duration
            } else {
                elapsed + delta
            }
        } else {
            scene.set_world_rotation(
                player,
                if self.inverse {
                    Vec3::new_zeros()
                } else {
                    self.target
                },
            );
            self.elapsed = Some(0.);
            return false;
        };
        if self.done(elapsed) {
            scene.set_world_rotation(player, self.rotation(elapsed));
            if self.inverse {
                return true;
            }
            // The native forward task publishes its endpoint first; its
            // destructor clears the global vector when polled next frame.
            self.finished = true;
            return false;
        }
        scene.set_world_rotation(player, self.rotation(elapsed));
        self.elapsed = Some(elapsed);
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_vector(actual: Vec3, expected: Vec3) {
        assert!((actual.x - expected.x).abs() < 1e-6);
        assert!((actual.y - expected.y).abs() < 1e-6);
        assert!((actual.z - expected.z).abs() < 1e-6);
    }

    #[test]
    fn native_rotation_easing_and_duration_differ_by_title() {
        let target = Vec3::new(2., -3., 4.);
        let forward = SceCommandWorldRotation::rotate(target, 5., 0);
        assert_vector(forward.rotation(0.), target);
        assert_vector(forward.rotation(5.), Vec3::new_zeros());
        assert!(!forward.done(4.99));
        assert!(forward.done(5.));
        let inverse = SceCommandWorldRotation::inverse(target);
        assert_vector(inverse.rotation(0.), Vec3::new_zeros());
        assert_vector(inverse.rotation(5.), target);
        let half = forward.rotation(2.5);
        assert!((half.x - 1.).abs() < 1e-6);
        assert!((half.y + 1.5).abs() < 1e-6);
        assert!((half.z - 2.).abs() < 1e-6);

        let pal3a = SceCommandWorldRotation::rotate(target, 2., 1);
        assert_vector(pal3a.rotation(0.), Vec3::new_zeros());
        assert_vector(pal3a.rotation(2.), target);
        assert!(pal3a.done(2.));
        assert!(!pal3a.done(1.99));
        assert_vector(pal3a.rotation(1.), half);
        let invalid = SceCommandWorldRotation::rotate(target, 2., 2);
        assert_vector(invalid.rotation(1.), target);
        let zero = SceCommandWorldRotation::rotate(target, 0., 0);
        assert!(zero.done(0.));
        assert_vector(zero.rotation(0.), Vec3::new_zeros());
    }
}
