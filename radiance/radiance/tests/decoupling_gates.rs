//! Milestone 6 architectural boundary enforcement gates.
//!
//! These integration tests compile strictly against `radiance`'s public API and
//! lock in the decoupling contract:
//! 1. `radiance` contains zero game-specific shader inputs or `build.rs` entries.
//! 2. `radiance` has no `enum ShaderProgram` and no game-prefixed production symbols.
//! 3. External callers can swap light-ranking formulas, material/frame packing,
//!    pass ordering, and water-reflection policies without touching `radiance`.
//! 4. A plain scene and two differently configured custom previews stay isolated
//!    when prepared interleaved in the same process.

use radiance::math::Vec3;
use radiance::rendering::{
    BackendCapabilities, BlendMode, CullMode, DefaultScenePreparer, DepthMode, DepthPolicy,
    DrawListKind, FrameClocks, FramePass, FramePlan, LoadOp, MaterialParams, PreparedDraw,
    PreparedView, ProgramDesc, ProgramKey, ReflectionRole, RenderCandidate, RenderTargetId,
    ScenePrepareContext, ScenePreparer, SurfaceRole, TEXTURED_NO_LIGHT_PROGRAM, ViewPurpose,
    WaterReflectionCameraPolicy, build_default_frame_plan,
};
use radiance::scene::{CoreScene, SceneLightShading, SceneLighting, WaterReflectionScope};
use std::path::{Path, PathBuf};
use std::rc::Rc;

const FORBIDDEN_GAME_TOKENS: &[&str] = &["pal3", "pal4", "pal5", "swd5", "gujian", "openpal"];

fn radiance_manifest_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn collect_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_files(&path, out);
        } else {
            out.push(path);
        }
    }
}

#[test]
fn radiance_has_zero_game_shader_inputs() {
    let root = radiance_manifest_dir();

    // 1. No game-specific shader files under radiance's shader directories.
    for rel in [
        "src/rendering/vulkan/shaders",
        "src/rendering/vitagl/shaders",
    ] {
        let mut files = Vec::new();
        collect_files(&root.join(rel), &mut files);
        assert!(!files.is_empty(), "expected built-in shaders under {rel}");
        for path in files {
            let name = path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or_default()
                .to_ascii_lowercase();
            for token in FORBIDDEN_GAME_TOKENS {
                assert!(
                    !name.contains(token),
                    "game-specific shader found inside radiance: {}",
                    path.display()
                );
            }
        }
    }

    // 2. radiance/build.rs compiles zero game-specific shaders.
    let build_rs = std::fs::read_to_string(root.join("build.rs")).expect("read radiance/build.rs");
    for (line_no, line) in build_rs.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.starts_with("//") {
            continue;
        }
        let lower = trimmed.to_ascii_lowercase();
        for token in FORBIDDEN_GAME_TOKENS {
            assert!(
                !lower.contains(token),
                "game-specific reference '{token}' in radiance/build.rs:{}: {trimmed}",
                line_no + 1
            );
        }
    }
}

/// Returns `(1-based line_no, code_without_comments)` for all production lines,
/// skipping only individual items annotated with `#[cfg(test)]` (such as
/// test-only `use` imports, helper structs/functions, or `mod tests { ... }`)
/// rather than truncating the file at the first `#[cfg(test)]`.
fn production_code_lines(source: &str) -> Vec<(usize, String)> {
    let mut out = Vec::new();
    let mut in_block_comment = false;
    let mut pending_cfg_test = false;
    let mut skipping_item = false;
    let mut brace_depth: usize = 0;
    let mut saw_open_brace = false;

    for (idx, raw_line) in source.lines().enumerate() {
        let mut code = String::with_capacity(raw_line.len());
        let bytes = raw_line.as_bytes();
        let mut i = 0;
        let mut in_string = false;
        let mut in_char = false;

        while i < bytes.len() {
            if in_block_comment {
                if i + 1 < bytes.len() && bytes[i] == b'*' && bytes[i + 1] == b'/' {
                    in_block_comment = false;
                    i += 2;
                } else {
                    i += 1;
                }
                continue;
            }
            if in_string {
                if bytes[i] == b'\\' && i + 1 < bytes.len() {
                    i += 2;
                    continue;
                }
                if bytes[i] == b'"' {
                    in_string = false;
                }
                i += 1;
                continue;
            }
            if in_char {
                if bytes[i] == b'\\' && i + 1 < bytes.len() {
                    i += 2;
                    continue;
                }
                if bytes[i] == b'\'' {
                    in_char = false;
                }
                i += 1;
                continue;
            }

            if i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'/' {
                break;
            }
            if i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'*' {
                in_block_comment = true;
                i += 2;
                continue;
            }
            if bytes[i] == b'"' {
                in_string = true;
                i += 1;
                continue;
            }
            if bytes[i] == b'\'' {
                // Distinguish char literals (`'a'`, `'\n'`) from lifetimes (`'a`).
                if i + 2 < bytes.len() && bytes[i + 1] != b'\\' && bytes[i + 2] == b'\'' {
                    i += 3;
                    continue;
                }
                if i + 3 < bytes.len() && bytes[i + 1] == b'\\' && bytes[i + 3] == b'\'' {
                    i += 4;
                    continue;
                }
            }

            code.push(bytes[i] as char);
            i += 1;
        }

        let trimmed = code.trim();
        if !skipping_item && !pending_cfg_test {
            if trimmed == "#[cfg(test)]"
                || (trimmed.starts_with("#[cfg(") && trimmed.contains("test"))
            {
                pending_cfg_test = true;
                continue;
            }
            if !trimmed.is_empty() {
                out.push((idx + 1, code));
            }
            continue;
        }

        if pending_cfg_test {
            if trimmed.is_empty() || trimmed.starts_with("#[") {
                continue;
            }
            pending_cfg_test = false;
            skipping_item = true;
            brace_depth = 0;
            saw_open_brace = false;
        }

        if skipping_item {
            for ch in code.chars() {
                match ch {
                    '{' => {
                        brace_depth += 1;
                        saw_open_brace = true;
                    }
                    '}' => {
                        brace_depth = brace_depth.saturating_sub(1);
                        if saw_open_brace && brace_depth == 0 {
                            skipping_item = false;
                            break;
                        }
                    }
                    ';' if !saw_open_brace && brace_depth == 0 => {
                        skipping_item = false;
                        break;
                    }
                    _ => {}
                }
            }
        }
    }

    out
}

#[test]
fn production_code_lines_preserves_code_after_early_cfg_test_import() {
    let sample = r#"
#[cfg(test)]
use crate::test_only::pal5_helper;

pub fn real_production_fn() {
    let x = 1;
}

#[cfg(test)]
#[derive(Debug)]
struct TestOnly {
    pal3_field: u32,
}

pub fn after_test_struct() {}

#[cfg(test)]
mod tests {
    fn pal4_test_case() {}
}
"#;
    let lines: Vec<String> = production_code_lines(sample)
        .into_iter()
        .map(|(_, s)| s)
        .collect();
    let joined = lines.join("\n");
    assert!(joined.contains("real_production_fn"));
    assert!(joined.contains("after_test_struct"));
    assert!(!joined.contains("pal5_helper"));
    assert!(!joined.contains("pal3_field"));
    assert!(!joined.contains("pal4_test_case"));
}

#[test]
fn radiance_has_no_shader_program_enum_or_game_prefixed_symbols() {
    let src_dir = radiance_manifest_dir().join("src");
    let mut files = Vec::new();
    collect_files(&src_dir, &mut files);

    let forbidden_prefixes = ["pal3_", "pal4_", "pal5_", "swd5_", "gujian_", "openpal"];

    for path in files {
        if path.extension().and_then(|e| e.to_str()) != Some("rs") {
            continue;
        }
        let file_name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default();
        if file_name.ends_with("_tests.rs") {
            continue;
        }

        let content = std::fs::read_to_string(&path).expect("read rs source");
        for (line_no, code) in production_code_lines(&content) {
            let trimmed = code.trim();
            assert!(
                !code.contains("enum ShaderProgram"),
                "legacy `enum ShaderProgram` found in {}:{}",
                path.display(),
                line_no
            );
            for ident in code.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_')) {
                if ident.is_empty() {
                    continue;
                }
                let lower = ident.to_ascii_lowercase();
                for prefix in forbidden_prefixes {
                    assert!(
                        !lower.starts_with(prefix),
                        "game-prefixed symbol `{ident}` found in {}:{}: {}",
                        path.display(),
                        line_no,
                        trimmed
                    );
                }
            }
        }
    }
}

#[test]
fn external_game_policies_customize_lighting_packing_and_pass_order_without_radiance_edits() {
    // 1. Custom game program + custom material/frame packing using only public radiance APIs.
    static EXTERNAL_GAME_PROGRAM: ProgramDesc = ProgramDesc {
        id: "external_game.custom_surface",
        ..TEXTURED_NO_LIGHT_PROGRAM
    };
    assert_eq!(EXTERNAL_GAME_PROGRAM.id, "external_game.custom_surface");

    let mut params = MaterialParams::default();
    params.custom_diffuse = [0.25, 0.5, 0.75, 1.0];
    let mut lighting = SceneLighting::default();
    lighting.custom_frame_params[0] = [1.0, 2.0, 3.0, 4.0];
    assert_eq!(params.custom_diffuse, [0.25, 0.5, 0.75, 1.0]);
    assert_eq!(lighting.custom_frame_params[0], [1.0, 2.0, 3.0, 4.0]);

    // 2. Two external light-ranking formulas on the same SceneLightShading input.
    struct NearestLightPreparer;
    impl ScenePreparer for NearestLightPreparer {
        fn prepare_view(&self, ctx: &ScenePrepareContext<'_>) -> PreparedView {
            DefaultScenePreparer.prepare_view(ctx)
        }

        fn select_instance_lights(
            &self,
            _program: ProgramKey,
            _blend: BlendMode,
            world_point: Vec3,
            lights: &[SceneLightShading],
            _custom_flags: [f32; 4],
        ) -> [Option<SceneLightShading>; 2] {
            let mut ranked: Vec<(f32, SceneLightShading)> = lights
                .iter()
                .map(|l| {
                    let dx = l.position.x - world_point.x;
                    let dy = l.position.y - world_point.y;
                    let dz = l.position.z - world_point.z;
                    (dx * dx + dy * dy + dz * dz, *l)
                })
                .collect();
            ranked.sort_by(|a, b| a.0.total_cmp(&b.0));
            [ranked.first().map(|x| x.1), ranked.get(1).map(|x| x.1)]
        }
    }

    struct BrightestLightPreparer;
    impl ScenePreparer for BrightestLightPreparer {
        fn prepare_view(&self, ctx: &ScenePrepareContext<'_>) -> PreparedView {
            // Reverses candidate draw order and emits a custom valid FramePlan.
            let custom_draws: Vec<PreparedDraw> = (0..ctx.candidates.len())
                .rev()
                .map(|i| PreparedDraw { candidate_index: i })
                .collect();
            let mut plan = FramePlan::new();
            plan.push(FramePass::DrawRange {
                label: "external-reversed-main",
                target: RenderTargetId::PrimaryColor,
                reads: vec![],
                load_op: LoadOp::Clear,
                depth: DepthPolicy::Clear,
                list: DrawListKind::Main,
                range: 0..custom_draws.len(),
            });
            PreparedView {
                plan,
                custom_draws: Some(custom_draws),
                secondary_views: vec![],
            }
        }

        fn select_instance_lights(
            &self,
            _program: ProgramKey,
            _blend: BlendMode,
            _world_point: Vec3,
            lights: &[SceneLightShading],
            _custom_flags: [f32; 4],
        ) -> [Option<SceneLightShading>; 2] {
            let mut ranked: Vec<(f32, SceneLightShading)> = lights
                .iter()
                .map(|l| (l.diffuse[0] + l.diffuse[1] + l.diffuse[2], *l))
                .collect();
            ranked.sort_by(|a, b| b.0.total_cmp(&a.0));
            [ranked.first().map(|x| x.1), ranked.get(1).map(|x| x.1)]
        }

        fn classify_reflection_object(
            &self,
            surface_role: SurfaceRole,
            blend: BlendMode,
            depth: DepthMode,
            harbor: bool,
            _scope: WaterReflectionScope,
        ) -> ReflectionRole {
            if harbor && depth == DepthMode::Skybox && blend == BlendMode::Opaque {
                ReflectionRole::Sky
            } else if harbor && surface_role == SurfaceRole::DeferredSkin {
                ReflectionRole::DeferredAfterSun
            } else {
                ReflectionRole::World
            }
        }

        fn water_reflection_camera_policy(
            &self,
            water_y: f32,
            harbor: bool,
            far_scale: f32,
            _scope: WaterReflectionScope,
        ) -> WaterReflectionCameraPolicy {
            WaterReflectionCameraPolicy {
                far_scale: if harbor { far_scale } else { 1.0 },
                sample_shadows: !harbor,
                world_clip_y: harbor.then_some(water_y),
                use_sky_camera: harbor,
                use_sun_camera: harbor,
                use_harbor_target: harbor,
                cull_reflection_only: harbor,
            }
        }
    }

    let dim_near = SceneLightShading {
        position: Vec3::new(1.0, 0.0, 0.0),
        diffuse: [0.1, 0.1, 0.1],
        ambient: [0.0; 3],
        attenuation: [1.0, 0.0, 0.0],
        affects_baked: false,
    };
    let bright_far = SceneLightShading {
        position: Vec3::new(50.0, 0.0, 0.0),
        diffuse: [1.0, 1.0, 1.0],
        ambient: [0.0; 3],
        attenuation: [1.0, 0.0, 0.0],
        affects_baked: false,
    };
    let lights = [dim_near, bright_far];

    let nearest_choice = NearestLightPreparer.select_instance_lights(
        EXTERNAL_GAME_PROGRAM.key(),
        BlendMode::Opaque,
        Vec3::new(0.0, 0.0, 0.0),
        &lights,
        params.custom_diffuse,
    );
    let brightest_choice = BrightestLightPreparer.select_instance_lights(
        EXTERNAL_GAME_PROGRAM.key(),
        BlendMode::Opaque,
        Vec3::new(0.0, 0.0, 0.0),
        &lights,
        params.custom_diffuse,
    );
    assert_eq!(nearest_choice[0].unwrap().position.x, 1.0);
    assert_eq!(brightest_choice[0].unwrap().position.x, 50.0);

    // 3. Custom pass order + reflection policy validate cleanly.
    let candidates = [
        RenderCandidate {
            candidate_index: 0,
            entity_index: 0,
            object_index: 0,
            program: EXTERNAL_GAME_PROGRAM.key(),
            surface_role: SurfaceRole::Standard,
            blend: BlendMode::Opaque,
            depth: DepthMode::TestWriteLessEqual,
            cull: CullMode::Back,
            casts_shadow: false,
            world_bounds: None,
            camera_distance_sq: 1.0,
        },
        RenderCandidate {
            candidate_index: 1,
            entity_index: 1,
            object_index: 0,
            program: EXTERNAL_GAME_PROGRAM.key(),
            surface_role: SurfaceRole::Standard,
            blend: BlendMode::Opaque,
            depth: DepthMode::TestWriteLessEqual,
            cull: CullMode::Back,
            casts_shadow: false,
            world_bounds: None,
            camera_distance_sq: 4.0,
        },
    ];
    let ctx = ScenePrepareContext {
        view_purpose: ViewPurpose::Main,
        camera: None,
        viewport_extent: (800, 600),
        clocks: FrameClocks::default(),
        capabilities: BackendCapabilities::BASIC_OFFSCREEN,
        candidates: &candidates,
        lighting: &lighting,
        opaque_count: 2,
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
        has_harbor_refraction: false,
        custom_fullscreen_effect: None,
        color_visibility_probe: None,
        shadow_tile_size: None,
    };

    let default_view = NearestLightPreparer.prepare_view(&ctx);
    let custom_view = BrightestLightPreparer.prepare_view(&ctx);
    assert!(default_view.custom_draws.is_none());
    assert_eq!(
        custom_view
            .custom_draws
            .as_ref()
            .unwrap()
            .iter()
            .map(|d| d.candidate_index)
            .collect::<Vec<_>>(),
        vec![1, 0]
    );
    assert_eq!(
        custom_view.validate(
            &BackendCapabilities::BASIC_OFFSCREEN,
            2,
            |list| match list {
                DrawListKind::Main => 2,
                _ => 0,
            }
        ),
        Ok(())
    );
    assert_eq!(
        BrightestLightPreparer.classify_reflection_object(
            SurfaceRole::Standard,
            BlendMode::Opaque,
            DepthMode::Skybox,
            true,
            WaterReflectionScope::Full,
        ),
        ReflectionRole::Sky
    );
    assert!(
        BrightestLightPreparer
            .water_reflection_camera_policy(5.0, true, 0.5, WaterReflectionScope::Full)
            .use_harbor_target
    );
}

#[test]
fn multi_view_isolation_plain_scene_and_two_custom_previews() {
    struct PreviewPreparer {
        keep_only_index: usize,
        harbor_target: bool,
    }

    impl ScenePreparer for PreviewPreparer {
        fn prepare_view(&self, _ctx: &ScenePrepareContext<'_>) -> PreparedView {
            let custom_draws = vec![PreparedDraw {
                candidate_index: self.keep_only_index,
            }];
            let mut plan = FramePlan::new();
            plan.push(FramePass::DrawRange {
                label: "preview-subset",
                target: RenderTargetId::PrimaryColor,
                reads: vec![],
                load_op: LoadOp::Clear,
                depth: DepthPolicy::Clear,
                list: DrawListKind::Main,
                range: 0..1,
            });
            PreparedView {
                plan,
                custom_draws: Some(custom_draws),
                secondary_views: vec![],
            }
        }

        fn water_reflection_camera_policy(
            &self,
            water_y: f32,
            _harbor: bool,
            far_scale: f32,
            _scope: WaterReflectionScope,
        ) -> WaterReflectionCameraPolicy {
            WaterReflectionCameraPolicy {
                far_scale,
                sample_shadows: !self.harbor_target,
                world_clip_y: self.harbor_target.then_some(water_y),
                use_sky_camera: self.harbor_target,
                use_sun_camera: self.harbor_target,
                use_harbor_target: self.harbor_target,
                cull_reflection_only: self.harbor_target,
            }
        }
    }

    let plain = CoreScene::create();
    let preview_a = CoreScene::create();
    let preview_b = CoreScene::create();

    let mut light_a = SceneLighting::default();
    light_a.custom_frame_params[0] = [10.0, 0.0, 0.0, 1.0];
    preview_a.inner::<CoreScene>().set_lighting(light_a);
    preview_a
        .inner::<CoreScene>()
        .set_scene_preparer(Rc::new(PreviewPreparer {
            keep_only_index: 0,
            harbor_target: true,
        }));

    let mut light_b = SceneLighting::default();
    light_b.custom_frame_params[0] = [0.0, 20.0, 0.0, 1.0];
    preview_b.inner::<CoreScene>().set_lighting(light_b);
    preview_b
        .inner::<CoreScene>()
        .set_scene_preparer(Rc::new(PreviewPreparer {
            keep_only_index: 1,
            harbor_target: false,
        }));

    let candidates = [
        RenderCandidate {
            candidate_index: 0,
            entity_index: 0,
            object_index: 0,
            program: TEXTURED_NO_LIGHT_PROGRAM.key(),
            surface_role: SurfaceRole::Standard,
            blend: BlendMode::Opaque,
            depth: DepthMode::TestWriteLessEqual,
            cull: CullMode::Back,
            casts_shadow: false,
            world_bounds: None,
            camera_distance_sq: 1.0,
        },
        RenderCandidate {
            candidate_index: 1,
            entity_index: 1,
            object_index: 0,
            program: TEXTURED_NO_LIGHT_PROGRAM.key(),
            surface_role: SurfaceRole::Standard,
            blend: BlendMode::Opaque,
            depth: DepthMode::TestWriteLessEqual,
            cull: CullMode::Back,
            casts_shadow: false,
            world_bounds: None,
            camera_distance_sq: 2.0,
        },
    ];

    let eval = |scene: &crosscom::ComRc<radiance::comdef::IScene>, purpose: ViewPurpose| {
        let core = scene.inner::<CoreScene>();
        let lighting = core.lighting().clone();
        let preparer = core.scene_preparer();
        let ctx = ScenePrepareContext {
            view_purpose: purpose,
            camera: None,
            viewport_extent: (320, 240),
            clocks: FrameClocks::default(),
            capabilities: BackendCapabilities::BASIC_OFFSCREEN,
            candidates: &candidates,
            lighting: &lighting,
            opaque_count: 2,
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
            has_harbor_refraction: false,
            custom_fullscreen_effect: None,
            color_visibility_probe: None,
            shadow_tile_size: None,
        };
        let view = preparer.prepare_view(&ctx);
        let policy =
            preparer.water_reflection_camera_policy(8.0, true, 0.5, WaterReflectionScope::Full);
        (lighting.custom_frame_params[0], view, policy)
    };

    let (p_plain, v_plain, pol_plain) = eval(&plain, ViewPurpose::Main);
    let (p_a, v_a, pol_a) = eval(&preview_a, ViewPurpose::OffscreenTarget);
    let (p_b, v_b, pol_b) = eval(&preview_b, ViewPurpose::Capture);

    // Re-evaluate plain after both custom previews to confirm zero leakage.
    let (p_plain_after, v_plain_after, pol_plain_after) = eval(&plain, ViewPurpose::Main);

    assert_eq!(p_plain, [0.0; 4]);
    assert_eq!(p_plain_after, [0.0; 4]);
    assert_eq!(p_a, [10.0, 0.0, 0.0, 1.0]);
    assert_eq!(p_b, [0.0, 20.0, 0.0, 1.0]);

    assert!(v_plain.custom_draws.is_none());
    assert!(v_plain_after.custom_draws.is_none());
    assert_eq!(v_a.custom_draws.as_ref().unwrap()[0].candidate_index, 0);
    assert_eq!(v_b.custom_draws.as_ref().unwrap()[0].candidate_index, 1);

    assert!(!pol_plain.use_harbor_target);
    assert!(!pol_plain_after.use_harbor_target);
    assert!(pol_a.use_harbor_target);
    assert!(!pol_b.use_harbor_target);

    // Confirm build_default_frame_plan remains publicly composable for external preparers.
    let default_plan = build_default_frame_plan(&ScenePrepareContext {
        view_purpose: ViewPurpose::Main,
        camera: None,
        viewport_extent: (320, 240),
        clocks: FrameClocks::default(),
        capabilities: BackendCapabilities::BASIC_OFFSCREEN,
        candidates: &candidates,
        lighting: &SceneLighting::default(),
        opaque_count: 2,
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
        has_harbor_refraction: false,
        custom_fullscreen_effect: None,
        color_visibility_probe: None,
        shadow_tile_size: None,
    });
    assert_eq!(default_plan.passes().len(), 1);
}
