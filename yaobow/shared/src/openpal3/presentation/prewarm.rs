//! OHOS: on-device full GPU pipeline prewarm (mirrors PAL4's full warmup).
//!
//! A fresh install has no pipeline cache. The BiSheng GPU driver compiler can
//! SIGSEGV when asked to compile a brand-new pipeline while a scene load is
//! saturating the GPU queue, so the first scene load crashes on a device that
//! has never compiled the actor pipeline. Instead of shipping a GPU-specific
//! seed blob, we compile every PAL3/PAL3A program variant a few at a time
//! right after startup (while the device is idle, e.g. on the title screen)
//! and let the persistent VkPipelineCache absorb them. Later scene loads hit
//! the cache and never invoke the vendor compiler.
//!
//! Progress lives in memory for the current process and is recorded on disk
//! as `openpal3/full_warmup.done` (tagged with a version string) once every
//! variant has been prewarmed; if the marker is missing/stale or the cache
//! file is gone, the next launch simply runs the warmup again.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use radiance::rendering::{
    BlendMode, CullMode, DepthMode, MaterialDef, MaterialParams, ProgramDesc, RenderingEngine,
    SamplerDef, TEXTURED_NO_LIGHT_PROGRAM, TextureDef, TextureStore,
};

use super::programs::{
    PAL3_ACTOR_PROGRAM, PAL3_GEOM_PROGRAM, PAL3_LIGHTMAP_PROGRAM, PAL3_MSH_ACTOR_PROGRAM,
    PAL3_MV3_ACTOR_PROGRAM, PAL3_PARTICLE_PROGRAM, PAL3_PROP_PROGRAM, PAL3_QUAD_PROGRAM,
    PAL3_SCENE_SPRITE_PROGRAM, PAL3A_SHADOW_PROGRAM,
};

/// Bump when the variant list changes so devices re-run the full warmup.
const WARMUP_TAG: &str = "pal3-full-warmup-v2";
/// Matches `Pal3ActorMaterialDef::COVERAGE_ALPHA` (strict alpha coverage).
const ACTOR_COVERAGE_ALPHA: u8 = 245;

fn placeholder_texture() -> Arc<TextureDef> {
    TextureStore::get_or_update_straight("__pal3_prewarm__", || None)
}

fn build(
    program: &'static ProgramDesc,
    texture_slots: usize,
    blend: BlendMode,
    depth: Option<DepthMode>,
    cull: CullMode,
    strict_alpha: Option<u8>,
) -> MaterialDef {
    let texture = placeholder_texture();
    let mut builder = MaterialDef::builder(program)
        .debug_name("__pal3_prewarm__")
        .textures(vec![texture; texture_slots])
        .blend(blend)
        .cull(cull);
    if let Some(depth) = depth {
        builder = builder.depth(depth);
    }
    let mut params = MaterialParams::default();
    params.alpha_ref = if blend == BlendMode::AlphaTest {
        0.5
    } else {
        0.0
    };
    params.strict_alpha_coverage = strict_alpha;
    builder.params(params).build()
}

/// Every PAL3 / PAL3A pipeline variant the scene loads can create: the
/// per-program blend modes used by the PAL3 material loaders plus the
/// strict-alpha actor variants and the 2D/particle pass states.
fn plan() -> Vec<MaterialDef> {
    use BlendMode::{Additive, AlphaBlend, AlphaTest, InverseAlphaBlend, Multiply, Opaque, Screen};

    let mut defs: Vec<MaterialDef> = Vec::new();

    // Textured 3D programs: (program, texture slots, blends).
    let programs: [(&'static ProgramDesc, usize, &[BlendMode]); 4] = [
        (
            &PAL3_GEOM_PROGRAM,
            1,
            &[Opaque, AlphaTest, AlphaBlend, Screen, Additive],
        ),
        (&PAL3_LIGHTMAP_PROGRAM, 2, &[Opaque, AlphaTest, AlphaBlend]),
        (&PAL3_PROP_PROGRAM, 1, &[Opaque, AlphaTest, AlphaBlend]),
        (&PAL3_ACTOR_PROGRAM, 1, &[Opaque, AlphaTest, AlphaBlend]),
    ];
    for (program, slots, blends) in programs {
        for &blend in blends {
            defs.push(build(program, slots, blend, None, CullMode::Back, None));
        }
    }

    // Scene effect sprites (flames / glows): additive and drawn double-sided.
    for blend in [Opaque, AlphaTest, AlphaBlend, Additive] {
        for cull in [CullMode::Back, CullMode::None] {
            defs.push(build(
                &PAL3_SCENE_SPRITE_PROGRAM,
                1,
                blend,
                None,
                cull,
                None,
            ));
        }
    }

    // Skinned actor programs: opaque (Unsplit) plus strict-alpha coverage
    // (StrictCoverage + StrictBlend tails).
    for program in [&PAL3_MSH_ACTOR_PROGRAM, &PAL3_MV3_ACTOR_PROGRAM] {
        defs.push(build(program, 1, Opaque, None, CullMode::Back, None));
        defs.push(build(
            program,
            1,
            AlphaBlend,
            None,
            CullMode::Back,
            Some(ACTOR_COVERAGE_ALPHA),
        ));
    }

    // Particles: additive / alpha blend plus the PS2-style blend factors the
    // battle particle loader maps from .gbf scripts, with optional depth test
    // and culling.
    for blend in [
        Additive,
        AlphaBlend,
        BlendMode::SourceDestinationAlpha,
        BlendMode::AlphaScreen,
        BlendMode::ColorScreen,
    ] {
        for depth in [DepthMode::TestOnly, DepthMode::Disabled] {
            for cull in [CullMode::Back, CullMode::None] {
                defs.push(build(
                    &PAL3_PARTICLE_PROGRAM,
                    1,
                    blend,
                    Some(depth),
                    cull,
                    None,
                ));
            }
        }
    }

    // Combat quads: additive / alpha blend / opaque, double-sided.
    for blend in [Opaque, Additive, AlphaBlend] {
        for depth in [DepthMode::TestOnly, DepthMode::Disabled] {
            defs.push(build(
                &PAL3_QUAD_PROGRAM,
                1,
                blend,
                Some(depth),
                CullMode::None,
                None,
            ));
        }
    }

    // PAL3A role shadow disc, plus the double-sided alpha-blended CG frame
    // shadow quads.
    defs.push(build(
        &PAL3A_SHADOW_PROGRAM,
        1,
        InverseAlphaBlend,
        None,
        CullMode::Back,
        None,
    ));
    defs.push(build(
        &PAL3A_SHADOW_PROGRAM,
        1,
        AlphaBlend,
        None,
        CullMode::None,
        None,
    ));

    // PAL3 generic textured material (shadow disc, arena overlays, 2D bits,
    // sky effects) — including the double-sided skybox-depth sky pass.
    for blend in [Opaque, AlphaTest, AlphaBlend, Additive, Multiply] {
        for cull in [CullMode::Back, CullMode::None] {
            defs.push(build(
                &TEXTURED_NO_LIGHT_PROGRAM,
                1,
                blend,
                None,
                cull,
                None,
            ));
        }
    }
    defs.push(build(
        &TEXTURED_NO_LIGHT_PROGRAM,
        1,
        AlphaBlend,
        Some(DepthMode::Skybox),
        CullMode::None,
        None,
    ));

    defs
}

/// Flush the pipeline cache to disk every N warmed variants and record that
/// checkpoint in the progress file, so a crash/restart resumes from the last
/// persisted variant instead of starting over from 0.
const PERSIST_EVERY: usize = 8;

struct WarmupState {
    defs: Vec<MaterialDef>,
    next: usize,
    /// Last variant index whose pipelines were flushed to the cache file.
    persisted: usize,
}

thread_local! {
    static STATE: RefCell<Option<WarmupState>> = const { RefCell::new(None) };
}
static DONE: AtomicBool = AtomicBool::new(false);

fn cache_dir() -> Option<PathBuf> {
    let asset = std::env::var_os("PAL3_ASSET_PATH")?;
    PathBuf::from(asset).parent().map(|p| p.join("openpal3"))
}

fn marker_path() -> Option<PathBuf> {
    cache_dir().map(|d| d.join("full_warmup.done"))
}

fn progress_path() -> Option<PathBuf> {
    cache_dir().map(|d| d.join("shader_warmup.json"))
}

/// Write the warmup progress file read by the ArkTS progress overlay:
/// `{"done":bool,"step":n,"total":m,"resume":r}` where `step` is the live
/// progress for display and `resume` is the last variant index whose
/// pipelines were persisted to the cache file (crash-safe resume point).
fn write_progress(step: usize, total: usize, done: bool, resume: usize) {
    let Some(path) = progress_path() else {
        return;
    };
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let json = format!(
        "{{\"done\":{},\"step\":{},\"total\":{},\"resume\":{}}}",
        done, step, total, resume
    );
    let _ = std::fs::write(&path, json);
}

/// Last persisted warmup variant index from a previous run, validated against
/// the current variant count. Missing/corrupt/out-of-range values mean 0.
fn saved_resume_step(total: usize) -> usize {
    let Some(path) = progress_path() else {
        return 0;
    };
    let Ok(text) = std::fs::read_to_string(path) else {
        return 0;
    };
    let Some(idx) = text.find("\"resume\":") else {
        return 0;
    };
    let digits: String = text[idx + 9..]
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect();
    let Ok(step) = digits.parse::<usize>() else {
        return 0;
    };
    if step > total { 0 } else { step }
}

fn needs_full_warmup() -> bool {
    let (Some(marker), Some(cache)) = (
        marker_path(),
        cache_dir().map(|d| d.join("pipeline_cache.bin")),
    ) else {
        return false;
    };
    let tag = std::fs::read_to_string(&marker).unwrap_or_default();
    if tag.trim() != WARMUP_TAG {
        return true;
    }
    // Marker present: still re-warm if the cache file disappeared/was wiped.
    std::fs::metadata(&cache)
        .map(|m| m.len() <= 1024)
        .unwrap_or(true)
}

/// Advance the full warmup by up to `budget` material variants. Must be
/// called once per frame after the engine has rendered a frame, so the GPU
/// queue is idle when the vendor compiler runs. Cheap no-op once finished.
pub fn frame_step(engine: &Rc<RefCell<dyn RenderingEngine>>, budget: usize) {
    if DONE.load(Ordering::Relaxed) {
        return;
    }
    STATE.with(|state| {
        let mut slot = state.borrow_mut();
        if slot.is_none() {
            if !needs_full_warmup() {
                write_progress(0, 0, true, 0);
                DONE.store(true, Ordering::Relaxed);
                return;
            }
            let defs = plan();
            let total = defs.len();
            let resume = saved_resume_step(total);
            write_progress(resume, total, false, resume);
            if resume > 0 {
                log::info!(
                    "[PIPE] full warmup resume at {}/{} (cached variants skipped)",
                    resume,
                    total
                );
            } else {
                log::info!("[PIPE] full warmup start ({} variants)", total);
            }
            *slot = Some(WarmupState {
                defs,
                next: resume,
                persisted: resume,
            });
        }
        let Some(st) = slot.as_mut() else {
            return;
        };
        let Ok(mut rendering) = engine.try_borrow_mut() else {
            return;
        };
        let total = st.defs.len();
        let mut made = 0usize;
        while made < budget && st.next < total {
            if !rendering.prewarm_material(&st.defs[st.next]) {
                // Swapchain not ready yet; retry on the next frame.
                break;
            }
            st.next += 1;
            made += 1;
            if st.next < total && st.next % PERSIST_EVERY == 0 {
                // Flush before recording the resume checkpoint so no warmed
                // pipeline is lost if the process dies right afterwards.
                rendering.flush_pipeline_cache();
                st.persisted = st.next;
            }
            if st.next < total {
                // Give the vendor shader compiler time to settle between
                // pipeline creations: back-to-back compilations hit
                // intermittent SIGSEGVs inside libbishenggpucompiler on
                // BiSheng v200 devices.
                std::thread::sleep(std::time::Duration::from_millis(120));
            }
        }
        if st.next >= total {
            rendering.flush_pipeline_cache();
            st.persisted = total;
            drop(rendering);
            if let Some(marker) = marker_path() {
                if let Some(parent) = marker.parent() {
                    let _ = std::fs::create_dir_all(parent);
                }
                let _ = std::fs::write(&marker, WARMUP_TAG);
            }
            write_progress(total, total, true, total);
            DONE.store(true, Ordering::Relaxed);
            log::info!("[PIPE] full warmup complete ({} variants)", total);
        } else if made > 0 {
            let persisted = st.persisted;
            let next = st.next;
            drop(rendering);
            write_progress(next, total, false, persisted);
        }
    });
}
