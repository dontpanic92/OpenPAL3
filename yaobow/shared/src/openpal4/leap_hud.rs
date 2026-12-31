use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use crosscom::ComRc;
use radiance::{
    comdef::IUiHost,
    math::{Mat44, Vec3},
    scene::Camera,
    ui::{ControlKind, UiNode, UiRect, UiTree, UiTreeFrame},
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
    charge_rects: [Rect; 3],
    tree: RefCell<Rc<UiTree>>,
    layouts: Rc<[NativeLayout; 2]>,
}

pub(super) struct PreparedLeapHud {
    tree: Rc<UiTree>,
    frame: UiTreeFrame,
    _layouts: Rc<[NativeLayout; 2]>,
}

impl PreparedLeapHud {
    pub(super) fn paint(&self, ui: &ComRc<IUiHost>) {
        self.tree.paint_frame(ui, &self.frame);
    }

    #[cfg(feature = "agent")]
    pub(super) fn inspect(
        &self,
        collector: &mut super::agent_ui_inspection::InspectionCollector<'_>,
    ) {
        collector.add_screen_layer(
            "hud_leap",
            &self.tree.inspect_frame(&self.frame),
            super::agent_ui_inspection::BoundsSpace::Screen,
        );
    }
}

impl LeapHud {
    pub fn new(portrait: NativeLayout, charge: NativeLayout) -> Self {
        let charge_widgets = [
            ("nenliangtiao", "tiaoyuehongtiao"),
            ("ImgProgess", "tiaoyueheitiao"),
            ("tiaoyue", "tiaoyuekuang"),
        ];
        let mut roots = vec![UiNode::new(
            0,
            "ImgJumpHint",
            UiRect::default(),
            ControlKind::Static,
        )];
        for (index, (widget, image)) in charge_widgets.into_iter().enumerate() {
            let mut node = UiNode::new(
                index as u32 + 1,
                widget,
                UiRect::default(),
                ControlKind::Static,
            );
            node.visual = charge.sprite("zhujiemian0", image).to_ui_visual();
            roots.push(node);
        }
        Self {
            hint: ["tiaoyuetishi1", "tiaoyuetishi2", "tiaoyuetishi3"]
                .map(|name| portrait.sprite("gy0", name)),
            hint_rect: portrait.rect("ImgJumpHint"),
            hint_elapsed: Cell::new(0.),
            charge_rects: charge_widgets.map(|(widget, _)| charge.rect(widget)),
            tree: RefCell::new(Rc::new(UiTree::from_roots(roots))),
            layouts: Rc::new([portrait, charge]),
        }
    }

    pub fn reset(&self) {
        self.hint_elapsed.set(0.);
    }

    pub(super) fn prepare(
        &self,
        viewport: Rect,
        fitted: Rect,
        scale: f32,
        state: LeapHudState,
        dt: f32,
    ) -> Option<PreparedLeapHud> {
        if state.hint.is_none() {
            self.reset();
            if state.charge.is_none() {
                return None;
            }
        }
        let mut installed = self.tree.borrow_mut();
        let tree = Rc::make_mut(&mut installed);
        let (hint, charge_nodes) = tree.roots_mut().split_first_mut().unwrap();
        hint.visible = false;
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
            hint.visual = self.hint[frame].to_ui_visual();
            hint.visible = !hint.visual.is_empty();
            hint.rect = UiRect::new(
                viewport.x + x * viewport.w,
                viewport.y + y * viewport.h,
                self.hint_rect.w * scale,
                self.hint_rect.h * scale,
            );
            self.hint_elapsed.set((elapsed + dt.max(0.)) % 0.8);
        }
        for (index, (node, rect)) in charge_nodes.iter_mut().zip(self.charge_rects).enumerate() {
            node.visible = false;
            if let Some(charge) = state.charge {
                let rect = if index == 1 {
                    charge_cover(rect, charge)
                } else {
                    rect
                };
                node.visible = rect.w > 0. && !node.visual.is_empty();
                node.rect =
                    UiRect::new(rect.x, rect.y, rect.w, rect.h).scaled([fitted.x, fitted.y], scale);
            }
        }
        Some(PreparedLeapHud {
            frame: tree.artwork_frame([0.; 2], 1., None, None),
            tree: installed.clone(),
            _layouts: self.layouts.clone(),
        })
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

    #[test]
    fn prepared_leap_replays_its_projected_hint_and_charge_without_advancing_time() {
        use radiance_scripting::services::ui_host_recording::{RecordingUiHost, UiCall};

        let mut leap = LeapHud::new(NativeLayout(None), NativeLayout(None));
        let sprite = |texture| Sprite::from_parts(texture, [0., 0., 1., 1.]);
        leap.hint = [11, 12, 13].map(sprite);
        leap.hint_rect = Rect {
            x: 99.,
            y: 99.,
            w: 40.,
            h: 24.,
        };
        leap.charge_rects = [Rect {
            x: 268.,
            y: 557.,
            w: 262.,
            h: 16.,
        }; 3];
        let tree = Rc::get_mut(leap.tree.get_mut()).unwrap();
        for (node, id) in tree.roots_mut()[1..].iter_mut().zip([21, 22, 23]) {
            node.visual = sprite(id).to_ui_visual();
        }
        let (recording, ui) = RecordingUiHost::create();
        let viewport = Rect {
            x: 10.,
            y: 20.,
            w: 1600.,
            h: 900.,
        };
        let prepare = |viewport: Rect, state, dt| {
            let (fitted, scale) = viewport.fit(800., 600.);
            leap.prepare(viewport, fitted, scale, state, dt)
        };
        let record = |frame: &PreparedLeapHud| {
            frame.paint(&ui);
            std::mem::take(&mut *recording.calls.borrow_mut())
        };
        let state = LeapHudState {
            hint: Some([0.25, 0.5]),
            charge: Some(0.75),
        };
        let first = prepare(viewport, state, 0.2).unwrap();
        assert!(recording.calls.borrow().is_empty());
        let expected = record(&first);
        assert_eq!(expected.len(), 4);
        assert!(matches!(
            expected[0],
            UiCall::ImageRect {
                texture_com_id: 11,
                x0: 410.,
                y0: 470.,
                x1: 470.,
                y1: 506.,
                ..
            }
        ));
        assert!(matches!(
            expected[1],
            UiCall::ImageRect {
                texture_com_id: 21,
                ..
            }
        ));
        assert!(matches!(
            expected[2],
            UiCall::ImageRect {
                texture_com_id: 22,
                x0: 906.75,
                x1: 1005.,
                ..
            }
        ));
        assert!(matches!(
            expected[3],
            UiCall::ImageRect {
                texture_com_id: 23,
                ..
            }
        ));
        assert_eq!(record(&first), expected);

        let full = LeapHudState {
            hint: Some([0.75, 0.2]),
            charge: Some(1.),
        };
        let resized = Rect {
            w: 800.,
            h: 600.,
            ..viewport
        };
        let next = record(&prepare(resized, full, 0.2).unwrap());
        assert!(matches!(
            next[0],
            UiCall::ImageRect {
                texture_com_id: 12,
                x0: 610.,
                y0: 140.,
                ..
            }
        ));
        assert_eq!(next.len(), 3);
        assert!(matches!(
            record(&prepare(resized, full, 0.).unwrap())[0],
            UiCall::ImageRect {
                texture_com_id: 13,
                ..
            }
        ));
        assert!(prepare(viewport, LeapHudState::default(), 10.).is_none());
        assert_eq!(record(&first), expected);
        assert_eq!(record(&prepare(viewport, state, 0.).unwrap()), expected);
    }
}
