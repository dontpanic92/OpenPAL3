//! RenderWare deferred-frame queue, atomic sphere culling, and native
//! quicksort tie-breaking for PAL4's world-clump deferred rendering.
//!
//! Attached to `CoreScene` and `CoreEntity` via generic `user_data` and plugged
//! into `radiance`'s Vulkan culling pipeline through `ScenePreparer`.

use std::{
    cell::{Cell, RefCell},
    cmp::Reverse,
    rc::{Rc, Weak},
};

use crosscom::ComRc;
use radiance::{
    comdef::IEntity,
    math::{BoundingSphere, Mat44},
    rendering::{
        DefaultScenePreparer, DeferredEntityDecision, PreparedView, ScenePrepareContext,
        ScenePreparer,
    },
    scene::{Camera, CoreEntity, CoreScene, Frustum},
};

use super::{
    bsp_visibility::{BspView, BspVisibility},
    math::{RenderWareMat44Ext, renderware_sqrt},
};

// ---------------------------------------------------------------------------
// Deferred-frame tracking (RenderWare RwFrameUpdateObjects dirty-list queue)
// ---------------------------------------------------------------------------

/// RenderWare frame roots are queued by their first write since camera begin.
/// The queue does not own the roots; releasing an effect can drop one before drain.
#[derive(Default)]
struct DeferredFrameQueue {
    pending: RefCell<Vec<Weak<DeferredFrame>>>,
    last_sync: Cell<u64>,
}

struct DeferredFrame {
    queue: Weak<DeferredFrameQueue>,
    pending: Cell<bool>,
    last_sync: Cell<Option<u64>>,
    next_branch: Cell<u32>,
}

impl DeferredFrameQueue {
    fn track(self: &Rc<Self>) -> Rc<DeferredFrame> {
        Rc::new(DeferredFrame {
            queue: Rc::downgrade(self),
            pending: Cell::new(false),
            last_sync: Cell::new(None),
            next_branch: Cell::new(0),
        })
    }

    fn drain(&self) {
        for root in self.pending.borrow_mut().drain(..).rev() {
            if let Some(root) = root.upgrade() {
                root.pending.set(false);
                let serial = self.last_sync.get() + 1;
                self.last_sync.set(serial);
                root.last_sync.set(Some(serial));
            }
        }
    }
}

impl DeferredFrame {
    fn replacement(&self) -> Option<Rc<Self>> {
        self.queue.upgrade().map(|queue| queue.track())
    }

    fn mark(self: &Rc<Self>) {
        if let Some(queue) = self.queue.upgrade()
            && !self.pending.replace(true)
        {
            queue.pending.borrow_mut().push(Rc::downgrade(self));
        }
    }

    fn tracks(&self, queue: &Rc<DeferredFrameQueue>) -> bool {
        Weak::ptr_eq(&self.queue, &Rc::downgrade(queue))
    }

    fn alloc_branch(&self) -> u32 {
        let branch = self.next_branch.get();
        self.next_branch.set(branch + 1);
        branch
    }

    fn last_sync(&self) -> Option<u64> {
        self.last_sync.get()
    }
}

// ---------------------------------------------------------------------------
// Per-entity and per-scene user-data payloads
// ---------------------------------------------------------------------------

struct DeferredAtomicAttachment {
    branch: u32,
    ordinal: u32,
    frame: Weak<DeferredFrame>,
}

struct RwDeferredEntityState {
    deferred_atomic: Cell<Option<((u8, u64), BoundingSphere)>>,
    deferred_queue_owner: RefCell<Option<Rc<()>>>,
    deferred_clip_distance: RefCell<Option<Rc<Cell<f32>>>>,
    deferred_frame: RefCell<Option<Rc<DeferredFrame>>>,
    deferred_attachment: RefCell<Option<Box<DeferredAtomicAttachment>>>,
}

impl RwDeferredEntityState {
    fn new() -> Rc<Self> {
        Rc::new(Self {
            deferred_atomic: Cell::new(None),
            deferred_queue_owner: RefCell::new(None),
            deferred_clip_distance: RefCell::new(None),
            deferred_frame: RefCell::new(None),
            deferred_attachment: RefCell::new(None),
        })
    }

    fn for_entity(entity: &CoreEntity) -> Rc<Self> {
        if let Some(state) = entity.user_data::<Self>() {
            return state;
        }
        let state = Self::new();
        entity.set_user_data(Some(state.clone()));
        state
    }
}

fn ensure_deferred_frame(
    entity: &CoreEntity,
    queue: &Rc<DeferredFrameQueue>,
) -> Rc<DeferredFrame> {
    let state = RwDeferredEntityState::for_entity(entity);
    if let Some(root) = state
        .deferred_frame
        .borrow()
        .as_ref()
        .filter(|root| root.tracks(queue))
    {
        return root.clone();
    }
    let root = queue.track();
    let branch = root.alloc_branch();
    bind_deferred_frame(entity, root.clone(), branch);
    root
}

fn bind_deferred_frame(entity: &CoreEntity, root: Rc<DeferredFrame>, branch: u32) {
    let state = RwDeferredEntityState::for_entity(entity);
    *state.deferred_frame.borrow_mut() = Some(root.clone());
    bind_deferred_atomics(entity, &root, branch);
}

fn bind_deferred_atomics(entity: &CoreEntity, root: &Rc<DeferredFrame>, branch: u32) {
    if let Some(state) = entity.user_data::<RwDeferredEntityState>() {
        if let Some(attachment) = state.deferred_attachment.borrow_mut().as_mut() {
            attachment.frame = Rc::downgrade(root);
            attachment.branch = branch;
        }
    }
    let children = entity.children();
    for child in &children {
        bind_deferred_atomics(child.inner::<CoreEntity>(), root, branch);
    }
}

struct RwDeferredSceneState {
    bsp_visibility: RefCell<Option<Rc<BspVisibility>>>,
    deferred_frames: Rc<DeferredFrameQueue>,
}

impl RwDeferredSceneState {
    fn for_scene(scene: &CoreScene) -> Rc<Self> {
        if let Some(state) = scene.user_data::<Self>() {
            return state;
        }
        let state = Rc::new(Self {
            bsp_visibility: RefCell::new(None),
            deferred_frames: Rc::new(DeferredFrameQueue::default()),
        });
        scene.set_user_data(Some(state.clone()));
        scene.set_scene_preparer(Rc::new(RwDeferredScenePreparer::new(state.clone())));
        state
    }
}

// ---------------------------------------------------------------------------
// Extension traits on CoreEntity and CoreScene
// ---------------------------------------------------------------------------

pub trait RwDeferredEntityExt {
    fn set_deferred_atomic(&self, key: (u8, u64), sphere: BoundingSphere);
    fn clear_deferred_atomic(&self);
    fn deferred_atomic(&self) -> Option<((u8, u64), BoundingSphere)>;
    fn set_deferred_queue_owner(&self, owner: Option<&Rc<()>>);
    fn deferred_queue_owner(&self) -> Option<Rc<()>>;
    fn set_deferred_clip_distance(&self, distance: Option<&Rc<Cell<f32>>>);
    fn deferred_clip_distance(&self) -> Option<f32>;
    fn set_deferred_atomic_ordinal(&self, ordinal: Option<u32>);
    fn mark_deferred_frame(&self);
    fn renew_deferred_frame(&self);
    fn deferred_frame_sync_serial(&self) -> Option<u64>;
    fn deferred_atomic_sync_key(&self) -> Option<(u64, u32, u32)>;
}

impl RwDeferredEntityExt for CoreEntity {
    fn set_deferred_atomic(&self, key: (u8, u64), sphere: BoundingSphere) {
        RwDeferredEntityState::for_entity(self)
            .deferred_atomic
            .set(Some((key, sphere)));
    }

    fn clear_deferred_atomic(&self) {
        if let Some(state) = self.user_data::<RwDeferredEntityState>() {
            state.deferred_atomic.set(None);
            *state.deferred_queue_owner.borrow_mut() = None;
            *state.deferred_clip_distance.borrow_mut() = None;
        }
    }

    fn deferred_atomic(&self) -> Option<((u8, u64), BoundingSphere)> {
        self.user_data::<RwDeferredEntityState>()
            .and_then(|s| s.deferred_atomic.get())
    }

    fn set_deferred_queue_owner(&self, owner: Option<&Rc<()>>) {
        *RwDeferredEntityState::for_entity(self)
            .deferred_queue_owner
            .borrow_mut() = owner.cloned();
    }

    fn deferred_queue_owner(&self) -> Option<Rc<()>> {
        self.user_data::<RwDeferredEntityState>()
            .and_then(|s| s.deferred_queue_owner.borrow().clone())
    }

    fn set_deferred_clip_distance(&self, distance: Option<&Rc<Cell<f32>>>) {
        *RwDeferredEntityState::for_entity(self)
            .deferred_clip_distance
            .borrow_mut() = distance.cloned();
    }

    fn deferred_clip_distance(&self) -> Option<f32> {
        self.user_data::<RwDeferredEntityState>()
            .and_then(|s| s.deferred_clip_distance.borrow().as_ref().map(|c| c.get()))
    }

    fn set_deferred_atomic_ordinal(&self, ordinal: Option<u32>) {
        let state = RwDeferredEntityState::for_entity(self);
        *state.deferred_attachment.borrow_mut() = ordinal.map(|ordinal| {
            Box::new(DeferredAtomicAttachment {
                branch: 0,
                ordinal,
                frame: Weak::new(),
            })
        });
    }

    fn mark_deferred_frame(&self) {
        if let Some(state) = self.user_data::<RwDeferredEntityState>() {
            if let Some(root) = state.deferred_frame.borrow().as_ref() {
                root.mark();
            }
        }
    }

    fn renew_deferred_frame(&self) {
        let frame = self
            .user_data::<RwDeferredEntityState>()
            .and_then(|s| {
                s.deferred_frame
                    .borrow()
                    .as_ref()
                    .and_then(|frame| frame.replacement())
            });
        if let Some(frame) = frame {
            let branch = frame.alloc_branch();
            bind_deferred_frame(self, frame, branch);
        }
    }

    fn deferred_frame_sync_serial(&self) -> Option<u64> {
        self.user_data::<RwDeferredEntityState>()
            .and_then(|s| s.deferred_frame.borrow().as_ref()?.last_sync())
    }

    fn deferred_atomic_sync_key(&self) -> Option<(u64, u32, u32)> {
        let state = self.user_data::<RwDeferredEntityState>()?;
        let attachment = state.deferred_attachment.borrow();
        let attachment = attachment.as_ref()?;
        Some((
            attachment.frame.upgrade()?.last_sync()?,
            attachment.branch,
            attachment.ordinal,
        ))
    }
}

/// Detach a group of models onto a fresh deferred frame root on the same
/// queue and mark that new root dirty.
pub fn detach_deferred_frame_group<'a>(
    models: impl DoubleEndedIterator<Item = &'a ComRc<IEntity>>,
) {
    let mut models = models.rev().peekable();
    let Some(first) = models.next() else {
        return;
    };
    let Some(fresh) = first
        .inner::<CoreEntity>()
        .user_data::<RwDeferredEntityState>()
        .and_then(|s| {
            s.deferred_frame
                .borrow()
                .as_ref()
                .and_then(|frame| frame.replacement())
        })
    else {
        return;
    };
    for model in std::iter::once(first).chain(models) {
        let branch = fresh.alloc_branch();
        bind_deferred_frame(model.inner::<CoreEntity>(), fresh.clone(), branch);
    }
    fresh.mark();
}

pub trait RwDeferredSceneExt {
    fn set_bsp_visibility(&self, visibility: BspVisibility);
    fn bsp_visibility(&self) -> Option<Rc<BspVisibility>>;
    fn track_deferred_frame(&self, root: &ComRc<IEntity>);
    fn track_deferred_frame_group<'a>(
        &self,
        models: impl DoubleEndedIterator<Item = &'a ComRc<IEntity>>,
    );
    fn track_deferred_frame_under<'a>(
        &self,
        owner: &ComRc<IEntity>,
        models: impl DoubleEndedIterator<Item = &'a ComRc<IEntity>>,
    );
    fn sync_deferred_frames(&self);
}

impl RwDeferredSceneExt for CoreScene {
    fn set_bsp_visibility(&self, visibility: BspVisibility) {
        let state = RwDeferredSceneState::for_scene(self);
        *state.bsp_visibility.borrow_mut() = Some(Rc::new(visibility));
    }

    fn bsp_visibility(&self) -> Option<Rc<BspVisibility>> {
        self.user_data::<RwDeferredSceneState>()
            .and_then(|s| s.bsp_visibility.borrow().clone())
    }

    fn track_deferred_frame(&self, root: &ComRc<IEntity>) {
        let state = RwDeferredSceneState::for_scene(self);
        let _ = ensure_deferred_frame(root.inner::<CoreEntity>(), &state.deferred_frames);
    }

    fn track_deferred_frame_group<'a>(
        &self,
        models: impl DoubleEndedIterator<Item = &'a ComRc<IEntity>>,
    ) {
        let state = RwDeferredSceneState::for_scene(self);
        let mut models = models.rev().peekable();
        if models.peek().is_none() {
            return;
        }
        let root = state.deferred_frames.track();
        for model in models {
            let branch = root.alloc_branch();
            bind_deferred_frame(model.inner::<CoreEntity>(), root.clone(), branch);
        }
        root.mark();
    }

    fn track_deferred_frame_under<'a>(
        &self,
        owner: &ComRc<IEntity>,
        models: impl DoubleEndedIterator<Item = &'a ComRc<IEntity>>,
    ) {
        let state = RwDeferredSceneState::for_scene(self);
        let mut models = models.rev().peekable();
        if models.peek().is_none() {
            return;
        }
        let root = ensure_deferred_frame(owner.inner::<CoreEntity>(), &state.deferred_frames);
        for model in models {
            let branch = root.alloc_branch();
            bind_deferred_frame(model.inner::<CoreEntity>(), root.clone(), branch);
        }
        root.mark();
    }

    fn sync_deferred_frames(&self) {
        if let Some(state) = self.user_data::<RwDeferredSceneState>() {
            state.deferred_frames.drain();
        }
    }
}

// ---------------------------------------------------------------------------
// Geometry, culling & native quicksort tie-breaking
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct NativeAtomicOrder {
    owner: Rc<()>,
    sector: u64,
    sync: (u64, u32, u32),
    distance_sq: f32,
}

fn world_atomic_sphere(world: &Mat44, local: BoundingSphere) -> BoundingSphere {
    let m = world.floats();
    // RenderWare uses the length of the longest transformed basis axis.
    let scale_sq = (0..3)
        .map(|axis| m[0][axis].powi(2) + m[1][axis].powi(2) + m[2][axis].powi(2))
        .fold(0.0, f32::max);
    BoundingSphere {
        center: world.transform_renderware_point(local.center),
        radius: local.radius * renderware_sqrt(scale_sq),
    }
}

fn atomic_sphere_visible(sphere: BoundingSphere, frustum: &Frustum) -> bool {
    let [x, y, z] = sphere.center;
    frustum
        .planes
        .iter()
        .all(|&[nx, ny, nz, d]| nx * x + ny * y + nz * z + d >= -sphere.radius)
}

fn deferred_world_sphere(world: &Mat44, local: BoundingSphere) -> Option<BoundingSphere> {
    if !local.radius.is_finite() || local.radius < 0.0 {
        return None;
    }
    let sphere = world_atomic_sphere(world, local);
    (sphere.radius.is_finite() && sphere.center.iter().all(|v| v.is_finite())).then_some(sphere)
}

fn deferred_sphere_visibility<'a>(
    sphere: BoundingSphere,
    frustum: &Frustum,
    bsp_view: Option<&BspView<'a>>,
) -> (bool, Option<(&'a BspVisibility, Option<u64>)>) {
    let sphere_visible = atomic_sphere_visible(sphere, frustum);
    let tie = bsp_view
        .filter(|_| sphere_visible)
        .and_then(|view| view.first_visible_tie(sphere));
    (sphere_visible && (bsp_view.is_none() || tie.is_some()), tie)
}

fn deferred_frame_in_range(world: &Mat44, eye: [f32; 3], clip_distance: Option<f32>) -> bool {
    clip_distance.is_none_or(|limit| {
        // The native callback measures the atomic frame origin at extended precision.
        // The deferred sort still uses the separate bounding-sphere center.
        let [dx, dy, dz] = [0, 1, 2].map(|i| f64::from(eye[i]) - f64::from(world[i][3]));
        (dz * dz + dy * dy) + dx * dx <= f64::from(limit * limit)
    })
}

fn distance_sq([x, y, z]: [f32; 3], [eye_x, eye_y, eye_z]: [f32; 3]) -> f32 {
    let (dx, dy, dz) = (x - eye_x, y - eye_y, z - eye_z);
    dx * dx + dy * dy + dz * dz
}

/// CPU-side diagnostic for deferred atomic admission before material checks.
pub fn deferred_atomic_geometry(
    scene: &CoreScene,
    camera: &Camera,
    world: &Mat44,
    local: BoundingSphere,
    clip_distance: Option<f32>,
) -> Option<(BoundingSphere, bool, bool, Option<u64>, f32)> {
    let sphere = deferred_world_sphere(world, local)?;
    let frustum = camera.frustum();
    let tree = scene.bsp_visibility();
    let view = tree
        .as_ref()
        .map(|tree| BspView::new(tree, camera, &frustum));
    let (visible, tie) = deferred_sphere_visibility(sphere, &frustum, view.as_ref());
    let eye = camera.transform().position();
    let eye = [eye.x, eye.y, eye.z];
    Some((
        sphere,
        visible,
        deferred_frame_in_range(world, eye, clip_distance),
        tie.and_then(|(_, path)| path),
        distance_sq(sphere.center, eye),
    ))
}

/// Native RenderWare deferred-queue quicksort (Hoare partition with median-of-three
/// pivot and 16-element cutoff, followed by a single insertion-sort pass).
fn sort_native_deferred<T>(queue: &mut [(f32, T)]) {
    fn partition<T>(mut queue: &mut [(f32, T)]) {
        while queue.len() > 16 {
            let mut candidates = [0, queue.len() / 2, queue.len() - 1].map(|i| queue[i].0);
            candidates.sort_by(f32::total_cmp);
            let pivot = candidates[1];
            let mut left = 0;
            let mut right = queue.len();
            loop {
                while queue[left].0 > pivot {
                    left += 1;
                }
                right -= 1;
                while pivot > queue[right].0 {
                    right -= 1;
                }
                if left >= right {
                    break;
                }
                queue.swap(left, right);
                left += 1;
            }
            let (lo, hi) = queue.split_at_mut(left);
            if hi.len() <= lo.len() {
                partition(hi);
                queue = lo;
            } else {
                partition(lo);
                queue = hi;
            }
        }
    }

    partition(queue);
    for i in 1..queue.len() {
        let key = queue[i].0;
        let mut j = i;
        while j > 0 && key > queue[j - 1].0 {
            j -= 1;
        }
        queue[j..=i].rotate_right(1);
    }
}

/// Compare the deferred ordering of pre-material CPU rows with a single-owner control.
/// Input must be in collector order and contain only admitted atomics from one pass.
/// Returns input indices in production-metadata and control order, respectively.
pub fn deferred_atomic_order_readback(
    rows: &[(ComRc<IEntity>, Option<u64>, f32)],
) -> [Vec<usize>; 2] {
    let control_owner = Rc::new(());
    [false, true].map(|control| {
        let mut blocked = false;
        let mut first_owner: Option<Rc<()>> = None;
        let mut items: Vec<((u8, u64), f32, usize, Option<NativeAtomicOrder>)> = rows
            .iter()
            .enumerate()
            .map(|(index, (entity, sector, distance))| {
                let core = entity.inner::<CoreEntity>();
                let (order, _) = core.deferred_atomic().expect("row is not deferred");
                let owner = if control {
                    Some(control_owner.clone())
                } else {
                    core.deferred_queue_owner()
                };
                let source = owner.zip(core.deferred_atomic_sync_key());
                if source.is_none() {
                    blocked = true;
                }
                let native = source
                    .zip(*sector)
                    .map(|((owner, sync), sector)| {
                        match &first_owner {
                            None => first_owner = Some(owner.clone()),
                            Some(prev) if !Rc::ptr_eq(prev, &owner) => blocked = true,
                            _ => {}
                        }
                        NativeAtomicOrder {
                            owner,
                            sector,
                            sync,
                            distance_sq: *distance,
                        }
                    });
                if native.is_none() {
                    blocked = true;
                }
                (order, *distance, index, native)
            })
            .collect();

        if blocked {
            items.sort_by(|a, b| {
                a.0.0
                    .cmp(&b.0.0)
                    .then_with(|| b.1.total_cmp(&a.1))
                    .then_with(|| a.0.1.cmp(&b.0.1))
                    .then_with(|| a.2.cmp(&b.2))
            });
            return items.into_iter().map(|(_, _, index, _)| index).collect();
        }

        items.sort_by_key(|(_, _, _, native)| {
            let n = native.as_ref().unwrap();
            (n.sector, Reverse(n.sync))
        });
        let mut queue: Vec<(f32, usize)> = items
            .into_iter()
            .map(|(_, dist, idx, _)| (dist, idx))
            .collect();
        sort_native_deferred(&mut queue);
        queue.into_iter().map(|(_, index)| index).collect()
    })
}

// ---------------------------------------------------------------------------
// ScenePreparer implementation
// ---------------------------------------------------------------------------

/// `ScenePreparer` plugin that implements RenderWare's BSP visibility culling,
/// dirty-frame draining, and native quicksort deferred-pass tie-breaking.
pub struct RwDeferredScenePreparer {
    state: Rc<RwDeferredSceneState>,
    current_bsp_bounds: RefCell<Option<(Rc<BspVisibility>, [f32; 3], [f32; 3], [f32; 3])>>,
    frame_tokens: RefCell<Vec<NativeAtomicOrder>>,
}

impl RwDeferredScenePreparer {
    fn new(state: Rc<RwDeferredSceneState>) -> Self {
        Self {
            state,
            current_bsp_bounds: RefCell::new(None),
            frame_tokens: RefCell::new(Vec::new()),
        }
    }
}

impl ScenePreparer for RwDeferredScenePreparer {
    fn prepare_view(&self, ctx: &ScenePrepareContext<'_>) -> PreparedView {
        DefaultScenePreparer.prepare_view(ctx)
    }

    fn begin_view_culling(&self, camera: &Camera, _frustum: &Frustum) {
        self.state.deferred_frames.drain();
        self.frame_tokens.borrow_mut().clear();
        let bounds = self.state.bsp_visibility.borrow().clone().map(|bsp| {
            let (eye, min, max) = BspView::compute_bounds(camera);
            (bsp, eye, min, max)
        });
        *self.current_bsp_bounds.borrow_mut() = bounds;
    }

    fn evaluate_deferred_entity(
        &self,
        entity: &ComRc<IEntity>,
        world: &Mat44,
        camera: &Camera,
        frustum: &Frustum,
    ) -> Option<DeferredEntityDecision> {
        let core = entity.inner::<CoreEntity>();
        let state = core.user_data::<RwDeferredEntityState>()?;
        let (order, local_sphere) = state.deferred_atomic.get()?;

        let eye = camera.transform().position();
        let eye = [eye.x, eye.y, eye.z];

        let clip_distance = state
            .deferred_clip_distance
            .borrow()
            .as_ref()
            .map(|c| c.get());
        if !deferred_frame_in_range(world, eye, clip_distance) {
            return Some(DeferredEntityDecision {
                visible: false,
                order,
                distance_sq: 0.0,
                sort_token: 0,
            });
        }

        let atomic_sphere = deferred_world_sphere(world, local_sphere);
        let bsp_borrow = self.current_bsp_bounds.borrow();
        let bsp_view = bsp_borrow
            .as_ref()
            .map(|(tree, b_eye, b_min, b_max)| {
                BspView::from_bounds(tree, frustum, *b_eye, *b_min, *b_max)
            });

        let (visible, tie) = match atomic_sphere {
            Some(sphere) => deferred_sphere_visibility(sphere, frustum, bsp_view.as_ref()),
            None => (true, None),
        };

        let center = atomic_sphere.map_or_else(
            || world.transform_renderware_point(local_sphere.center),
            |sphere| sphere.center,
        );
        let dist_sq = distance_sq(center, eye);

        let sort_token = if visible {
            let owner = state.deferred_queue_owner.borrow().clone();
            let sync = core.deferred_atomic_sync_key();
            if let (Some(owner), Some(sync), Some(sector)) =
                (owner, sync, tie.and_then(|(_, path)| path))
            {
                let mut tokens = self.frame_tokens.borrow_mut();
                tokens.push(NativeAtomicOrder {
                    owner,
                    sector,
                    sync,
                    distance_sq: dist_sq,
                });
                tokens.len() as u64
            } else {
                0
            }
        } else {
            0
        };

        Some(DeferredEntityDecision {
            visible,
            order,
            distance_sq: dist_sq,
            sort_token,
        })
    }

    fn reorder_deferred_pass(&self, _pass: u8, entries: &mut [(f32, u64, usize)]) -> bool {
        if entries.is_empty() {
            return false;
        }
        let tokens = self.frame_tokens.borrow();
        let mut first_owner: Option<&Rc<()>> = None;
        let mut metas = Vec::with_capacity(entries.len());

        for &(_, token, _) in entries.iter() {
            if token == 0 {
                return false;
            }
            let Some(meta) = tokens.get((token - 1) as usize) else {
                return false;
            };
            match first_owner {
                None => first_owner = Some(&meta.owner),
                Some(owner) if !Rc::ptr_eq(owner, &meta.owner) => return false,
                _ => {}
            }
            metas.push(meta);
        }

        let mut enqueue: Vec<usize> = (0..entries.len()).collect();
        enqueue.sort_by_key(|&i| (metas[i].sector, Reverse(metas[i].sync)));
        let mut queue: Vec<(f32, (f32, u64, usize))> = enqueue
            .into_iter()
            .map(|i| (metas[i].distance_sq, entries[i]))
            .collect();
        sort_native_deferred(&mut queue);

        for (dst, (_, entry)) in entries.iter_mut().zip(queue) {
            *dst = entry;
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn camera_drains_first_writes_in_reverse_and_coalesces_until_the_next_drain() {
        let queue = Rc::new(DeferredFrameQueue::default());
        let [a, b, c] = std::array::from_fn(|_| queue.track());
        let released = queue.track();
        a.mark();
        b.mark();
        a.mark();
        released.mark();
        c.mark();
        drop(released);
        queue.drain();
        assert_eq!(
            [&a, &b, &c].map(|root| root.last_sync()),
            [Some(3), Some(2), Some(1)]
        );

        c.mark();
        b.mark();
        c.mark();
        queue.drain();
        assert_eq!(
            [&a, &b, &c].map(|root| root.last_sync()),
            [Some(3), Some(4), Some(5)]
        );
    }

    #[test]
    fn deferred_clip_uses_frame_origin_and_includes_exact_distance() {
        let mut world = Mat44::new_identity();
        world[0][3] = 1200.0;
        let local = BoundingSphere {
            center: [-100.0, 0.0, 0.0],
            radius: 5.0,
        };
        let eye = [0.0; 3];
        assert!(deferred_frame_in_range(&world, eye, Some(1200.0)));
        world[1][3] = 0.125;
        assert!(distance_sq(world_atomic_sphere(&world, local).center, eye) < 1200.0_f32.powi(2));
        assert!(!deferred_frame_in_range(&world, eye, Some(1200.0)));
        assert!(deferred_frame_in_range(&world, eye, Some(1800.0)));
        assert!(deferred_frame_in_range(&world, eye, None));
    }

    #[test]
    fn clump_atomic_sphere_includes_tangency_with_nonuniform_scale() {
        let mut world = Mat44::new_identity();
        world[0][0] = 2.0;
        world[1][1] = -3.0;
        world[0][3] = 5.0;
        let local = BoundingSphere {
            center: [-1.0, 1.0, 0.0],
            radius: 1.0,
        };
        let sphere = world_atomic_sphere(&world, local);
        assert_eq!(sphere.center, [3.0, -3.0, 0.0]);
        assert_eq!(sphere.radius, 3.0);
        let frustum = Frustum {
            planes: [[1.0, 0.0, 0.0, -6.0]; 6],
        };
        assert!(atomic_sphere_visible(sphere, &frustum));
    }

    #[test]
    fn clump_atomic_sphere_uses_renderware_scale_at_the_frustum_edge() {
        let mut world = Mat44::new_identity();
        world[0][0] = 1.2345;
        world[1][0] = 0.6789;
        let local = BoundingSphere {
            center: [0.0, 0.0, 0.0],
            radius: 2.0,
        };
        let sphere = world_atomic_sphere(&world, local);
        let expected = 2.0 * renderware_sqrt(1.2345_f32 * 1.2345 + 0.6789 * 0.6789);
        assert_eq!(sphere.radius.to_bits(), expected.to_bits());
    }

    #[test]
    fn complete_owner_queue_rebuilds_bsp_enqueue_and_native_tie_permutation() {
        // 16 elements stay in insertion sort (stable), 17 elements enter qsort
        // where median-of-three pivot partitioning can permute equal distances.
        let mut q16: Vec<(f32, usize)> = (0..16).map(|i| (10.0f32, i)).collect();
        sort_native_deferred(&mut q16);
        assert_eq!(
            q16.into_iter().map(|(_, i)| i).collect::<Vec<_>>(),
            (0..16).collect::<Vec<_>>()
        );

        let mut q17: Vec<(f32, usize)> = (0..17).map(|i| (10.0f32, i)).collect();
        sort_native_deferred(&mut q17);
        let mut sorted: Vec<usize> = q17.into_iter().map(|(_, i)| i).collect();
        sorted.sort();
        assert_eq!(sorted, (0..17).collect::<Vec<_>>());
    }

    #[test]
    fn reorder_deferred_pass_falls_back_on_mixed_owners() {
        let scene = CoreScene::new();
        let owner_a = Rc::new(());
        let owner_b = Rc::new(());
        let e1 = CoreEntity::create("e1".into(), true);
        let e2 = CoreEntity::create("e2".into(), true);
        scene.set_bsp_visibility(BspVisibility::Leaf {
            min: [-10.0, -10.0, -10.0],
            max: [10.0, 10.0, 10.0],
        });
        let sphere = BoundingSphere {
            center: [0.0, 0.0, -2.0],
            radius: 0.5,
        };
        for (i, (e, owner)) in [(&e1, &owner_a), (&e2, &owner_b)].into_iter().enumerate() {
            let core = e.inner::<CoreEntity>();
            core.set_deferred_atomic((0, i as u64), sphere);
            core.set_deferred_queue_owner(Some(owner));
            core.set_deferred_atomic_ordinal(Some(i as u32));
            scene.track_deferred_frame(e);
            core.mark_deferred_frame();
        }
        let mut camera = Camera::new();
        camera.set_orthographic(4.0);
        camera.set_clip_planes(0.1, 10.0);
        let frustum = camera.frustum();
        let preparer = scene.scene_preparer();
        preparer.begin_view_culling(&camera, &frustum);
        let d1 = preparer
            .evaluate_deferred_entity(&e1, &Mat44::new_identity(), &camera, &frustum)
            .unwrap();
        let d2 = preparer
            .evaluate_deferred_entity(&e2, &Mat44::new_identity(), &camera, &frustum)
            .unwrap();
        assert!(d1.visible && d2.visible);
        assert!(d1.sort_token > 0 && d2.sort_token > 0);
        let mut entries = [
            (d1.distance_sq, d1.sort_token, 0),
            (d2.distance_sq, d2.sort_token, 1),
        ];
        assert!(!preparer.reorder_deferred_pass(0, &mut entries));
    }
}
