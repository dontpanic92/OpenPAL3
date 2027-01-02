use std::ops::Range;

use crosscom::ComRc;

use super::frame_plan::{
    BackendCapabilities, DepthPolicy, DrawListKind, FramePass, FramePlan, FullscreenEffect, LoadOp,
    RenderTargetId,
};
use super::{
    BlendMode, CullMode, CustomFullscreenEffect, DepthMode, ProgramKey, SharedColorCameraClip,
    SharedColorClipDecision, SurfaceRole,
};
use crate::comdef::IEntity;
use crate::math::{BoundingSphere, Mat44, Vec3};
use crate::scene::{Camera, Frustum, SceneLightShading, SceneLighting};

/// Why a view is being prepared. A single scene may be prepared for multiple
/// purposes within one frame (e.g. main swapchain + offscreen preview or capture).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ViewPurpose {
    Main,
    OffscreenTarget,
    Capture,
    Shadow,
    Reflection,
}

pub(super) struct PrimaryViewTraversal<'a> {
    preparer: Option<&'a dyn ScenePreparer>,
    frustum: &'a Frustum,
}

impl<'a> PrimaryViewTraversal<'a> {
    pub(super) fn begin(
        preparer: Option<&'a dyn ScenePreparer>,
        camera: &Camera,
        frustum: &'a Frustum,
        visit_primary_entities: bool,
    ) -> Self {
        if let Some(preparer) = preparer {
            preparer.begin_view_culling(camera, frustum);
        }
        Self {
            preparer: preparer.filter(|_| visit_primary_entities),
            frustum,
        }
    }

    pub(super) fn visit(
        &self,
        index: usize,
        entity: &ComRc<IEntity>,
        world: &mut Mat44,
    ) -> Option<bool> {
        self.preparer
            .and_then(|p| p.visit_primary_view_entity(index, entity, world, self.frustum))
    }
}

/// Read-only clock inputs passed to [`ScenePreparer::prepare_view`].
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct FrameClocks {
    pub elapsed_seconds: f32,
    pub elapsed_ms: u64,
    pub water_time: Option<f32>,
}

/// Read-only summary of one visible render-object candidate in a scene.
/// `candidate_index` is local to this view and addresses the same subdraw
/// in both `ScenePrepareContext::candidates` and the backend's draw payload.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RenderCandidate {
    pub candidate_index: usize,
    pub entity_index: usize,
    pub object_index: usize,
    pub program: ProgramKey,
    pub surface_role: SurfaceRole,
    pub blend: BlendMode,
    pub depth: DepthMode,
    pub cull: CullMode,
    pub casts_shadow: bool,
    pub world_bounds: Option<BoundingSphere>,
    pub camera_distance_sq: f32,
}

#[cfg(any(test, vitagl, wgpu_web))]
pub(super) fn basic_main_order(
    a: &RenderCandidate,
    a_transparent: (bool, Option<(u8, u64)>),
    b: &RenderCandidate,
    b_transparent: (bool, Option<(u8, u64)>),
) -> std::cmp::Ordering {
    let bucket = |draw: &RenderCandidate| match draw.blend {
        BlendMode::Opaque => 0,
        BlendMode::AlphaTest => 1,
        _ => 2,
    };
    bucket(a)
        .cmp(&bucket(b))
        .then_with(|| {
            if bucket(a) == 2 && bucket(b) == 2 {
                let distance = |draw: &RenderCandidate| {
                    if draw.camera_distance_sq.is_finite() {
                        draw.camera_distance_sq
                    } else {
                        f32::NEG_INFINITY
                    }
                };
                a_transparent
                    .cmp(&b_transparent)
                    .then_with(|| distance(b).total_cmp(&distance(a)))
            } else {
                std::cmp::Ordering::Equal
            }
        })
        .then_with(|| a.entity_index.cmp(&b.entity_index))
        .then_with(|| a.object_index.cmp(&b.object_index))
}

/// One ordered draw entry emitted by a [`ScenePreparer`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PreparedDraw {
    pub candidate_index: usize,
}

/// Result of composable opaque / cutout / transparent bucketing.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BucketedDraws {
    pub draws: Vec<PreparedDraw>,
    pub opaque_range: Range<usize>,
    pub cutout_range: Range<usize>,
    pub transparent_range: Range<usize>,
}

/// Optional secondary view requested by a [`ScenePreparer`] (such as shadow
/// cascades or planar water reflection).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SecondaryViewKind {
    ShadowCascades { count: u8, tile_size: u32 },
    WaterReflection { water_y: f32, harbor: bool },
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SecondaryViewRequest {
    pub kind: SecondaryViewKind,
    pub purpose: ViewPurpose,
}

/// Read-only input snapshot passed to [`ScenePreparer::prepare_view`] after
/// animation and world transforms have settled.
#[derive(Clone)]
pub struct ScenePrepareContext<'a> {
    pub view_purpose: ViewPurpose,
    pub camera: Option<&'a Camera>,
    pub viewport_extent: (u32, u32),
    pub clocks: FrameClocks,
    pub capabilities: BackendCapabilities,
    pub candidates: &'a [RenderCandidate],
    pub lighting: &'a SceneLighting,
    pub opaque_count: usize,
    pub cutout_count: usize,
    pub transparent_count: usize,
    pub shadow_cascade_counts: &'a [usize],
    pub reflection_sky_count: usize,
    pub reflection_opaque_count: usize,
    pub reflection_cutout_count: usize,
    pub reflection_sun_count: usize,
    pub reflection_only_count: usize,
    pub reflection_deferred_skin_count: usize,
    pub primary_water: Option<(f32, bool)>,
    pub has_water_refraction: bool,
    pub custom_fullscreen_effect: Option<CustomFullscreenEffect>,
    pub color_visibility_probe: Option<[f32; 2]>,
    pub shadow_tile_size: Option<u32>,
}

/// Per-view output produced by a [`ScenePreparer`].
#[derive(Debug, Clone, PartialEq)]
pub struct PreparedView {
    /// Optional custom ordered draw list overriding the backend's default
    /// bucketized draws for `DrawListKind::Main`. `None` uses the backend's
    /// default bucketized list (`opaque`, `cutout`, `transparent`).
    pub custom_draws: Option<Vec<PreparedDraw>>,
    pub secondary_views: Vec<SecondaryViewRequest>,
    pub plan: FramePlan,
}

impl PreparedView {
    /// Validates both custom draw candidate indices and the frame plan against
    /// backend capabilities and draw-list lengths.
    pub fn validate<F>(
        &self,
        capabilities: &BackendCapabilities,
        candidate_count: usize,
        list_len: F,
    ) -> Result<(), super::FramePlanError>
    where
        F: Fn(DrawListKind) -> usize,
    {
        if let Some(custom_draws) = self.custom_draws.as_ref() {
            for (draw_index, draw) in custom_draws.iter().enumerate() {
                if draw.candidate_index >= candidate_count {
                    return Err(super::FramePlanError::InvalidCandidateIndex {
                        draw_index,
                        candidate_index: draw.candidate_index,
                        candidate_count,
                    });
                }
            }
        }
        self.plan.validate(capabilities, list_len)
    }
}

pub(super) struct ValidatedPreparedView {
    view: PreparedView,
    candidate_count: usize,
}

#[cfg(any(test, vitagl))]
pub(super) struct BasicMainPass<'a> {
    pub label: &'static str,
    pub load: LoadOp,
    pub depth: DepthPolicy,
    range: Range<usize>,
    view: &'a ValidatedPreparedView,
}

#[cfg(any(test, vitagl))]
impl BasicMainPass<'_> {
    pub(super) fn candidate_indices(&self) -> impl ExactSizeIterator<Item = usize> + '_ {
        self.view.main_candidate_indices(self.range.clone())
    }
}

impl ValidatedPreparedView {
    pub(super) fn plan(&self) -> &FramePlan {
        &self.view.plan
    }

    pub(super) fn first_main_draw_at_or_after(&self, candidate_index: usize) -> Option<usize> {
        match &self.view.custom_draws {
            Some(draws) => draws
                .iter()
                .position(|draw| draw.candidate_index >= candidate_index),
            None => (candidate_index < self.candidate_count).then_some(candidate_index),
        }
    }

    fn main_candidate_indices(
        &self,
        range: Range<usize>,
    ) -> impl ExactSizeIterator<Item = usize> + '_ {
        let custom = self.view.custom_draws.as_deref();
        range.map(move |slot| custom.map_or(slot, |draws| draws[slot].candidate_index))
    }

    /// Preflight the complete view before exposing any passes to an executor
    /// that can only draw to a single primary color/depth target.
    #[cfg(any(test, vitagl))]
    pub(super) fn basic_main_passes(
        &self,
    ) -> Result<impl ExactSizeIterator<Item = BasicMainPass<'_>> + Clone + '_, super::FramePlanError>
    {
        use super::FramePlanError;

        if let Some(view) = self.view.secondary_views.first() {
            return Err(FramePlanError::UnsupportedSecondaryView {
                purpose: view.purpose,
            });
        }
        let passes = self.plan().passes();
        for (pass_index, pass) in passes.iter().enumerate() {
            let label = match pass {
                FramePass::DrawRange {
                    target: RenderTargetId::PrimaryColor,
                    list: DrawListKind::Main,
                    depth: DepthPolicy::Clear | DepthPolicy::Preserve,
                    reads,
                    ..
                } if reads.is_empty() => continue,
                FramePass::DrawRange { label, .. }
                | FramePass::CopyResolve { label, .. }
                | FramePass::Fullscreen { label, .. }
                | FramePass::ReadPixel { label, .. } => label,
            };
            return Err(FramePlanError::UnsupportedOperation {
                pass_index,
                label,
                reason: "basic main view requires a primary color/depth draw range with no attachment reads",
            });
        }
        Ok(passes.iter().map(|pass| {
            let FramePass::DrawRange {
                label,
                load_op,
                depth,
                range,
                ..
            } = pass
            else {
                unreachable!("basic main view preflight only accepts draw ranges");
            };
            BasicMainPass {
                label,
                load: *load_op,
                depth: *depth,
                range: range.clone(),
                view: self,
            }
        }))
    }

    pub(super) fn write_main_draw_trace(
        &self,
        out: &mut impl std::fmt::Write,
        ctx: &ScenePrepareContext<'_>,
    ) -> std::fmt::Result {
        writeln!(
            out,
            "view={:?} extent={}x{}",
            ctx.view_purpose, ctx.viewport_extent.0, ctx.viewport_extent.1,
        )?;
        for (pass, op) in self.plan().passes().iter().enumerate() {
            let FramePass::DrawRange {
                label,
                target,
                load_op,
                depth,
                list: DrawListKind::Main,
                range,
                ..
            } = op
            else {
                continue;
            };
            writeln!(
                out,
                "pass={pass} label={label:?} target={target:?} load={load_op:?} depth={depth:?} range={range:?}",
            )?;
            for (slot, index) in range
                .clone()
                .zip(self.main_candidate_indices(range.clone()))
            {
                let draw = &ctx.candidates[index];
                writeln!(
                    out,
                    "draw={slot} entity={} object={} program={:?} blend={:?} depth={:?} cull={:?}",
                    draw.entity_index,
                    draw.object_index,
                    draw.program.0,
                    draw.blend,
                    draw.depth,
                    draw.cull,
                )?;
            }
        }
        Ok(())
    }

    /// Resolve the selected sequence without reordering it. The default
    /// producer must follow candidate order and can stream native buckets.
    pub(super) fn resolve_main_draws<T>(
        &self,
        append_default: impl FnOnce(&mut Vec<T>),
        mut lookup: impl FnMut(usize) -> T,
    ) -> Vec<T> {
        match &self.view.custom_draws {
            Some(draws) => draws
                .iter()
                .map(|draw| lookup(draw.candidate_index))
                .collect(),
            None => {
                let mut draws = Vec::with_capacity(self.candidate_count);
                append_default(&mut draws);
                draws
            }
        }
    }
}

pub(super) fn prepare_main_view(
    preparer: &dyn ScenePreparer,
    ctx: &ScenePrepareContext<'_>,
) -> Result<ValidatedPreparedView, super::FramePlanError> {
    let view = preparer.prepare_view(ctx);
    let candidate_count = ctx.candidates.len();
    view.validate(&ctx.capabilities, candidate_count, |list| match list {
        DrawListKind::Main => view.custom_draws.as_ref().map_or(candidate_count, Vec::len),
        DrawListKind::ShadowCascade(index) => ctx
            .shadow_cascade_counts
            .get(usize::from(index))
            .copied()
            .unwrap_or(0),
        DrawListKind::ReflectionSky => ctx.reflection_sky_count,
        DrawListKind::Reflection => ctx.reflection_opaque_count,
        DrawListKind::ReflectionCutout => ctx.reflection_cutout_count,
        DrawListKind::ReflectionSun => ctx.reflection_sun_count,
        DrawListKind::ReflectionOnly => ctx.reflection_only_count,
        DrawListKind::ReflectionDeferredSkin => ctx.reflection_deferred_skin_count,
    })?;
    Ok(ValidatedPreparedView {
        view,
        candidate_count,
    })
}

/// Per-entity deferred-draw decision returned by
/// [`ScenePreparer::evaluate_deferred_entity`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DeferredEntityDecision {
    pub visible: bool,
    pub order: (u8, u64),
    pub distance_sq: f32,
    /// Opaque per-view token passed back to
    /// [`ScenePreparer::reorder_deferred_pass`] for pass-level tie-breaking.
    pub sort_token: u64,
}

/// One surviving main-view draw group, in the backend's fallback order.
#[derive(Clone, Copy)]
pub struct MainTransparentDraw<'a> {
    pub entity_index: usize,
    /// The live owner, if resolved from the view roster. An unresolved
    /// candidate cannot be matched to a live submission.
    pub entity: Option<&'a ComRc<IEntity>>,
    /// `None` denotes an indivisible deferred atomic, not an individual mesh.
    pub object_index: Option<usize>,
}

/// An already-admitted member of a transparent packet ordering probe.
#[derive(Clone, Copy)]
pub struct TransparentPacketMember {
    pub packet: usize,
    pub count: usize,
    pub rank: usize,
    /// The producer's stored distance, before any renderer key conversion.
    pub distance: f32,
    pub untested_alpha_head: bool,
}

pub type TransparentPacketProbe = fn(&ComRc<IEntity>, &Camera) -> Option<TransparentPacketMember>;
pub struct TransparentPacketNeighborProbe {
    pub neighbor_distance: fn(&ComRc<IEntity>, &Camera) -> Option<f32>,
    pub centroid_rank: Option<usize>,
    pub packet_precedes_neighbor: fn(packet_distance: f32, neighbor_distance: f32) -> bool,
    /// False only for a fixture that intentionally relocates across unclaimed draws.
    pub require_closed_span: bool,
}
/// `None` identifies candidates before water selection; `Some` supplies the resolved plane height.
pub type ReflectionPacketProbe =
    fn(&ComRc<IEntity>, &Camera, Option<f32>) -> Option<TransparentPacketMember>;

#[derive(Clone, Copy)]
pub struct ImmediatePacketMember {
    pub packet: usize,
    pub count: usize,
    pub rank: usize,
    pub alpha_ref: Option<u8>,
    pub opaque_source: bool,
}

pub type MainImmediateProbe = fn(&ComRc<IEntity>, &Camera) -> Option<ImmediatePacketMember>;
pub type ReflectionImmediateProbe =
    fn(&ComRc<IEntity>, &Camera, Option<f32>) -> Option<ImmediatePacketMember>;

pub struct ReflectionImmediateSectionsProbe {
    pub section: ReflectionImmediateProbe,
    pub raster: ReflectionSectionRaster,
}

#[derive(Clone, Copy)]
pub enum ReflectionSectionRaster {
    Legacy,
    LessEqual,
    Untested,
    Immediate,
}

/// Classification of how a render object participates in planar water
/// reflection passes. Determined by the scene's [`ScenePreparer`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReflectionRole {
    /// Excluded from planar water reflection (e.g. filtered out by reflection scope).
    Exclude,
    /// Rendered in the sky reflection pass (`DrawListKind::ReflectionSky`).
    Sky,
    /// Rendered in the standard world reflection pass (`Reflection`, `ReflectionCutout`, or `ReflectionOnly`).
    World,
    /// Rendered in the deferred reflection pass after the reflected sun (`ReflectionDeferredSkin`).
    DeferredAfterSun,
}

/// Policy returned by [`ScenePreparer::water_reflection_camera_policy`] to
/// configure planar water reflection without embedding game-specific harbor
/// heuristics in the Vulkan backend.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WaterReflectionCameraPolicy {
    /// Far-plane multiplier for the mirrored reflection projection (1.0 = match main camera).
    pub far_scale: f32,
    /// Whether the reflection shader should sample directional shadows (when rendered before reflection).
    pub sample_shadows: bool,
    /// Apply secondary scene fog to the reflected world even without directional shadows.
    pub use_secondary_world_fog: bool,
    /// Optional world-space Y clip plane (`Some(water_y)` for harbor reflection).
    pub world_clip_y: Option<f32>,
    /// Whether to allocate and bind the finite-depth sky reflection camera (`DrawListKind::ReflectionSky`).
    pub use_sky_camera: bool,
    /// Whether to allocate and bind the reflected-sun camera (`DrawListKind::ReflectionSun`).
    pub use_sun_camera: bool,
    /// Whether to use the harbor full-resolution reflection target and scene pipelines.
    pub use_harbor_target: bool,
    /// Whether reflection-only geometry outside the main frustum should be frustum-culled against the mirrored camera.
    pub cull_reflection_only: bool,
}

/// Scene-owned presentation hook invoked once per requested view (main,
/// offscreen preview, capture, shadow, reflection) after scene updates settle.
///
/// Implementations must not retain `ComRc<IScene>` (to avoid COM reference
/// cycles) and must not borrow frame-local buffers across calls.
pub trait ScenePreparer {
    fn prepare_view(&self, ctx: &ScenePrepareContext<'_>) -> PreparedView;

    /// Opt in if the basic pass set and primary traversal hooks supply all
    /// inputs needed by this policy.
    fn supports_basic_main_view(&self) -> bool {
        false
    }

    /// Reuse the scene's visible render roster for windowed Vulkan.
    /// Pre-view hooks must not install rendering on previously non-rendering entities.
    fn reuse_visible_render_roster(&self) -> bool {
        false
    }

    /// Entity tag for rigid world geometry eligible for a shared spatial broad phase.
    fn static_world_tag(&self) -> Option<&'static str> {
        None
    }

    /// Opt in to early rigid producer rejection. The predicate must exclude
    /// entities that need deferred evaluation, even when outside all views.
    /// Changes to the predicate's result must invalidate the entity's render bounds.
    fn rigid_producer_filter(&self) -> Option<fn(&crate::scene::CoreEntity) -> bool> {
        None
    }

    /// Called once at the start of view culling/bucketing, before any entities
    /// are evaluated.
    fn begin_view_culling(&self, _camera: &Camera, _frustum: &Frustum) {}

    /// Associate primary-view candidate entity indices with scene-owned metadata.
    /// A returned decision replaces bounds-based color admission for this entity.
    /// Implementations may replace the matrix used for admission and rendering.
    /// Entities with replacement matrices must not be in the static or producer indices.
    fn visit_primary_view_entity(
        &self,
        _index: usize,
        _entity: &ComRc<IEntity>,
        _world: &mut Mat44,
        _frustum: &Frustum,
    ) -> Option<bool> {
        None
    }

    /// Resolve registered per-object clipping before material selection, without
    /// moving the object into a deferred queue.
    fn evaluate_shared_color_clip(
        &self,
        clip: SharedColorCameraClip,
        world: &Mat44,
        eye: &Vec3,
        latch: bool,
    ) -> SharedColorClipDecision {
        (clip.policy.evaluate)(world, eye, clip.center, clip.distance, latch)
    }

    /// Optional per-entity deferred-draw evaluation. Returning `Some(decision)`
    /// overrides default per-render-object culling and groups the entity's
    /// render objects into a single deferred transparent draw entry.
    fn evaluate_deferred_entity(
        &self,
        _entity: &ComRc<IEntity>,
        _world: &Mat44,
        _camera: &Camera,
        _frustum: &Frustum,
    ) -> Option<DeferredEntityDecision> {
        None
    }

    /// Optional in-place pass-level reordering for a contiguous deferred
    /// transparent chunk. Each entry is `(distance_sq, sort_token, chunk_index)`.
    /// Return `true` when `entries` was reordered and should be applied.
    fn reorder_deferred_pass(&self, _pass: u8, _entries: &mut [(f32, u64, usize)]) -> bool {
        false
    }

    /// World-space point for ordinary main-view transparent distance sorting.
    /// `None` keeps the render object's centroid; this does not change culling or raster phases.
    fn main_transparent_sort_point(&self, _entity: &ComRc<IEntity>) -> Option<[f32; 3]> {
        None
    }

    /// Opt in if frame planning does not read transparent candidate bounds or distances.
    /// In ordinary main views, preordered draws with a supplied sort point may
    /// omit their exact bounds and report the sort distance instead of centroid distance.
    fn allows_deferred_transparent_bounds(&self) -> bool {
        false
    }

    /// Optional per-entity gate for the main color view, independent of caster and mirror lists.
    fn main_entity_gate(&self) -> Option<fn(&ComRc<IEntity>, &Frustum) -> bool> {
        None
    }

    /// Optional authoritative main-frustum decision for a draw with deferred
    /// weighted bounds. `None` for an entity retains per-draw bounds culling.
    fn deferred_skin_main_admission(
        &self,
        _entity: &ComRc<IEntity>,
        _frustum: &Frustum,
    ) -> Option<bool> {
        None
    }

    /// Project the complete live main-view queue onto surviving draw groups.
    /// Indices refer to the supplied fallback order. Return `None` if the
    /// producer stream is incomplete. Culled producers must already have been
    /// accounted for by the caller's queue; they are not in this iterator.
    /// Vulkan accepts only a complete permutation that preserves raster
    /// phases. It applies the permutation before expanding grouped atomics
    /// and does not consult the hook for auxiliary views.
    fn main_transparent_order(
        &self,
        _camera: &Camera,
        _draws: &mut dyn ExactSizeIterator<Item = MainTransparentDraw<'_>>,
    ) -> Option<Vec<usize>> {
        None
    }

    /// Optional paused-view probe. Admission and material state remain unchanged.
    fn transparent_packet_probe(&self) -> Option<TransparentPacketProbe> {
        None
    }

    /// Optional sorted rigid producer to replay with the paused packet. The
    /// optional rank selects a posed centroid instead of the packet key.
    fn transparent_packet_neighbor_probe(&self) -> Option<TransparentPacketNeighborProbe> {
        None
    }

    fn reflection_packet_probe(&self) -> Option<ReflectionPacketProbe> {
        None
    }

    /// Optional paused-view probe for a complete, already-admitted immediate packet.
    fn main_immediate_probe(&self) -> Option<MainImmediateProbe> {
        None
    }

    fn reflection_immediate_probe(&self) -> Option<ReflectionImmediateProbe> {
        None
    }

    /// Optional immediate ordering and state override for admitted harbor sections.
    fn reflection_immediate_sections_probe(&self) -> Option<ReflectionImmediateSectionsProbe> {
        None
    }

    /// Optional per-instance local light selection (up to 2 lights) for
    /// custom shaders that opt into `ProgramDesc::uses_instance_lights`.
    fn select_instance_lights(
        &self,
        _program: ProgramKey,
        _blend: BlendMode,
        _world_point: Vec3,
        _lights: &[SceneLightShading],
        _custom_flags: [f32; 4],
    ) -> [Option<SceneLightShading>; 2] {
        [None, None]
    }

    /// Policy hook: classify how a render object participates in planar water
    /// reflection passes.
    fn classify_reflection_object(
        &self,
        _surface_role: SurfaceRole,
        blend: BlendMode,
        _depth: DepthMode,
        _harbor: bool,
        _scope: crate::scene::WaterReflectionScope,
    ) -> ReflectionRole {
        match blend {
            BlendMode::Opaque | BlendMode::AlphaTest => ReflectionRole::World,
            _ => ReflectionRole::Exclude,
        }
    }

    /// Whether this program discards fragments below the reflection clip plane.
    fn reflection_clips_program(&self, _program: ProgramKey) -> bool {
        false
    }

    /// Optional camera-independent gate for ordinary planar reflection sources.
    /// Rejected sources do not participate in reflection staging or reuse.
    fn planar_reflection_source_gate(&self) -> Option<fn(&crate::scene::CoreEntity) -> bool> {
        None
    }

    /// Optional per-entity gate for the full planar world reflection.
    /// It receives the reflected frustum, independently of main-view admission.
    fn reflection_entity_gate(&self) -> Option<fn(&ComRc<IEntity>, &Frustum) -> bool> {
        None
    }

    /// Optional authoritative reflected-frustum decision for deferred skin.
    /// Only used when the reflection program applies the world clip itself.
    fn deferred_skin_reflection_admission(
        &self,
        _harbor: bool,
        _entity: &ComRc<IEntity>,
        _frustum: &Frustum,
    ) -> Option<bool> {
        None
    }

    /// Use a half-scene-resolution target for the simple planar reflection.
    fn use_half_size_planar_reflection(&self) -> bool {
        false
    }

    /// Adjust the plane used by simple planar reflection, not the water mesh.
    fn planar_reflection_height(&self, surface_y: f32) -> f32 {
        surface_y
    }

    /// Request a scene-color snapshot before simple planar water draws.
    fn wants_planar_refraction_snapshot(&self) -> bool {
        false
    }

    /// Policy hook: configure the planar water reflection camera and target
    /// selection for a visible water plane.
    fn water_reflection_camera_policy(
        &self,
        _water_y: f32,
        _harbor: bool,
        _far_scale: f32,
        _scope: crate::scene::WaterReflectionScope,
    ) -> WaterReflectionCameraPolicy {
        WaterReflectionCameraPolicy {
            far_scale: 1.0,
            sample_shadows: true,
            use_secondary_world_fog: false,
            world_clip_y: None,
            use_sky_camera: false,
            use_sun_camera: false,
            use_harbor_target: false,
            cull_reflection_only: false,
        }
    }
}

/// Default composable scene preparer used by plain scenes and as building blocks
/// for game-specific preparers.
#[derive(Debug, Default, Clone, Copy)]
pub struct DefaultScenePreparer;

/// Composable helper: frustum-cull read-only [`RenderCandidate`]s using a
/// camera frustum. Candidates without bounds are conservatively kept.
pub fn frustum_cull_candidates(frustum: &Frustum, candidates: &[RenderCandidate]) -> Vec<usize> {
    candidates
        .iter()
        .enumerate()
        .filter_map(|(idx, candidate)| match candidate.world_bounds {
            Some(sphere) => {
                let [x, y, z] = sphere.center;
                frustum
                    .planes
                    .iter()
                    .all(|&[nx, ny, nz, d]| nx * x + ny * y + nz * z + d >= -sphere.radius)
                    .then_some(idx)
            }
            None => Some(idx),
        })
        .collect()
}

/// Composable helper: partition candidate indices into opaque, cutout
/// (`BlendMode::AlphaTest`), and transparent (`AlphaBlend` / `Additive` /
/// `Multiply` / `InvSrcAlphaSrcAlpha`) ranges.
pub fn bucketize_candidates(
    candidates: &[RenderCandidate],
    visible_indices: &[usize],
) -> BucketedDraws {
    let mut opaque = Vec::new();
    let mut cutout = Vec::new();
    let mut transparent = Vec::new();

    for &idx in visible_indices {
        let Some(c) = candidates.get(idx) else {
            continue;
        };
        match c.blend {
            BlendMode::Opaque => opaque.push(c),
            BlendMode::AlphaTest => cutout.push(c),
            BlendMode::AlphaBlend
            | BlendMode::Additive
            | BlendMode::Multiply
            | BlendMode::MultiplyInverseSourceColor
            | BlendMode::Screen
            | BlendMode::InverseAlphaBlend
            | BlendMode::SourceDestinationAlpha
            | BlendMode::AlphaScreen
            | BlendMode::ColorScreen => transparent.push(c),
        }
    }

    let state_key = |c: &&RenderCandidate| {
        (
            c.depth != DepthMode::Skybox,
            c.blend as u8,
            c.depth as u8,
            c.cull as u8,
            c.entity_index,
            c.object_index,
        )
    };
    opaque.sort_by_key(state_key);
    cutout.sort_by_key(state_key);
    transparent.sort_by(|a, b| {
        b.camera_distance_sq
            .total_cmp(&a.camera_distance_sq)
            .then_with(|| a.entity_index.cmp(&b.entity_index))
            .then_with(|| a.object_index.cmp(&b.object_index))
    });

    let mut draws = Vec::with_capacity(opaque.len() + cutout.len() + transparent.len());
    let opaque_start = 0;
    draws.extend(opaque.iter().map(|c| PreparedDraw {
        candidate_index: c.candidate_index,
    }));
    let opaque_end = draws.len();
    draws.extend(cutout.iter().map(|c| PreparedDraw {
        candidate_index: c.candidate_index,
    }));
    let cutout_end = draws.len();
    draws.extend(transparent.iter().map(|c| PreparedDraw {
        candidate_index: c.candidate_index,
    }));
    let transparent_end = draws.len();

    BucketedDraws {
        draws,
        opaque_range: opaque_start..opaque_end,
        cutout_range: opaque_end..cutout_end,
        transparent_range: cutout_end..transparent_end,
    }
}

/// Composable helper: decide whether a view should request directional shadow
/// cascades based on backend capabilities, lighting, and prepared cascades.
pub fn plan_shadow_cascades(ctx: &ScenePrepareContext<'_>) -> Option<SecondaryViewRequest> {
    if !ctx.capabilities.supports_shadows || ctx.view_purpose != ViewPurpose::Main {
        return None;
    }
    let tile_size = ctx.shadow_tile_size?;
    let count = ctx
        .shadow_cascade_counts
        .len()
        .min(ctx.capabilities.max_shadow_cascades as usize) as u8;
    if count == 0 {
        return None;
    }
    Some(SecondaryViewRequest {
        kind: SecondaryViewKind::ShadowCascades { count, tile_size },
        purpose: ViewPurpose::Shadow,
    })
}

/// Composable helper: build the default ordered [`FramePlan`] for any view
/// (`Main`, `OffscreenTarget`, `Capture`, etc.).
pub fn build_default_frame_plan(ctx: &ScenePrepareContext<'_>) -> FramePlan {
    let mut plan = FramePlan::new();

    let opaque_end = ctx.opaque_count;
    let cutout_end = opaque_end + ctx.cutout_count;
    let total_main = cutout_end + ctx.transparent_count;

    // 1. Directional shadow cascades (Main view only, when supported).
    let mut scene_reads = Vec::new();
    if let Some(SecondaryViewRequest {
        kind: SecondaryViewKind::ShadowCascades { count, .. },
        ..
    }) = plan_shadow_cascades(ctx)
    {
        for cascade in 0..count {
            let len = ctx
                .shadow_cascade_counts
                .get(cascade as usize)
                .copied()
                .unwrap_or(0);
            plan.push(FramePass::DrawRange {
                label: "shadow-cascade",
                target: RenderTargetId::ShadowMap,
                reads: vec![],
                load_op: LoadOp::Clear,
                depth: DepthPolicy::Clear,
                list: DrawListKind::ShadowCascade(cascade),
                range: 0..len,
            });
        }
        scene_reads.push(RenderTargetId::ShadowMap);
    }

    // 2. Planar water reflection (Main view only, when supported and a water plane is visible).
    if ctx.capabilities.supports_water_reflection
        && ctx.view_purpose == ViewPurpose::Main
        && ctx.primary_water.is_some()
    {
        let mut started = false;
        let mut push_reflection = |label: &'static str, list: DrawListKind, count: usize| {
            let (load_op, depth, reads) = if !started {
                started = true;
                (LoadOp::Clear, DepthPolicy::Clear, scene_reads.clone())
            } else {
                (LoadOp::Load, DepthPolicy::Preserve, vec![])
            };
            plan.push(FramePass::DrawRange {
                label,
                target: RenderTargetId::WaterReflection,
                reads,
                load_op,
                depth,
                list,
                range: 0..count,
            });
        };
        if ctx.reflection_sky_count > 0 {
            push_reflection(
                "water-reflection-sky",
                DrawListKind::ReflectionSky,
                ctx.reflection_sky_count,
            );
        }
        if ctx.reflection_opaque_count > 0 || ctx.reflection_sky_count == 0 {
            push_reflection(
                "water-reflection",
                DrawListKind::Reflection,
                ctx.reflection_opaque_count,
            );
        }
        if ctx.reflection_cutout_count > 0 {
            push_reflection(
                "water-reflection-cutout",
                DrawListKind::ReflectionCutout,
                ctx.reflection_cutout_count,
            );
        }
        if ctx.reflection_only_count > 0 {
            push_reflection(
                "water-reflection-only",
                DrawListKind::ReflectionOnly,
                ctx.reflection_only_count,
            );
        }
        if ctx.reflection_sun_count > 0 {
            push_reflection(
                "water-reflection-sun",
                DrawListKind::ReflectionSun,
                ctx.reflection_sun_count,
            );
        }
        if ctx.reflection_deferred_skin_count > 0 {
            push_reflection(
                "water-reflection-deferred-skin",
                DrawListKind::ReflectionDeferredSkin,
                ctx.reflection_deferred_skin_count,
            );
        }
        scene_reads.push(RenderTargetId::WaterReflection);
    }

    // Determine whether scene color renders into an intermediate target for
    // fullscreen post-processing or directly into PrimaryColor.
    let custom_post = ctx.custom_fullscreen_effect.as_ref().filter(|_| {
        ctx.capabilities.supports_fullscreen_effects && ctx.view_purpose == ViewPurpose::Main
    });
    let bloom = ctx.lighting.bloom.filter(|_| {
        custom_post.is_none()
            && ctx.capabilities.supports_fullscreen_effects
            && ctx.view_purpose == ViewPurpose::Main
    });
    let scatter = ctx.lighting.light_scatter.filter(|_| {
        ctx.camera.is_some()
            && ctx.capabilities.supports_fullscreen_effects
            && ctx.view_purpose == ViewPurpose::Main
    });
    let uses_fullscreen_post = custom_post.is_some() || bloom.is_some() || scatter.is_some();
    let scene_target = if uses_fullscreen_post {
        RenderTargetId::SceneColor
    } else {
        RenderTargetId::PrimaryColor
    };

    // 3. Opaque + cutout scene draws.
    plan.push(FramePass::DrawRange {
        label: "scene-opaque",
        target: scene_target,
        reads: scene_reads.clone(),
        load_op: LoadOp::Clear,
        depth: DepthPolicy::Clear,
        list: DrawListKind::Main,
        range: 0..opaque_end,
    });
    if ctx.cutout_count > 0 {
        plan.push(FramePass::DrawRange {
            label: "scene-cutout",
            target: scene_target,
            reads: vec![],
            load_op: LoadOp::Load,
            depth: DepthPolicy::Preserve,
            list: DrawListKind::Main,
            range: opaque_end..cutout_end,
        });
    }

    // 4. Optional water refraction snapshot positioned at the first
    //    water draw in the transparent range (or right before transparent draws
    //    when no water candidate is tagged in the slice).
    let water_refraction = ctx.capabilities.supports_water_reflection
        && ctx.view_purpose == ViewPurpose::Main
        && ctx.primary_water.is_some()
        && ctx.has_water_refraction;
    let refraction_split = if water_refraction {
        ctx.candidates
            .get(cutout_end..total_main)
            .and_then(|slice| {
                slice
                    .iter()
                    .position(|c| c.surface_role == SurfaceRole::Water)
            })
            .map(|offset| cutout_end + offset)
            .unwrap_or(cutout_end)
    } else {
        cutout_end
    };

    if water_refraction && refraction_split > cutout_end {
        plan.push(FramePass::DrawRange {
            label: "scene-transparent-pre-water",
            target: scene_target,
            reads: vec![],
            load_op: LoadOp::Load,
            depth: DepthPolicy::Preserve,
            list: DrawListKind::Main,
            range: cutout_end..refraction_split,
        });
    }

    let mut transparent_reads = Vec::new();
    if water_refraction {
        plan.push(FramePass::CopyResolve {
            label: "water-refraction-snapshot",
            src: scene_target,
            dst: RenderTargetId::WaterRefraction,
            preserve_depth: false,
        });
        transparent_reads.push(RenderTargetId::WaterRefraction);
    }

    // 5. Transparent scene draws (preserving scene depth).
    let post_refraction_start = if water_refraction {
        refraction_split
    } else {
        cutout_end
    };
    if post_refraction_start < total_main {
        plan.push(FramePass::DrawRange {
            label: "scene-transparent",
            target: scene_target,
            reads: transparent_reads,
            load_op: LoadOp::Load,
            depth: DepthPolicy::Preserve,
            list: DrawListKind::Main,
            range: post_refraction_start..total_main,
        });
    }

    // 6. Optional 1x1 pixel visibility probe (before fullscreen overlays).
    if let Some(ndc_center) = ctx.color_visibility_probe
        && ctx.capabilities.supports_pixel_readback
        && ctx.view_purpose == ViewPurpose::Main
    {
        plan.push(FramePass::ReadPixel {
            label: "color-visibility-probe",
            src: scene_target,
            ndc_center,
        });
    }

    // 7. Fullscreen post-processing (a custom fullscreen effect takes precedence
    // over bloom; radial light scatter can compose alongside bloom).
    if let Some(effect) = custom_post {
        plan.push(FramePass::Fullscreen {
            label: effect.id,
            target: RenderTargetId::PrimaryColor,
            reads: vec![RenderTargetId::SceneColor],
            load_op: LoadOp::Clear,
            depth: DepthPolicy::None,
            effect: FullscreenEffect::Custom(effect.clone()),
        });
    } else if bloom.is_some() && scatter.is_some() {
        // Bloom composites SceneColor into PrimaryColor; radial light scatter
        // then overlays additively onto PrimaryColor without altering Bloom's input.
        plan.push(FramePass::Fullscreen {
            label: "bloom-composite",
            target: RenderTargetId::PrimaryColor,
            reads: vec![RenderTargetId::SceneColor],
            load_op: LoadOp::Clear,
            depth: DepthPolicy::None,
            effect: FullscreenEffect::Bloom,
        });
        plan.push(FramePass::Fullscreen {
            label: "light-scatter",
            target: RenderTargetId::PrimaryColor,
            reads: vec![RenderTargetId::SceneColor],
            load_op: LoadOp::Load,
            depth: DepthPolicy::None,
            effect: FullscreenEffect::LightScatter,
        });
    } else if bloom.is_some() {
        plan.push(FramePass::Fullscreen {
            label: "bloom-composite",
            target: RenderTargetId::PrimaryColor,
            reads: vec![RenderTargetId::SceneColor],
            load_op: LoadOp::Clear,
            depth: DepthPolicy::None,
            effect: FullscreenEffect::Bloom,
        });
    } else if scatter.is_some() {
        plan.push(FramePass::Fullscreen {
            label: "light-scatter",
            target: RenderTargetId::PrimaryColor,
            reads: vec![RenderTargetId::SceneColor],
            load_op: LoadOp::Clear,
            depth: DepthPolicy::None,
            effect: FullscreenEffect::LightScatter,
        });
    }

    plan
}

impl ScenePreparer for DefaultScenePreparer {
    fn supports_basic_main_view(&self) -> bool {
        true
    }

    fn prepare_view(&self, ctx: &ScenePrepareContext<'_>) -> PreparedView {
        let mut secondary_views = Vec::new();
        if let Some(shadow_view) = plan_shadow_cascades(ctx) {
            secondary_views.push(shadow_view);
        }
        if ctx.capabilities.supports_water_reflection
            && ctx.view_purpose == ViewPurpose::Main
            && let Some((water_y, harbor)) = ctx.primary_water
        {
            secondary_views.push(SecondaryViewRequest {
                kind: SecondaryViewKind::WaterReflection { water_y, harbor },
                purpose: ViewPurpose::Reflection,
            });
        }
        let plan = build_default_frame_plan(ctx);
        PreparedView {
            custom_draws: None,
            secondary_views,
            plan,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rendering::TEXTURED_NO_LIGHT_PROGRAM;

    #[test]
    fn primary_traversal_initializes_view_and_preserves_admission_and_pose() {
        use std::cell::Cell;

        #[derive(Default)]
        struct Policy {
            starts: Cell<usize>,
            visits: Cell<usize>,
        }

        impl ScenePreparer for Policy {
            fn prepare_view(&self, ctx: &ScenePrepareContext<'_>) -> PreparedView {
                DefaultScenePreparer.prepare_view(ctx)
            }

            fn begin_view_culling(&self, _: &Camera, _: &Frustum) {
                self.starts.set(self.starts.get() + 1);
            }

            fn visit_primary_view_entity(
                &self,
                index: usize,
                _: &ComRc<IEntity>,
                world: &mut Mat44,
                _: &Frustum,
            ) -> Option<bool> {
                assert_eq!(self.starts.get(), 1);
                self.visits.set(self.visits.get() + 1);
                match index {
                    4 => {
                        world[3][0] = 42.0;
                        Some(true)
                    }
                    6 => Some(false),
                    _ => None,
                }
            }
        }

        let camera = Camera::new();
        let frustum = camera.frustum();
        let policy = Policy::default();
        let entity = crate::scene::CoreEntity::create("primary traversal".into(), true);
        let mut world = Mat44::new_identity();
        let traversal = PrimaryViewTraversal::begin(Some(&policy), &camera, &frustum, true);
        assert_eq!(traversal.visit(4, &entity, &mut world), Some(true));
        assert_eq!(world[3][0], 42.0);
        assert_eq!(traversal.visit(6, &entity, &mut world), Some(false));
        assert_eq!(traversal.visit(8, &entity, &mut world), None);

        let traversal = PrimaryViewTraversal::begin(Some(&policy), &camera, &frustum, false);
        assert_eq!(traversal.visit(4, &entity, &mut world), None);
        assert_eq!(policy.starts.get(), 2);
        assert_eq!(policy.visits.get(), 3);
    }

    fn sample_candidate(idx: usize, blend: BlendMode, dist: f32) -> RenderCandidate {
        RenderCandidate {
            candidate_index: idx,
            entity_index: idx,
            object_index: 0,
            program: TEXTURED_NO_LIGHT_PROGRAM.key(),
            surface_role: SurfaceRole::Standard,
            blend,
            depth: DepthMode::TestWriteLessEqual,
            cull: CullMode::Back,
            casts_shadow: true,
            world_bounds: None,
            camera_distance_sq: dist,
        }
    }

    fn basic_capture_context<'a>(
        candidates: &'a [RenderCandidate],
        lighting: &'a SceneLighting,
    ) -> ScenePrepareContext<'a> {
        ScenePrepareContext {
            view_purpose: ViewPurpose::Capture,
            camera: None,
            viewport_extent: (32, 32),
            clocks: FrameClocks::default(),
            capabilities: BackendCapabilities::BASIC_OFFSCREEN,
            candidates,
            lighting,
            opaque_count: candidates.len(),
            cutout_count: 0,
            transparent_count: 0,
            shadow_cascade_counts: &[],
            reflection_sky_count: 0,
            reflection_opaque_count: 0,
            reflection_cutout_count: 0,
            reflection_sun_count: 0,
            reflection_only_count: 0,
            reflection_deferred_skin_count: 0,
            primary_water: None,
            has_water_refraction: false,
            custom_fullscreen_effect: None,
            color_visibility_probe: None,
            shadow_tile_size: None,
        }
    }

    #[test]
    fn bucketize_candidates_partitions_and_sorts_transparent_back_to_front() {
        let candidates = [
            sample_candidate(0, BlendMode::AlphaBlend, 4.0),
            sample_candidate(1, BlendMode::Opaque, 10.0),
            sample_candidate(2, BlendMode::AlphaTest, 5.0),
            sample_candidate(3, BlendMode::Additive, 25.0),
        ];
        let bucketed = bucketize_candidates(&candidates, &[0, 1, 2, 3]);
        assert_eq!(bucketed.opaque_range, 0..1);
        assert_eq!(bucketed.cutout_range, 1..2);
        assert_eq!(bucketed.transparent_range, 2..4);
        assert_eq!(bucketed.draws[0].candidate_index, 1);
        assert_eq!(bucketed.draws[1].candidate_index, 2);
        // Farther transparent draw (dist 25) precedes nearer draw (dist 4).
        assert_eq!(bucketed.draws[2].candidate_index, 3);
        assert_eq!(bucketed.draws[3].candidate_index, 0);
    }

    #[test]
    fn basic_main_order_keeps_opaque_order_and_retains_unknown_transparent_draws() {
        let mut candidates = [
            sample_candidate(0, BlendMode::AlphaBlend, f32::NAN),
            sample_candidate(1, BlendMode::Opaque, 0.0),
            sample_candidate(2, BlendMode::AlphaTest, 0.0),
            RenderCandidate {
                depth: DepthMode::TestOnly,
                ..sample_candidate(3, BlendMode::Opaque, 0.0)
            },
            sample_candidate(4, BlendMode::AlphaBlend, 4.0),
            sample_candidate(5, BlendMode::AlphaBlend, 8.0),
            RenderCandidate {
                entity_index: 5,
                object_index: 1,
                ..sample_candidate(6, BlendMode::AlphaBlend, 8.0)
            },
        ];
        candidates.swap(5, 6);
        candidates.sort_unstable_by(|a, b| basic_main_order(a, (false, None), b, (false, None)));
        assert_eq!(
            candidates.map(|draw| draw.candidate_index),
            [1, 3, 2, 5, 6, 4, 0]
        );
    }

    #[test]
    fn basic_main_order_keeps_late_and_registered_effects_after_world_transparency() {
        let mut draws = [
            (
                sample_candidate(0, BlendMode::Additive, 25.0),
                (true, Some((1, 5))),
            ),
            (
                sample_candidate(1, BlendMode::AlphaBlend, 8.0),
                (false, None),
            ),
            (
                sample_candidate(2, BlendMode::Additive, f32::NAN),
                (true, None),
            ),
            (
                sample_candidate(3, BlendMode::Additive, 2.0),
                (true, Some((1, 2))),
            ),
            (sample_candidate(4, BlendMode::AlphaTest, 0.0), (true, None)),
        ];
        draws.sort_unstable_by(|(a, a_order), (b, b_order)| {
            basic_main_order(a, *a_order, b, *b_order)
        });
        assert_eq!(draws.map(|(draw, _)| draw.candidate_index), [4, 1, 2, 3, 0]);
    }

    #[test]
    fn shared_main_selection_preserves_subdraw_order_and_validates_selected_ranges() {
        struct Selection<'a>(&'a [usize], usize);

        impl ScenePreparer for Selection<'_> {
            fn prepare_view(&self, _ctx: &ScenePrepareContext<'_>) -> PreparedView {
                let mut plan = FramePlan::new();
                plan.push(FramePass::DrawRange {
                    label: "ordered",
                    target: RenderTargetId::PrimaryColor,
                    reads: vec![],
                    load_op: LoadOp::Clear,
                    depth: DepthPolicy::Clear,
                    list: DrawListKind::Main,
                    range: 0..self.1,
                });
                PreparedView {
                    custom_draws: Some(
                        self.0
                            .iter()
                            .map(|&candidate_index| PreparedDraw { candidate_index })
                            .collect(),
                    ),
                    secondary_views: vec![],
                    plan,
                }
            }
        }

        let lighting = SceneLighting::default();
        let candidates = [
            sample_candidate(0, BlendMode::Opaque, 0.0),
            RenderCandidate {
                entity_index: 0,
                object_index: 1,
                depth: DepthMode::TestOnly,
                ..sample_candidate(1, BlendMode::AlphaBlend, 0.0)
            },
            RenderCandidate {
                entity_index: 0,
                object_index: 2,
                ..sample_candidate(2, BlendMode::AlphaTest, 0.0)
            },
        ];
        let ctx = ScenePrepareContext {
            opaque_count: 1,
            cutout_count: 1,
            transparent_count: 1,
            ..basic_capture_context(&candidates, &lighting)
        };
        let selected = prepare_main_view(&Selection(&[2, 1, 2], 3), &ctx).unwrap();
        let draws = selected.resolve_main_draws(
            |_| panic!("explicit selection must not append the default bucket order"),
            |index| &candidates[index],
        );
        let trace: Vec<_> = draws
            .iter()
            .map(|draw| (draw.entity_index, draw.object_index, draw.blend, draw.depth))
            .collect();
        assert_eq!(
            trace,
            [
                (0, 2, BlendMode::AlphaTest, DepthMode::TestWriteLessEqual),
                (0, 1, BlendMode::AlphaBlend, DepthMode::TestOnly),
                (0, 2, BlendMode::AlphaTest, DepthMode::TestWriteLessEqual),
            ],
        );
        assert_eq!(selected.first_main_draw_at_or_after(2), Some(0));
        let mut trace = String::new();
        selected.write_main_draw_trace(&mut trace, &ctx).unwrap();
        let mut lines = trace.lines();
        assert_eq!(lines.next(), Some("view=Capture extent=32x32"));
        assert_eq!(
            lines.next(),
            Some("pass=0 label=\"ordered\" target=PrimaryColor load=Clear depth=Clear range=0..3")
        );
        for (slot, (object, state)) in [
            (2, "blend=AlphaTest depth=TestWriteLessEqual cull=Back"),
            (1, "blend=AlphaBlend depth=TestOnly cull=Back"),
            (2, "blend=AlphaTest depth=TestWriteLessEqual cull=Back"),
        ]
        .into_iter()
        .enumerate()
        {
            let line = lines.next().unwrap();
            assert!(line.starts_with(&format!("draw={slot} entity=0 object={object} ")));
            assert!(line.ends_with(state));
        }
        assert_eq!(lines.next(), None);
        assert!(matches!(
            prepare_main_view(&Selection(&[1], 2), &ctx),
            Err(crate::rendering::FramePlanError::OutOfBoundsDrawRange { available: 1, .. })
        ));
        assert!(matches!(
            prepare_main_view(&Selection(&[3], 1), &ctx),
            Err(crate::rendering::FramePlanError::InvalidCandidateIndex { .. })
        ));

        let empty = prepare_main_view(&Selection(&[], 0), &ctx).unwrap();
        assert!(
            empty
                .resolve_main_draws::<()>(
                    |_| panic!("an explicit empty selection must still override defaults"),
                    |_| panic!("there are no selected draws"),
                )
                .is_empty()
        );
    }

    #[test]
    fn basic_main_passes_keep_attachment_actions_and_pass_local_draw_order() {
        use crate::rendering::FramePlanError;

        struct FixedView(PreparedView);
        impl ScenePreparer for FixedView {
            fn prepare_view(&self, _: &ScenePrepareContext<'_>) -> PreparedView {
                self.0.clone()
            }
        }

        let lighting = SceneLighting::default();
        let candidates = [0, 1, 2].map(|i| sample_candidate(i, BlendMode::Opaque, 0.0));
        let ctx = basic_capture_context(&candidates, &lighting);
        let mut plan = FramePlan::new();
        let pass = |label, target, load_op, depth, range| FramePass::DrawRange {
            label,
            target,
            reads: vec![],
            load_op,
            depth,
            list: DrawListKind::Main,
            range,
        };
        plan.push(pass(
            "first",
            RenderTargetId::PrimaryColor,
            LoadOp::Clear,
            DepthPolicy::Clear,
            1..3,
        ));
        plan.push(pass(
            "replay",
            RenderTargetId::PrimaryColor,
            LoadOp::Load,
            DepthPolicy::Clear,
            0..2,
        ));
        let mut policy = FixedView(PreparedView {
            custom_draws: Some(
                [2, 0, 2]
                    .map(|candidate_index| PreparedDraw { candidate_index })
                    .to_vec(),
            ),
            secondary_views: vec![],
            plan,
        });
        let selected = prepare_main_view(&policy, &ctx).unwrap();
        let trace: Vec<_> = selected
            .basic_main_passes()
            .unwrap()
            .map(|pass| {
                (
                    pass.label,
                    pass.load,
                    pass.depth,
                    pass.candidate_indices().collect::<Vec<_>>(),
                )
            })
            .collect();
        assert_eq!(
            trace,
            [
                ("first", LoadOp::Clear, DepthPolicy::Clear, vec![0, 2]),
                ("replay", LoadOp::Load, DepthPolicy::Clear, vec![2, 0]),
            ]
        );

        let mut unsupported_policy = FixedView(policy.0.clone());
        unsupported_policy.0.plan.push(pass(
            "intermediate",
            RenderTargetId::SceneColor,
            LoadOp::Clear,
            DepthPolicy::Clear,
            0..1,
        ));
        let unsupported = prepare_main_view(&unsupported_policy, &ctx).unwrap();
        assert!(matches!(
            unsupported.basic_main_passes(),
            Err(FramePlanError::UnsupportedOperation {
                pass_index: 2,
                label: "intermediate",
                ..
            })
        ));

        policy.0.secondary_views.push(SecondaryViewRequest {
            kind: SecondaryViewKind::ShadowCascades {
                count: 1,
                tile_size: 256,
            },
            purpose: ViewPurpose::Shadow,
        });
        assert!(matches!(
            prepare_main_view(&policy, &ctx)
                .unwrap()
                .basic_main_passes(),
            Err(FramePlanError::UnsupportedSecondaryView {
                purpose: ViewPurpose::Shadow
            })
        ));

        let empty_ctx = basic_capture_context(&[], &lighting);
        let empty = prepare_main_view(&DefaultScenePreparer, &empty_ctx).unwrap();
        let mut passes = empty.basic_main_passes().unwrap();
        let clear = passes.next().unwrap();
        assert_eq!(
            (clear.load, clear.depth),
            (LoadOp::Clear, DepthPolicy::Clear)
        );
        assert_eq!(clear.candidate_indices().len(), 0);
        assert!(passes.next().is_none());
    }

    #[test]
    fn default_preparer_produces_valid_plans_for_main_offscreen_and_capture() {
        let lighting = SceneLighting::default();
        let candidates = [
            sample_candidate(0, BlendMode::Opaque, 0.0),
            sample_candidate(1, BlendMode::AlphaTest, 0.0),
            sample_candidate(2, BlendMode::AlphaBlend, 0.0),
        ];
        let full_caps = BackendCapabilities {
            supports_shadows: true,
            supports_water_reflection: true,
            supports_fullscreen_effects: true,
            supports_pixel_readback: true,
            max_shadow_cascades: 3,
        };

        for (purpose, caps) in [
            (ViewPurpose::Main, full_caps),
            (
                ViewPurpose::OffscreenTarget,
                BackendCapabilities::BASIC_OFFSCREEN,
            ),
            (ViewPurpose::Capture, BackendCapabilities::BASIC_OFFSCREEN),
        ] {
            let ctx = ScenePrepareContext {
                view_purpose: purpose,
                camera: None,
                viewport_extent: (800, 600),
                clocks: FrameClocks::default(),
                capabilities: caps,
                candidates: &candidates,
                lighting: &lighting,
                opaque_count: 1,
                cutout_count: 1,
                transparent_count: 1,
                shadow_cascade_counts: &[4, 2, 1],
                reflection_sky_count: 0,
                reflection_opaque_count: 0,
                reflection_cutout_count: 0,
                reflection_sun_count: 0,
                reflection_only_count: 0,
                reflection_deferred_skin_count: 0,
                primary_water: None,
                has_water_refraction: false,
                custom_fullscreen_effect: None,
                color_visibility_probe: None,
                shadow_tile_size: Some(2048),
            };
            let prepared = prepare_main_view(&DefaultScenePreparer, &ctx).unwrap();
            let draws = prepared.resolve_main_draws(
                |draws| draws.extend(candidates.iter().map(|candidate| candidate.blend)),
                |_| panic!("default selection must stream the backend's buckets"),
            );
            assert_eq!(
                draws,
                [
                    BlendMode::Opaque,
                    BlendMode::AlphaTest,
                    BlendMode::AlphaBlend
                ]
            );
            assert_eq!(
                prepared.plan().has_shadow_pass(),
                purpose == ViewPurpose::Main,
                "only Main view should include shadow pass"
            );
        }
    }

    #[test]
    fn scene_owned_custom_preparer_drops_with_scene_and_composes_default_helpers() {
        use std::cell::Cell;
        use std::rc::Rc;

        struct CustomPreparer {
            dropped: Rc<Cell<bool>>,
            views_seen: Rc<Cell<u32>>,
        }

        impl Drop for CustomPreparer {
            fn drop(&mut self) {
                self.dropped.set(true);
            }
        }

        impl ScenePreparer for CustomPreparer {
            fn prepare_view(&self, ctx: &ScenePrepareContext<'_>) -> PreparedView {
                self.views_seen.set(self.views_seen.get() + 1);
                // Compose default helpers, overriding only what differs:
                // filter out transparent draws on Capture views.
                if ctx.view_purpose == ViewPurpose::Capture {
                    let indices: Vec<usize> = ctx
                        .candidates
                        .iter()
                        .enumerate()
                        .filter_map(|(i, c)| (c.blend != BlendMode::AlphaBlend).then_some(i))
                        .collect();
                    let bucketed = bucketize_candidates(ctx.candidates, &indices);
                    let mut plan = FramePlan::new();
                    plan.push(FramePass::DrawRange {
                        label: "capture-filtered",
                        target: RenderTargetId::PrimaryColor,
                        reads: vec![],
                        load_op: LoadOp::Clear,
                        depth: DepthPolicy::Clear,
                        list: DrawListKind::Main,
                        range: 0..bucketed.draws.len(),
                    });
                    PreparedView {
                        custom_draws: Some(bucketed.draws),
                        secondary_views: vec![],
                        plan,
                    }
                } else {
                    DefaultScenePreparer.prepare_view(ctx)
                }
            }
        }

        let dropped = Rc::new(Cell::new(false));
        let views_seen = Rc::new(Cell::new(0));
        let lighting = SceneLighting::default();
        let candidates = [
            sample_candidate(0, BlendMode::Opaque, 10.0),
            sample_candidate(1, BlendMode::AlphaBlend, 5.0),
        ];

        {
            let scene = crate::scene::CoreScene::create();
            scene
                .inner::<crate::scene::CoreScene>()
                .set_scene_preparer(Rc::new(CustomPreparer {
                    dropped: dropped.clone(),
                    views_seen: views_seen.clone(),
                }));

            let preparer = scene.inner::<crate::scene::CoreScene>().scene_preparer();
            let ctx = ScenePrepareContext {
                view_purpose: ViewPurpose::Capture,
                camera: None,
                viewport_extent: (320, 240),
                clocks: FrameClocks::default(),
                capabilities: BackendCapabilities::BASIC_OFFSCREEN,
                candidates: &candidates,
                lighting: &lighting,
                opaque_count: 1,
                cutout_count: 0,
                transparent_count: 1,
                shadow_cascade_counts: &[],
                reflection_sky_count: 0,
                reflection_opaque_count: 0,
                reflection_cutout_count: 0,
                reflection_sun_count: 0,
                reflection_only_count: 0,
                reflection_deferred_skin_count: 0,
                primary_water: None,
                has_water_refraction: false,
                custom_fullscreen_effect: None,
                color_visibility_probe: None,
                shadow_tile_size: None,
            };
            let prepared = preparer.prepare_view(&ctx);
            assert_eq!(views_seen.get(), 1);
            assert_eq!(prepared.custom_draws.as_ref().map(Vec::len), Some(1));
            assert_eq!(
                prepared
                    .plan
                    .validate(&BackendCapabilities::BASIC_OFFSCREEN, |_| 1),
                Ok(())
            );
        }

        assert!(
            dropped.get(),
            "custom ScenePreparer must drop with its owning CoreScene (no COM cycle)"
        );
    }

    #[test]
    fn prepared_view_validation_rejects_out_of_bounds_candidate_index() {
        let mut plan = FramePlan::new();
        plan.push(FramePass::DrawRange {
            label: "custom",
            target: RenderTargetId::PrimaryColor,
            reads: vec![],
            load_op: LoadOp::Clear,
            depth: DepthPolicy::Clear,
            list: DrawListKind::Main,
            range: 0..2,
        });
        let view = PreparedView {
            custom_draws: Some(vec![
                PreparedDraw { candidate_index: 0 },
                PreparedDraw { candidate_index: 5 },
            ]),
            secondary_views: Vec::new(),
            plan,
        };
        let err = view
            .validate(&BackendCapabilities::BASIC_OFFSCREEN, 2, |_| 2)
            .expect_err("out-of-bounds candidate_index must be rejected");
        assert_eq!(
            err,
            crate::rendering::FramePlanError::InvalidCandidateIndex {
                draw_index: 1,
                candidate_index: 5,
                candidate_count: 2,
            }
        );
    }

    #[test]
    fn multi_view_isolation_plain_scene_and_two_custom_previews_do_not_cross_contaminate() {
        use std::cell::Cell;
        use std::rc::Rc;

        struct PreviewPreparer {
            label: &'static str,
            include_transparent: bool,
            with_fullscreen: bool,
            dropped: Rc<Cell<bool>>,
        }

        impl Drop for PreviewPreparer {
            fn drop(&mut self) {
                self.dropped.set(true);
            }
        }

        impl ScenePreparer for PreviewPreparer {
            fn prepare_view(&self, ctx: &ScenePrepareContext<'_>) -> PreparedView {
                let indices: Vec<usize> = ctx
                    .candidates
                    .iter()
                    .enumerate()
                    .filter_map(|(i, c)| {
                        (self.include_transparent || c.blend != BlendMode::AlphaBlend).then_some(i)
                    })
                    .collect();
                let bucketed = bucketize_candidates(ctx.candidates, &indices);
                let mut plan = FramePlan::new();
                plan.push(FramePass::DrawRange {
                    label: self.label,
                    target: RenderTargetId::PrimaryColor,
                    reads: vec![],
                    load_op: LoadOp::Clear,
                    depth: DepthPolicy::Clear,
                    list: DrawListKind::Main,
                    range: 0..bucketed.draws.len(),
                });
                if self.with_fullscreen && ctx.capabilities.supports_fullscreen_effects {
                    plan.push(FramePass::Fullscreen {
                        label: "preview-fx",
                        target: RenderTargetId::PrimaryColor,
                        reads: vec![],
                        load_op: LoadOp::Load,
                        depth: DepthPolicy::None,
                        effect: FullscreenEffect::CustomProgram(TEXTURED_NO_LIGHT_PROGRAM.key()),
                    });
                }
                PreparedView {
                    custom_draws: Some(bucketed.draws),
                    secondary_views: vec![],
                    plan,
                }
            }
        }

        let plain_scene = crate::scene::CoreScene::create();
        let preview_a = crate::scene::CoreScene::create();
        let preview_b = crate::scene::CoreScene::create();

        let dropped_a = Rc::new(Cell::new(false));
        let dropped_b = Rc::new(Cell::new(false));

        {
            let a = preview_a.inner::<crate::scene::CoreScene>();
            a.set_scene_preparer(Rc::new(PreviewPreparer {
                label: "preview-a",
                include_transparent: false,
                with_fullscreen: true,
                dropped: dropped_a.clone(),
            }));
            let mut lighting = SceneLighting::default();
            lighting.custom_frame_params[0] = [10.0, 20.0, 0.0, 1.0];
            lighting.ambient = [0.2, 0.3, 0.4];
            a.set_lighting(lighting);
        }
        {
            let b = preview_b.inner::<crate::scene::CoreScene>();
            b.set_scene_preparer(Rc::new(PreviewPreparer {
                label: "preview-b",
                include_transparent: true,
                with_fullscreen: false,
                dropped: dropped_b.clone(),
            }));
            let mut lighting = SceneLighting::default();
            lighting.custom_frame_params[0] = [30.0, 40.0, 0.0, 1.0];
            lighting.ambient = [0.8, 0.7, 0.6];
            b.set_lighting(lighting);
        }

        let full_caps = BackendCapabilities {
            supports_shadows: true,
            supports_water_reflection: true,
            supports_fullscreen_effects: true,
            supports_pixel_readback: true,
            max_shadow_cascades: 2,
        };
        let candidates = [
            sample_candidate(0, BlendMode::Opaque, 12.0),
            sample_candidate(1, BlendMode::AlphaBlend, 4.0),
        ];

        let prepare = |scene: &ComRc<crate::comdef::IScene>, purpose: ViewPurpose| {
            let core = scene.inner::<crate::scene::CoreScene>();
            let lighting = core.lighting().clone();
            let preparer = core.scene_preparer();
            let ctx = ScenePrepareContext {
                view_purpose: purpose,
                camera: None,
                viewport_extent: (640, 480),
                clocks: FrameClocks::default(),
                capabilities: full_caps,
                candidates: &candidates,
                lighting: &lighting,
                opaque_count: 1,
                cutout_count: 0,
                transparent_count: 1,
                shadow_cascade_counts: &[],
                reflection_sky_count: 0,
                reflection_opaque_count: 0,
                reflection_cutout_count: 0,
                reflection_sun_count: 0,
                reflection_only_count: 0,
                reflection_deferred_skin_count: 0,
                primary_water: None,
                has_water_refraction: false,
                custom_fullscreen_effect: None,
                color_visibility_probe: None,
                shadow_tile_size: None,
            };
            let view = preparer.prepare_view(&ctx);
            (lighting, view)
        };

        // Interleave Main + Preview A + Preview B preparation in the same process.
        let (plain_light, plain_view) = prepare(&plain_scene, ViewPurpose::Main);
        let (light_a, view_a) = prepare(&preview_a, ViewPurpose::OffscreenTarget);
        let (light_b, view_b) = prepare(&preview_b, ViewPurpose::Capture);

        for (view, count) in [(&plain_view, 2usize), (&view_a, 1usize), (&view_b, 2usize)] {
            assert_eq!(view.plan.validate(&full_caps, |_| count), Ok(()));
        }

        // Plain scene retains untouched defaults and uses DefaultScenePreparer.
        assert_eq!(plain_light.custom_frame_params, [[0.0; 4]; 5]);
        assert!(plain_view.custom_draws.is_none());
        assert!(!plain_view.plan.passes().iter().any(|p| matches!(
            p,
            FramePass::Fullscreen {
                label: "preview-fx",
                ..
            }
        )));

        // Preview A and Preview B stay strictly isolated from each other and from Plain.
        assert_eq!(light_a.custom_frame_params[0], [10.0, 20.0, 0.0, 1.0]);
        assert_eq!(view_a.custom_draws.as_ref().map(Vec::len), Some(1));
        assert!(view_a.plan.passes().iter().any(|p| matches!(
            p,
            FramePass::Fullscreen {
                label: "preview-fx",
                ..
            }
        )));

        assert_eq!(light_b.custom_frame_params[0], [30.0, 40.0, 0.0, 1.0]);
        assert_eq!(view_b.custom_draws.as_ref().map(Vec::len), Some(2));
        assert!(!view_b.plan.passes().iter().any(|p| matches!(
            p,
            FramePass::Fullscreen {
                label: "preview-fx",
                ..
            }
        )));

        // Dropping Preview A releases only its preparer; Plain and Preview B stay live.
        drop(preview_a);
        assert!(dropped_a.get());
        assert!(!dropped_b.get());

        let (light_b_after, view_b_after) = prepare(&preview_b, ViewPurpose::OffscreenTarget);
        assert_eq!(light_b_after.custom_frame_params[0], [30.0, 40.0, 0.0, 1.0]);
        assert_eq!(view_b_after.custom_draws.as_ref().map(Vec::len), Some(2));

        drop(preview_b);
        assert!(dropped_b.get());
    }

    #[test]
    fn default_plan_preserves_harbor_reflection_order_and_bloom_then_scatter_contract() {
        let mut lighting = SceneLighting::default();
        lighting.bloom = Some(crate::scene::Bloom::new([1.0; 3], [0.5; 3], 2));
        lighting.light_scatter = Some((crate::math::Vec3::new(0.0, 10.0, 0.0), 1.0));
        let camera = crate::scene::Camera::new();
        let full_caps = BackendCapabilities {
            supports_shadows: true,
            supports_water_reflection: true,
            supports_fullscreen_effects: true,
            supports_pixel_readback: true,
            max_shadow_cascades: 3,
        };
        let ctx = ScenePrepareContext {
            view_purpose: ViewPurpose::Main,
            camera: Some(&camera),
            viewport_extent: (1280, 720),
            clocks: FrameClocks::default(),
            capabilities: full_caps,
            candidates: &[],
            lighting: &lighting,
            opaque_count: 3,
            cutout_count: 2,
            transparent_count: 1,
            shadow_cascade_counts: &[2, 2, 2],
            reflection_sky_count: 1,
            reflection_opaque_count: 3,
            reflection_cutout_count: 2,
            reflection_sun_count: 1,
            reflection_only_count: 2,
            reflection_deferred_skin_count: 1,
            primary_water: Some((0.0, true)),
            has_water_refraction: true,
            custom_fullscreen_effect: None,
            color_visibility_probe: None,
            shadow_tile_size: Some(1024),
        };
        let prepared = DefaultScenePreparer.prepare_view(&ctx);
        assert_eq!(
            prepared.plan.validate(&full_caps, |list| match list {
                DrawListKind::Main => 6,
                DrawListKind::ShadowCascade(_) => 2,
                DrawListKind::ReflectionSky => 1,
                DrawListKind::Reflection => 3,
                DrawListKind::ReflectionCutout => 2,
                DrawListKind::ReflectionOnly => 2,
                DrawListKind::ReflectionSun => 1,
                DrawListKind::ReflectionDeferredSkin => 1,
            }),
            Ok(())
        );

        let refl_lists: Vec<DrawListKind> = prepared
            .plan
            .passes()
            .iter()
            .filter_map(|p| match p {
                FramePass::DrawRange {
                    target: RenderTargetId::WaterReflection,
                    list,
                    ..
                } => Some(*list),
                _ => None,
            })
            .collect();
        assert_eq!(
            refl_lists,
            vec![
                DrawListKind::ReflectionSky,
                DrawListKind::Reflection,
                DrawListKind::ReflectionCutout,
                DrawListKind::ReflectionOnly,
                DrawListKind::ReflectionSun,
                DrawListKind::ReflectionDeferredSkin,
            ]
        );

        let fullscreen: Vec<_> = prepared
            .plan
            .passes()
            .iter()
            .filter_map(|p| match p {
                FramePass::Fullscreen {
                    target,
                    reads,
                    load_op,
                    effect,
                    ..
                } => Some((*target, reads.clone(), *load_op, effect.clone())),
                _ => None,
            })
            .collect();
        assert_eq!(
            fullscreen,
            vec![
                (
                    RenderTargetId::PrimaryColor,
                    vec![RenderTargetId::SceneColor],
                    LoadOp::Clear,
                    FullscreenEffect::Bloom,
                ),
                (
                    RenderTargetId::PrimaryColor,
                    vec![RenderTargetId::SceneColor],
                    LoadOp::Load,
                    FullscreenEffect::LightScatter,
                ),
            ]
        );
    }
}
