use std::cell::Cell;

use crosscom::ComRc;
use radiance::{
    comdef::IUiHost,
    math::{Mat44, Vec3},
    scene::Camera,
};

use super::native_ui::{NativeLayout, Rect, Sprite};

#[derive(Clone, Copy, Default)]
pub(super) struct LeapHudState {
    pub hint: Option<[f32; 2]>,
    pub charge: Option<f32>,
}

pub(super) struct LeapHud {
    hint: [Sprite; 3],
    hint_rect: Rect,
    hint_elapsed: Cell<f32>,
    charge_sprites: [(Rect, Sprite); 3],
    _charge_layout: NativeLayout,
}

impl LeapHud {
    pub fn new(portrait: &NativeLayout, charge: NativeLayout) -> Self {
        Self {
            hint: ["tiaoyuetishi1", "tiaoyuetishi2", "tiaoyuetishi3"]
                .map(|name| portrait.capture("ImgJumpHint", "gy0", name)),
            hint_rect: portrait.rect("ImgJumpHint"),
            hint_elapsed: Cell::new(0.),
            charge_sprites: [
                ("nenliangtiao", "tiaoyuehongtiao"),
                ("ImgProgess", "tiaoyueheitiao"),
                ("tiaoyue", "tiaoyuekuang"),
            ]
            .map(|(widget, image)| {
                (
                    charge.rect(widget),
                    charge.capture(widget, "zhujiemian0", image),
                )
            }),
            _charge_layout: charge,
        }
    }

    pub fn reset(&self) {
        self.hint_elapsed.set(0.);
    }

    pub fn paint(&self, ui: &ComRc<IUiHost>, state: LeapHudState, dt: f32) {
        let viewport = Rect::viewport(ui);
        let (fitted, scale) = viewport.fit(800., 600.);
        if let Some([x, y]) = state.hint {
            // The authored tiaoyuetishi sequence loops after 0.2 + 0.2 + 0.4 seconds.
            let elapsed = self.hint_elapsed.get();
            let frame = if elapsed < 0.2 {
                0
            } else if elapsed < 0.4 {
                1
            } else {
                2
            };
            self.hint[frame].draw(
                ui,
                Rect {
                    x: 0.,
                    y: 0.,
                    ..self.hint_rect
                },
                viewport.x + x * viewport.w,
                viewport.y + y * viewport.h,
                scale,
            );
            self.hint_elapsed.set((elapsed + dt.max(0.)) % 0.8);
        } else {
            self.reset();
        }
        if let Some(charge) = state.charge {
            for (index, (rect, sprite)) in self.charge_sprites.iter().enumerate() {
                let rect = if index == 1 {
                    charge_cover(*rect, charge)
                } else {
                    *rect
                };
                if rect.w > 0. {
                    sprite.draw(ui, rect, fitted.x, fitted.y, scale);
                }
            }
        }
    }
}

fn charge_cover(mut rect: Rect, charge: f32) -> Rect {
    let filled = rect.w * charge;
    rect.x += filled;
    rect.w -= filled;
    rect
}

pub(super) fn project_hint(camera: &Camera, point: Vec3) -> Option<[f32; 2]> {
    let screen = project_field_point(camera, point)?;
    screen
        .iter()
        .all(|v| (0. ..=1.).contains(v))
        .then_some(screen)
}

pub(super) fn project_field_point(camera: &Camera, point: Vec3) -> Option<[f32; 2]> {
    let view = Mat44::inversed(camera.transform().matrix());
    let point = Vec3::crossed_mat(&point, &view);
    let projection = camera.projection_matrix();
    let p = [point.x, point.y, point.z, 1.];
    let clip = |row: usize| (0..4).map(|i| projection[row][i] * p[i]).sum::<f32>();
    let w = clip(3);
    let z = clip(2);
    if w <= 0. || z < -w || z > w {
        return None;
    }
    let screen = [0.5 + 0.5 * clip(0) / w, 0.5 - 0.5 * clip(1) / w];
    screen.iter().all(|v| v.is_finite()).then_some(screen)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn field_labels_can_project_just_outside_the_viewport() {
        let camera = Camera::new();
        let point = Vec3::new(100., 0., -100.);
        assert!(project_field_point(&camera, point).unwrap()[0] > 1.);
        assert!(project_hint(&camera, point).is_none());
    }

    #[test]
    fn hint_follows_camera_projection_without_mirroring_points_behind_it() {
        let camera = Camera::new();
        assert_eq!(
            project_hint(&camera, Vec3::new(0., 0., -100.)),
            Some([0.5, 0.5])
        );
        let [x, y] = project_hint(&camera, Vec3::new(5., 5., -100.)).unwrap();
        assert!(x > 0.5 && y < 0.5);
        assert_eq!(project_hint(&camera, Vec3::new(0., 0., 100.)), None);
        assert_eq!(project_hint(&camera, Vec3::new(0., 0., -1.)), None);
    }

    #[test]
    fn charge_reveals_the_red_bar_from_the_left() {
        let cover = charge_cover(
            Rect {
                x: 268.,
                y: 557.,
                w: 262.,
                h: 16.,
            },
            0.75,
        );
        assert_eq!((cover.x, cover.w, cover.y), (464.5, 65.5, 557.));
        assert_eq!(cover.x + cover.w, 530.);
    }
}
