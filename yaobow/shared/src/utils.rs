use std::{cell::RefCell, rc::Rc};

use crosscom::ComRc;
use radiance::{
    comdef::{IScene, ISceneExt},
    input::{Axis, InputEngine, Key},
    math::{Mat44, Vec3},
};

pub fn get_moving_direction(input: Rc<RefCell<dyn InputEngine>>, scene: ComRc<IScene>) -> Vec3 {
    get_moving_direction_with_basis(input, scene.camera().transform().matrix())
}

pub fn get_moving_direction_with_basis(
    input: Rc<RefCell<dyn InputEngine>>,
    camera_mat: &Mat44,
) -> Vec3 {
    MovementInput::sample(&*input.borrow()).world_direction(camera_mat)
}

#[derive(Clone, Copy)]
pub(crate) struct MovementInput {
    pub arrows: [Option<bool>; 4],
    pub dpad: [bool; 4],
    pub stick: [f32; 2],
}

impl MovementInput {
    pub(crate) fn sample(input: &dyn InputEngine) -> Self {
        // Arrow keys and WASD both drive field movement (WASD = Up/Left/Down/Right).
        // Camera rotation is bound to Q/E instead (see AdventureDirector::do_update).
        let combined = |primary: Key, secondary: Key| {
            let a = input.get_key_state(primary);
            let b = input.get_key_state(secondary);
            (a.is_down() || b.is_down()).then(|| a.pressed() || b.pressed())
        };
        Self {
            arrows: [
                combined(Key::Left, Key::A),
                combined(Key::Right, Key::D),
                combined(Key::Up, Key::W),
                combined(Key::Down, Key::S),
            ],
            dpad: [
                Key::GamePadDPadLeft,
                Key::GamePadDPadRight,
                Key::GamePadDPadUp,
                Key::GamePadDPadDown,
            ]
            .map(|key| input.get_key_state(key).is_down()),
            stick: [Axis::LeftStickX, Axis::LeftStickY].map(|axis| {
                let value = input.get_axis_state(axis).value();
                if value.abs() < 0.1 { 0. } else { value }
            }),
        }
    }

    pub(crate) fn world_direction(self, camera_mat: &Mat44) -> Vec3 {
        let [left, right, up, down] =
            std::array::from_fn(|i| f32::from(self.arrows[i].is_some() || self.dpad[i]));
        let mut local_direction =
            Vec3::new(right - left + self.stick[0], 0., down - up - self.stick[1]);
        local_direction.normalize();

        let mut world_direction_mat = Mat44::new_zero();
        world_direction_mat[0][3] = local_direction.x;
        world_direction_mat[1][3] = local_direction.y;
        world_direction_mat[2][3] = local_direction.z;
        let world_direction_mat = Mat44::multiplied(camera_mat, &world_direction_mat);

        let world_direction = Vec3::new(world_direction_mat[0][3], 0., world_direction_mat[2][3]);
        Vec3::normalized(&world_direction)
    }
}

pub fn get_camera_rotation(
    input: Rc<RefCell<dyn InputEngine>>,
    mut current_rotation: f32,
    delta_sec: f32,
) -> f32 {
    let input = input.borrow();
    const CAMERA_ROTATE_SPEED: f32 = 1.5;

    if input.get_key_state(Key::A).is_down() {
        current_rotation -= CAMERA_ROTATE_SPEED * delta_sec;
    }

    if input.get_key_state(Key::D).is_down() {
        current_rotation += CAMERA_ROTATE_SPEED * delta_sec;
    }

    let right_x = input.get_axis_state(Axis::RightStickX).value();
    let right_x = if right_x.abs() < 0.1 { 0. } else { right_x };

    current_rotation -= CAMERA_ROTATE_SPEED * delta_sec * right_x;

    if current_rotation < 0. {
        current_rotation += std::f32::consts::PI * 2.;
    }

    if current_rotation > std::f32::consts::PI * 2. {
        current_rotation -= std::f32::consts::PI * 2.;
    }

    current_rotation
}
