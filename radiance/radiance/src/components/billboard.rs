//! Camera-facing billboard component and generic pose hook.
//!
//! Game-specific billboard policies (such as foliage wind sway, crown lighting,
//! or light-facing shadow poses) implement [`BillboardPolicy`] outside
//! `radiance` and attach via [`BillboardComponent::with_policy`].

use std::sync::atomic::{AtomicU32, Ordering};

use crosscom::ComRc;

use crate::comdef::{IBillboardComponentImpl, IComponentImpl, IEntity};
use crate::math::{Mat44, Vec3};

ComObject_BillboardComponent!(super::BillboardComponent);

// Process-global "current camera position", written once per frame by
// `CoreRadianceEngine::update` and read by billboard/skybox/distance-cull
// components. Stored as three bit-cast `f32`s so reads/writes are lock-free;
// the one-frame staleness is imperceptible for billboarding.
static CAM_X: AtomicU32 = AtomicU32::new(0);
static CAM_Y: AtomicU32 = AtomicU32::new(0);
static CAM_Z: AtomicU32 = AtomicU32::new(0);

/// Publish the active camera world position for billboard components to
/// consume. Called once per frame by the engine update loop.
pub fn set_camera_position(p: Vec3) {
    CAM_X.store(p.x.to_bits(), Ordering::Relaxed);
    CAM_Y.store(p.y.to_bits(), Ordering::Relaxed);
    CAM_Z.store(p.z.to_bits(), Ordering::Relaxed);
}

/// The most recently published camera world position.
pub fn camera_position() -> Vec3 {
    Vec3::new(
        f32::from_bits(CAM_X.load(Ordering::Relaxed)),
        f32::from_bits(CAM_Y.load(Ordering::Relaxed)),
        f32::from_bits(CAM_Z.load(Ordering::Relaxed)),
    )
}

/// Camera-independent shadow caster orientation for a billboard quad. Keeps
/// the card flat in the parent's frame at the entity's world position, scaled
/// to match the visible card's in-plane basis norm.
pub fn billboard_shadow_matrix(world: &Mat44, local: &Mat44) -> Mat44 {
    let Some(local_inv) = affine_inverse(local) else {
        return world.clone();
    };
    let mut shadow = Mat44::multiplied(world, &local_inv);
    let wf = world.floats();
    let s = (wf[0][0] * wf[0][0] + wf[1][0] * wf[1][0] + wf[2][0] * wf[2][0]).sqrt();
    let sf = shadow.floats_mut();
    let cur = (sf[0][0] * sf[0][0] + sf[1][0] * sf[1][0] + sf[2][0] * sf[2][0]).sqrt();
    if cur > 1e-6 && s > 1e-6 {
        let k = s / cur;
        for r in 0..3 {
            for c in 0..3 {
                sf[r][c] *= k;
            }
        }
    }
    let s = shadow.floats_mut();
    s[0][3] = wf[0][3];
    s[1][3] = wf[1][3];
    s[2][3] = wf[2][3];
    shadow
}

/// Per-instance vertex wind parameters passed to instance UBOs.
#[derive(Clone, Copy)]
pub struct TreeWind {
    pub root: Vec3,
    pub anchor_extent: f32,
    pub direction: Vec3,
}

/// Per-frame render and shadow poses produced by a [`BillboardPolicy`].
#[derive(Clone, Copy)]
pub struct BillboardRenderPose {
    pub visible_world: Mat44,
    pub shadow_world: Mat44,
    pub crown_direction: Vec3,
    pub static_lod: bool,
    pub visible_wind: Option<TreeWind>,
    pub shadow_wind: Option<TreeWind>,
}

/// Pluggable game-side policy controlling a [`BillboardComponent`]'s tick and
/// per-pass (color + shadow) matrices.
pub trait BillboardPolicy: 'static {
    fn on_updating(&self, entity: &ComRc<IEntity>, delta_sec: f32);
    fn render_pose(
        &self,
        world: &Mat44,
        local: &Mat44,
        camera: &Mat44,
        light: Option<&Mat44>,
    ) -> BillboardRenderPose;
}

pub struct BillboardComponent {
    entity: ComRc<IEntity>,
    policy: Box<dyn BillboardPolicy>,
}

impl BillboardComponent {
    pub fn with_policy(
        entity: ComRc<IEntity>,
        policy: Box<dyn BillboardPolicy>,
    ) -> ComRc<crate::comdef::IBillboardComponent> {
        ComRc::from_object(Self { entity, policy })
    }

    pub(crate) fn render_pose(
        &self,
        world: &Mat44,
        local: &Mat44,
        camera: &Mat44,
        light: Option<&Mat44>,
    ) -> BillboardRenderPose {
        self.policy.render_pose(world, local, camera, light)
    }
}

impl IBillboardComponentImpl for BillboardComponent {}

impl IComponentImpl for BillboardComponent {
    fn on_loading(&self) -> crosscom::Void {
        self.policy.on_updating(&self.entity, 0.0);
    }

    fn on_updating(&self, delta_sec: f32) -> crosscom::Void {
        self.policy.on_updating(&self.entity, delta_sec);
    }

    fn on_unloading(&self) {}
}

/// General inverse of an affine 4x4 matrix (arbitrary invertible 3x3
/// linear part + translation), unlike [`Mat44::inversed`] which assumes
/// a pure rotation. Returns `None` if the linear part is singular.
pub fn affine_inverse(m: &Mat44) -> Option<Mat44> {
    let a = m.floats();
    // 3x3 cofactor inverse of the linear part.
    let c00 = a[1][1] * a[2][2] - a[1][2] * a[2][1];
    let c01 = a[1][0] * a[2][2] - a[1][2] * a[2][0];
    let c02 = a[1][0] * a[2][1] - a[1][1] * a[2][0];
    let det = a[0][0] * c00 - a[0][1] * c01 + a[0][2] * c02;
    if det.abs() < 1e-9 {
        return None;
    }
    let inv_det = 1.0 / det;

    // inv3[i][j] = cofactor(j,i) / det (adjugate transpose).
    let inv3 = [
        [
            c00 * inv_det,
            -(a[0][1] * a[2][2] - a[0][2] * a[2][1]) * inv_det,
            (a[0][1] * a[1][2] - a[0][2] * a[1][1]) * inv_det,
        ],
        [
            -c01 * inv_det,
            (a[0][0] * a[2][2] - a[0][2] * a[2][0]) * inv_det,
            -(a[0][0] * a[1][2] - a[0][2] * a[1][0]) * inv_det,
        ],
        [
            c02 * inv_det,
            -(a[0][0] * a[2][1] - a[0][1] * a[2][0]) * inv_det,
            (a[0][0] * a[1][1] - a[0][1] * a[1][0]) * inv_det,
        ],
    ];

    let t = [a[0][3], a[1][3], a[2][3]];
    let mut out = Mat44::new_identity();
    {
        let o = out.floats_mut();
        for i in 0..3 {
            for j in 0..3 {
                o[i][j] = inv3[i][j];
            }
            o[i][3] = -(inv3[i][0] * t[0] + inv3[i][1] * t[1] + inv3[i][2] * t[2]);
        }
        o[3] = [0.0, 0.0, 0.0, 1.0];
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mat(rows: [[f32; 4]; 4]) -> Mat44 {
        let mut m = Mat44::new_identity();
        *m.floats_mut() = rows;
        m
    }

    // The shadow caster matrix keeps the leaf at its world position but flat
    // in the parent's frame, so it is independent of camera position.
    #[test]
    fn shadow_matrix_is_camera_independent_and_anchored() {
        let parent = mat([
            [1.0, 0.0, 0.0, 100.0],
            [0.0, 1.0, 0.0, 10.0],
            [0.0, 0.0, 1.0, 0.0],
            [0.0, 0.0, 0.0, 1.0],
        ]);
        let local = mat([
            [1.0, 0.0, 0.0, 5.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 7.0],
            [0.0, 0.0, 0.0, 1.0],
        ]);
        let world = Mat44::multiplied(&parent, &local);
        // Two different camera-facing leaf locals must yield the same anchor.
        let s = billboard_shadow_matrix(&world, &local);
        let f = s.floats();
        let wf = world.floats();
        assert!((f[0][3] - wf[0][3]).abs() < 1e-3);
        assert!((f[1][3] - wf[1][3]).abs() < 1e-3);
        assert!((f[2][3] - wf[2][3]).abs() < 1e-3);
        // Flat in parent frame: identity rotation preserves the authored
        // local +Y quad normal, so the card lies flat.
        assert!(f[1][1].abs() > 0.99);
    }

    #[test]
    fn affine_inverse_round_trips_scaled_matrix() {
        let m = mat([
            [2.0, 0.0, 0.0, 5.0],
            [0.0, 3.0, 0.0, -2.0],
            [0.0, 0.0, 0.5, 9.0],
            [0.0, 0.0, 0.0, 1.0],
        ]);
        let inv = affine_inverse(&m).unwrap();
        let id = Mat44::multiplied(&m, &inv);
        let f = id.floats();
        for i in 0..4 {
            for j in 0..4 {
                let expect = if i == j { 1.0 } else { 0.0 };
                assert!((f[i][j] - expect).abs() < 1e-4, "({i},{j}) = {}", f[i][j]);
            }
        }
    }
}
