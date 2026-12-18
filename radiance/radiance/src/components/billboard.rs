//! Camera-facing billboard component.
//!
//! Generated PAL5 leaf cards retain their authored anchors and expand in
//! the active render view. Legacy cards face the camera cylindrically by
//! updating their local transform during the scene tick.

use std::cell::Cell;
use std::sync::atomic::{AtomicU32, Ordering};

use crosscom::ComRc;

use crate::comdef::{IBillboardComponentImpl, IComponentImpl, IEntity, IEntityExt};
use crate::math::{Mat44, Vec3};

ComObject_BillboardComponent!(super::BillboardComponent);

/// Legacy multiplier for authored cards without a resolved foliage sprite.
fn billboard_size_gain() -> f32 {
    use std::sync::OnceLock;
    static GAIN: OnceLock<f32> = OnceLock::new();
    *GAIN.get_or_init(|| {
        std::env::var("PAL5_LEAF_SIZE_GAIN")
            .ok()
            .and_then(|s| s.parse().ok())
            .filter(|v: &f32| *v > 0.0)
            .unwrap_or(4.0)
    })
}

// Process-global "current camera position", written once per frame by
// `CoreRadianceEngine::update` and read by every billboard's
// `on_updating`. Stored as three bit-cast `f32`s so reads/writes are
// lock-free; the one-frame staleness is imperceptible for billboarding.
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

/// Camera-independent shadow caster orientation for a billboard leaf. The
/// visible card faces the camera (so its shadow rectangle would yaw as the
/// camera moves); for shadows we instead keep the card flat in the parent's
/// frame at the leaf's world position, so the sun casts a stable, textured
/// footprint that doesn't track the camera. `world`/`local` are the leaf's
/// current matrices; returns the matrix the shadow pass should use.
pub fn billboard_shadow_matrix(world: &Mat44, local: &Mat44) -> Mat44 {
    let Some(local_inv) = affine_inverse(local) else {
        return world.clone();
    };
    // parentWorld = world * inverse(local) — the un-billboarded frame.
    let mut shadow = Mat44::multiplied(world, &local_inv);
    let wf = world.floats();
    // The visible card carries its in-plane size in the world matrix's basis
    // columns (e_x -> right*s, e_z -> up*s, see `billboard_local_matrix`), so
    // s = |col0|. The parent frame only carries the tree's node scale, which is
    // far smaller than the leaf card, so the shadow would be tiny. Re-scale the
    // flat caster's linear part to that same `s` so the footprint matches the
    // rendered leaf.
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
    // Re-anchor at the leaf's world position so the flat card stays put.
    let s = shadow.floats_mut();
    s[0][3] = wf[0][3];
    s[1][3] = wf[1][3];
    s[2][3] = wf[2][3];
    shadow
}

pub struct BillboardComponent {
    entity: ComRc<IEntity>,
    scale: CardScale,
    /// Authored local translation captured once on first tick so wind sway
    /// oscillates around the true canopy anchor without drifting.
    base_local_pos: Cell<Option<Vec3>>,
    /// Elapsed wind clock (seconds) driving PAL5 `tree.vsh` dual-harmonic sway.
    wind_time: Cell<f32>,
    /// Tree origin in the leaf parent's bind space, plus a world-space lift.
    crown: Option<(Vec3, f32)>,
    static_lod: bool,
}

#[derive(Clone, Copy)]
enum CardScale {
    ParentRelative(f32),
    World(f32),
}

#[derive(Clone, Copy)]
pub(crate) struct TreeWind {
    pub root: Vec3,
    pub anchor_extent: f32,
    pub direction: Vec3,
}

impl BillboardComponent {
    /// `scale_pct` is the PAL5 `{s<pct>}` value (`100` = neutral).
    pub fn create(
        entity: ComRc<IEntity>,
        scale_pct: f32,
        crown: Option<(Mat44, f32)>,
        static_lod: bool,
        placement_height_scale: Option<f32>,
    ) -> ComRc<crate::comdef::IBillboardComponent> {
        let fraction = scale_pct / 100.0;
        ComRc::from_object(Self {
            entity,
            // Retail sizes the square card by the tree placement's Y scale,
            // not by its width/depth or by the DFF marker dimensions.
            scale: match placement_height_scale {
                Some(height) => CardScale::World(fraction * height.abs()),
                None => CardScale::ParentRelative(fraction * billboard_size_gain()),
            },
            base_local_pos: Cell::new(None),
            wind_time: Cell::new(0.0),
            static_lod,
            crown: crown.and_then(|(parent_to_tree, lift)| {
                let inv = affine_inverse(&parent_to_tree)?;
                Some((Vec3::crossed_mat(&Vec3::new(0.0, 0.0, 0.0), &inv), lift))
            }),
        })
    }

    pub(crate) fn crown_direction(&self, world: &Mat44, local: &Mat44) -> Option<Vec3> {
        let (origin, lift) = self.crown?;
        crown_direction(world, local, self.anchor_in_parent(local)?, origin, lift)
    }

    fn anchor_in_parent(&self, local: &Mat44) -> Option<Vec3> {
        self.base_local_pos
            .get()
            .or_else(|| matches!(self.scale, CardScale::World(_)).then(|| matrix_column(local, 3)))
    }

    pub(crate) fn static_lod(&self) -> bool {
        self.static_lod
    }

    pub(crate) fn vertex_wind(
        &self,
        world: &Mat44,
        local: &Mat44,
        card: &Mat44,
    ) -> Option<TreeWind> {
        if self.static_lod {
            return None;
        }
        let (root, _) = self.crown?;
        let parent = Mat44::multiplied(world, &affine_inverse(local)?);
        let root = Vec3::crossed_mat(&root, &parent);
        let anchor = Vec3::crossed_mat(&self.anchor_in_parent(local)?, &parent);
        let offset = Vec3::sub(&anchor, &root);
        let (x, y) = tree_waves(root, offset, self.wind_time.get(), f32::cos);
        let right = Vec3::normalized(&Vec3::new(card[0][0], card[1][0], card[2][0]));
        let up = Vec3::normalized(&Vec3::new(card[0][2], card[1][2], card[2][2]));
        Some(TreeWind {
            root,
            anchor_extent: 0.5 * offset.x.abs() + offset.y.abs(),
            direction: Vec3::add(
                &Vec3::scalar_mul(x * 0.01, &right),
                &Vec3::scalar_mul(y * 0.01, &up),
            ),
        })
    }

    pub(crate) fn view_matrix(&self, world: &Mat44, local: &Mat44, camera: &Mat44) -> Mat44 {
        self.generated_card(world, local, camera).unwrap_or(*world)
    }

    fn generated_card(&self, world: &Mat44, local: &Mat44, view_to_world: &Mat44) -> Option<Mat44> {
        let CardScale::World(scale) = self.scale else {
            return None;
        };
        let anchor = matrix_column(world, 3);
        let wind = self
            .crown
            .filter(|_| !self.static_lod)
            .and_then(|(root, _)| {
                let parent = Mat44::multiplied(world, &affine_inverse(local)?);
                Some((Vec3::crossed_mat(&root, &parent), self.wind_time.get()))
            });
        // Both retail tree passes expand in their own camera's view plane
        // with reversed right; the basis is shared by all cards in a draw.
        Some(face_card(view_to_world, anchor, [scale; 2], wind, true))
    }

    pub(crate) fn shadow_matrix(&self, world: &Mat44, local: &Mat44, light: &Mat44) -> Mat44 {
        if let Some(card) = self.generated_card(world, local, light) {
            return card;
        }
        let Some((root, _)) = self.crown else {
            return billboard_shadow_matrix(world, local);
        };
        let Some((anchor, local_inv)) = self.base_local_pos.get().zip(affine_inverse(local)) else {
            return billboard_shadow_matrix(world, local);
        };
        let parent = Mat44::multiplied(world, &local_inv);
        let anchor = Vec3::crossed_mat(&anchor, &parent);
        let root = Vec3::crossed_mat(&root, &parent);
        let wind = (!self.static_lod).then_some((root, self.wind_time.get()));
        let size = [
            matrix_column(world, 0).norm(),
            matrix_column(world, 2).norm(),
        ];
        face_card(light, anchor, size, wind, false)
    }

    fn apply(&self, delta_sec: f32) {
        let t = self.wind_time.get() + delta_sec.max(0.0);
        self.wind_time.set(t);
        if cfg!(vulkan) && matches!(self.scale, CardScale::World(_)) {
            return;
        }
        let cam = camera_position();
        let world = self.entity.world_transform().matrix().clone();
        let local = self.entity.transform().borrow().matrix().clone();
        let base_local = match self.base_local_pos.get() {
            Some(p) => p,
            None => {
                let lf = local.floats();
                let p = Vec3::new(lf[0][3], lf[1][3], lf[2][3]);
                self.base_local_pos.set(Some(p));
                p
            }
        };
        if let Some(m) = billboard_local_matrix_with_wind(
            &world,
            &local,
            cam,
            self.scale,
            (!self.static_lod).then_some(base_local),
            t,
            self.crown.map(|(origin, _)| origin),
        ) {
            self.entity.transform().borrow_mut().set_matrix(m);
        }
    }
}

fn matrix_column(m: &Mat44, column: usize) -> Vec3 {
    Vec3::new(m[0][column], m[1][column], m[2][column])
}

fn face_card(
    view_to_world: &Mat44,
    anchor: Vec3,
    size: [f32; 2],
    wind: Option<(Vec3, f32)>,
    flip_x: bool,
) -> Mat44 {
    let right = Vec3::scalar_mul(
        if flip_x { -1.0 } else { 1.0 },
        &matrix_column(view_to_world, 0),
    );
    let up = matrix_column(view_to_world, 1);
    let normal = matrix_column(view_to_world, 2);
    let p = if let Some((root, time)) = wind {
        let offset = Vec3::sub(&anchor, &root);
        let (x, y) = tree_wind(root, offset, offset, time, 1.0, f32::cos);
        Vec3::add(
            &Vec3::add(&anchor, &Vec3::scalar_mul(x, &right)),
            &Vec3::scalar_mul(y, &up),
        )
    } else {
        anchor
    };
    let right = Vec3::scalar_mul(size[0], &right);
    let up = Vec3::scalar_mul(size[1], &up);
    let mut card = Mat44::new_identity();
    *card.floats_mut() = [
        [right.x, normal.x, up.x, p.x],
        [right.y, normal.y, up.y, p.y],
        [right.z, normal.z, up.z, p.z],
        [0.0, 0.0, 0.0, 1.0],
    ];
    card
}

fn tree_wind(
    root: Vec3,
    offset: Vec3,
    phase_offset: Vec3,
    time: f32,
    gain: f32,
    shifted_wave: fn(f32) -> f32,
) -> (f32, f32) {
    let extent = (0.5 * offset.x.abs() + offset.y.abs()) * 0.01 * gain;
    let (x, y) = tree_waves(root, phase_offset, time, shifted_wave);
    (x * extent, y * extent)
}

fn tree_waves(
    root: Vec3,
    phase_offset: Vec3,
    time: f32,
    shifted_wave: fn(f32) -> f32,
) -> (f32, f32) {
    let tree_phase = (root.x + root.z) * 0.017;
    let leaf_phase = phase_offset.x * 0.13 + phase_offset.y * 0.19 + phase_offset.z * 0.23;
    let p1 = time * 1.4 + tree_phase;
    let p2 = time * 2.7 + leaf_phase;
    (
        p1.cos() * 0.688 + p2.cos() * 0.45,
        shifted_wave(p1 + 0.5) * 0.688 + shifted_wave(p2 + 0.5) * 0.45,
    )
}

fn crown_direction(
    world: &Mat44,
    local: &Mat44,
    leaf_anchor: Vec3,
    tree_origin: Vec3,
    lift: f32,
) -> Option<Vec3> {
    let parent = Mat44::multiplied(world, &affine_inverse(local)?);
    let leaf = Vec3::crossed_mat(&leaf_anchor, &parent);
    let root = Vec3::crossed_mat(&tree_origin, &parent);
    let direction = Vec3::new(leaf.x - root.x, leaf.y - root.y + lift, leaf.z - root.z);
    let len = direction.norm();
    (len.is_finite() && len > 1e-4).then(|| Vec3::normalized(&direction))
}

impl IBillboardComponentImpl for BillboardComponent {}

impl IComponentImpl for BillboardComponent {
    fn on_loading(&self) -> crosscom::Void {
        self.apply(0.0);
    }

    fn on_updating(&self, delta_sec: f32) -> crosscom::Void {
        self.apply(delta_sec);
    }

    fn on_unloading(&self) {}
}

/// Compute the new *local* transform matrix that makes a local-XZ quad
/// (normal `+Y`) face `cam`, scaled in-plane by `scale`, given the
/// entity's current `world` and `local` matrices. Returns `None` when
/// the geometry is degenerate (camera coincident with the quad),
/// leaving the transform untouched.
///
/// We want the leaf's *world* transform to have an exact camera-facing
/// orientation `rw` at the leaf's current world position `P`, regardless
/// of the parent's rotation **or (non-uniform) scale**. With
/// `world = parentWorld * local`, the local matrix that achieves a
/// chosen `desiredWorld` is `local = parentWorld⁻¹ · desiredWorld`,
/// where `parentWorld = world · local⁻¹`. Using the *full* parent
/// inverse (not just a rotation transpose) is what cancels the parent's
/// non-uniform scale — otherwise it shears the card's normal off the
/// camera direction.
#[cfg_attr(not(test), allow(dead_code))]
fn billboard_local_matrix(world: &Mat44, local: &Mat44, cam: Vec3, scale: f32) -> Option<Mat44> {
    billboard_local_matrix_with_wind(
        world,
        local,
        cam,
        CardScale::ParentRelative(scale),
        None,
        0.0,
        None,
    )
}

/// Like [`billboard_local_matrix`], plus optional PAL5 `tree.vsh` dual-harmonic
/// wind sway around `base_local_pos` (anchored in parent space so the leaf
/// never drifts across frames).
fn billboard_local_matrix_with_wind(
    world: &Mat44,
    local: &Mat44,
    cam: Vec3,
    scale: CardScale,
    base_local_pos: Option<Vec3>,
    wind_time: f32,
    tree_origin_in_parent: Option<Vec3>,
) -> Option<Mat44> {
    // parentWorld = world * inverse(local). Both the parent (tree node
    // scale) and `local` (which, after the first billboard frame,
    // carries this card's in-plane scale) have non-rotation linear
    // parts, so both need the *true* affine inverse — `Mat44::inversed`
    // assumes a pure rotation and would feed scale error back each frame
    // until the transform blows up to NaN.
    let local_inv = affine_inverse(local)?;
    let parent_world = Mat44::multiplied(world, &local_inv);
    let parent_inv = affine_inverse(&parent_world)?;

    let pf = parent_world.floats();
    let p_base = match base_local_pos {
        Some(bl) => Vec3::new(
            pf[0][0] * bl.x + pf[0][1] * bl.y + pf[0][2] * bl.z + pf[0][3],
            pf[1][0] * bl.x + pf[1][1] * bl.y + pf[1][2] * bl.z + pf[1][3],
            pf[2][0] * bl.x + pf[2][1] * bl.y + pf[2][2] * bl.z + pf[2][3],
        ),
        None => {
            let wf = world.floats();
            Vec3::new(wf[0][3], wf[1][3], wf[2][3])
        }
    };

    let to_cam = Vec3::sub(&cam, &p_base);
    // Cylindrical billboard: the card stays vertical (its `up` is
    // world-up) and only yaws about the vertical axis to face the
    // camera horizontally — the natural look for upright tree foliage.
    let mut horiz = Vec3::new(to_cam.x, 0.0, to_cam.z);
    if horiz.norm() < 1e-4 {
        horiz = Vec3::new(0.0, 0.0, 1.0);
    }
    let d = Vec3::normalized(&horiz); // quad normal (local +Y) -> camera (horizontal)
    let up = Vec3::UP; // local +Z -> world up
    let right = Vec3::normalized(&Vec3::cross(&up, &d)); // local +X

    // Authored fallback cards retain uniform parent scale without inheriting shear.
    let col_norm =
        |c: usize| (pf[0][c] * pf[0][c] + pf[1][c] * pf[1][c] + pf[2][c] * pf[2][c]).sqrt();
    let parent_scale = (col_norm(0) * col_norm(1) * col_norm(2)).cbrt().max(1e-4);
    let s = match scale {
        CardScale::ParentRelative(factor) => factor * parent_scale,
        CardScale::World(factor) => factor,
    };

    // PAL5 `tree.vsh` dual-harmonic wind sway in billboard (right, up) space:
    //   extent = (0.5 * |leaf.x - tree.x| + |leaf.y - tree.y|) * 0.01
    //   amps from `kuangfengzhai` capture `c15 = (phase1, 0.688, phase2, 0.45)`.
    let p = if let Some(bl) = base_local_pos {
        let tree = tree_origin_in_parent
            .map(|origin| Vec3::crossed_mat(&origin, &parent_world))
            .unwrap_or_else(|| Vec3::new(pf[0][3], pf[1][3], pf[2][3]));
        let offset = Vec3::sub(&p_base, &tree);
        let (sway_x, sway_y) = if tree_origin_in_parent.is_some() {
            tree_wind(tree, offset, offset, wind_time, 1.0, f32::cos)
        } else {
            tree_wind(tree, offset, bl, wind_time, parent_scale, f32::sin)
        };
        Vec3::new(
            p_base.x + right.x * sway_x + up.x * sway_y,
            p_base.y + right.y * sway_x + up.y * sway_y,
            p_base.z + right.z * sway_x + up.z * sway_y,
        )
    } else {
        p_base
    };

    // Desired *world* transform: basis columns are the images of the
    // local axes (e_x -> right*s, e_y -> d, e_z -> up*s) and the
    // translation keeps the leaf at its current (swayed) world position `P`.
    let mut desired_world = Mat44::new_identity();
    {
        let o = desired_world.floats_mut();
        o[0] = [right.x * s, d.x, up.x * s, p.x];
        o[1] = [right.y * s, d.y, up.y * s, p.y];
        o[2] = [right.z * s, d.z, up.z * s, p.z];
        o[3] = [0.0, 0.0, 0.0, 1.0];
    }

    let out = Mat44::multiplied(&parent_inv, &desired_world);
    Some(out)
}

/// General inverse of an affine 4x4 matrix (arbitrary invertible 3x3
/// linear part + translation), unlike [`Mat44::inversed`] which assumes
/// a pure rotation. Returns `None` if the linear part is singular.
fn affine_inverse(m: &Mat44) -> Option<Mat44> {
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

    #[test]
    fn pal5_generated_card_uses_height_scale_for_color_and_shadow() {
        let parent = mat([
            [1., 0., 0., 4000.],
            [0., 1.4, 0., 600.],
            [0., 0., 1., 2500.],
            [0., 0., 0., 1.],
        ]);
        let mut local = Mat44::new_identity();
        local[1][3] = 100.;
        let entity = crate::scene::CoreEntity::create("leaf".into(), true);
        let component = BillboardComponent::create(
            entity,
            68.,
            Some((Mat44::new_identity(), 20.)),
            true,
            Some(1.4),
        );
        let component = component.inner::<BillboardComponent>();
        let world = Mat44::multiplied(&parent, &local);
        let visible = component.view_matrix(&world, &local, &Mat44::new_identity());
        let shadow = component.shadow_matrix(&world, &local, &Mat44::new_identity());
        for card in [&visible, &shadow] {
            for axis in [0, 2] {
                let width = 200. * Vec3::new(card[0][axis], card[1][axis], card[2][axis]).norm();
                assert!((width - 190.4).abs() < 1e-3);
            }
            for row in 0..3 {
                assert!((card[row][3] - world[row][3]).abs() < 1e-3);
            }
        }
    }

    #[test]
    fn pal5_generated_cards_match_retail_color_and_shadow_axes_at_different_anchors() {
        // Basis recovered from the Kuangfengzhai leaf draw's view projection.
        let camera = mat([
            [0.998193, -0.033171, 0.050111, 3702.041],
            [0.0, 0.833866, 0.551966, 723.919],
            [-0.060095, -0.550969, 0.832359, 3233.151],
            [0., 0., 0., 1.],
        ]);
        let expected = [
            Vec3::new(-0.998275, 0., 0.060100),
            Vec3::new(0.050113, 0.551979, 0.832378),
            Vec3::new(-0.033173, 0.833916, -0.551001),
        ];
        let light = mat([
            [0.754709, -0.636571, 0.158715, 0.],
            [0.0, 0.241922, 0.970296, 0.],
            [-0.656059, -0.732291, 0.182581, 0.],
            [0., 0., 0., 1.],
        ]);
        let shadow_expected = [
            Vec3::new(-0.754709, 0., 0.656059),
            Vec3::new(0.158715, 0.970296, 0.182581),
            Vec3::new(-0.636571, 0.241922, -0.732291),
        ];
        let entity = crate::scene::CoreEntity::create("leaf".into(), true);
        let component = BillboardComponent::create(entity, 100., None, true, Some(1.));
        let component = component.inner::<BillboardComponent>();
        for anchor in [
            Vec3::new(3257.57, 944.33, 2569.64),
            Vec3::new(4296.91, 814.26, 2835.92),
        ] {
            let mut world = Mat44::new_identity();
            world[0][3] = anchor.x;
            world[1][3] = anchor.y;
            world[2][3] = anchor.z;
            for (card, axes) in [
                (component.view_matrix(&world, &world, &camera), &expected),
                (
                    component.shadow_matrix(&world, &world, &light),
                    &shadow_expected,
                ),
            ] {
                assert!(Vec3::sub(&matrix_column(&card, 3), &anchor).norm() < 1e-4);
                for (i, expected) in axes.iter().enumerate() {
                    assert!(Vec3::sub(&matrix_column(&card, i), expected).norm() < 1e-4);
                }
            }
        }
    }

    #[test]
    fn pal5_generated_card_wind_uses_each_pass_plane() {
        let entity = crate::scene::CoreEntity::create("leaf".into(), true);
        let component = BillboardComponent::create(
            entity,
            100.,
            Some((Mat44::new_identity(), 20.)),
            false,
            Some(1.),
        );
        let component = component.inner::<BillboardComponent>();
        component.wind_time.set(1.);
        let anchor = Vec3::new(25., 100., 0.);
        let mut leaf = crate::math::Transform::new();
        leaf.set_position(&anchor);
        let world = leaf.matrix();
        let mut light = crate::math::Transform::new();
        light
            .set_position(&Vec3::new(1., 2., 3.))
            .look_at(&Vec3::new_zeros());
        let color = component.view_matrix(world, world, &Mat44::new_identity());
        let shadow = component.shadow_matrix(world, world, light.matrix());
        for card in [&color, &shadow] {
            let wind = component.vertex_wind(world, world, card).unwrap();
            let displacement = Vec3::sub(&matrix_column(card, 3), &anchor);
            assert!(displacement.norm() > 0.1);
            assert!(Vec3::dot(&displacement, &matrix_column(card, 1)).abs() < 1e-4);
            let expected = Vec3::scalar_mul(wind.anchor_extent, &wind.direction);
            assert!(Vec3::sub(&displacement, &expected).norm() < 1e-4);
        }
        assert!(Vec3::sub(&matrix_column(&color, 3), &matrix_column(&shadow, 3)).norm() > 1e-3);
    }

    #[test]
    fn pal5_shadow_faces_light_ignores_camera_sway_and_uses_tree_lod() {
        let anchor = Vec3::new(0., 100., 0.);
        let authored = mat([
            [1., 0., 0., 0.],
            [0., 1., 0., anchor.y],
            [0., 0., 1., 0.],
            [0., 0., 0., 1.],
        ]);
        let sun = Vec3::normalized(&Vec3::new(1., 2., 3.));
        let mut light = crate::math::Transform::new();
        light.set_position(&sun).look_at(&Vec3::new_zeros());
        let full = BillboardComponent {
            entity: crate::scene::CoreEntity::create("leaf".into(), true),
            scale: CardScale::ParentRelative(2.),
            base_local_pos: Cell::new(Some(anchor)),
            wind_time: Cell::new(0.0),
            crown: Some((Vec3::new_zeros(), 20.)),
            static_lod: false,
        };
        let visible = |cam| {
            billboard_local_matrix_with_wind(
                &authored,
                &authored,
                cam,
                full.scale,
                Some(anchor),
                0.0,
                Some(Vec3::new_zeros()),
            )
            .unwrap()
        };
        let a = visible(Vec3::new(200., 100., 0.));
        let b = visible(Vec3::new(0., 100., 200.));
        let shadow_a = full.shadow_matrix(&a, &a, light.matrix());
        let shadow_b = full.shadow_matrix(&b, &b, light.matrix());
        for r in 0..3 {
            for c in 0..4 {
                assert!((shadow_a[r][c] - shadow_b[r][c]).abs() < 1e-4);
            }
        }
        let normal = Vec3::new(shadow_a[0][1], shadow_a[1][1], shadow_a[2][1]);
        assert!(Vec3::sub(&normal, &sun).norm() < 1e-4);
        assert!(
            (Vec3::new(shadow_a[0][0], shadow_a[1][0], shadow_a[2][0]).norm() - 2.).abs() < 1e-4
        );
        let pos = |m: &Mat44| Vec3::new(m[0][3], m[1][3], m[2][3]);
        let sway = Vec3::sub(&pos(&shadow_a), &anchor);
        assert!(sway.norm() > 0.2 && Vec3::dot(&sway, &sun).abs() < 1e-4);
        for (card, displacement) in [(&a, Vec3::sub(&pos(&a), &anchor)), (&shadow_a, sway)] {
            let wind = full.vertex_wind(&a, &a, card).unwrap();
            let anchor_displacement = Vec3::scalar_mul(wind.anchor_extent, &wind.direction);
            assert!(Vec3::sub(&anchor_displacement, &displacement).norm() < 1e-4);
        }
        full.wind_time.set(1.0);
        let later = full.shadow_matrix(&a, &a, light.matrix());
        assert!(Vec3::sub(&pos(&later), &pos(&shadow_a)).norm() > 0.1);
        let lod = BillboardComponent {
            static_lod: true,
            ..full
        };
        assert!(lod.vertex_wind(&a, &a, &a).is_none());
        assert!(Vec3::sub(&pos(&lod.shadow_matrix(&a, &a, light.matrix())), &anchor).norm() < 1e-4);
    }

    #[test]
    fn pal5_leaf_sway_is_invariant_to_an_intermediate_frame() {
        let render = |parent_y, parent_scale, anchor_y, root_y| {
            let mut parent = Mat44::new_identity();
            parent[1][3] = parent_y;
            for axis in 0..3 {
                parent[axis][axis] = parent_scale;
            }
            let mut local = Mat44::new_identity();
            local[1][3] = anchor_y;
            let world = Mat44::multiplied(&parent, &local);
            let local = billboard_local_matrix_with_wind(
                &world,
                &local,
                Vec3::new(0.0, 0.0, 100.0),
                CardScale::ParentRelative(1.0),
                Some(Vec3::new(0.0, anchor_y, 0.0)),
                1.25,
                Some(Vec3::new(0.0, root_y, 0.0)),
            )
            .unwrap();
            Mat44::multiplied(&parent, &local)
        };
        let direct = render(0.0, 1.0, 100.0, 0.0);
        let nested = render(100.0, 2.0, 0.0, -50.0);
        assert!((direct[0][3].abs() + (direct[1][3] - 100.0).abs()) > 0.05);
        assert!((direct[0][3] - nested[0][3]).abs() < 1e-4);
        assert!((direct[1][3] - nested[1][3]).abs() < 1e-4);
    }

    #[test]
    fn crown_direction_uses_tree_origin_and_ignores_camera_facing_and_sway() {
        let parent = mat([
            [0., 0., 2., 100.],
            [0., 3., 0., 200.],
            [-1., 0., 0., 300.],
            [0., 0., 0., 1.],
        ]);
        let root = Vec3::new(-4., 0., 3.);
        let leaf = Vec3::new(6., 10., 3.);
        let local = mat([
            [1., 0., 0., leaf.x],
            [0., 1., 0., leaf.y],
            [0., 0., 1., leaf.z],
            [0., 0., 0., 1.],
        ]);
        let world = Mat44::multiplied(&parent, &local);
        let expected = Vec3::normalized(&Vec3::new(0., 50., -10.));
        for (camera, time) in [
            (Vec3::new(590., 50., 70.), 1.5),
            (Vec3::new(-500., 300., 200.), 3.),
        ] {
            let facing = billboard_local_matrix_with_wind(
                &world,
                &local,
                camera,
                CardScale::ParentRelative(1.0),
                Some(leaf),
                time,
                Some(root),
            )
            .unwrap();
            let world_facing = Mat44::multiplied(&parent, &facing);
            let actual = crown_direction(&world_facing, &facing, leaf, root, 20.).unwrap();
            assert!(Vec3::sub(&actual, &expected).norm() < 1e-4);
        }
    }

    fn mat(rows: [[f32; 4]; 4]) -> Mat44 {
        let mut m = Mat44::new_identity();
        *m.floats_mut() = rows;
        m
    }

    // A billboard under a *non-uniformly scaled* parent must still end up
    // with its card normal (local +Y) pointing horizontally at the
    // camera — the case the naive rotation-transpose inverse got wrong.
    #[test]
    fn faces_camera_under_non_uniform_parent_scale() {
        // Parent world: scale (2, 3, 1) + translation (100, 10, 0).
        let parent = mat([
            [2.0, 0.0, 0.0, 100.0],
            [0.0, 3.0, 0.0, 10.0],
            [0.0, 0.0, 1.0, 0.0],
            [0.0, 0.0, 0.0, 1.0],
        ]);
        // Leaf local offset inside the parent.
        let local = mat([
            [1.0, 0.0, 0.0, 5.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 7.0],
            [0.0, 0.0, 0.0, 1.0],
        ]);
        let world = Mat44::multiplied(&parent, &local);
        let cam = Vec3::new(500.0, 80.0, 300.0);

        let out = billboard_local_matrix(&world, &local, cam, 1.0).unwrap();
        let final_world = Mat44::multiplied(&parent, &out);
        let f = final_world.floats();

        // Card normal = column 1 of the final world matrix.
        let normal = Vec3::normalized(&Vec3::new(f[0][1], f[1][1], f[2][1]));
        let p = Vec3::new(f[0][3], f[1][3], f[2][3]);
        let want = Vec3::normalized(&Vec3::new(cam.x - p.x, 0.0, cam.z - p.z));

        let dot = Vec3::dot(&normal, &want);
        assert!(
            dot > 0.999,
            "normal should face camera horizontally, dot = {dot}"
        );

        // Position must be preserved (leaf stays where it was).
        let wf = world.floats();
        assert!((p.x - wf[0][3]).abs() < 1e-3);
        assert!((p.y - wf[1][3]).abs() < 1e-3);
        assert!((p.z - wf[2][3]).abs() < 1e-3);
    }

    // The tree's placement (uniform) scale must propagate into the card
    // size, so foliage tracks a scaled-up/-down `.nod` tree placement.
    #[test]
    fn card_size_tracks_uniform_parent_scale() {
        let scale = 1.5_f32;
        let cam = Vec3::new(400.0, 50.0, 250.0);

        // In-plane basis magnitude of the final world card for a given
        // uniform parent scale `k`.
        let card_basis_norm = |k: f32| -> f32 {
            let parent = mat([
                [k, 0.0, 0.0, 10.0],
                [0.0, k, 0.0, 5.0],
                [0.0, 0.0, k, -3.0],
                [0.0, 0.0, 0.0, 1.0],
            ]);
            let local = mat([
                [1.0, 0.0, 0.0, 4.0],
                [0.0, 1.0, 0.0, 0.0],
                [0.0, 0.0, 1.0, 6.0],
                [0.0, 0.0, 0.0, 1.0],
            ]);
            let world = Mat44::multiplied(&parent, &local);
            let out = billboard_local_matrix(&world, &local, cam, scale).unwrap();
            let fw = Mat44::multiplied(&parent, &out);
            let f = fw.floats();
            // Column 0 is the in-plane "right" axis carrying the card scale.
            Vec3::new(f[0][0], f[1][0], f[2][0]).norm()
        };

        let n1 = card_basis_norm(1.0);
        let n2 = card_basis_norm(2.0);
        // Doubling the tree's placement scale doubles the card size.
        assert!((n1 - scale).abs() < 1e-3, "k=1 → card scale {n1}");
        assert!(
            (n2 - 2.0 * n1).abs() < 1e-2,
            "k=2 should double card size: {n2} vs {n1}"
        );
    }

    // Wind sway must oscillate around the captured base local anchor across
    // many frames without accumulating translation drift.
    #[test]
    fn wind_sway_oscillates_without_drift() {
        let parent = mat([
            [1.0, 0.0, 0.0, 100.0],
            [0.0, 1.0, 0.0, 50.0],
            [0.0, 0.0, 1.0, 200.0],
            [0.0, 0.0, 0.0, 1.0],
        ]);
        let base_local = Vec3::new(40.0, 80.0, -30.0);
        let mut local = mat([
            [1.0, 0.0, 0.0, base_local.x],
            [0.0, 1.0, 0.0, base_local.y],
            [0.0, 0.0, 1.0, base_local.z],
            [0.0, 0.0, 0.0, 1.0],
        ]);
        let base_world = Vec3::new(140.0, 130.0, 170.0);
        let cam = Vec3::new(500.0, 100.0, 500.0);

        let mut max_offset = 0.0_f32;
        for step in 0..200 {
            let t = step as f32 * 0.1;
            let world = Mat44::multiplied(&parent, &local);
            local = billboard_local_matrix_with_wind(
                &world,
                &local,
                cam,
                CardScale::ParentRelative(1.0),
                Some(base_local),
                t,
                None,
            )
            .unwrap();
            let fw = Mat44::multiplied(&parent, &local);
            let f = fw.floats();
            let pos = Vec3::new(f[0][3], f[1][3], f[2][3]);
            let offset = Vec3::sub(&pos, &base_world).norm();
            max_offset = max_offset.max(offset);
            assert!(
                offset < 5.0,
                "wind offset drifted out of bounds at step {step}: {offset}"
            );
        }
        assert!(
            max_offset > 0.1,
            "wind sway should produce visible motion, max_offset={max_offset}"
        );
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
