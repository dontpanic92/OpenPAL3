use std::ops::Range;
use std::rc::Rc;

use super::render_object::VulkanRenderObject;
use crate::rendering::{
    CustomFullscreenEffect, DepthPolicy, DrawListKind, FramePass, FramePlan, FramePlanError,
    FullscreenEffect, LoadOp, RenderTargetId,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ReflectionListKind {
    Reflection,
    ReflectionSun,
    ReflectionOnly,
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

/// Authoritative Vulkan execution plan compiled from a validated [`FramePlan`].
///
/// Any pass combination the Vulkan backend cannot faithfully execute is rejected
/// at compile time with [`FramePlanError::UnsupportedOperation`] rather than
/// silently altered during command recording.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct CompiledFramePlan {
    pub pre_scene_ops: Vec<CompiledPreSceneOp>,
    pub main_target: Option<RenderTargetId>,
    pub main_before_refraction: Vec<CompiledMainOp>,
    pub has_refraction_copy: bool,
    pub main_after_refraction: Vec<CompiledMainOp>,
    pub read_pixel: Option<[f32; 2]>,
    pub bloom: bool,
    pub light_scatter: bool,
    pub custom_fullscreen_effect: Option<CustomFullscreenEffect>,
}

impl CompiledFramePlan {
    pub fn compile(plan: &FramePlan) -> Result<Self, FramePlanError> {
        let mut pre_scene_ops: Vec<CompiledPreSceneOp> = Vec::new();
        let mut main_target: Option<RenderTargetId> = None;
        let mut main_before_refraction: Vec<CompiledMainOp> = Vec::new();
        let mut has_refraction_copy = false;
        let mut main_after_refraction: Vec<CompiledMainOp> = Vec::new();
        let mut read_pixel: Option<[f32; 2]> = None;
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
                    if main_target.is_some() || seen_fullscreen {
                        return Err(FramePlanError::UnsupportedOperation {
                            pass_index,
                            label,
                            reason: "WaterReflection pass must precede main scene and fullscreen passes",
                        });
                    }
                    let list_kind = match *list {
                        DrawListKind::Reflection => ReflectionListKind::Reflection,
                        DrawListKind::ReflectionSun => ReflectionListKind::ReflectionSun,
                        DrawListKind::ReflectionOnly => ReflectionListKind::ReflectionOnly,
                        _ => {
                            return Err(FramePlanError::UnsupportedOperation {
                                pass_index,
                                label,
                                reason: "WaterReflection pass requires a Reflection draw list",
                            });
                        }
                    };
                    let draw = CompiledReflectionDraw {
                        list: list_kind,
                        range: range.clone(),
                    };
                    match (*load_op, *depth) {
                        (LoadOp::Clear | LoadOp::DontCare, DepthPolicy::Clear) => {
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
                    label, src, dst, ..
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
                    read_pixel = Some(*ndc_center);
                }
                FramePass::Fullscreen {
                    label,
                    target,
                    reads,
                    effect,
                    ..
                } => {
                    seen_fullscreen = true;
                    if reads.contains(&RenderTargetId::SceneColor)
                        && main_target != Some(RenderTargetId::SceneColor)
                    {
                        return Err(FramePlanError::UnsupportedOperation {
                            pass_index,
                            label,
                            reason: "Fullscreen pass reads SceneColor but main scene did not render to SceneColor",
                        });
                    }
                    match *effect {
                        FullscreenEffect::Bloom => {
                            if *target != RenderTargetId::PrimaryColor {
                                return Err(FramePlanError::UnsupportedOperation {
                                    pass_index,
                                    label,
                                    reason: "Bloom Fullscreen pass must target PrimaryColor",
                                });
                            }
                            if bloom || custom_fullscreen_effect.is_some() {
                                return Err(FramePlanError::UnsupportedOperation {
                                    pass_index,
                                    label,
                                    reason: "duplicate Bloom or Bloom combined with Custom fullscreen effect is unsupported",
                                });
                            }
                            bloom = true;
                        }
                        FullscreenEffect::LightScatter => {
                            if !matches!(
                                *target,
                                RenderTargetId::PrimaryColor | RenderTargetId::Transient(0)
                            ) {
                                return Err(FramePlanError::UnsupportedOperation {
                                    pass_index,
                                    label,
                                    reason: "LightScatter pass must target PrimaryColor or Transient(0)",
                                });
                            }
                            if light_scatter || custom_fullscreen_effect.is_some() {
                                return Err(FramePlanError::UnsupportedOperation {
                                    pass_index,
                                    label,
                                    reason: "duplicate LightScatter or LightScatter combined with Custom fullscreen effect is unsupported",
                                });
                            }
                            light_scatter = true;
                        }
                        FullscreenEffect::Custom(fx) => {
                            if *target != RenderTargetId::PrimaryColor {
                                return Err(FramePlanError::UnsupportedOperation {
                                    pass_index,
                                    label,
                                    reason: "Custom fullscreen pass must target PrimaryColor",
                                });
                            }
                            if custom_fullscreen_effect.is_some() || bloom || light_scatter {
                                return Err(FramePlanError::UnsupportedOperation {
                                    pass_index,
                                    label,
                                    reason: "Custom fullscreen effect cannot be combined with Bloom, LightScatter, or another Custom effect",
                                });
                            }
                            custom_fullscreen_effect = Some(fx);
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

        Ok(Self {
            pre_scene_ops,
            main_target,
            main_before_refraction,
            has_refraction_copy,
            main_after_refraction,
            read_pixel,
            bloom,
            light_scatter,
            custom_fullscreen_effect,
        })
    }

    /// Collects every `DrawRange` object across both before- and after-refraction
    /// main ops in compiled execution order (used by visibility probes and
    /// pipeline set-0 binding).
    pub fn collect_all_main_draws<'a>(
        &self,
        main_draw_list: &'a [Rc<VulkanRenderObject>],
    ) -> Vec<&'a Rc<VulkanRenderObject>> {
        let mut out = Vec::new();
        for op in self
            .main_before_refraction
            .iter()
            .chain(self.main_after_refraction.iter())
        {
            if let CompiledMainOp::DrawRange(range) = op {
                out.extend(main_draw_list[range.clone()].iter());
            }
        }
        out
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

        let compiled = CompiledFramePlan::compile(&plan).expect("valid plan");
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
            label: "pre",
            target: RenderTargetId::PrimaryColor,
            reads: vec![],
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

        let compiled = CompiledFramePlan::compile(&plan).expect("valid split");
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
    fn preserves_individual_shadow_cascade_and_reflection_ranges() {
        let mut plan = FramePlan::new();
        plan.push(FramePass::DrawRange {
            label: "shadow-1-subset",
            target: RenderTargetId::ShadowMap,
            reads: vec![],
            load_op: LoadOp::Clear,
            depth: DepthPolicy::Clear,
            list: DrawListKind::ShadowCascade(1),
            range: 1..3,
        });
        plan.push(FramePass::DrawRange {
            label: "refl-subset",
            target: RenderTargetId::WaterReflection,
            reads: vec![RenderTargetId::ShadowMap],
            load_op: LoadOp::Clear,
            depth: DepthPolicy::Clear,
            list: DrawListKind::Reflection,
            range: 0..2,
        });
        plan.push(FramePass::DrawRange {
            label: "refl-only-subset",
            target: RenderTargetId::WaterReflection,
            reads: vec![],
            load_op: LoadOp::Load,
            depth: DepthPolicy::Preserve,
            list: DrawListKind::ReflectionOnly,
            range: 0..1,
        });

        let compiled = CompiledFramePlan::compile(&plan).expect("valid pre-scene");
        assert_eq!(
            compiled.pre_scene_ops,
            vec![
                CompiledPreSceneOp::ShadowCascade {
                    cascade: 1,
                    range: 1..3,
                },
                CompiledPreSceneOp::WaterReflection(CompiledReflectionPass {
                    draws: vec![
                        CompiledReflectionDraw {
                            list: ReflectionListKind::Reflection,
                            range: 0..2,
                        },
                        CompiledReflectionDraw {
                            list: ReflectionListKind::ReflectionOnly,
                            range: 0..1,
                        },
                    ],
                }),
            ]
        );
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

        let err = CompiledFramePlan::compile(&plan).unwrap_err();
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
            CompiledFramePlan::compile(&plan),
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
            CompiledFramePlan::compile(&bad_order),
            Err(FramePlanError::UnsupportedOperation { .. })
        ));
    }
}
