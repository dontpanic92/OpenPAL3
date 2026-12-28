use std::ops::Range;
use std::rc::Rc;

use super::render_object::VulkanRenderObject;
use crate::rendering::{
    CustomFullscreenEffect, DepthPolicy, DrawListKind, FramePass, FramePlan, FramePlanError,
    FullscreenEffect, LoadOp, RenderTargetId,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct CompileContext {
    /// Expected number of directional shadow cascades when shadows are active (0 when unavailable).
    pub shadow_cascade_count: u8,
    /// True when water reflection GPU resources (UBO + target) are available for this view.
    pub water_reflection_available: bool,
    /// True when extended reflection draw lists are available for this view.
    pub harbor_water_available: bool,
    /// True when a water refraction snapshot is available for this view.
    pub water_refraction_available: bool,
    /// True when bloom settings are active for this view.
    pub bloom_available: bool,
    /// True when light scatter settings are active for this view.
    pub light_scatter_available: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ReflectionListKind {
    ReflectionSky,
    Reflection,
    ReflectionCutout,
    ReflectionOnly,
    ReflectionSun,
    ReflectionDeferredSkin,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct CompiledReflectionDraw {
    pub list: ReflectionListKind,
    pub range: Range<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct CompiledReflectionPass {
    pub draws: Vec<CompiledReflectionDraw>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum CompiledPreSceneOp {
    ShadowCascade { cascade: u8, range: Range<usize> },
    WaterReflection(CompiledReflectionPass),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum CompiledMainOp {
    /// Clears color and/or depth inside an active render pass when a subsequent
    /// pass requests an independent `LoadOp::Clear` or `DepthPolicy::Clear`.
    ClearAttachments {
        clear_color: bool,
        clear_depth: bool,
    },
    DrawRange(Range<usize>),
}

#[derive(Debug, Clone, PartialEq)]
pub(super) struct CompiledReadPixel {
    pub ndc_center: [f32; 2],
    /// Exact prefix of main-scene operations (including attachment clears)
    /// visible at the point `FramePass::ReadPixel` appears in the plan.
    pub ops: Vec<CompiledMainOp>,
}

/// Authoritative Vulkan execution plan compiled from a validated [`FramePlan`].
///
/// Any pass combination the Vulkan backend cannot faithfully execute is rejected
/// at compile time with [`FramePlanError::UnsupportedOperation`] rather than
/// silently altered during command recording.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct CompiledFramePlan {
    pub pre_scene_ops: Vec<CompiledPreSceneOp>,
    pub shadow_cascade_mask: u8,
    /// True iff a complete directional shadow cascade set was recorded before
    /// the water reflection pass, so the reflection UBO may sample the shadow atlas.
    pub water_reflection_shadows_ready: bool,
    pub main_target: Option<RenderTargetId>,
    pub main_before_refraction: Vec<CompiledMainOp>,
    pub has_refraction_copy: bool,
    pub main_after_refraction: Vec<CompiledMainOp>,
    pub pal4_shadow_before: Option<usize>,
    pub read_pixel: Option<CompiledReadPixel>,
    pub bloom: bool,
    pub light_scatter: bool,
    pub custom_fullscreen_effect: Option<CustomFullscreenEffect>,
}

impl CompiledFramePlan {
    pub fn has_shadows(&self) -> bool {
        self.shadow_cascade_mask != 0
    }

    pub fn compile(plan: &FramePlan, ctx: CompileContext) -> Result<Self, FramePlanError> {
        let full_shadow_mask = if ctx.shadow_cascade_count == 0 {
            0
        } else if ctx.shadow_cascade_count >= 8 {
            u8::MAX
        } else {
            (1u8 << ctx.shadow_cascade_count) - 1
        };
        let mut pre_scene_ops: Vec<CompiledPreSceneOp> = Vec::new();
        let mut shadow_cascade_mask: u8 = 0;
        let mut last_shadow_pass: Option<(usize, &'static str)> = None;
        let mut has_water_reflection = false;
        let mut water_reflection_shadows_ready = false;
        let mut main_target: Option<RenderTargetId> = None;
        let mut main_before_refraction: Vec<CompiledMainOp> = Vec::new();
        let mut has_refraction_copy = false;
        let mut main_after_refraction: Vec<CompiledMainOp> = Vec::new();
        let mut read_pixel: Option<CompiledReadPixel> = None;
        let mut bloom = false;
        let mut light_scatter = false;
        let mut custom_fullscreen_effect: Option<CustomFullscreenEffect> = None;
        let mut seen_fullscreen = false;

        for (pass_index, pass) in plan.passes().iter().enumerate() {
            match pass {
                FramePass::DrawRange {
                    label,
                    target: RenderTargetId::ShadowMap,
                    load_op,
                    depth,
                    list,
                    range,
                    ..
                } => {
                    if main_target.is_some() || seen_fullscreen {
                        return Err(FramePlanError::UnsupportedOperation {
                            pass_index,
                            label,
                            reason: "ShadowMap pass must precede main scene and fullscreen passes",
                        });
                    }
                    let DrawListKind::ShadowCascade(cascade) = *list else {
                        return Err(FramePlanError::UnsupportedOperation {
                            pass_index,
                            label,
                            reason: "ShadowMap pass requires DrawListKind::ShadowCascade",
                        });
                    };
                    if ctx.shadow_cascade_count == 0 || cascade >= ctx.shadow_cascade_count {
                        return Err(FramePlanError::UnsupportedOperation {
                            pass_index,
                            label,
                            reason: "ShadowMap cascade is unavailable for this view",
                        });
                    }
                    if *depth != DepthPolicy::Clear {
                        return Err(FramePlanError::UnsupportedOperation {
                            pass_index,
                            label,
                            reason: "ShadowMap pass requires DepthPolicy::Clear",
                        });
                    }
                    if *load_op == LoadOp::Load {
                        return Err(FramePlanError::UnsupportedOperation {
                            pass_index,
                            label,
                            reason: "ShadowMap pass does not support LoadOp::Load",
                        });
                    }
                    shadow_cascade_mask |= 1u8 << cascade;
                    last_shadow_pass = Some((pass_index, label));
                    pre_scene_ops.push(CompiledPreSceneOp::ShadowCascade {
                        cascade,
                        range: range.clone(),
                    });
                }
                FramePass::DrawRange {
                    label,
                    target: RenderTargetId::WaterReflection,
                    load_op,
                    depth,
                    list,
                    range,
                    ..
                } => {
                    if !ctx.water_reflection_available {
                        return Err(FramePlanError::UnsupportedOperation {
                            pass_index,
                            label,
                            reason: "WaterReflection pass requires active water reflection resources",
                        });
                    }
                    if main_target.is_some() || seen_fullscreen {
                        return Err(FramePlanError::UnsupportedOperation {
                            pass_index,
                            label,
                            reason: "WaterReflection pass must precede main scene and fullscreen passes",
                        });
                    }
                    let list_kind = match *list {
                        DrawListKind::ReflectionSky => ReflectionListKind::ReflectionSky,
                        DrawListKind::Reflection => ReflectionListKind::Reflection,
                        DrawListKind::ReflectionCutout => ReflectionListKind::ReflectionCutout,
                        DrawListKind::ReflectionOnly => ReflectionListKind::ReflectionOnly,
                        DrawListKind::ReflectionSun => ReflectionListKind::ReflectionSun,
                        DrawListKind::ReflectionDeferredSkin => {
                            ReflectionListKind::ReflectionDeferredSkin
                        }
                        _ => {
                            return Err(FramePlanError::UnsupportedOperation {
                                pass_index,
                                label,
                                reason: "WaterReflection pass requires a Reflection draw list",
                            });
                        }
                    };
                    if list_kind == ReflectionListKind::ReflectionOnly
                        && !ctx.harbor_water_available
                    {
                        return Err(FramePlanError::UnsupportedOperation {
                            pass_index,
                            label,
                            reason: "harbor-specific Reflection draw list requires harbor water resources",
                        });
                    }
                    let draw = CompiledReflectionDraw {
                        list: list_kind,
                        range: range.clone(),
                    };
                    match (*load_op, *depth) {
                        (LoadOp::Clear | LoadOp::DontCare, DepthPolicy::Clear) => {
                            if has_water_reflection {
                                return Err(FramePlanError::UnsupportedOperation {
                                    pass_index,
                                    label,
                                    reason: "multiple independent WaterReflection passes are not supported",
                                });
                            }
                            if shadow_cascade_mask != 0 && shadow_cascade_mask != full_shadow_mask {
                                return Err(FramePlanError::UnsupportedOperation {
                                    pass_index,
                                    label,
                                    reason: "WaterReflection cannot run between partial shadow cascades",
                                });
                            }
                            has_water_reflection = true;
                            water_reflection_shadows_ready =
                                full_shadow_mask != 0 && shadow_cascade_mask == full_shadow_mask;
                            pre_scene_ops.push(CompiledPreSceneOp::WaterReflection(
                                CompiledReflectionPass { draws: vec![draw] },
                            ));
                        }
                        (LoadOp::Load, DepthPolicy::Preserve) => {
                            if let Some(CompiledPreSceneOp::WaterReflection(existing)) =
                                pre_scene_ops.last_mut()
                            {
                                existing.draws.push(draw);
                            } else {
                                return Err(FramePlanError::UnsupportedOperation {
                                    pass_index,
                                    label,
                                    reason: "WaterReflection LoadOp::Load must immediately follow a WaterReflection pass",
                                });
                            }
                        }
                        _ => {
                            return Err(FramePlanError::UnsupportedOperation {
                                pass_index,
                                label,
                                reason: "WaterReflection pass requires (Clear|DontCare, Clear) or (Load, Preserve)",
                            });
                        }
                    }
                }
                FramePass::DrawRange {
                    label,
                    target: target @ (RenderTargetId::PrimaryColor | RenderTargetId::SceneColor),
                    load_op,
                    depth,
                    list,
                    range,
                    ..
                } => {
                    if seen_fullscreen {
                        return Err(FramePlanError::UnsupportedOperation {
                            pass_index,
                            label,
                            reason: "main scene DrawRange cannot run after Fullscreen passes",
                        });
                    }
                    if *list != DrawListKind::Main {
                        return Err(FramePlanError::UnsupportedOperation {
                            pass_index,
                            label,
                            reason: "PrimaryColor/SceneColor DrawRange requires DrawListKind::Main",
                        });
                    }
                    if *depth == DepthPolicy::None {
                        return Err(FramePlanError::UnsupportedOperation {
                            pass_index,
                            label,
                            reason: "main scene DrawRange requires DepthPolicy::Clear or Preserve",
                        });
                    }
                    let is_first_main = match main_target {
                        None => {
                            if *load_op == LoadOp::Load {
                                return Err(FramePlanError::UnsupportedOperation {
                                    pass_index,
                                    label,
                                    reason: "first main scene DrawRange cannot use LoadOp::Load",
                                });
                            }
                            main_target = Some(*target);
                            true
                        }
                        Some(existing) if existing == *target => false,
                        Some(_) => {
                            return Err(FramePlanError::UnsupportedOperation {
                                pass_index,
                                label,
                                reason: "cannot mix PrimaryColor and SceneColor DrawRange passes in one view",
                            });
                        }
                    };
                    let ops = if has_refraction_copy {
                        &mut main_after_refraction
                    } else {
                        &mut main_before_refraction
                    };
                    if !is_first_main {
                        let clear_color = *load_op == LoadOp::Clear;
                        let clear_depth = *depth == DepthPolicy::Clear;
                        if clear_color || clear_depth {
                            ops.push(CompiledMainOp::ClearAttachments {
                                clear_color,
                                clear_depth,
                            });
                        }
                    }
                    ops.push(CompiledMainOp::DrawRange(range.clone()));
                }
                FramePass::DrawRange { label, .. } => {
                    return Err(FramePlanError::UnsupportedOperation {
                        pass_index,
                        label,
                        reason: "DrawRange target is not supported by Vulkan backend",
                    });
                }
                FramePass::CopyResolve {
                    label,
                    src,
                    dst,
                    preserve_depth,
                } => {
                    if seen_fullscreen {
                        return Err(FramePlanError::UnsupportedOperation {
                            pass_index,
                            label,
                            reason: "CopyResolve cannot run after Fullscreen passes",
                        });
                    }
                    if *dst != RenderTargetId::WaterRefraction || main_target != Some(*src) {
                        return Err(FramePlanError::UnsupportedOperation {
                            pass_index,
                            label,
                            reason: "Vulkan CopyResolve only supports copying the active main target to WaterRefraction",
                        });
                    }
                    if *preserve_depth {
                        return Err(FramePlanError::UnsupportedOperation {
                            pass_index,
                            label,
                            reason: "WaterRefraction CopyResolve does not support preserve_depth=true",
                        });
                    }
                    if !ctx.water_refraction_available {
                        return Err(FramePlanError::UnsupportedOperation {
                            pass_index,
                            label,
                            reason: "WaterRefraction CopyResolve requires refraction resources",
                        });
                    }
                    if has_refraction_copy {
                        return Err(FramePlanError::UnsupportedOperation {
                            pass_index,
                            label,
                            reason: "multiple WaterRefraction CopyResolve passes in one view are unsupported",
                        });
                    }
                    has_refraction_copy = true;
                }
                FramePass::ReadPixel {
                    label,
                    src,
                    ndc_center,
                } => {
                    if seen_fullscreen {
                        return Err(FramePlanError::UnsupportedOperation {
                            pass_index,
                            label,
                            reason: "ReadPixel cannot run after Fullscreen passes",
                        });
                    }
                    if main_target != Some(*src) {
                        return Err(FramePlanError::UnsupportedOperation {
                            pass_index,
                            label,
                            reason: "ReadPixel must read the active main scene target",
                        });
                    }
                    if read_pixel.is_some() {
                        return Err(FramePlanError::UnsupportedOperation {
                            pass_index,
                            label,
                            reason: "multiple ReadPixel passes in one view are unsupported",
                        });
                    }
                    let mut prefix_ops = Vec::with_capacity(
                        main_before_refraction.len() + main_after_refraction.len(),
                    );
                    prefix_ops.extend(main_before_refraction.iter().cloned());
                    prefix_ops.extend(main_after_refraction.iter().cloned());
                    read_pixel = Some(CompiledReadPixel {
                        ndc_center: *ndc_center,
                        ops: prefix_ops,
                    });
                }
                FramePass::Fullscreen {
                    label,
                    target,
                    reads,
                    load_op,
                    depth,
                    effect,
                } => {
                    seen_fullscreen = true;
                    if *target != RenderTargetId::PrimaryColor {
                        return Err(FramePlanError::UnsupportedOperation {
                            pass_index,
                            label,
                            reason: "Vulkan Fullscreen passes must target PrimaryColor",
                        });
                    }
                    if *depth != DepthPolicy::None {
                        return Err(FramePlanError::UnsupportedOperation {
                            pass_index,
                            label,
                            reason: "Vulkan Fullscreen passes require DepthPolicy::None",
                        });
                    }
                    if main_target != Some(RenderTargetId::SceneColor)
                        || reads.as_slice() != [RenderTargetId::SceneColor]
                    {
                        return Err(FramePlanError::UnsupportedOperation {
                            pass_index,
                            label,
                            reason: "Vulkan Fullscreen passes require SceneColor main target and reads=[SceneColor]",
                        });
                    }
                    match effect {
                        FullscreenEffect::Bloom => {
                            if !ctx.bloom_available {
                                return Err(FramePlanError::UnsupportedOperation {
                                    pass_index,
                                    label,
                                    reason: "Bloom Fullscreen pass requires active bloom settings",
                                });
                            }
                            if bloom || light_scatter || custom_fullscreen_effect.is_some() {
                                return Err(FramePlanError::UnsupportedOperation {
                                    pass_index,
                                    label,
                                    reason: "Bloom must be the first Fullscreen pass and cannot combine with Custom or duplicate Bloom",
                                });
                            }
                            if *load_op != LoadOp::Clear {
                                return Err(FramePlanError::UnsupportedOperation {
                                    pass_index,
                                    label,
                                    reason: "Bloom Fullscreen pass requires LoadOp::Clear",
                                });
                            }
                            bloom = true;
                        }
                        FullscreenEffect::LightScatter => {
                            if !ctx.light_scatter_available {
                                return Err(FramePlanError::UnsupportedOperation {
                                    pass_index,
                                    label,
                                    reason: "LightScatter Fullscreen pass requires active light scatter settings",
                                });
                            }
                            if light_scatter || custom_fullscreen_effect.is_some() {
                                return Err(FramePlanError::UnsupportedOperation {
                                    pass_index,
                                    label,
                                    reason: "duplicate LightScatter or LightScatter combined with Custom fullscreen effect is unsupported",
                                });
                            }
                            let expected_load = if bloom { LoadOp::Load } else { LoadOp::Clear };
                            if *load_op != expected_load {
                                return Err(FramePlanError::UnsupportedOperation {
                                    pass_index,
                                    label,
                                    reason: "LightScatter requires LoadOp::Clear standalone or LoadOp::Load after Bloom",
                                });
                            }
                            light_scatter = true;
                        }
                        FullscreenEffect::Custom(fx) => {
                            if custom_fullscreen_effect.is_some() || bloom || light_scatter {
                                return Err(FramePlanError::UnsupportedOperation {
                                    pass_index,
                                    label,
                                    reason: "Custom fullscreen effect cannot be combined with Bloom, LightScatter, or another Custom effect",
                                });
                            }
                            if *load_op != LoadOp::Clear {
                                return Err(FramePlanError::UnsupportedOperation {
                                    pass_index,
                                    label,
                                    reason: "Custom fullscreen pass requires LoadOp::Clear",
                                });
                            }
                            custom_fullscreen_effect = Some(fx.clone());
                        }
                        FullscreenEffect::CustomProgram(_) => {
                            return Err(FramePlanError::UnsupportedOperation {
                                pass_index,
                                label,
                                reason: "FullscreenEffect::CustomProgram is not yet implemented in Vulkan backend",
                            });
                        }
                    }
                }
            }
        }

        if shadow_cascade_mask != 0 && shadow_cascade_mask != full_shadow_mask {
            let (pass_index, label) = last_shadow_pass.unwrap_or((0, "shadow-cascade"));
            return Err(FramePlanError::UnsupportedOperation {
                pass_index,
                label,
                reason: "partial shadow cascade sets are unsupported; render all cascades or omit shadows",
            });
        }

        Ok(Self {
            pre_scene_ops,
            shadow_cascade_mask,
            water_reflection_shadows_ready,
            main_target,
            main_before_refraction,
            has_refraction_copy,
            main_after_refraction,
            pal4_shadow_before: None,
            read_pixel,
            bloom,
            light_scatter,
            custom_fullscreen_effect,
        })
    }

    pub fn collect_after_refraction_draws<'a>(
        &self,
        main_draw_list: &'a [Rc<VulkanRenderObject>],
    ) -> Vec<&'a Rc<VulkanRenderObject>> {
        let mut out = Vec::new();
        for op in &self.main_after_refraction {
            if let CompiledMainOp::DrawRange(range) = op {
                out.extend(main_draw_list[range.clone()].iter());
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rendering::TEXTURED_NO_LIGHT_PROGRAM;

    const FULL_CTX: CompileContext = CompileContext {
        shadow_cascade_count: 3,
        water_reflection_available: true,
        harbor_water_available: true,
        water_refraction_available: true,
        bloom_available: true,
        light_scatter_available: true,
    };

    const BASIC_CTX: CompileContext = CompileContext {
        shadow_cascade_count: 0,
        water_reflection_available: false,
        harbor_water_available: false,
        water_refraction_available: false,
        bloom_available: false,
        light_scatter_available: false,
    };

    #[test]
    fn compiles_independent_clear_into_clear_attachments_op() {
        let mut plan = FramePlan::new();
        plan.push(FramePass::DrawRange {
            label: "first",
            target: RenderTargetId::PrimaryColor,
            reads: vec![],
            load_op: LoadOp::Clear,
            depth: DepthPolicy::Clear,
            list: DrawListKind::Main,
            range: 0..1,
        });
        plan.push(FramePass::DrawRange {
            label: "second-clears-color",
            target: RenderTargetId::PrimaryColor,
            reads: vec![],
            load_op: LoadOp::Clear,
            depth: DepthPolicy::Preserve,
            list: DrawListKind::Main,
            range: 1..2,
        });
        plan.push(FramePass::DrawRange {
            label: "third-merges",
            target: RenderTargetId::PrimaryColor,
            reads: vec![],
            load_op: LoadOp::Load,
            depth: DepthPolicy::Preserve,
            list: DrawListKind::Main,
            range: 2..3,
        });

        let compiled = CompiledFramePlan::compile(&plan, BASIC_CTX).expect("valid plan");
        assert!(!compiled.has_shadows());
        assert_eq!(
            compiled.main_before_refraction,
            vec![
                CompiledMainOp::DrawRange(0..1),
                CompiledMainOp::ClearAttachments {
                    clear_color: true,
                    clear_depth: false,
                },
                CompiledMainOp::DrawRange(1..2),
                CompiledMainOp::DrawRange(2..3),
            ]
        );
    }

    #[test]
    fn splits_main_ops_at_explicit_water_refraction_copy_resolve() {
        let mut plan = FramePlan::new();
        plan.push(FramePass::DrawRange {
            label: "refl",
            target: RenderTargetId::WaterReflection,
            reads: vec![],
            load_op: LoadOp::Clear,
            depth: DepthPolicy::Clear,
            list: DrawListKind::Reflection,
            range: 0..1,
        });
        plan.push(FramePass::DrawRange {
            label: "pre",
            target: RenderTargetId::PrimaryColor,
            reads: vec![RenderTargetId::WaterReflection],
            load_op: LoadOp::Clear,
            depth: DepthPolicy::Clear,
            list: DrawListKind::Main,
            range: 0..2,
        });
        plan.push(FramePass::CopyResolve {
            label: "snap",
            src: RenderTargetId::PrimaryColor,
            dst: RenderTargetId::WaterRefraction,
            preserve_depth: false,
        });
        plan.push(FramePass::DrawRange {
            label: "post",
            target: RenderTargetId::PrimaryColor,
            reads: vec![RenderTargetId::WaterRefraction],
            load_op: LoadOp::Load,
            depth: DepthPolicy::Preserve,
            list: DrawListKind::Main,
            range: 2..4,
        });

        let compiled = CompiledFramePlan::compile(&plan, FULL_CTX).expect("valid split");
        assert!(compiled.has_refraction_copy);
        assert_eq!(
            compiled.main_before_refraction,
            vec![CompiledMainOp::DrawRange(0..2)]
        );
        assert_eq!(
            compiled.main_after_refraction,
            vec![CompiledMainOp::DrawRange(2..4)]
        );
    }

    #[test]
    fn refraction_copy_requires_its_own_resources_and_rejects_preserve_depth() {
        let mut snap_only = FramePlan::new();
        snap_only.push(FramePass::DrawRange {
            label: "pre",
            target: RenderTargetId::PrimaryColor,
            reads: vec![],
            load_op: LoadOp::Clear,
            depth: DepthPolicy::Clear,
            list: DrawListKind::Main,
            range: 0..1,
        });
        snap_only.push(FramePass::CopyResolve {
            label: "snap",
            src: RenderTargetId::PrimaryColor,
            dst: RenderTargetId::WaterRefraction,
            preserve_depth: false,
        });
        // Extended reflection alone is not enough to copy scene color.
        assert!(matches!(
            CompiledFramePlan::compile(
                &snap_only,
                CompileContext {
                    water_refraction_available: false,
                    ..FULL_CTX
                }
            ),
            Err(FramePlanError::UnsupportedOperation { .. })
        ));
        let compiled = CompiledFramePlan::compile(
            &snap_only,
            CompileContext {
                water_refraction_available: true,
                ..BASIC_CTX
            },
        )
        .expect("valid standalone refraction");
        assert!(compiled.has_refraction_copy);
        assert!(compiled.pre_scene_ops.is_empty());

        let mut with_depth = FramePlan::new();
        with_depth.push(FramePass::DrawRange {
            label: "refl",
            target: RenderTargetId::WaterReflection,
            reads: vec![],
            load_op: LoadOp::Clear,
            depth: DepthPolicy::Clear,
            list: DrawListKind::Reflection,
            range: 0..1,
        });
        with_depth.push(FramePass::DrawRange {
            label: "pre",
            target: RenderTargetId::PrimaryColor,
            reads: vec![RenderTargetId::WaterReflection],
            load_op: LoadOp::Clear,
            depth: DepthPolicy::Clear,
            list: DrawListKind::Main,
            range: 0..1,
        });
        with_depth.push(FramePass::CopyResolve {
            label: "snap-depth",
            src: RenderTargetId::PrimaryColor,
            dst: RenderTargetId::WaterRefraction,
            preserve_depth: true,
        });
        assert!(matches!(
            CompiledFramePlan::compile(&with_depth, FULL_CTX),
            Err(FramePlanError::UnsupportedOperation { .. })
        ));
    }

    #[test]
    fn rejects_multiple_independent_water_reflection_passes() {
        let mut plan = FramePlan::new();
        plan.push(FramePass::DrawRange {
            label: "refl-a",
            target: RenderTargetId::WaterReflection,
            reads: vec![],
            load_op: LoadOp::Clear,
            depth: DepthPolicy::Clear,
            list: DrawListKind::Reflection,
            range: 0..1,
        });
        plan.push(FramePass::DrawRange {
            label: "shadow-0",
            target: RenderTargetId::ShadowMap,
            reads: vec![],
            load_op: LoadOp::Clear,
            depth: DepthPolicy::Clear,
            list: DrawListKind::ShadowCascade(0),
            range: 0..1,
        });
        plan.push(FramePass::DrawRange {
            label: "shadow-1",
            target: RenderTargetId::ShadowMap,
            reads: vec![],
            load_op: LoadOp::Clear,
            depth: DepthPolicy::Clear,
            list: DrawListKind::ShadowCascade(1),
            range: 0..1,
        });
        plan.push(FramePass::DrawRange {
            label: "shadow-2",
            target: RenderTargetId::ShadowMap,
            reads: vec![],
            load_op: LoadOp::Clear,
            depth: DepthPolicy::Clear,
            list: DrawListKind::ShadowCascade(2),
            range: 0..1,
        });
        plan.push(FramePass::DrawRange {
            label: "refl-b",
            target: RenderTargetId::WaterReflection,
            reads: vec![RenderTargetId::ShadowMap],
            load_op: LoadOp::Clear,
            depth: DepthPolicy::Clear,
            list: DrawListKind::Reflection,
            range: 0..1,
        });
        plan.push(FramePass::DrawRange {
            label: "main",
            target: RenderTargetId::PrimaryColor,
            reads: vec![RenderTargetId::ShadowMap, RenderTargetId::WaterReflection],
            load_op: LoadOp::Clear,
            depth: DepthPolicy::Clear,
            list: DrawListKind::Main,
            range: 0..1,
        });
        assert!(matches!(
            CompiledFramePlan::compile(&plan, FULL_CTX),
            Err(FramePlanError::UnsupportedOperation {
                label: "refl-b",
                ..
            })
        ));
    }

    #[test]
    fn water_reflection_shadows_ready_tracks_per_pass_shadow_order() {
        // Shadows before WaterReflection -> water_reflection_shadows_ready = true.
        let mut shadows_first = FramePlan::new();
        for cascade in 0..3 {
            shadows_first.push(FramePass::DrawRange {
                label: "shadow",
                target: RenderTargetId::ShadowMap,
                reads: vec![],
                load_op: LoadOp::Clear,
                depth: DepthPolicy::Clear,
                list: DrawListKind::ShadowCascade(cascade),
                range: 0..1,
            });
        }
        shadows_first.push(FramePass::DrawRange {
            label: "refl",
            target: RenderTargetId::WaterReflection,
            reads: vec![RenderTargetId::ShadowMap],
            load_op: LoadOp::Clear,
            depth: DepthPolicy::Clear,
            list: DrawListKind::Reflection,
            range: 0..1,
        });
        let compiled = CompiledFramePlan::compile(&shadows_first, FULL_CTX).expect("valid");
        assert!(compiled.has_shadows());
        assert!(compiled.water_reflection_shadows_ready);

        // WaterReflection before Shadows -> shadows active for main scene, but not reflection.
        let mut refl_first = FramePlan::new();
        refl_first.push(FramePass::DrawRange {
            label: "refl",
            target: RenderTargetId::WaterReflection,
            reads: vec![],
            load_op: LoadOp::Clear,
            depth: DepthPolicy::Clear,
            list: DrawListKind::Reflection,
            range: 0..1,
        });
        for cascade in 0..3 {
            refl_first.push(FramePass::DrawRange {
                label: "shadow",
                target: RenderTargetId::ShadowMap,
                reads: vec![],
                load_op: LoadOp::Clear,
                depth: DepthPolicy::Clear,
                list: DrawListKind::ShadowCascade(cascade),
                range: 0..1,
            });
        }
        let compiled = CompiledFramePlan::compile(&refl_first, FULL_CTX).expect("valid");
        assert!(compiled.has_shadows());
        assert!(!compiled.water_reflection_shadows_ready);

        // WaterReflection interleaved between partial shadow cascades -> rejected.
        let mut interleaved = FramePlan::new();
        interleaved.push(FramePass::DrawRange {
            label: "shadow-0",
            target: RenderTargetId::ShadowMap,
            reads: vec![],
            load_op: LoadOp::Clear,
            depth: DepthPolicy::Clear,
            list: DrawListKind::ShadowCascade(0),
            range: 0..1,
        });
        interleaved.push(FramePass::DrawRange {
            label: "refl",
            target: RenderTargetId::WaterReflection,
            reads: vec![],
            load_op: LoadOp::Clear,
            depth: DepthPolicy::Clear,
            list: DrawListKind::Reflection,
            range: 0..1,
        });
        for cascade in 1..3 {
            interleaved.push(FramePass::DrawRange {
                label: "shadow",
                target: RenderTargetId::ShadowMap,
                reads: vec![],
                load_op: LoadOp::Clear,
                depth: DepthPolicy::Clear,
                list: DrawListKind::ShadowCascade(cascade),
                range: 0..1,
            });
        }
        assert!(matches!(
            CompiledFramePlan::compile(&interleaved, FULL_CTX),
            Err(FramePlanError::UnsupportedOperation { .. })
        ));
    }

    #[test]
    fn harbor_reflection_lists_require_harbor_water_and_work_without_refraction() {
        let mut plan = FramePlan::new();
        plan.push(FramePass::DrawRange {
            label: "refl",
            target: RenderTargetId::WaterReflection,
            reads: vec![],
            load_op: LoadOp::Clear,
            depth: DepthPolicy::Clear,
            list: DrawListKind::Reflection,
            range: 0..1,
        });
        plan.push(FramePass::DrawRange {
            label: "refl-only",
            target: RenderTargetId::WaterReflection,
            reads: vec![],
            load_op: LoadOp::Load,
            depth: DepthPolicy::Preserve,
            list: DrawListKind::ReflectionOnly,
            range: 0..1,
        });

        let compiled = CompiledFramePlan::compile(&plan, FULL_CTX).expect("valid harbor refl");
        assert!(!compiled.has_refraction_copy);

        let non_harbor = CompileContext {
            harbor_water_available: false,
            ..FULL_CTX
        };
        assert!(matches!(
            CompiledFramePlan::compile(&plan, non_harbor),
            Err(FramePlanError::UnsupportedOperation { .. })
        ));
    }

    #[test]
    fn planar_reflection_accepts_sun_and_deferred_skin_without_harbor_resources() {
        let mut plan = FramePlan::new();
        for (list, load_op, depth) in [
            (DrawListKind::Reflection, LoadOp::Clear, DepthPolicy::Clear),
            (
                DrawListKind::ReflectionSun,
                LoadOp::Load,
                DepthPolicy::Preserve,
            ),
            (
                DrawListKind::ReflectionDeferredSkin,
                LoadOp::Load,
                DepthPolicy::Preserve,
            ),
        ] {
            plan.push(FramePass::DrawRange {
                label: "planar-reflection",
                target: RenderTargetId::WaterReflection,
                reads: vec![],
                load_op,
                depth,
                list,
                range: 0..1,
            });
        }
        let compiled = CompiledFramePlan::compile(
            &plan,
            CompileContext {
                water_reflection_available: true,
                ..BASIC_CTX
            },
        )
        .expect("valid planar reflection");
        let [CompiledPreSceneOp::WaterReflection(pass)] = compiled.pre_scene_ops.as_slice() else {
            panic!("expected a single reflection pass");
        };
        assert_eq!(pass.draws[1].list, ReflectionListKind::ReflectionSun);
        assert_eq!(
            pass.draws[2].list,
            ReflectionListKind::ReflectionDeferredSkin
        );
        assert!(!compiled.has_refraction_copy);
    }

    #[test]
    fn rejects_partial_shadow_cascades_and_accepts_complete_or_omitted_sets() {
        // Partial cascade set (cascade 0 only when 3 are active) must fail.
        let mut partial = FramePlan::new();
        partial.push(FramePass::DrawRange {
            label: "shadow-0",
            target: RenderTargetId::ShadowMap,
            reads: vec![],
            load_op: LoadOp::Clear,
            depth: DepthPolicy::Clear,
            list: DrawListKind::ShadowCascade(0),
            range: 0..2,
        });
        assert!(matches!(
            CompiledFramePlan::compile(&partial, FULL_CTX),
            Err(FramePlanError::UnsupportedOperation { .. })
        ));

        // Complete cascade set (0, 1, 2) compiles with exact ranges.
        let mut complete = FramePlan::new();
        for (cascade, range) in [(0, 0..2), (1, 1..3), (2, 0..1)] {
            complete.push(FramePass::DrawRange {
                label: "shadow-cascade",
                target: RenderTargetId::ShadowMap,
                reads: vec![],
                load_op: LoadOp::Clear,
                depth: DepthPolicy::Clear,
                list: DrawListKind::ShadowCascade(cascade),
                range,
            });
        }
        let compiled = CompiledFramePlan::compile(&complete, FULL_CTX).expect("full cascade set");
        assert!(compiled.has_shadows());
        assert_eq!(compiled.shadow_cascade_mask, 0b111);
        assert_eq!(
            compiled.pre_scene_ops,
            vec![
                CompiledPreSceneOp::ShadowCascade {
                    cascade: 0,
                    range: 0..2,
                },
                CompiledPreSceneOp::ShadowCascade {
                    cascade: 1,
                    range: 1..3,
                },
                CompiledPreSceneOp::ShadowCascade {
                    cascade: 2,
                    range: 0..1,
                },
            ]
        );
    }

    #[test]
    fn preserves_explicit_harbor_reflection_list_order() {
        let mut plan = FramePlan::new();
        plan.push(FramePass::DrawRange {
            label: "refl-sky",
            target: RenderTargetId::WaterReflection,
            reads: vec![],
            load_op: LoadOp::Clear,
            depth: DepthPolicy::Clear,
            list: DrawListKind::ReflectionSky,
            range: 0..1,
        });
        plan.push(FramePass::DrawRange {
            label: "refl-opaque",
            target: RenderTargetId::WaterReflection,
            reads: vec![],
            load_op: LoadOp::Load,
            depth: DepthPolicy::Preserve,
            list: DrawListKind::Reflection,
            range: 0..2,
        });
        plan.push(FramePass::DrawRange {
            label: "refl-cutout",
            target: RenderTargetId::WaterReflection,
            reads: vec![],
            load_op: LoadOp::Load,
            depth: DepthPolicy::Preserve,
            list: DrawListKind::ReflectionCutout,
            range: 0..1,
        });
        plan.push(FramePass::DrawRange {
            label: "refl-only",
            target: RenderTargetId::WaterReflection,
            reads: vec![],
            load_op: LoadOp::Load,
            depth: DepthPolicy::Preserve,
            list: DrawListKind::ReflectionOnly,
            range: 0..1,
        });
        plan.push(FramePass::DrawRange {
            label: "refl-sun",
            target: RenderTargetId::WaterReflection,
            reads: vec![],
            load_op: LoadOp::Load,
            depth: DepthPolicy::Preserve,
            list: DrawListKind::ReflectionSun,
            range: 0..1,
        });
        plan.push(FramePass::DrawRange {
            label: "refl-skin",
            target: RenderTargetId::WaterReflection,
            reads: vec![],
            load_op: LoadOp::Load,
            depth: DepthPolicy::Preserve,
            list: DrawListKind::ReflectionDeferredSkin,
            range: 0..2,
        });

        let compiled = CompiledFramePlan::compile(&plan, FULL_CTX).expect("valid reflection");
        assert_eq!(
            compiled.pre_scene_ops,
            vec![CompiledPreSceneOp::WaterReflection(
                CompiledReflectionPass {
                    draws: vec![
                        CompiledReflectionDraw {
                            list: ReflectionListKind::ReflectionSky,
                            range: 0..1,
                        },
                        CompiledReflectionDraw {
                            list: ReflectionListKind::Reflection,
                            range: 0..2,
                        },
                        CompiledReflectionDraw {
                            list: ReflectionListKind::ReflectionCutout,
                            range: 0..1,
                        },
                        CompiledReflectionDraw {
                            list: ReflectionListKind::ReflectionOnly,
                            range: 0..1,
                        },
                        CompiledReflectionDraw {
                            list: ReflectionListKind::ReflectionSun,
                            range: 0..1,
                        },
                        CompiledReflectionDraw {
                            list: ReflectionListKind::ReflectionDeferredSkin,
                            range: 0..2,
                        },
                    ],
                }
            )]
        );
    }

    #[test]
    fn read_pixel_captures_only_preceding_ops_including_clears() {
        let mut plan = FramePlan::new();
        plan.push(FramePass::DrawRange {
            label: "draw-a",
            target: RenderTargetId::PrimaryColor,
            reads: vec![],
            load_op: LoadOp::Clear,
            depth: DepthPolicy::Clear,
            list: DrawListKind::Main,
            range: 0..1,
        });
        plan.push(FramePass::DrawRange {
            label: "clear-then-draw-b",
            target: RenderTargetId::PrimaryColor,
            reads: vec![],
            load_op: LoadOp::Clear,
            depth: DepthPolicy::Clear,
            list: DrawListKind::Main,
            range: 1..2,
        });
        plan.push(FramePass::ReadPixel {
            label: "probe",
            src: RenderTargetId::PrimaryColor,
            ndc_center: [0.0, 0.0],
        });
        plan.push(FramePass::DrawRange {
            label: "draw-c-after-probe",
            target: RenderTargetId::PrimaryColor,
            reads: vec![],
            load_op: LoadOp::Load,
            depth: DepthPolicy::Preserve,
            list: DrawListKind::Main,
            range: 2..3,
        });

        let compiled = CompiledFramePlan::compile(&plan, BASIC_CTX).expect("valid probe");
        let probe = compiled.read_pixel.expect("probe compiled");
        assert_eq!(
            probe.ops,
            vec![
                CompiledMainOp::DrawRange(0..1),
                CompiledMainOp::ClearAttachments {
                    clear_color: true,
                    clear_depth: true,
                },
                CompiledMainOp::DrawRange(1..2),
            ]
        );
    }

    #[test]
    fn fullscreen_validation_accepts_bloom_then_scatter_and_rejects_mismatched_order_or_targets() {
        // Valid: SceneColor -> Bloom(Clear -> PrimaryColor) -> LightScatter(Load -> PrimaryColor)
        let mut valid = FramePlan::new();
        valid.push(FramePass::DrawRange {
            label: "scene",
            target: RenderTargetId::SceneColor,
            reads: vec![],
            load_op: LoadOp::Clear,
            depth: DepthPolicy::Clear,
            list: DrawListKind::Main,
            range: 0..1,
        });
        valid.push(FramePass::Fullscreen {
            label: "bloom",
            target: RenderTargetId::PrimaryColor,
            reads: vec![RenderTargetId::SceneColor],
            load_op: LoadOp::Clear,
            depth: DepthPolicy::None,
            effect: FullscreenEffect::Bloom,
        });
        valid.push(FramePass::Fullscreen {
            label: "scatter",
            target: RenderTargetId::PrimaryColor,
            reads: vec![RenderTargetId::SceneColor],
            load_op: LoadOp::Load,
            depth: DepthPolicy::None,
            effect: FullscreenEffect::LightScatter,
        });
        let compiled = CompiledFramePlan::compile(&valid, FULL_CTX).expect("valid bloom+scatter");
        assert!(compiled.bloom && compiled.light_scatter);

        // Invalid: Bloom or LightScatter requested when effect settings are unavailable.
        let no_bloom = CompileContext {
            bloom_available: false,
            ..FULL_CTX
        };
        assert!(matches!(
            CompiledFramePlan::compile(&valid, no_bloom),
            Err(FramePlanError::UnsupportedOperation { .. })
        ));
        let no_scatter = CompileContext {
            light_scatter_available: false,
            ..FULL_CTX
        };
        assert!(matches!(
            CompiledFramePlan::compile(&valid, no_scatter),
            Err(FramePlanError::UnsupportedOperation { .. })
        ));

        // Invalid: LightScatter before Bloom
        let mut reversed = FramePlan::new();
        reversed.push(FramePass::DrawRange {
            label: "scene",
            target: RenderTargetId::SceneColor,
            reads: vec![],
            load_op: LoadOp::Clear,
            depth: DepthPolicy::Clear,
            list: DrawListKind::Main,
            range: 0..1,
        });
        reversed.push(FramePass::Fullscreen {
            label: "scatter",
            target: RenderTargetId::PrimaryColor,
            reads: vec![RenderTargetId::SceneColor],
            load_op: LoadOp::Clear,
            depth: DepthPolicy::None,
            effect: FullscreenEffect::LightScatter,
        });
        reversed.push(FramePass::Fullscreen {
            label: "bloom",
            target: RenderTargetId::PrimaryColor,
            reads: vec![RenderTargetId::SceneColor],
            load_op: LoadOp::Load,
            depth: DepthPolicy::None,
            effect: FullscreenEffect::Bloom,
        });
        assert!(matches!(
            CompiledFramePlan::compile(&reversed, FULL_CTX),
            Err(FramePlanError::UnsupportedOperation { .. })
        ));

        // Invalid: Transient(0) intermediate target
        let mut transient = FramePlan::new();
        transient.push(FramePass::DrawRange {
            label: "scene",
            target: RenderTargetId::SceneColor,
            reads: vec![],
            load_op: LoadOp::Clear,
            depth: DepthPolicy::Clear,
            list: DrawListKind::Main,
            range: 0..1,
        });
        transient.push(FramePass::Fullscreen {
            label: "scatter",
            target: RenderTargetId::Transient(0),
            reads: vec![RenderTargetId::SceneColor],
            load_op: LoadOp::Clear,
            depth: DepthPolicy::None,
            effect: FullscreenEffect::LightScatter,
        });
        assert!(matches!(
            CompiledFramePlan::compile(&transient, FULL_CTX),
            Err(FramePlanError::UnsupportedOperation { .. })
        ));
    }

    #[test]
    fn rejects_mixed_primary_and_scene_color_targets() {
        let mut plan = FramePlan::new();
        plan.push(FramePass::DrawRange {
            label: "a",
            target: RenderTargetId::PrimaryColor,
            reads: vec![],
            load_op: LoadOp::Clear,
            depth: DepthPolicy::Clear,
            list: DrawListKind::Main,
            range: 0..1,
        });
        plan.push(FramePass::DrawRange {
            label: "b",
            target: RenderTargetId::SceneColor,
            reads: vec![],
            load_op: LoadOp::Clear,
            depth: DepthPolicy::Clear,
            list: DrawListKind::Main,
            range: 0..1,
        });

        let err = CompiledFramePlan::compile(&plan, BASIC_CTX).unwrap_err();
        assert!(matches!(err, FramePlanError::UnsupportedOperation { .. }));
    }

    #[test]
    fn rejects_unsupported_custom_program_fullscreen_and_shadow_after_main() {
        let mut plan = FramePlan::new();
        plan.push(FramePass::DrawRange {
            label: "main",
            target: RenderTargetId::PrimaryColor,
            reads: vec![],
            load_op: LoadOp::Clear,
            depth: DepthPolicy::Clear,
            list: DrawListKind::Main,
            range: 0..1,
        });
        plan.push(FramePass::Fullscreen {
            label: "custom-prog",
            target: RenderTargetId::PrimaryColor,
            reads: vec![],
            load_op: LoadOp::Load,
            depth: DepthPolicy::None,
            effect: FullscreenEffect::CustomProgram(TEXTURED_NO_LIGHT_PROGRAM.key()),
        });
        assert!(matches!(
            CompiledFramePlan::compile(&plan, BASIC_CTX),
            Err(FramePlanError::UnsupportedOperation { .. })
        ));

        let mut bad_order = FramePlan::new();
        bad_order.push(FramePass::DrawRange {
            label: "main",
            target: RenderTargetId::PrimaryColor,
            reads: vec![],
            load_op: LoadOp::Clear,
            depth: DepthPolicy::Clear,
            list: DrawListKind::Main,
            range: 0..1,
        });
        bad_order.push(FramePass::DrawRange {
            label: "late-shadow",
            target: RenderTargetId::ShadowMap,
            reads: vec![],
            load_op: LoadOp::Clear,
            depth: DepthPolicy::Clear,
            list: DrawListKind::ShadowCascade(0),
            range: 0..1,
        });
        assert!(matches!(
            CompiledFramePlan::compile(&bad_order, FULL_CTX),
            Err(FramePlanError::UnsupportedOperation { .. })
        ));
    }
}
