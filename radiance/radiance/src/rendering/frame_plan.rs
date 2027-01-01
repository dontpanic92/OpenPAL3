use std::collections::HashSet;
use std::ops::Range;

use super::{CustomFullscreenEffect, ProgramKey, ViewPurpose};

/// Logical render target referenced by a [`FramePlan`]. Backends own the
/// underlying GPU images, transient target pooling, resize, and barriers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RenderTargetId {
    /// Final output target for the active view (swapchain or offscreen target).
    PrimaryColor,
    /// Intermediate scene color buffer (used before post-processing / logical upscale).
    SceneColor,
    /// Directional shadow-map depth atlas.
    ShadowMap,
    /// Planar water reflection target.
    WaterReflection,
    /// Planar water refraction snapshot target.
    WaterRefraction,
    /// Backend-managed transient target identified by an opaque slot index.
    Transient(u16),
}

/// Color attachment load policy at the start of a pass.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LoadOp {
    Clear,
    Load,
    DontCare,
}

/// Depth attachment policy for a pass.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DepthPolicy {
    /// Clear depth to the far plane before drawing.
    Clear,
    /// Preserve depth written by an earlier pass on the same target.
    Preserve,
    /// Pass does not attach or depend on depth.
    None,
}

/// Identifies which ordered draw list a [`FramePass::DrawRange`] indexes into.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DrawListKind {
    /// Main view draw list (ordered opaque / cutout / transparent draws).
    Main,
    /// Directional shadow caster list for the given cascade index.
    ShadowCascade(u8),
    /// Sky objects rendered at the start of a planar water reflection pass.
    ReflectionSky,
    /// Planar water reflection opaque draw list.
    Reflection,
    /// Planar water reflection alpha-test cutout draw list.
    ReflectionCutout,
    /// Planar water reflection sun/sky-only draw list.
    ReflectionSun,
    /// Non-skin objects rendered exclusively in the water reflection pass.
    ReflectionOnly,
    /// Blended skin objects deferred to the end of the harbor water reflection pass.
    ReflectionDeferredSkin,
}

/// Fullscreen post-processing or composite effect executed by [`FramePass::Fullscreen`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FullscreenEffect {
    Bloom,
    Custom(CustomFullscreenEffect),
    LightScatter,
    CustomProgram(ProgramKey),
}

/// Minimal ordered frame-plan primitives. Backends translate these passes into
/// concrete GPU command buffers, barriers, and transient targets without
/// exposing backend-specific types.
#[derive(Debug, Clone, PartialEq)]
pub enum FramePass {
    DrawRange {
        label: &'static str,
        target: RenderTargetId,
        reads: Vec<RenderTargetId>,
        load_op: LoadOp,
        depth: DepthPolicy,
        list: DrawListKind,
        range: Range<usize>,
    },
    CopyResolve {
        label: &'static str,
        src: RenderTargetId,
        dst: RenderTargetId,
        preserve_depth: bool,
    },
    Fullscreen {
        label: &'static str,
        target: RenderTargetId,
        reads: Vec<RenderTargetId>,
        load_op: LoadOp,
        depth: DepthPolicy,
        effect: FullscreenEffect,
    },
    ReadPixel {
        label: &'static str,
        src: RenderTargetId,
        ndc_center: [f32; 2],
    },
}

/// Capabilities reported by a rendering backend for a specific view.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BackendCapabilities {
    pub supports_shadows: bool,
    pub supports_water_reflection: bool,
    pub supports_fullscreen_effects: bool,
    pub supports_pixel_readback: bool,
    pub max_shadow_cascades: u8,
}

impl BackendCapabilities {
    /// Minimal capability set for offscreen previews, captures, or simple backends.
    pub const BASIC_OFFSCREEN: Self = Self {
        supports_shadows: false,
        supports_water_reflection: false,
        supports_fullscreen_effects: false,
        supports_pixel_readback: false,
        max_shadow_cascades: 0,
    };
}

/// Validation failure returned by [`FramePlan::validate`] before command recording.
#[derive(Debug, Clone, PartialEq)]
pub enum FramePlanError {
    DrawResource(super::DrawResourceError),
    UploadBatch(super::UploadBatchError),
    BackendRecording(String),
    ReadBeforeWrite {
        pass_index: usize,
        label: &'static str,
        target: RenderTargetId,
    },
    SelfDependency {
        pass_index: usize,
        label: &'static str,
        target: RenderTargetId,
    },
    DepthNotInitialized {
        pass_index: usize,
        label: &'static str,
        target: RenderTargetId,
    },
    InvalidDrawRange {
        pass_index: usize,
        label: &'static str,
        start: usize,
        end: usize,
    },
    OutOfBoundsDrawRange {
        pass_index: usize,
        label: &'static str,
        list: DrawListKind,
        end: usize,
        available: usize,
    },
    InvalidCandidateIndex {
        draw_index: usize,
        candidate_index: usize,
        candidate_count: usize,
    },
    UnsupportedOperation {
        pass_index: usize,
        label: &'static str,
        reason: &'static str,
    },
    UnsupportedSecondaryView {
        purpose: ViewPurpose,
    },
}

impl std::fmt::Display for FramePlanError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::DrawResource(error) => error.fmt(f),
            Self::UploadBatch(error) => error.fmt(f),
            Self::BackendRecording(error) => write!(f, "record frame: {error}"),
            Self::ReadBeforeWrite {
                pass_index,
                label,
                target,
            } => write!(
                f,
                "frame plan pass {pass_index} ({label:?}) reads {target:?} before any pass writes it"
            ),
            Self::SelfDependency {
                pass_index,
                label,
                target,
            } => write!(
                f,
                "frame plan pass {pass_index} ({label:?}) both reads and writes {target:?}"
            ),
            Self::DepthNotInitialized {
                pass_index,
                label,
                target,
            } => write!(
                f,
                "frame plan pass {pass_index} ({label:?}) requests DepthPolicy::Preserve on {target:?} before depth was initialized"
            ),
            Self::InvalidDrawRange {
                pass_index,
                label,
                start,
                end,
            } => write!(
                f,
                "frame plan pass {pass_index} ({label:?}) has inverted draw range {start}..{end}"
            ),
            Self::OutOfBoundsDrawRange {
                pass_index,
                label,
                list,
                end,
                available,
            } => write!(
                f,
                "frame plan pass {pass_index} ({label:?}) draw range end {end} exceeds {list:?} length {available}"
            ),
            Self::InvalidCandidateIndex {
                draw_index,
                candidate_index,
                candidate_count,
            } => write!(
                f,
                "prepared draw {draw_index} references out-of-bounds candidate_index {candidate_index} (available: {candidate_count})"
            ),
            Self::UnsupportedOperation {
                pass_index,
                label,
                reason,
            } => write!(
                f,
                "frame plan pass {pass_index} ({label:?}) is unsupported by backend: {reason}"
            ),
            Self::UnsupportedSecondaryView { purpose } => {
                write!(f, "secondary view {purpose:?} is unsupported by backend")
            }
        }
    }
}

impl std::error::Error for FramePlanError {}

/// Ordered sequence of passes describing one view's GPU execution.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FramePlan {
    passes: Vec<FramePass>,
}

impl FramePlan {
    pub fn new() -> Self {
        Self { passes: Vec::new() }
    }

    pub fn push(&mut self, pass: FramePass) {
        self.passes.push(pass);
    }

    pub fn passes(&self) -> &[FramePass] {
        &self.passes
    }

    /// Move the default shadow/mirror prefix when the caller's mirror does not sample shadows.
    /// Custom pass layouts are left intact.
    pub fn move_unshadowed_reflection_before_shadows(&mut self) -> bool {
        let draws_to = |pass: &FramePass, expected| matches!(pass, FramePass::DrawRange { target, .. } if *target == expected);
        let shadows = self
            .passes
            .iter()
            .take_while(|pass| draws_to(pass, RenderTargetId::ShadowMap))
            .count();
        let mirrors = self.passes[shadows..]
            .iter()
            .take_while(|pass| draws_to(pass, RenderTargetId::WaterReflection))
            .count();
        if shadows == 0 || mirrors == 0 {
            return false;
        }
        let end = shadows + mirrors;
        for pass in &mut self.passes[shadows..end] {
            if let FramePass::DrawRange { reads, .. } = pass {
                reads.retain(|target| *target != RenderTargetId::ShadowMap);
            }
        }
        self.passes[..end].rotate_left(shadows);
        true
    }

    pub fn is_empty(&self) -> bool {
        self.passes.is_empty()
    }

    pub fn has_shadow_pass(&self) -> bool {
        self.passes.iter().any(|p| {
            matches!(
                p,
                FramePass::DrawRange {
                    target: RenderTargetId::ShadowMap,
                    ..
                }
            )
        })
    }

    pub fn has_water_reflection(&self) -> bool {
        self.passes.iter().any(|p| {
            matches!(
                p,
                FramePass::DrawRange {
                    target: RenderTargetId::WaterReflection,
                    ..
                }
            )
        })
    }

    pub fn has_fullscreen_effect(&self, predicate: impl Fn(&FullscreenEffect) -> bool) -> bool {
        self.passes.iter().any(|p| match p {
            FramePass::Fullscreen { effect, .. } => predicate(effect),
            _ => false,
        })
    }

    pub fn has_pixel_readback(&self) -> bool {
        self.passes
            .iter()
            .any(|p| matches!(p, FramePass::ReadPixel { .. }))
    }

    /// Validate target dependencies, depth preservation, draw-range bounds, and
    /// backend capability support before command recording begins.
    pub fn validate(
        &self,
        caps: &BackendCapabilities,
        list_len: impl Fn(DrawListKind) -> usize,
    ) -> Result<(), FramePlanError> {
        let mut written_targets: HashSet<RenderTargetId> = HashSet::new();
        let mut depth_initialized: HashSet<RenderTargetId> = HashSet::new();

        for (pass_index, pass) in self.passes.iter().enumerate() {
            match pass {
                FramePass::DrawRange {
                    label,
                    target,
                    reads,
                    load_op,
                    depth,
                    list,
                    range,
                } => {
                    if *target == RenderTargetId::ShadowMap && !caps.supports_shadows {
                        return Err(FramePlanError::UnsupportedOperation {
                            pass_index,
                            label,
                            reason: "shadow map target not supported for this view",
                        });
                    }
                    if matches!(
                        target,
                        RenderTargetId::WaterReflection | RenderTargetId::WaterRefraction
                    ) && !caps.supports_water_reflection
                    {
                        return Err(FramePlanError::UnsupportedOperation {
                            pass_index,
                            label,
                            reason: "water reflection/refraction target not supported for this view",
                        });
                    }
                    if let DrawListKind::ShadowCascade(cascade) = list
                        && *cascade >= caps.max_shadow_cascades
                    {
                        return Err(FramePlanError::UnsupportedOperation {
                            pass_index,
                            label,
                            reason: "shadow cascade index exceeds backend max_shadow_cascades",
                        });
                    }
                    if range.start > range.end {
                        return Err(FramePlanError::InvalidDrawRange {
                            pass_index,
                            label,
                            start: range.start,
                            end: range.end,
                        });
                    }
                    let available = list_len(*list);
                    if range.end > available {
                        return Err(FramePlanError::OutOfBoundsDrawRange {
                            pass_index,
                            label,
                            list: *list,
                            end: range.end,
                            available,
                        });
                    }
                    if *load_op == LoadOp::Load && !written_targets.contains(target) {
                        return Err(FramePlanError::ReadBeforeWrite {
                            pass_index,
                            label,
                            target: *target,
                        });
                    }
                    for read in reads {
                        if read == target {
                            return Err(FramePlanError::SelfDependency {
                                pass_index,
                                label,
                                target: *read,
                            });
                        }
                        if !written_targets.contains(read) {
                            return Err(FramePlanError::ReadBeforeWrite {
                                pass_index,
                                label,
                                target: *read,
                            });
                        }
                    }
                    match depth {
                        DepthPolicy::Clear => {
                            depth_initialized.insert(*target);
                        }
                        DepthPolicy::Preserve => {
                            if !depth_initialized.contains(target) {
                                return Err(FramePlanError::DepthNotInitialized {
                                    pass_index,
                                    label,
                                    target: *target,
                                });
                            }
                        }
                        DepthPolicy::None => {}
                    }
                    written_targets.insert(*target);
                }
                FramePass::CopyResolve {
                    label,
                    src,
                    dst,
                    preserve_depth,
                } => {
                    if src == dst {
                        return Err(FramePlanError::SelfDependency {
                            pass_index,
                            label,
                            target: *src,
                        });
                    }
                    if !written_targets.contains(src) {
                        return Err(FramePlanError::ReadBeforeWrite {
                            pass_index,
                            label,
                            target: *src,
                        });
                    }
                    if *dst == RenderTargetId::WaterRefraction && !caps.supports_water_reflection {
                        return Err(FramePlanError::UnsupportedOperation {
                            pass_index,
                            label,
                            reason: "water refraction copy not supported for this view",
                        });
                    }
                    written_targets.insert(*dst);
                    if *preserve_depth && depth_initialized.contains(src) {
                        depth_initialized.insert(*dst);
                    }
                }
                FramePass::Fullscreen {
                    label,
                    target,
                    reads,
                    load_op,
                    depth,
                    effect: _,
                } => {
                    if !caps.supports_fullscreen_effects {
                        return Err(FramePlanError::UnsupportedOperation {
                            pass_index,
                            label,
                            reason: "fullscreen effects not supported for this view",
                        });
                    }
                    if *load_op == LoadOp::Load && !written_targets.contains(target) {
                        return Err(FramePlanError::ReadBeforeWrite {
                            pass_index,
                            label,
                            target: *target,
                        });
                    }
                    for read in reads {
                        if read == target {
                            return Err(FramePlanError::SelfDependency {
                                pass_index,
                                label,
                                target: *read,
                            });
                        }
                        if !written_targets.contains(read) {
                            return Err(FramePlanError::ReadBeforeWrite {
                                pass_index,
                                label,
                                target: *read,
                            });
                        }
                    }
                    if *depth == DepthPolicy::Preserve && !depth_initialized.contains(target) {
                        return Err(FramePlanError::DepthNotInitialized {
                            pass_index,
                            label,
                            target: *target,
                        });
                    }
                    if *depth == DepthPolicy::Clear {
                        depth_initialized.insert(*target);
                    }
                    written_targets.insert(*target);
                }
                FramePass::ReadPixel {
                    label,
                    src,
                    ndc_center,
                } => {
                    if !caps.supports_pixel_readback {
                        return Err(FramePlanError::UnsupportedOperation {
                            pass_index,
                            label,
                            reason: "pixel readback not supported for this view",
                        });
                    }
                    if !ndc_center.iter().all(|v| (-1.0..1.0).contains(v)) {
                        return Err(FramePlanError::UnsupportedOperation {
                            pass_index,
                            label,
                            reason: "pixel readback NDC center out of (-1, 1) bounds",
                        });
                    }
                    if !written_targets.contains(src) {
                        return Err(FramePlanError::ReadBeforeWrite {
                            pass_index,
                            label,
                            target: *src,
                        });
                    }
                }
            }
        }

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FULL_CAPS: BackendCapabilities = BackendCapabilities {
        supports_shadows: true,
        supports_water_reflection: true,
        supports_fullscreen_effects: true,
        supports_pixel_readback: true,
        max_shadow_cascades: 3,
    };

    #[test]
    fn unshadowed_reflection_moves_as_one_pass_group() {
        let draw = |target, reads, load_op, depth, list| FramePass::DrawRange {
            label: "fixture",
            target,
            reads,
            load_op,
            depth,
            list,
            range: 0..1,
        };
        let shadow = draw(
            RenderTargetId::ShadowMap,
            vec![],
            LoadOp::Clear,
            DepthPolicy::Clear,
            DrawListKind::ShadowCascade(0),
        );
        let sky = draw(
            RenderTargetId::WaterReflection,
            vec![RenderTargetId::ShadowMap],
            LoadOp::Clear,
            DepthPolicy::Clear,
            DrawListKind::ReflectionSky,
        );
        let unshadowed_sky = draw(
            RenderTargetId::WaterReflection,
            vec![],
            LoadOp::Clear,
            DepthPolicy::Clear,
            DrawListKind::ReflectionSky,
        );
        let world = draw(
            RenderTargetId::WaterReflection,
            vec![],
            LoadOp::Load,
            DepthPolicy::Preserve,
            DrawListKind::Reflection,
        );
        let main = draw(
            RenderTargetId::SceneColor,
            vec![RenderTargetId::ShadowMap, RenderTargetId::WaterReflection],
            LoadOp::Clear,
            DepthPolicy::Clear,
            DrawListKind::Main,
        );
        let mut plan = FramePlan {
            passes: vec![shadow.clone(), sky, world.clone(), main.clone()],
        };
        assert!(plan.move_unshadowed_reflection_before_shadows());
        assert_eq!(plan.passes(), &[unshadowed_sky, world, shadow, main]);
        assert!(!plan.move_unshadowed_reflection_before_shadows());
    }

    #[test]
    fn valid_multi_pass_plan_passes_validation() {
        let mut plan = FramePlan::new();
        plan.push(FramePass::DrawRange {
            label: "shadow-0",
            target: RenderTargetId::ShadowMap,
            reads: vec![],
            load_op: LoadOp::Clear,
            depth: DepthPolicy::Clear,
            list: DrawListKind::ShadowCascade(0),
            range: 0..4,
        });
        plan.push(FramePass::DrawRange {
            label: "scene-opaque",
            target: RenderTargetId::SceneColor,
            reads: vec![RenderTargetId::ShadowMap],
            load_op: LoadOp::Clear,
            depth: DepthPolicy::Clear,
            list: DrawListKind::Main,
            range: 0..10,
        });
        plan.push(FramePass::CopyResolve {
            label: "refraction-copy",
            src: RenderTargetId::SceneColor,
            dst: RenderTargetId::WaterRefraction,
            preserve_depth: false,
        });
        plan.push(FramePass::DrawRange {
            label: "scene-transparent",
            target: RenderTargetId::SceneColor,
            reads: vec![RenderTargetId::WaterRefraction],
            load_op: LoadOp::Load,
            depth: DepthPolicy::Preserve,
            list: DrawListKind::Main,
            range: 10..15,
        });
        plan.push(FramePass::ReadPixel {
            label: "sun-visibility",
            src: RenderTargetId::SceneColor,
            ndc_center: [0.0, 0.25],
        });
        plan.push(FramePass::Fullscreen {
            label: "bloom",
            target: RenderTargetId::PrimaryColor,
            reads: vec![RenderTargetId::SceneColor],
            load_op: LoadOp::Clear,
            depth: DepthPolicy::None,
            effect: FullscreenEffect::Bloom,
        });

        let result = plan.validate(&FULL_CAPS, |list| match list {
            DrawListKind::Main => 15,
            DrawListKind::ShadowCascade(0) => 4,
            _ => 0,
        });
        assert_eq!(result, Ok(()));
    }

    #[test]
    fn rejects_read_before_write_and_self_dependency() {
        let mut plan = FramePlan::new();
        plan.push(FramePass::DrawRange {
            label: "bad-read",
            target: RenderTargetId::PrimaryColor,
            reads: vec![RenderTargetId::ShadowMap],
            load_op: LoadOp::Clear,
            depth: DepthPolicy::Clear,
            list: DrawListKind::Main,
            range: 0..1,
        });
        assert_eq!(
            plan.validate(&FULL_CAPS, |_| 1),
            Err(FramePlanError::ReadBeforeWrite {
                pass_index: 0,
                label: "bad-read",
                target: RenderTargetId::ShadowMap,
            })
        );

        let mut self_dep = FramePlan::new();
        self_dep.push(FramePass::DrawRange {
            label: "init",
            target: RenderTargetId::SceneColor,
            reads: vec![],
            load_op: LoadOp::Clear,
            depth: DepthPolicy::Clear,
            list: DrawListKind::Main,
            range: 0..1,
        });
        self_dep.push(FramePass::Fullscreen {
            label: "self-read",
            target: RenderTargetId::SceneColor,
            reads: vec![RenderTargetId::SceneColor],
            load_op: LoadOp::Load,
            depth: DepthPolicy::None,
            effect: FullscreenEffect::Bloom,
        });
        assert_eq!(
            self_dep.validate(&FULL_CAPS, |_| 1),
            Err(FramePlanError::SelfDependency {
                pass_index: 1,
                label: "self-read",
                target: RenderTargetId::SceneColor,
            })
        );
    }

    #[test]
    fn rejects_uninitialized_depth_and_unsupported_capabilities() {
        let mut depth_plan = FramePlan::new();
        depth_plan.push(FramePass::DrawRange {
            label: "no-depth-init",
            target: RenderTargetId::PrimaryColor,
            reads: vec![],
            load_op: LoadOp::Clear,
            depth: DepthPolicy::Preserve,
            list: DrawListKind::Main,
            range: 0..1,
        });
        assert_eq!(
            depth_plan.validate(&FULL_CAPS, |_| 1),
            Err(FramePlanError::DepthNotInitialized {
                pass_index: 0,
                label: "no-depth-init",
                target: RenderTargetId::PrimaryColor,
            })
        );

        let mut offscreen_shadow = FramePlan::new();
        offscreen_shadow.push(FramePass::DrawRange {
            label: "shadow",
            target: RenderTargetId::ShadowMap,
            reads: vec![],
            load_op: LoadOp::Clear,
            depth: DepthPolicy::Clear,
            list: DrawListKind::ShadowCascade(0),
            range: 0..1,
        });
        assert!(matches!(
            offscreen_shadow.validate(&BackendCapabilities::BASIC_OFFSCREEN, |_| 1),
            Err(FramePlanError::UnsupportedOperation { pass_index: 0, .. })
        ));
    }

    #[test]
    fn rejects_out_of_bounds_draw_range() {
        let mut plan = FramePlan::new();
        plan.push(FramePass::DrawRange {
            label: "oob",
            target: RenderTargetId::PrimaryColor,
            reads: vec![],
            load_op: LoadOp::Clear,
            depth: DepthPolicy::Clear,
            list: DrawListKind::Main,
            range: 0..5,
        });
        assert_eq!(
            plan.validate(&FULL_CAPS, |_| 3),
            Err(FramePlanError::OutOfBoundsDrawRange {
                pass_index: 0,
                label: "oob",
                list: DrawListKind::Main,
                end: 5,
                available: 3,
            })
        );
    }
}
