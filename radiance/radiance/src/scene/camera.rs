use crate::math::Mat44;
use crate::math::Rect;
use crate::math::Transform;
use crate::math::Vec3;

#[derive(Copy, Clone)]
pub enum Viewport {
    FullExtent(Rect),
    CustomViewport(Rect),
}

pub struct Camera {
    transform: Transform,
    viewport: Viewport,
    projection: Mat44,
    fov43: f32,
    aspect: f32,
    near_clip: f32,
    far_clip: f32,
    orthographic_height: Option<f32>,
    perspective_half_tan: Option<PerspectiveHalfTan>,
    audio_listener_position: Option<Vec3>,
}

#[derive(Clone, Copy, Debug)]
enum PerspectiveHalfTan {
    Vertical(f32),
    LongestAxis(f32),
    FitHorizontal {
        half_tan: f32,
        reference_aspect: f32,
    },
    FixedAxes(f32, f32),
}

/// Six-plane world-space view frustum.
///
/// Planes are stored as `[nx, ny, nz, d]` with the inside-positive
/// convention `n · p + d >= 0`. Normals are unit-length so `d` is
/// a signed distance (units = world space).
#[derive(Copy, Clone, Debug)]
pub struct Frustum {
    pub planes: [[f32; 4]; 6],
}

impl Camera {
    pub fn new() -> Self {
        Self::new_with_params(30. * std::f32::consts::PI / 180., 4. / 3., 10., 100000.)
    }

    pub fn new_with_params(fov43: f32, aspect: f32, near_clip: f32, far_clip: f32) -> Self {
        Self {
            transform: Transform::new(),
            viewport: Viewport::FullExtent(Rect::new(0., 0., 0., 0.)),
            projection: Self::generate_projection_matrix(fov43, aspect, near_clip, far_clip),
            fov43,
            aspect,
            near_clip,
            far_clip,
            orthographic_height: None,
            perspective_half_tan: None,
            audio_listener_position: None,
        }
    }

    pub fn audio_listener_position(&self) -> Option<Vec3> {
        self.audio_listener_position
    }

    pub fn set_audio_listener_position(&mut self, position: Option<Vec3>) {
        self.audio_listener_position = position;
    }

    pub fn viewport(&self) -> Viewport {
        self.viewport
    }

    pub fn set_viewport(&mut self, viewport: Viewport) {
        self.viewport = viewport;
    }

    pub fn set_fov43(&mut self, fov: f32) {
        self.orthographic_height = None;
        self.perspective_half_tan = None;
        if (fov - self.fov43).abs() > std::f32::EPSILON {
            self.fov43 = fov;
        }

        self.update_projection_matrix();
    }

    /// Perspective with a fixed vertical field of view, expressed as tan(FOVy / 2).
    pub fn set_perspective_vertical_half_tan(&mut self, half_tan: f32) {
        assert!(half_tan.is_finite() && half_tan > 0.);
        self.orthographic_height = None;
        self.perspective_half_tan = Some(PerspectiveHalfTan::Vertical(half_tan));
        self.update_projection_matrix();
    }

    /// Perspective with independent tan(FOV / 2) values for both axes.
    pub fn set_perspective_half_tans(&mut self, horizontal: f32, vertical: f32) {
        assert!(horizontal.is_finite() && horizontal > 0.);
        assert!(vertical.is_finite() && vertical > 0.);
        self.orthographic_height = None;
        self.perspective_half_tan = Some(PerspectiveHalfTan::FixedAxes(horizontal, vertical));
        self.update_projection_matrix();
    }

    /// Perspective with a fixed half-window on the viewport's longer axis.
    pub fn set_perspective_longest_axis_half_tan(&mut self, half_tan: f32) {
        assert!(half_tan.is_finite() && half_tan > 0.);
        self.orthographic_height = None;
        self.perspective_half_tan = Some(PerspectiveHalfTan::LongestAxis(half_tan));
        self.update_projection_matrix();
    }

    /// Keep the authored horizontal span on narrower viewports and the
    /// reference vertical span on wider viewports.
    pub fn set_perspective_fit_horizontal(&mut self, half_tan: f32, reference_aspect: f32) {
        assert!(half_tan.is_finite() && half_tan > 0.);
        assert!(reference_aspect.is_finite() && reference_aspect > 0.);
        self.orthographic_height = None;
        self.perspective_half_tan = Some(PerspectiveHalfTan::FitHorizontal {
            half_tan,
            reference_aspect,
        });
        self.update_projection_matrix();
    }

    pub(crate) fn uses_fitted_projection(&self) -> bool {
        matches!(
            self.perspective_half_tan,
            Some(PerspectiveHalfTan::FitHorizontal { .. })
        )
    }

    pub(crate) fn update_viewport_extent(&mut self, extent: (u32, u32)) {
        let rect = match self.viewport {
            Viewport::FullExtent(_) => {
                let rect = Rect::new(0., 0., extent.0 as f32, extent.1 as f32);
                self.set_viewport(Viewport::FullExtent(rect));
                rect
            }
            Viewport::CustomViewport(rect) => rect,
        };
        if rect.width > 0. && rect.height > 0. {
            self.set_aspect(rect.width / rect.height);
        }
    }

    pub fn set_clip_planes(&mut self, near: f32, far: f32) {
        assert!(near.is_finite() && far.is_finite() && near > 0. && far > near);
        self.near_clip = near;
        self.far_clip = far;
        self.update_projection_matrix();
    }

    /// Full vertical span in world units. `set_fov43` returns to perspective.
    pub fn set_orthographic(&mut self, height: f32) {
        assert!(height.is_finite() && height > 0.);
        self.orthographic_height = Some(height);
        self.update_projection_matrix();
    }

    pub fn set_aspect(&mut self, aspect: f32) {
        if (aspect - self.aspect).abs() > std::f32::EPSILON {
            self.aspect = aspect;
        }

        self.update_projection_matrix();
    }

    pub fn transform(&self) -> &Transform {
        &self.transform
    }

    pub fn transform_mut(&mut self) -> &mut Transform {
        &mut self.transform
    }

    pub fn projection_matrix(&self) -> &Mat44 {
        &self.projection
    }

    /// Field of view in radians for the legacy 4:3-reference projection.
    pub fn fov43(&self) -> f32 {
        self.fov43
    }

    pub fn aspect(&self) -> f32 {
        self.aspect
    }

    pub fn near_clip(&self) -> f32 {
        self.near_clip
    }

    pub fn far_clip(&self) -> f32 {
        self.far_clip
    }

    /// Build a six-plane view frustum in world space from the camera's
    /// current view + projection. Each plane is stored as
    /// `[nx, ny, nz, d]` with the inside-positive convention
    /// `n · p + d >= 0` after normalization.
    ///
    /// Planes are extracted from `proj * view` using the Gribb-Hartmann
    /// method. The engine's projection puts the near plane at NDC
    /// `z = -1` (OpenGL convention — see `generate_projection_matrix`)
    /// so the near plane is `row3 + row2`; switching the projection
    /// to Vulkan `[0, 1]` NDC later would mean using `row2` alone
    /// here.
    pub fn frustum(&self) -> Frustum {
        let view = Mat44::inversed(&self.transform.matrix());
        self.frustum_for_view(&view)
    }

    pub(crate) fn projection_with_far(&self, far_clip: f32) -> Mat44 {
        let mut projection = self.projection;
        let far = far_clip.max(self.near_clip + 1.0);
        projection[2][2] = -(far + self.near_clip) / (far - self.near_clip);
        projection[2][3] = -2.0 * self.near_clip * far / (far - self.near_clip);
        projection
    }

    pub(crate) fn frustum_for_view(&self, view: &Mat44) -> Frustum {
        self.frustum_for_view_and_projection(view, &self.projection)
    }

    pub(crate) fn frustum_for_view_and_projection(
        &self,
        view: &Mat44,
        projection: &Mat44,
    ) -> Frustum {
        let m = Mat44::multiplied(projection, view);
        let r = m.floats();

        // Row order: [left, right, bottom, top, near, far].
        let raw = [
            [
                r[3][0] + r[0][0],
                r[3][1] + r[0][1],
                r[3][2] + r[0][2],
                r[3][3] + r[0][3],
            ],
            [
                r[3][0] - r[0][0],
                r[3][1] - r[0][1],
                r[3][2] - r[0][2],
                r[3][3] - r[0][3],
            ],
            [
                r[3][0] + r[1][0],
                r[3][1] + r[1][1],
                r[3][2] + r[1][2],
                r[3][3] + r[1][3],
            ],
            [
                r[3][0] - r[1][0],
                r[3][1] - r[1][1],
                r[3][2] - r[1][2],
                r[3][3] - r[1][3],
            ],
            [
                r[3][0] + r[2][0],
                r[3][1] + r[2][1],
                r[3][2] + r[2][2],
                r[3][3] + r[2][3],
            ],
            [
                r[3][0] - r[2][0],
                r[3][1] - r[2][1],
                r[3][2] - r[2][2],
                r[3][3] - r[2][3],
            ],
        ];

        let mut planes = [[0.0f32; 4]; 6];
        for (i, p) in raw.iter().enumerate() {
            let len = (p[0] * p[0] + p[1] * p[1] + p[2] * p[2]).sqrt();
            let inv = if len > f32::EPSILON { 1.0 / len } else { 1.0 };
            planes[i] = [p[0] * inv, p[1] * inv, p[2] * inv, p[3] * inv];
        }
        Frustum { planes }
    }

    fn update_projection_matrix(&mut self) {
        if let Some(height) = self.orthographic_height {
            let mut projection = Mat44::new_zero();
            projection[0][0] = 2. / (height * self.aspect);
            projection[1][1] = 2. / height;
            projection[2][2] = -2. / (self.far_clip - self.near_clip);
            projection[2][3] = -(self.far_clip + self.near_clip) / (self.far_clip - self.near_clip);
            projection[3][3] = 1.;
            self.projection = projection;
            return;
        }
        self.projection = if let Some(half_tan) = self.perspective_half_tan {
            let (horizontal, vertical) = match half_tan {
                PerspectiveHalfTan::Vertical(value) => (value * self.aspect, value),
                PerspectiveHalfTan::LongestAxis(value) if self.aspect >= 1. => {
                    (value, value / self.aspect)
                }
                PerspectiveHalfTan::LongestAxis(value) => (value * self.aspect, value),
                PerspectiveHalfTan::FitHorizontal {
                    half_tan,
                    reference_aspect,
                } if self.aspect <= reference_aspect => (half_tan, half_tan / self.aspect),
                PerspectiveHalfTan::FitHorizontal {
                    half_tan,
                    reference_aspect,
                } => {
                    let vertical = half_tan / reference_aspect;
                    (vertical * self.aspect, vertical)
                }
                PerspectiveHalfTan::FixedAxes(horizontal, vertical) => (horizontal, vertical),
            };
            Self::perspective_matrix(
                1. / horizontal,
                1. / vertical,
                self.near_clip,
                self.far_clip,
            )
        } else {
            Self::generate_projection_matrix(self.fov43, self.aspect, self.near_clip, self.far_clip)
        };
    }

    fn generate_projection_matrix(fov43: f32, aspect: f32, near_clip: f32, far_clip: f32) -> Mat44 {
        let fov = Self::calculate_fov(fov43, aspect);
        let fti = 1. / (fov / 2.).tan();
        Self::perspective_matrix(
            if aspect < 1. { fti / aspect } else { fti },
            if aspect < 1. { fti } else { fti * aspect },
            near_clip,
            far_clip,
        )
    }

    fn perspective_matrix(x: f32, y: f32, near_clip: f32, far_clip: f32) -> Mat44 {
        let mut mat = Mat44::new_zero();
        mat[0][0] = x;
        mat[1][1] = y;
        mat[2][2] = -(far_clip + near_clip) / (far_clip - near_clip);
        mat[2][3] = -2. * near_clip * far_clip / (far_clip - near_clip);
        mat[3][2] = -1.;

        mat
    }

    fn calculate_fov(fov43: f32, aspect: f32) -> f32 {
        if aspect > 1. {
            fov43 / 4. * 3. * aspect
        } else {
            fov43
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn longest_axis_perspective_matches_pal4_field_window_after_resize() {
        let mut camera = Camera::new_with_params(45_f32.to_radians(), 4. / 3., 1., 1500.);
        camera.set_perspective_longest_axis_half_tan(0.5);
        for (aspect, window_x, window_y) in [
            (4. / 3., 0.5, 0.375),
            (16. / 9., 0.5, 0.28125),
            (3. / 4., 0.375, 0.5),
        ] {
            camera.set_aspect(aspect);
            let projection = camera.projection_matrix();
            assert!((1. / projection[0][0] - window_x).abs() < 1e-6);
            assert!((1. / projection[1][1] - window_y).abs() < 1e-6);
            let frustum = camera.frustum();
            let contains = |x: f32, y: f32| {
                frustum
                    .planes
                    .iter()
                    .all(|&[nx, ny, nz, d]| nx * x + ny * y - 100. * nz + d >= 0.)
            };
            assert!(contains(100. * window_x - 0.1, 100. * window_y - 0.1));
            assert!(!contains(100. * window_x + 0.1, 0.));
            assert!(!contains(0., 100. * window_y + 0.1));
        }
    }

    #[test]
    fn fixed_vertical_perspective_matches_renderware_view_window() {
        let mut camera = Camera::new();
        camera.set_perspective_vertical_half_tan(0.375);
        camera.set_clip_planes(10., 3600.);
        for (aspect, expected_x) in [(1280. / 720., 1.5), (1280. / 800., 5. / 3.)] {
            camera.set_aspect(aspect);
            let p = camera.projection_matrix();
            assert!((p[0][0] - expected_x).abs() < 1e-6);
            assert!((p[1][1] - 8. / 3.).abs() < 1e-6);
            for (depth, expected_z) in [(10., -1.), (3600., 1.)] {
                assert!(((p[2][2] * -depth + p[2][3]) / depth - expected_z).abs() < 1e-6);
            }
        }
        camera.set_fov43(0.5);
        assert!((camera.projection_matrix()[1][1] - 8. / 3.).abs() > 0.1);
    }

    #[test]
    fn fixed_perspective_axes_survive_aspect_changes_and_yield_to_vertical_mode() {
        let mut camera = Camera::new();
        camera.set_perspective_half_tans(0.625, 0.25);
        for aspect in [4. / 3., 16. / 9.] {
            camera.set_aspect(aspect);
            let projection = camera.projection_matrix();
            assert!((projection[0][0] - 1.6).abs() < 1e-6);
            assert_eq!(projection[1][1], 4.);
        }
        camera.set_perspective_vertical_half_tan(0.25);
        assert_eq!(camera.projection_matrix()[0][0], 2.25);
    }

    #[test]
    fn orthographic_projection_preserves_span_on_resize_and_can_return_to_perspective() {
        let mut camera = Camera::new_with_params(0.5, 4. / 3., 10., 100.);
        camera.set_orthographic(240.);
        let p = camera.projection_matrix();
        assert!((p[0][0] * 160. - 1.).abs() < 1e-6);
        assert!((p[1][1] * 120. - 1.).abs() < 1e-6);
        assert!((p[2][2] * -10. + p[2][3] + 1.).abs() < 1e-6);
        assert!((p[2][2] * -100. + p[2][3] - 1.).abs() < 1e-6);
        assert_eq!(p[3][3], 1.);
        camera.set_aspect(2.);
        let p = camera.projection_matrix();
        assert!((p[0][0] * 240. - 1.).abs() < 1e-6);
        assert!((p[1][1] * 120. - 1.).abs() < 1e-6);
        camera.set_fov43(0.5);
        assert_eq!(camera.projection_matrix()[3][2], -1.);
        assert_eq!(camera.projection_matrix()[3][3], 0.);
    }
}
