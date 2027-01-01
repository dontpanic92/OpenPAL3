use std::{cell::Cell, rc::Rc};

use anyhow::Context;
use crosscom::ComRc;
use fileformats::{
    pal5::{
        mapinfo::DEFAULT_VIS_LEN_SCALE,
        pth::{CameraTrack, PathFile},
        server_map::ServerMapFile,
        special_effect::ParticleEffectChild,
    },
    role_bin::AssetItem,
};
use radiance::{
    comdef::{
        IArmatureComponent, IArmatureComponentExt, IEntity, IEntityExt, IScene, ISceneExt,
        IStaticMeshComponent,
    },
    math::Vec3,
    scene::CoreScene,
};

use super::asset_loader::AssetLoader;
use super::grass::GrassPatchFade;
use super::ground::GroundCollision;
use super::lens_flare::LensFlare;
use super::particles::{MountedSprites, ParticleTemplates, SpriteEmitter};
use super::weather::{Pal5Sun, Pal5WeatherSystem, WeatherKind};
use crate::loaders::anm::load_anm;

pub const DEFAULT_VERTICAL_HALF_TAN: f32 = 0.375;
pub const DEFAULT_NEAR_CLIP: f32 = 10.0;

#[cfg(feature = "agent")]
pub struct ShushanRigidRoot {
    pub record_index: usize,
    pub node_id: u32,
    pub role_id: u32,
    pub entity: Option<ComRc<IEntity>>,
}

pub struct Pal5Scene {
    pub scene: ComRc<IScene>,
    skybox: Option<ComRc<IEntity>>,
    sky_rotation: i32,
    ground_collision: Option<GroundCollision>,
    server_map: Option<ServerMapFile>,
    camera_paths: PathFile,
    terrain_patches: Vec<fileformats::pal5::mp::MpPatch>,
    grass_fades: Vec<GrassPatchFade>,
    sun: Option<Pal5Sun>,
    lens_flare: Option<LensFlare>,
    weather: Option<Pal5WeatherSystem>,
    sprite_emitters: Vec<SpriteEmitter>,
    mounted_sprites: Vec<MountedSprites>,
    #[cfg(feature = "agent")]
    map_sprite_sources: Vec<(
        agent_server::protocol::ShushanMapSpriteSource,
        Option<usize>,
    )>,
    #[cfg(feature = "agent")]
    shushan_rigid_roots: Vec<ShushanRigidRoot>,
    fog: FogController,
    prequel_light_scales: Option<(f32, f32)>,
    prelight_enabled_mix: f32,
    scene_lit: f32,
}

pub fn sky_yaw_delta(rotation: i32, delta_sec: f32) -> f32 {
    (rotation as f32 * 0.1).to_radians() * delta_sec
}

struct FogTransition {
    orig_start: f32,
    orig_end: f32,
    orig_color: [u8; 3],
    target_start: f32,
    target_end: f32,
    target_color: [u8; 3],
    color_acc: [f32; 3],
    duration: f32,
    elapsed: f32,
}

struct FogController {
    start_frac: f32,
    end_frac: f32,
    color: [u8; 3],
    fog_far: f32,
    shadowed_far: u32,
    use_fog: bool,
    prequel_shadowed: bool,
    transition: Option<FogTransition>,
}

impl FogController {
    fn new(
        start_frac: f32,
        end_frac: f32,
        color: [u8; 3],
        fog_far: f32,
        shadowed_far: u32,
        use_fog: bool,
        prequel_shadowed: bool,
    ) -> Self {
        Self {
            start_frac,
            end_frac,
            color,
            fog_far,
            shadowed_far,
            use_fog,
            prequel_shadowed,
            transition: None,
        }
    }

    fn change(&mut self, start_pct: i32, end_pct: i32, rgb: [u8; 3], duration_ms: i32) {
        self.transition = Some(FogTransition {
            orig_start: self.start_frac,
            orig_end: self.end_frac,
            orig_color: self.color,
            target_start: start_pct as f32 / 100.0,
            target_end: end_pct as f32 / 100.0,
            target_color: rgb,
            color_acc: [0.0; 3],
            duration: duration_ms as f32 / 1000.0,
            elapsed: 0.0,
        });
        // Retail ChangeFog immediately ticks Update(0.001) so duration <= 0 snaps at once.
        self.update(0.001);
    }

    fn update(&mut self, dt: f32) -> bool {
        let Some(tr) = self.transition.as_mut() else {
            return false;
        };
        if tr.elapsed < tr.duration {
            tr.elapsed += dt;
            let frac = dt / tr.duration;
            self.end_frac += (tr.target_end - tr.orig_end) * frac;
            self.start_frac += (tr.target_start - tr.orig_start) * frac;
            for i in 0..3 {
                if self.color[i] != tr.target_color[i] {
                    let delta = (tr.target_color[i] as i32 - tr.orig_color[i] as i32) as f32;
                    tr.color_acc[i] += (delta * frac).abs();
                    if tr.color_acc[i] > 1.0 {
                        let step = tr.color_acc[i] as i32;
                        if tr.target_color[i] > tr.orig_color[i] {
                            self.color[i] = (tr.orig_color[i] as i32 + step)
                                .min(tr.target_color[i] as i32)
                                as u8;
                        } else {
                            self.color[i] = (tr.orig_color[i] as i32 - step)
                                .max(tr.target_color[i] as i32)
                                as u8;
                        }
                    }
                }
            }
        } else {
            self.end_frac = tr.target_end;
            self.start_frac = tr.target_start;
            self.color = tr.target_color;
            self.transition = None;
        }
        true
    }

    fn apply_to_lighting(&self, lighting: &mut radiance::scene::SceneLighting) {
        let color = self.color.map(|channel| channel as f32 / 255.0);
        let fog_start = self.start_frac * self.fog_far;
        let fog_end = self.end_frac * self.fog_far;
        lighting.fog = if self.use_fog && fog_end > fog_start + 1.0 {
            Some(radiance::scene::Fog::new(color, fog_start, fog_end))
        } else {
            None
        };
        if self.prequel_shadowed {
            lighting.secondary_fog = prequel_shadowed_world_fog(
                [color[0], color[1], color[2], 1.0],
                self.start_frac,
                self.end_frac,
                self.shadowed_far,
                self.use_fog,
            );
        }
    }
}

/// Optional per-scene rendering overrides applied when loading a [`Pal5Scene`].
/// Defaults match standard gameplay (`MapInfo.ini` + `[video]` options).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SceneLoadOptions {
    /// Override `MapInfo.ini`'s `PreLit` value before applying `[video] PreLit`.
    pub pre_lit_override: Option<f32>,
    /// Force full-quality water reflection & refraction regardless of `[video]`.
    pub force_full_water: bool,
}

impl Pal5Scene {
    pub fn set_grass_color(&self, rgb: [i32; 3]) {
        let mut lighting = self.scene.lighting().clone();
        lighting.grass_color = Some(rgb.map(|channel| channel as f32 / 255.0));
        self.scene.set_lighting(lighting);
    }

    pub fn set_ambient_color(&self, rgb: [i32; 3]) {
        let mut lighting = self.scene.lighting().clone();
        apply_ambient_color(&mut lighting, rgb, self.prequel_light_scales);
        self.scene.set_lighting(lighting);
    }

    pub fn set_directional_color(&self, rgb: [i32; 3]) {
        let mut lighting = self.scene.lighting().clone();
        apply_directional_color(&mut lighting, rgb, self.prequel_light_scales);
        self.scene.set_lighting(lighting);
    }

    pub fn enable_prelight(&self, enabled: bool) {
        let mut lighting = self.scene.lighting().clone();
        apply_enable_prelight(&mut lighting, enabled, self.prelight_enabled_mix);
        self.scene.set_lighting(lighting);
    }

    /// Apply the retail cinematic mix. `entering` distinguishes BeginScene from a map load
    /// while that cinematic state is already active.
    pub fn apply_cinematic_lighting(&self, asset_loader: &AssetLoader, entering: bool) {
        let mut lighting = self.scene.lighting().clone();
        super::presentation::set_skin_ambient_mix(
            &mut lighting,
            Some(asset_loader.cinematic_ambient_mix(self.scene_lit, entering)),
        );
        self.scene.set_lighting(lighting);
    }

    pub fn change_fog(&mut self, start_pct: i32, end_pct: i32, rgb: [u8; 3], duration_ms: i32) {
        self.fog.change(start_pct, end_pct, rgb, duration_ms);
        let mut lighting = self.scene.lighting().clone();
        self.fog.apply_to_lighting(&mut lighting);
        self.scene.set_lighting(lighting);
    }

    pub fn load(asset_loader: &AssetLoader, scene_name: &str) -> anyhow::Result<Self> {
        Self::load_with_options(asset_loader, scene_name, SceneLoadOptions::default())
    }

    pub fn load_with_options(
        asset_loader: &AssetLoader,
        scene_name: &str,
        options: SceneLoadOptions,
    ) -> anyhow::Result<Self> {
        let upload_batch =
            radiance::rendering::UploadBatchGuard::try_new(&asset_loader.component_factory())?;
        let scene = CoreScene::create();
        let map_lighting = asset_loader.load_map_lighting(scene_name);
        let use_fog = asset_loader.game != crate::GameType::PAL5Q
            || map_lighting
                .as_ref()
                .and_then(|map| map.use_fog)
                .unwrap_or(true);
        let far = map_lighting
            .as_ref()
            .map(|map| map.vis_len_scale)
            .filter(|&distance| distance as f32 > DEFAULT_NEAR_CLIP)
            .unwrap_or(DEFAULT_VIS_LEN_SCALE);
        {
            let mut camera = scene.camera_mut();
            camera.set_perspective_vertical_half_tan(DEFAULT_VERTICAL_HALF_TAN);
            camera.set_clip_planes(DEFAULT_NEAR_CLIP, far as f32);
        }

        // Per-map atmosphere (`envinfo.env`): a dim ambient fill plus a
        // directional sun. PAL5 ships no per-scene `.lgt`; its terrain and
        // (when dynamic lighting is enabled) its buildings are dynamically lit
        // (Lambert + ambient), so without this the lighting term would
        // collapse to a flat, dead ambient. The sun is a first-class
        // directional light in the parsed azimuth/elevation direction. If the
        // `.env` is missing, fall back to full ambient so geometry never
        // renders black.
        let mut sun_model = None;
        let mut skybox_entity = None;
        let sky_rotation = map_lighting
            .as_ref()
            .and_then(|map| map.sky_rotation)
            .unwrap_or(2);
        let mut lens_flare = None;
        let fog_far: f32 = std::env::var("PAL5_FOG_FAR")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(3600.0);
        let mut fog_controller =
            FogController::new(0.0, 1.0, [0, 0, 15], fog_far, far, use_fog, false);
        let mut prequel_light_scales = None;
        let map_pre_lit = map_lighting.as_ref().map_or(1.0, |map| map.pre_lit);
        let prelight_enabled_mix = asset_loader.skin_ambient_mix(map_pre_lit);
        let initial_skin_ambient_mix =
            asset_loader.skin_ambient_mix(options.pre_lit_override.unwrap_or(map_pre_lit));
        match asset_loader.load_map_env(scene_name) {
            Some(env) => {
                let dir = map_lighting
                    .as_ref()
                    .and_then(|map| map.direction)
                    .or_else(|| env.sun_direction())
                    .unwrap_or([0.3, 1.0, 0.3]);
                let prequel_lighting = map_lighting
                    .as_ref()
                    .filter(|_| asset_loader.game == crate::GameType::PAL5Q);
                prequel_light_scales =
                    prequel_lighting.map(|map| (map.ambient_scale, map.sun_scale));
                let (ambient, sun_color) =
                    prequel_lighting.map_or((env.ambient, env.sun_color), |map| {
                        (
                            env.ambient.map(|channel| channel * map.ambient_scale),
                            env.sun_color.map(|channel| channel * map.sun_scale),
                        )
                    });
                let sun = radiance::scene::DirectionalLight::new(
                    Vec3::new(dir[0], dir[1], dir[2]),
                    sun_color,
                );

                // Per-map linear distance fog. PAL5's original engine uses
                // fixed-function linear eye-space fog: each vertex shader emits
                // `oFog = clip-w` (eye depth) and the device blends toward the
                // fog color between `FOGSTART` and `FOGEND`. We reproduce that
                // as a first-class radiance `Fog` (linear eye-space). Only
                // enable it when the range is well-formed (`end > start`); a few
                // demon-realm battlemaps ship inverted/degenerate values (e.g.
                // start=1.0,end=0.0) which we treat as "no fog" rather than
                // washing the whole scene to the fog color.
                //
                // The `[0,1]` `envinfo.env` fractions (`fog_param_a/b`) scale by
                // the world camera's far distance. `kuangfengzhai`'s original
                // fixed-function push constants are `[fogStart=288, fogEnd=2952]`,
                // exactly `3600 * [0.08, 0.82]`; the captured `1/(end-start)`
                // scale is 0.0003753754. Keep the debug override for captures
                // from other PAL5 executables/builds.
                let fog_start = env.fog_param_a * fog_far;
                let fog_end = env.fog_param_b * fog_far;
                fog_controller = FogController::new(
                    env.fog_param_a,
                    env.fog_param_b,
                    [
                        (env.fog_color[0].clamp(0.0, 1.0) * 255.0).round() as u8,
                        (env.fog_color[1].clamp(0.0, 1.0) * 255.0).round() as u8,
                        (env.fog_color[2].clamp(0.0, 1.0) * 255.0).round() as u8,
                    ],
                    fog_far,
                    far,
                    use_fog,
                    prequel_lighting.is_some(),
                );
                let fog = if use_fog && fog_end > fog_start + 1.0 {
                    Some(radiance::scene::Fog::new(
                        [env.fog_color[0], env.fog_color[1], env.fog_color[2]],
                        fog_start,
                        fog_end,
                    ))
                } else {
                    None
                };

                let sun_shadows = asset_loader.sun_shadows_enabled()
                    && map_lighting.as_ref().is_none_or(|map| map.use_shadows);
                let mut lighting = radiance::scene::SceneLighting::with_sun(ambient, vec![], sun)
                    .with_sun_shadows(sun_shadows);
                super::presentation::set_gloss_specular(
                    &mut lighting,
                    map_lighting.as_ref().map_or(0.0, |map| map.gloss_specular),
                );
                super::presentation::set_prelit_colors(
                    &mut lighting,
                    prequel_lighting.map(|_| (env.ambient, env.sun_color)),
                );
                super::presentation::set_skin_ambient_mix(
                    &mut lighting,
                    Some(initial_skin_ambient_mix),
                );
                super::presentation::set_static_gloss_lift(
                    &mut lighting,
                    prequel_lighting
                        .map(|map| prequel_static_gloss_lift(env.ambient, map.ambient_scale)),
                );
                lighting.sun_shadow_direction =
                    env.shadow_direction().map(|[x, y, z]| Vec3::new(x, y, z));
                lighting.projected_sun_shadows =
                    sun_shadows.then(|| asset_loader.projected_sun_shadows());
                let full_water_pass =
                    asset_loader.prequel_full_water_pass(options.force_full_water);
                lighting.fixed_sun_position = map_lighting
                    .as_ref()
                    .and_then(|map| map.position)
                    .map(|[x, y, z]| Vec3::new(x, y, z));
                if let Some((far, scope)) = full_water_pass
                    .as_ref()
                    .map(|pass| (pass.reflection_far_scale, pass.reflection_scope))
                    .or_else(|| asset_loader.original_planar_reflection())
                {
                    lighting.water_reflection_far_scale = far;
                    lighting.water_reflection_scope = scope;
                }
                lighting.fog = fog;
                if prequel_lighting.is_some() {
                    // Retail PAL5Q enables D3D9 linear fog for shadowed terrain and
                    // static gloss whenever `fog_param_b > 0.01`, independent of
                    // `MapInfo.ini` `UseFog`.
                    lighting.secondary_fog = prequel_shadowed_world_fog(
                        env.fog_color,
                        env.fog_param_a,
                        env.fog_param_b,
                        far,
                        use_fog,
                    );
                }
                if asset_loader.light_scatter_enabled()
                    && let Some(map) = &map_lighting
                    && map.scatter_exposure > 0.0
                {
                    lighting.light_scatter = Some((
                        Vec3::scalar_mul(10_000.0, &sun.direction),
                        map.scatter_exposure,
                    ));
                }
                lighting.grass_color = Some(env.grass_color);
                lighting.grass_shadow_ambient =
                    map_lighting.as_ref().map(|map| map.grass_shadow_ambient);
                let bloom_disabled = std::env::var("PAL5_NO_BLOOM")
                    .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
                    .unwrap_or(false);
                if !bloom_disabled
                    && asset_loader.glow_enabled()
                    && let Some(b) = env.bloom
                {
                    lighting.bloom = Some(radiance::scene::Bloom::new(
                        b.threshold,
                        b.blend_color,
                        b.blur_iterations,
                    ));
                }
                scene.set_lighting(lighting);

                log::info!(
                    "Pal5Scene '{}': atmosphere ambient {:?} sun {:?} dir {:?} shadows={} | fog {:?} a={} b={} -> eye[{:.0}..{:.0}] enabled={} | bloom={:?} skybox={:?}",
                    scene_name,
                    ambient,
                    sun_color,
                    dir,
                    sun_shadows,
                    env.fog_color,
                    env.fog_param_a,
                    env.fog_param_b,
                    fog_start,
                    fog_end,
                    fog.is_some(),
                    env.bloom,
                    env.skybox_asset_id(),
                );

                // Skybox: the scene's `SkyBoxID` (carried in `envinfo.env`)
                // selects a `\BuildingP5\yingdi\_skybox*.dff` model. It is
                // re-centred on the camera every frame by the attached
                // `SkyboxComponent`, so a scene with no skybox id simply
                // renders without one.
                if let Some(skybox_id) = env.skybox_asset_id() {
                    if let Some(skybox) = asset_loader.load_skybox(skybox_id, env.skybox_height) {
                        scene.add_entity(skybox.clone());
                        skybox_entity = Some(skybox);
                    }
                }

                if asset_loader.sun_effects_enabled()
                    && let Some(env_sun) = env.sun
                    && let Some(model) = Pal5Sun::spawn(
                        asset_loader,
                        &env_sun,
                        Vec3::new(dir[0], dir[1], dir[2]),
                        map_lighting.as_ref().and_then(|map| map.position),
                    )
                {
                    scene.add_entity(model.entity());
                    lens_flare = LensFlare::spawn(asset_loader, &scene, &env.lens_flares);
                    sun_model = Some(model);
                }

                // Animated water planes (`Shader/waterX2.*` + `wavesbump.tga`)
                // authored in `envinfo.env`.
                if !env.waters.is_empty() {
                    let water_entities = super::water::build_water_entities(
                        asset_loader,
                        &env.waters,
                        full_water_pass,
                    );
                    let count = water_entities.len();
                    for entity in water_entities {
                        scene.add_entity(entity);
                    }
                    log::info!(
                        "Pal5Scene '{}': {} water plane(s) loaded",
                        scene_name,
                        count
                    );
                }
            }
            None => {
                scene.set_lighting(radiance::scene::SceneLighting::new([1.0, 1.0, 1.0], vec![]));
            }
        }

        // Terrain heightfield + splat textures, loaded per block. A
        // decode/build failure is non-fatal — the scene's objects still
        // load.
        let (blocks, complete_terrain) = asset_loader.load_map_blocks(scene_name);
        let ground_collision = if complete_terrain {
            match GroundCollision::load(asset_loader, scene_name, &blocks) {
                Ok(ground) => Some(ground),
                Err(error) => {
                    log::warn!("Pal5Scene '{scene_name}': {error:#}");
                    None
                }
            }
        } else {
            log::warn!("Pal5Scene '{scene_name}': incomplete terrain, skipping ground collision");
            None
        };
        let patch_count: usize = blocks.iter().map(|b| b.mp.patches.len()).sum();
        if !blocks.is_empty() {
            if let Some(terrain) =
                super::terrain::build_terrain_entity(asset_loader, scene_name, &blocks)
            {
                scene.add_entity(terrain);
                log::info!(
                    "Pal5Scene '{}': terrain loaded ({} blocks, {} patches)",
                    scene_name,
                    blocks.len(),
                    patch_count,
                );
            }
        } else {
            log::warn!("Pal5Scene '{}': no terrain blocks found", scene_name);
        }

        let nod = asset_loader.load_map_nod(scene_name)?;
        let mut prop_tree = if matches!(
            (asset_loader.game, scene_name),
            (crate::GameType::PAL5, "shenjiangmijing4")
                | (
                    crate::GameType::PAL5Q,
                    "shenjiangmijing3" | "shenjiangmijingxin"
                )
        ) {
            match asset_loader.load_single_prop_tree(scene_name) {
                Ok(tree) => Some(tree),
                Err(error) => {
                    log::warn!("Pal5Scene '{scene_name}': placed-prop tree unavailable: {error:#}");
                    None
                }
            }
        } else {
            None
        };
        let prop_content = std::rc::Rc::new(std::cell::OnceCell::new());
        let server_map = match asset_loader.load_map_server_map(scene_name) {
            Ok(map) => map,
            Err(error) => {
                log::warn!("Pal5Scene '{scene_name}': {error:#}");
                None
            }
        };
        let camera_paths = match asset_loader.load_map_camera_paths(scene_name) {
            Ok(paths) => paths,
            Err(error) => {
                log::warn!("Pal5Scene '{scene_name}': {error:#}");
                PathFile::default()
            }
        };

        let mut loaded = 0usize;
        let mut skipped = 0usize;
        let mut failed = 0usize;
        let mut static_attachment_exclusions = 0usize;
        let mut static_clip_exclusions = 0usize;
        let mut static_tagged_roots = 0usize;
        let mut static_tagged_nodes = 0usize;
        let mut particle_templates = ParticleTemplates::new(asset_loader);
        let mut sprite_emitters = Vec::new();
        let shushan_sprite_depth_probe = asset_loader.game == crate::GameType::PAL5
            && scene_name == "sn_shushan"
            && std::env::var_os("YAOBOW_PAL5_SHUSHAN_SPRITE_DEPTH_PROBE").is_some_and(|v| v == "1");
        let shushan_sprite_timing_probe = asset_loader.game == crate::GameType::PAL5
            && scene_name == "sn_shushan"
            && std::env::var_os("YAOBOW_PAL5_SHUSHAN_SPRITE_TIMING_PROBE")
                .is_some_and(|v| v == "1");
        let shushan_append_ptank_probe = asset_loader.game == crate::GameType::PAL5
            && scene_name == "sn_shushan"
            && std::env::var_os("YAOBOW_PAL5_SHUSHAN_APPEND_PTANK_PROBE").is_some_and(|v| v == "1");

        #[cfg(feature = "agent")]
        let mut map_sprite_sources = Vec::new();
        #[cfg(feature = "agent")]
        let capture_map_sprites = asset_loader.game == crate::GameType::PAL5
            && scene_name == "sn_shushan"
            && std::env::var_os("YAOBOW_PAL5_SHUSHAN_MAP_SPRITE_CAPTURE").is_some_and(|v| v == "1");
        #[cfg(feature = "agent")]
        let mut shushan_rigid_roots = Vec::new();
        #[cfg(feature = "agent")]
        let capture_rigids = asset_loader.game == crate::GameType::PAL5
            && scene_name == "sn_shushan"
            && std::env::var_os("YAOBOW_PAL5_RIGID_SOURCE_CAPTURE").is_some_and(|v| v == "1");

        for (_record_index, node) in nod.nodes.iter().enumerate() {
            #[cfg(feature = "agent")]
            let rigid_root = (capture_rigids
                && matches!(
                    (node.id, node.asset_id),
                    (65 | 69 | 67 | 68, 11809) | (70, 11834) | (1, 3324) | (43, 10132)
                ))
            .then(|| {
                let index = shushan_rigid_roots.len();
                shushan_rigid_roots.push(ShushanRigidRoot {
                    record_index: _record_index,
                    node_id: node.id,
                    role_id: node.asset_id,
                    entity: None,
                });
                index
            });
            // Resolve the node's asset entry from the role index. Many
            // `.nod` nodes reference ids that are absent from the
            // `role_*.bin` index (gameplay markers, server-only props);
            // those are skipped, not fatal.
            let Some(asset) = asset_loader.index.get(&node.asset_id) else {
                log::debug!(
                    "Pal5Scene: node '{:?}' asset_id {} not in role index; skipping",
                    node.name,
                    node.asset_id,
                );
                continue;
            };

            #[cfg(feature = "agent")]
            let mut source_index = map_sprite_sources.len();
            #[cfg(feature = "agent")]
            if capture_map_sprites {
                for (attachment_index, attachment) in asset.attachments.iter().enumerate() {
                    if attachment.kind == 2 {
                        map_sprite_sources.push((
                            agent_server::protocol::ShushanMapSpriteSource {
                                record_index: _record_index,
                                attachment_index,
                                node_id: node.id,
                                role_id: node.asset_id,
                                particle_id: attachment.resource_id,
                                appends: particle_templates
                                    .map_sprite_appends_to_alpha_queue(attachment.resource_id),
                                emitter: None,
                            },
                            None,
                        ));
                    }
                }
            }

            let file_path = asset.file_path.to_string();

            // Only `.dff` clumps are renderable scene objects. PAL5 also
            // stores degenerate `file_path` values (e.g. `"1"`) for
            // non-model assets — guard against those so a stray entry
            // never reaches the loader.
            if !file_path.to_ascii_lowercase().ends_with(".dff") {
                skipped += 1;
                continue;
            }

            // Isolate per-node failures: a single unreadable/corrupt
            // model must not abort the whole scene (foliage is
            // interleaved with buildings, so an early `?` would hide
            // everything after the first bad node).
            let (model, clumps) = match asset_loader.load_static_prop(asset, node.scale[1]) {
                Ok(model) => model,
                Err(err) => {
                    failed += 1;
                    log::warn!(
                        "Pal5Scene: failed to load model '{}' (asset_id {}): {}",
                        file_path,
                        node.asset_id,
                        err,
                    );
                    continue;
                }
            };

            super::presentation::register_placed_prop_reflection(&model, node.reflection_veto);
            let prop_partition = match prop_tree.as_mut().map(|tree| tree.register(node, &clumps)) {
                Some(Ok(partition)) => partition,
                Some(Err(error)) => {
                    log::warn!(
                        "Pal5Scene '{scene_name}': placed-prop tree disabled at node {}: {error:#}",
                        node.id,
                    );
                    prop_tree = None;
                    None
                }
                None => None,
            };
            model
                .transform()
                .borrow_mut()
                .scale_local(&Vec3::new(node.scale[0], node.scale[1], node.scale[2]))
                .rotate_axis_angle_local(&Vec3::BACK, -node.rotation[0].to_radians())
                .rotate_axis_angle_local(&Vec3::UP, node.rotation[1].to_radians())
                .rotate_axis_angle_local(&Vec3::EAST, -node.rotation[2].to_radians())
                .set_position(&Vec3::new(
                    node.position[0],
                    node.position[1],
                    node.position[2],
                ));
            if node.asset_id == 3650
                && node.reflection_veto != 0
                && file_path
                    .rsplit(['/', '\\'])
                    .next()
                    .is_some_and(|name| name.eq_ignore_ascii_case("zs_sjmj_hehua04.dff"))
                && matches!(
                    (asset_loader.game, scene_name),
                    (crate::GameType::PAL5, "shenjiangmijing4")
                        | (
                            crate::GameType::PAL5Q,
                            "shenjiangmijing3" | "shenjiangmijingxin"
                        )
                )
            {
                let inputs = match clumps.as_slice() {
                    [clump] => super::placed_prop::PlacedPropInputs::from_cold_clump(clump, node),
                    _ => Err(anyhow::anyhow!("expected one placed clump")),
                };
                match inputs {
                    Ok(inputs) => super::presentation::register_placed_prop_inputs(
                        &model,
                        inputs,
                        prop_partition.map(|index| (prop_content.clone(), index)),
                    ),
                    Err(error) => log::debug!(
                        "Pal5Scene '{scene_name}': no native inputs for placed node {}: {error:#}",
                        node.id,
                    ),
                }
            }
            if let Err(error) = setup_socketed_map_prop(asset_loader, asset, &model) {
                log::warn!(
                    "Pal5Scene '{scene_name}': could not initialize prop '{:?}' (role {}): {error:#}",
                    node.name,
                    node.asset_id
                );
            }
            if asset_loader.game == crate::GameType::PAL5
                && scene_name == "sn_shushan"
                && node.id == 43
                && node.asset_id == 10132
            {
                super::presentation::mark_shushan_mixed_marker(&model);
            }
            if !asset.attachments.is_empty() {
                static_attachment_exclusions += 1;
            } else if asset_loader.animation_path(asset.id as i32, 0).is_some() {
                static_clip_exclusions += 1;
            } else {
                let tagged = tag_static_map_prop(&model);
                static_tagged_roots += usize::from(tagged != 0);
                static_tagged_nodes += tagged;
            }
            scene.add_entity(model.clone());
            #[cfg(feature = "agent")]
            if let Some(index) = rigid_root {
                shushan_rigid_roots[index].entity = Some(model.clone());
            }
            if particle_templates.load_embedded(&model, &clumps) || !asset.attachments.is_empty() {
                model.update_world_transform(&radiance::math::Transform::new());
            }
            particle_templates.attach_embedded(&scene, &model, node.id, &mut sprite_emitters);
            for (i, attachment) in asset.attachments.iter().enumerate() {
                let depth_override = (shushan_sprite_depth_probe
                    && matches!(node.id, 76 | 77)
                    && node.asset_id == 11063
                    && attachment.resource_id == 1400)
                    .then_some(radiance::rendering::DepthMode::TestOnlyLessEqual);
                let append_ptank = shushan_append_ptank_probe
                    && attachment.kind == 2
                    && matches!(
                        (node.id, attachment.resource_id),
                        (98 | 99, 2832)
                            | (48 | 49 | 50, 2594 | 2595)
                            | (75, 2159)
                            | (83 | 82 | 84, 2901)
                    );
                let draw_style = if append_ptank {
                    super::particles::SpriteDrawStyle::RetailPtank
                } else {
                    super::particles::SpriteDrawStyle::Stock(depth_override)
                };
                let retail_tick = shushan_sprite_timing_probe
                    && node.id == 64
                    && node.asset_id == 11777
                    && i == 0
                    && attachment.kind == 2
                    && attachment.resource_id == 2182;
                let emitter = particle_templates.attach(
                    &scene,
                    &model,
                    attachment,
                    node.id.wrapping_add(i as u32),
                    draw_style,
                    retail_tick,
                );
                if retail_tick && emitter.is_none() {
                    log::warn!("PAL5 Shushan timing probe could not load node 64 particle 2182");
                }
                if append_ptank && emitter.is_none() {
                    log::warn!(
                        "PAL5 Shushan PTank probe could not load node {} particle {}",
                        node.id,
                        attachment.resource_id
                    );
                }
                #[cfg(feature = "agent")]
                if capture_map_sprites && attachment.kind == 2 {
                    map_sprite_sources[source_index].1 =
                        emitter.as_ref().map(|_| sprite_emitters.len());
                    source_index += 1;
                }
                if let Some(emitter) = emitter {
                    sprite_emitters.push(emitter);
                }
            }
            loaded += 1;
        }
        if let Some(tree) = prop_tree {
            prop_content
                .set(tree.finish())
                .expect("placed content tree is finalized once");
        }

        super::presentation::Pal5ScenePreparer::install(
            &scene,
            static_tagged_roots != 0,
            asset_loader.game,
            Some(scene_name),
        );
        log::info!(
            "Pal5Scene '{}': {} models loaded, {} skipped (non-model/unindexed), {} failed of {} nodes, {} sprite emitters",
            scene_name,
            loaded,
            skipped,
            failed,
            nod.nodes.len(),
            sprite_emitters.len(),
        );
        if radiance::perf::enabled() {
            let armature_exclusions = loaded
                - static_attachment_exclusions
                - static_clip_exclusions
                - static_tagged_roots;
            log::info!(
                "Pal5Scene '{scene_name}': tagged {static_tagged_nodes} static nodes in \
                 {static_tagged_roots} props; excluded {static_attachment_exclusions} attachment, \
                 {static_clip_exclusions} clip-0, and {armature_exclusions} armature roots"
            );
        }

        let mut grass_fades = Vec::new();
        if !asset_loader
            .retail_grass_settings()
            .is_some_and(|(grass_dist, _)| grass_dist <= 1)
            && blocks
                .iter()
                .any(|block| block.mp.patches.iter().any(|patch| !patch.grass.is_empty()))
        {
            match super::grass::GrassRenderer::load(asset_loader) {
                Ok(mut grass) => {
                    let map_distance = map_lighting
                        .as_ref()
                        .map_or(fileformats::pal5::mapinfo::DEFAULT_VIS_LEN_SCALE, |map| {
                            map.vis_len_scale
                        });
                    for block in &blocks {
                        grass_fades.extend(grass.build_block(
                            asset_loader,
                            scene_name,
                            block,
                            &scene,
                            map_distance,
                        ));
                    }
                }
                Err(err) => log::warn!("Pal5Scene '{scene_name}': grass config: {err:#}"),
            }
        }

        let terrain_patches = blocks
            .into_iter()
            .flat_map(|block| block.mp.patches)
            .collect();
        let mut this = Self {
            scene,
            skybox: skybox_entity,
            sky_rotation,
            terrain_patches,
            ground_collision,
            server_map,
            camera_paths,
            grass_fades,
            sun: sun_model,
            lens_flare,
            weather: None,
            sprite_emitters,
            mounted_sprites: Vec::new(),
            #[cfg(feature = "agent")]
            map_sprite_sources,
            #[cfg(feature = "agent")]
            shushan_rigid_roots,
            fog: fog_controller,
            prequel_light_scales,
            prelight_enabled_mix,
            scene_lit: map_scene_lit(map_lighting.as_ref()),
        };
        if let Ok(kind_str) = std::env::var("PAL5_WEATHER") {
            if let Some(kind) = WeatherKind::from_env_str(&kind_str) {
                this.set_weather(asset_loader, kind, 215.0, 30.0, Vec3::new(0.0, 0.0, 0.0));
            }
        }
        upload_batch.finish()?;
        Ok(this)
    }

    /// Load an environment-only map (lighting, fog, bloom, and skybox from
    /// `MapInfo.ini` / `envinfo.env`) without requiring `.nod` or terrain files.
    pub fn load_environment(
        asset_loader: &AssetLoader,
        scene_name: &str,
        fallback_skybox: Option<u32>,
    ) -> anyhow::Result<Self> {
        let upload_batch =
            radiance::rendering::UploadBatchGuard::try_new(&asset_loader.component_factory())?;
        let scene = CoreScene::create();
        super::presentation::Pal5ScenePreparer::install(&scene, false, asset_loader.game, None);
        let map_lighting = asset_loader.load_map_lighting(scene_name);
        let far = map_lighting
            .as_ref()
            .map(|map| map.vis_len_scale)
            .filter(|&distance| distance as f32 > DEFAULT_NEAR_CLIP)
            .unwrap_or(DEFAULT_VIS_LEN_SCALE);
        {
            let mut camera = scene.camera_mut();
            camera.set_perspective_vertical_half_tan(DEFAULT_VERTICAL_HALF_TAN);
            camera.set_clip_planes(DEFAULT_NEAR_CLIP, far as f32);
        }

        let env = asset_loader.load_map_env(scene_name);
        let fog_far = far as f32;
        let sun_dir = |az_deg: f32, el_deg: f32| {
            let (az, el) = (az_deg.to_radians(), el_deg.to_radians());
            Vec3::new(-az.sin() * el.cos(), el.sin(), -az.cos() * el.cos())
        };
        let fog_controller = if let Some(env) = &env {
            let dir = map_lighting
                .as_ref()
                .and_then(|map| map.direction)
                .or_else(|| env.sun_direction())
                .map(|[x, y, z]| Vec3::new(x, y, z))
                .unwrap_or_else(|| sun_dir(env.sun_azimuth_deg, env.sun_elevation_deg));
            let sun = radiance::scene::DirectionalLight::new(dir, env.sun_color);
            let mut lighting = radiance::scene::SceneLighting::with_sun(env.ambient, vec![], sun)
                .with_sun_shadows(false);
            super::presentation::set_unshadowed_lighting(
                &mut lighting,
                Some(super::presentation::Pal5UnshadowedLighting {
                    gloss_specular: map_lighting.as_ref().map_or(0.0, |map| map.gloss_specular),
                    skin_ambient_scale: 0.8,
                }),
            );
            let fog_start = env.fog_param_a * fog_far;
            let fog_end = env.fog_param_b * fog_far;
            if fog_end > fog_start {
                lighting.fog = Some(radiance::scene::Fog::new(
                    [env.fog_color[0], env.fog_color[1], env.fog_color[2]],
                    fog_start,
                    fog_end,
                ));
            }
            if asset_loader.glow_enabled() {
                if let Some(bloom) = env.bloom {
                    lighting.bloom = Some(radiance::scene::Bloom::new(
                        bloom.threshold,
                        bloom.blend_color,
                        bloom.blur_iterations,
                    ));
                }
            }
            scene.set_lighting(lighting);
            FogController::new(
                env.fog_param_a,
                env.fog_param_b,
                [
                    (env.fog_color[0].clamp(0.0, 1.0) * 255.0).round() as u8,
                    (env.fog_color[1].clamp(0.0, 1.0) * 255.0).round() as u8,
                    (env.fog_color[2].clamp(0.0, 1.0) * 255.0).round() as u8,
                ],
                fog_far,
                far,
                true,
                false,
            )
        } else {
            let sun = radiance::scene::DirectionalLight::new(
                sun_dir(192.0, 37.0),
                [0.729412, 0.694118, 0.717647],
            );
            let mut lighting = radiance::scene::SceneLighting::with_sun([0.470588; 3], vec![], sun)
                .with_sun_shadows(false);
            super::presentation::set_unshadowed_lighting(
                &mut lighting,
                Some(super::presentation::Pal5UnshadowedLighting {
                    gloss_specular: map_lighting.as_ref().map_or(0.0, |map| map.gloss_specular),
                    skin_ambient_scale: 0.8,
                }),
            );
            if asset_loader.glow_enabled() {
                lighting.bloom = Some(radiance::scene::Bloom::new([0.12549; 3], [0.05098; 3], 1));
            }
            scene.set_lighting(lighting);
            FogController::new(0.0, 1.0, [0, 0, 15], fog_far, far, false, false)
        };

        let skybox_id = env
            .as_ref()
            .and_then(|env| env.skybox_asset_id())
            .or(fallback_skybox);
        let skybox_height = env.as_ref().and_then(|env| env.skybox_height);
        let skybox = skybox_id.and_then(|id| {
            let entity = asset_loader.load_skybox(id, skybox_height)?;
            scene.add_entity(entity.clone());
            Some(entity)
        });
        let sky_rotation = map_lighting
            .as_ref()
            .and_then(|map| map.sky_rotation)
            .unwrap_or(2);
        let map_pre_lit = map_lighting.as_ref().map_or(1.0, |map| map.pre_lit);

        upload_batch.finish()?;
        Ok(Self {
            scene,
            skybox,
            sky_rotation,
            terrain_patches: Vec::new(),
            ground_collision: None,
            server_map: None,
            camera_paths: PathFile::default(),
            grass_fades: Vec::new(),
            sun: None,
            lens_flare: None,
            weather: None,
            sprite_emitters: Vec::new(),
            mounted_sprites: Vec::new(),
            #[cfg(feature = "agent")]
            map_sprite_sources: Vec::new(),
            #[cfg(feature = "agent")]
            shushan_rigid_roots: Vec::new(),
            fog: fog_controller,
            prequel_light_scales: None,
            prelight_enabled_mix: asset_loader.skin_ambient_mix(map_pre_lit),
            scene_lit: map_scene_lit(map_lighting.as_ref()),
        })
    }

    pub fn advance_sky(&self, delta_sec: f32) {
        if let Some(skybox) = &self.skybox {
            skybox
                .transform()
                .borrow_mut()
                .rotate_axis_angle(&Vec3::UP, sky_yaw_delta(self.sky_rotation, delta_sec));
        }
    }

    pub fn advance_water_time(&self, delta_sec: f32) {
        let scene = self.scene.inner::<CoreScene>();
        scene.set_water_time(scene.water_time().map_or(0.0, |time| time + delta_sec));
    }

    pub fn set_weather(
        &mut self,
        asset_loader: &AssetLoader,
        kind: WeatherKind,
        wind_azimuth_deg: f32,
        wind_pitch_deg: f32,
        focus: Vec3,
    ) {
        if let Some(old) = self.weather.take() {
            old.entity().set_visible(false);
        }
        if let Some(sys) =
            Pal5WeatherSystem::spawn(asset_loader, kind, wind_azimuth_deg, wind_pitch_deg, focus)
        {
            self.scene.add_entity(sys.entity());
            log::info!(
                "Pal5Scene: weather set to {:?} (wind az={} deg, pitch={} deg)",
                sys.kind(),
                wind_azimuth_deg,
                wind_pitch_deg,
            );
            self.weather = Some(sys);
        } else {
            log::info!("Pal5Scene: weather cleared");
        }
    }

    pub fn update_grass(&mut self, dt: f32, focus: Vec3) {
        for patch in &mut self.grass_fades {
            patch.update(dt, focus);
        }
    }

    pub fn update_atmosphere(&mut self, dt: f32, focus: Vec3, cam_eye: Vec3, cam_target: Vec3) {
        self.advance_sky(dt);
        if self.fog.update(dt) {
            let mut lighting = self.scene.lighting().clone();
            self.fog.apply_to_lighting(&mut lighting);
            self.scene.set_lighting(lighting);
        }
        if let Some(weather) = &mut self.weather {
            weather.update(dt, focus, cam_eye, cam_target);
        }
    }

    pub fn start_recovery_particles(
        &mut self,
        loader: &AssetLoader,
        owner: &ComRc<IEntity>,
        specs: &[ParticleEffectChild],
        visible: &Rc<Cell<bool>>,
    ) -> anyhow::Result<()> {
        self.mounted_sprites.push(MountedSprites::spawn(
            loader,
            &self.scene,
            owner,
            specs,
            Rc::downgrade(visible),
        )?);
        Ok(())
    }

    #[cfg(feature = "agent")]
    pub fn capture_recovery_particles(
        &self,
    ) -> Vec<agent_server::protocol::ShushanRecoveryParticle> {
        let draws = self.scene.inner::<CoreScene>().capture_main_draws();
        let frustum = self.scene.camera().frustum();
        self.mounted_sprites
            .iter()
            .flat_map(|group| group.capture(&draws, frustum))
            .collect()
    }

    #[cfg(feature = "agent")]
    pub fn capture_map_sprites(&self) -> Vec<agent_server::protocol::ShushanMapSpriteSource> {
        if self.map_sprite_sources.is_empty() {
            return Vec::new();
        }
        let draws = self.scene.inner::<CoreScene>().capture_main_draws();
        let camera = self.scene.camera();
        let frustum = camera.frustum();
        let eye = camera.transform().position();
        let eye = [eye.x, eye.y, eye.z];
        self.map_sprite_sources
            .iter()
            .map(|(source, emitter)| {
                let mut source = source.clone();
                source.emitter = emitter.map(|index| {
                    self.sprite_emitters[index].capture_map_sprite(
                        &draws,
                        &frustum,
                        eye,
                        source.appends,
                    )
                });
                source
            })
            .collect()
    }

    #[cfg(feature = "agent")]
    pub fn shushan_rigid_roots(&self) -> &[ShushanRigidRoot] {
        &self.shushan_rigid_roots
    }

    pub fn update_camera_effects(
        &mut self,
        dt: f32,
        engine: &mut dyn radiance::rendering::RenderingEngine,
    ) {
        let camera = self.scene.camera();
        if let Some(sun) = &self.sun {
            let eye = camera.transform().position();
            let offset = sun.update(eye);
            let scatter = self.scene.lighting().light_scatter;
            if let Some((_, exposure)) = scatter {
                let mut lighting = self.scene.lighting().clone();
                lighting.light_scatter = Some((Vec3::add(&eye, &offset), exposure));
                self.scene.set_lighting(lighting);
            }
            if let Some(flare) = &mut self.lens_flare {
                flare.update(&camera, offset, engine);
            }
        }
        let matrix = camera.transform().matrix();
        let axis = |column| Vec3::new(matrix[0][column], matrix[1][column], matrix[2][column]);
        let (right, up) = (axis(0), axis(1));
        for emitter in &mut self.sprite_emitters {
            emitter.update(dt, right, up);
        }
        self.mounted_sprites
            .retain_mut(|group| group.update(&self.scene, dt, right, up));
    }

    pub fn update_camera_view(
        &mut self,
        dt: f32,
        engine: &mut dyn radiance::rendering::RenderingEngine,
    ) {
        let eye = self.scene.camera().transform().position();
        self.update_grass(dt, eye);
        self.update_camera_effects(dt, engine);
    }

    pub fn ground_collision(&self) -> Option<&GroundCollision> {
        self.ground_collision.as_ref()
    }

    pub fn server_map(&self) -> Option<&ServerMapFile> {
        self.server_map.as_ref()
    }

    pub fn camera_track(&self, name: &[u8]) -> Option<&CameraTrack> {
        self.camera_paths.get(name)
    }

    pub fn scripted_placement_height(&self, x: f32, z: f32) -> f32 {
        match &self.ground_collision {
            Some(ground) => ground.scripted_placement_height(x, z),
            None => self.height_at(x, z).unwrap_or(0.0),
        }
    }

    pub fn height_at(&self, x: f32, z: f32) -> Option<f32> {
        let patch = self.terrain_patches.iter().find(|patch| {
            x >= patch.min_x
                && x <= patch.min_x + fileformats::pal5::mp::PATCH_WORLD_SIZE
                && z >= patch.min_z
                && z <= patch.min_z + fileformats::pal5::mp::PATCH_WORLD_SIZE
        })?;
        let fx = ((x - patch.min_x) / fileformats::pal5::mp::CELL_WORLD_SIZE).clamp(0.0, 16.0);
        let fz = ((z - patch.min_z) / fileformats::pal5::mp::CELL_WORLD_SIZE).clamp(0.0, 16.0);
        let ix = fx.floor() as usize;
        let iz = fz.floor() as usize;
        let x1 = (ix + 1).min(16);
        let z1 = (iz + 1).min(16);
        let tx = fx - ix as f32;
        let tz = fz - iz as f32;
        let h = |col: usize, row: usize| patch.heights[row * 17 + col];
        let top = h(ix, iz) * (1.0 - tx) + h(x1, iz) * tx;
        let bottom = h(ix, z1) * (1.0 - tx) + h(x1, z1) * tx;
        Some(top * (1.0 - tz) + bottom * tz)
    }
}

fn prequel_static_gloss_lift(ambient: [f32; 3], ambient_scale: f32) -> [f32; 3] {
    ambient.map(|channel| channel * (1.0 - ambient_scale))
}

fn apply_ambient_color(
    lighting: &mut radiance::scene::SceneLighting,
    rgb: [i32; 3],
    prequel_light_scales: Option<(f32, f32)>,
) {
    let raw = rgb.map(|channel| channel as f32 / 255.0);
    if let Some((ambient_scale, _)) = prequel_light_scales {
        lighting.ambient = raw.map(|channel| channel * ambient_scale);
        super::presentation::update_prelit_ambient(lighting, raw);
        super::presentation::set_static_gloss_lift(
            lighting,
            Some(prequel_static_gloss_lift(raw, ambient_scale)),
        );
    } else {
        lighting.ambient = raw;
    }
}

fn apply_directional_color(
    lighting: &mut radiance::scene::SceneLighting,
    rgb: [i32; 3],
    prequel_light_scales: Option<(f32, f32)>,
) {
    let raw = rgb.map(|channel| channel as f32 / 255.0);
    let scaled =
        prequel_light_scales.map_or(raw, |(_, sun_scale)| raw.map(|channel| channel * sun_scale));
    if let Some(sun) = lighting.sun.as_mut() {
        sun.color = scaled;
    }
    if prequel_light_scales.is_some() {
        super::presentation::update_prelit_sun(lighting, raw);
    }
}

fn map_scene_lit(map: Option<&fileformats::pal5::mapinfo::MapSun>) -> f32 {
    map.map_or(fileformats::pal5::mapinfo::DEFAULT_SCENE_LIT, |map| {
        map.scene_lit
    })
}

fn apply_enable_prelight(
    lighting: &mut radiance::scene::SceneLighting,
    enabled: bool,
    enabled_mix: f32,
) {
    super::presentation::set_skin_ambient_mix(
        lighting,
        Some(if enabled { enabled_mix } else { 0.0 }),
    );
}

fn prequel_shadowed_world_fog(
    fog_color: [f32; 4],
    fog_param_a: f32,
    fog_param_b: f32,
    far: u32,
    use_fog: bool,
) -> Option<radiance::scene::Fog> {
    if use_fog || fog_param_b <= 0.01 {
        return None;
    }
    let start = fog_param_a * far as f32;
    let end = fog_param_b * far as f32;
    if end <= start {
        return None;
    }
    let [r, g, b, _] = fog_color;
    Some(radiance::scene::Fog::new(
        [r, g, b].map(|channel| channel * (255.0 * 0.00392)),
        start,
        end,
    ))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AttachmentMountTarget {
    CarrierRoot,
    Socket(char),
}

fn classify_attachment_mount(mount: u32) -> anyhow::Result<AttachmentMountTarget> {
    if (mount as i32) < 0 {
        Ok(AttachmentMountTarget::CarrierRoot)
    } else {
        Ok(AttachmentMountTarget::Socket(char::from(u8::try_from(
            mount,
        )?)))
    }
}

const MAX_PROP_ATTACHMENT_DEPTH: usize = 8;

fn setup_socketed_map_prop(
    asset_loader: &AssetLoader,
    definition: &AssetItem,
    carrier: &ComRc<IEntity>,
) -> anyhow::Result<()> {
    let mut play = |entity: &ComRc<IEntity>, model: u32, clip: i32| -> anyhow::Result<()> {
        let clip_path = asset_loader
            .animation_path(model as i32, clip)
            .with_context(|| format!("role {model} has no clip {clip}"))?;
        let frames = load_anm(asset_loader.vfs(), format!("/Model/{clip_path}"))?;
        anyhow::ensure!(!frames.is_empty(), "empty clip {clip} for role {model}");
        let armature = entity
            .get_component(IArmatureComponent::uuid())
            .and_then(|component| component.query_interface::<IArmatureComponent>())
            .with_context(|| format!("missing armature for role {model}"))?;
        armature.set_animation(frames, vec![]);
        armature.set_looping(true);
        armature.play();
        Ok(())
    };
    let mut has_clip =
        |model: u32, clip: i32| asset_loader.animation_path(model as i32, clip).is_some();
    let mut load_child = |model: u32| -> anyhow::Result<(&AssetItem, ComRc<IEntity>)> {
        let (child_role, _) = asset_loader.role_model_asset(model)?;
        let child = asset_loader.load_attachment_model(model)?;
        Ok((child_role, child))
    };
    setup_map_prop_with(
        definition,
        carrier,
        true,
        0,
        &mut has_clip,
        &mut play,
        &mut load_child,
    )
}

fn setup_map_prop_with<'a, FHas, FPlay, FLoad>(
    definition: &AssetItem,
    carrier: &ComRc<IEntity>,
    play_root_clip0: bool,
    depth: usize,
    has_clip: &mut FHas,
    play: &mut FPlay,
    load_child: &mut FLoad,
) -> anyhow::Result<()>
where
    FHas: FnMut(u32, i32) -> bool,
    FPlay: FnMut(&ComRc<IEntity>, u32, i32) -> anyhow::Result<()>,
    FLoad: FnMut(u32) -> anyhow::Result<(&'a AssetItem, ComRc<IEntity>)>,
{
    let role = definition.id;
    let mut mounted = Vec::new();
    if depth < MAX_PROP_ATTACHMENT_DEPTH {
        for attachment in definition
            .attachments
            .iter()
            .filter(|attachment| attachment.kind == 1)
        {
            let (locator, strip_locator_geometry) =
                match classify_attachment_mount(attachment.mount)? {
                    AttachmentMountTarget::CarrierRoot => (carrier.clone(), false),
                    AttachmentMountTarget::Socket(slot) => {
                        let tag = format!("[@{slot}]");
                        let locator = find_tagged_entity(carrier, &tag)
                            .with_context(|| format!("missing locator {tag} on role {role}"))?;
                        (locator, true)
                    }
                };
            let (child_role, child) = load_child(attachment.resource_id)?;
            child.transform().borrow_mut().set_position(&Vec3::new(
                attachment.offset[0],
                attachment.offset[1],
                attachment.offset[2],
            ));
            if attachment.animation_id >= 0 && child_role.autoplays_attached_model() {
                play(&child, attachment.resource_id, attachment.animation_id)?;
            }
            if child_role.attachments.iter().any(|att| att.kind == 1) {
                setup_map_prop_with(
                    child_role,
                    &child,
                    false,
                    depth + 1,
                    has_clip,
                    play,
                    load_child,
                )?;
            }
            mounted.push((locator, strip_locator_geometry, child));
        }
    }
    if play_root_clip0 && has_clip(role, 0) {
        play(carrier, role, 0)?;
    }
    for (locator, strip_locator_geometry, _) in &mounted {
        if *strip_locator_geometry {
            remove_rendering_geometry(locator);
        }
    }
    for (locator, _, child) in mounted {
        locator.attach(child);
    }
    Ok(())
}

fn find_tagged_entity(entity: &ComRc<IEntity>, prefix: &str) -> Option<ComRc<IEntity>> {
    if entity.tags().iter().any(|tag| tag.starts_with(prefix)) {
        return Some(entity.clone());
    }
    entity
        .children()
        .into_iter()
        .find_map(|child| find_tagged_entity(&child, prefix))
}

fn tag_static_map_prop(entity: &ComRc<IEntity>) -> usize {
    if entity.get_component(IArmatureComponent::uuid()).is_some() {
        return 0;
    }
    entity.add_tag(super::presentation::STATIC_MAP_PROP_TAG);
    1 + entity
        .children()
        .iter()
        .map(tag_static_map_prop)
        .sum::<usize>()
}

fn remove_rendering_geometry(entity: &ComRc<IEntity>) {
    entity.remove_component(IStaticMeshComponent::uuid());
    for child in entity.children() {
        remove_rendering_geometry(&child);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sky_yaw_delta_converts_tenths_of_a_degree_per_second() {
        assert!((sky_yaw_delta(2, 1.0) - 0.2_f32.to_radians()).abs() < 1e-7);
        assert!((sky_yaw_delta(-10, 0.5) + 0.5_f32.to_radians()).abs() < 1e-7);
    }

    #[test]
    fn prequel_static_gloss_lift_recovers_unscaled_ambient_for_any_map() {
        let lift = prequel_static_gloss_lift([0.5, 0.4, 0.3], 0.8);
        assert!((lift[0] - 0.1).abs() < 1e-6);
        assert!((lift[1] - 0.08).abs() < 1e-6);
        assert!((lift[2] - 0.06).abs() < 1e-6);
    }

    #[test]
    fn prequel_shadowed_world_fog_follows_env_end_threshold_when_general_fog_is_off() {
        let color = [0.2, 0.4, 0.6, 1.0];
        let fog = prequel_shadowed_world_fog(color, 0.22, 1.0, 5000, false).expect("enabled");
        let radiance::scene::FogFalloff::Linear { start, end } = fog.falloff else {
            panic!("expected linear fog");
        };
        assert!((start - 1100.0).abs() < 1e-4);
        assert!((end - 5000.0).abs() < 1e-4);
        assert!((fog.color[0] - 0.2 * 255.0 * 0.00392).abs() < 1e-6);
        assert!(prequel_shadowed_world_fog(color, 0.22, 1.0, 5000, true).is_none());
        assert!(prequel_shadowed_world_fog(color, 0.0, 0.01, 5000, false).is_none());
        assert!(prequel_shadowed_world_fog(color, 0.8, 0.5, 5000, false).is_none());
    }

    #[test]
    fn fog_controller_zero_duration_snaps_immediately_for_general_and_prequel_fog() {
        let mut fog = FogController::new(0.08, 0.82, [100, 110, 120], 3600.0, 5000, true, false);
        fog.change(0, 76, [4, 6, 21], 0);
        assert!(fog.transition.is_none());
        assert_eq!(fog.color, [4, 6, 21]);
        let mut lighting = radiance::scene::SceneLighting::new([1.0; 3], vec![]);
        fog.apply_to_lighting(&mut lighting);
        let applied = lighting.fog.expect("general fog enabled");
        let radiance::scene::FogFalloff::Linear { start, end } = applied.falloff else {
            panic!("expected linear fog");
        };
        assert!(start.abs() < 1e-4);
        assert!((end - 0.76 * 3600.0).abs() < 1e-3);
        assert!((applied.color[2] - 21.0 / 255.0).abs() < 1e-6);

        let mut prequel = FogController::new(0.22, 1.0, [50, 100, 150], 3600.0, 5000, false, true);
        prequel.change(5, 35, [20, 50, 106], 0);
        let mut lighting = radiance::scene::SceneLighting::new([1.0; 3], vec![]);
        prequel.apply_to_lighting(&mut lighting);
        assert!(lighting.fog.is_none());
        let shadowed = lighting
            .secondary_fog
            .expect("prequel shadowed fog updated");
        let radiance::scene::FogFalloff::Linear { start, end } = shadowed.falloff else {
            panic!("expected linear fog");
        };
        assert!((start - 0.05 * 5000.0).abs() < 1e-3);
        assert!((end - 0.35 * 5000.0).abs() < 1e-3);
    }

    #[test]
    fn fog_controller_interpolates_over_duration_and_snaps_on_completion() {
        let mut fog = FogController::new(0.05, 0.35, [0, 0, 25], 3600.0, 5000, true, false);
        fog.change(15, 75, [20, 60, 125], 5000);
        assert!(fog.transition.is_some());

        // Halfway through 5.0s (accounting for the initial 0.001s tick inside change()).
        assert!(fog.update(2.499));
        assert!(fog.transition.is_some());
        assert!((fog.start_frac - 0.10).abs() < 1e-4);
        assert!((fog.end_frac - 0.55).abs() < 1e-4);
        assert_eq!(fog.color, [10, 30, 75]);

        // Mid-transition override snapshots current interpolated state as the new origin.
        fog.change(10, 55, [10, 130, 75], 2000);
        assert!(fog.update(0.999));
        assert_eq!(fog.color, [10, 80, 75]);

        // Advancing past duration completes and snaps exactly to target.
        assert!(fog.update(1.0));
        assert!(fog.update(0.016));
        assert!(fog.transition.is_none());
        assert!((fog.start_frac - 0.10).abs() < 1e-6);
        assert!((fog.end_frac - 0.55).abs() < 1e-6);
        assert_eq!(fog.color, [10, 130, 75]);
        assert!(!fog.update(0.016));
    }

    #[test]
    fn ambient_and_directional_color_setters_update_pal5_lighting_without_scaling() {
        let sun = radiance::scene::DirectionalLight::new(Vec3::new(0.0, 1.0, 0.0), [1.0, 1.0, 1.0]);
        let mut lighting = radiance::scene::SceneLighting::with_sun([0.2, 0.3, 0.4], vec![], sun);

        apply_ambient_color(&mut lighting, [4, 0, 75], None);
        apply_directional_color(&mut lighting, [69, 50, 255], None);

        assert!((lighting.ambient[0] - 4.0 / 255.0).abs() < 1e-6);
        assert!((lighting.ambient[1] - 0.0).abs() < 1e-6);
        assert!((lighting.ambient[2] - 75.0 / 255.0).abs() < 1e-6);
        let updated_sun = lighting.sun.expect("sun light present");
        assert!((updated_sun.color[0] - 69.0 / 255.0).abs() < 1e-6);
        assert!((updated_sun.color[1] - 50.0 / 255.0).abs() < 1e-6);
        assert!((updated_sun.color[2] - 1.0).abs() < 1e-6);
        assert!(crate::openpal5::presentation::prelit_colors(&lighting).is_none());
        assert!(crate::openpal5::presentation::static_gloss_lift(&lighting).is_none());
    }

    #[test]
    fn ambient_and_directional_color_setters_preserve_prequel_scales_and_prelit_colors() {
        let sun = radiance::scene::DirectionalLight::new(Vec3::new(0.0, 1.0, 0.0), [0.5, 0.5, 0.5]);
        let mut lighting = radiance::scene::SceneLighting::with_sun([0.4, 0.4, 0.4], vec![], sun);
        crate::openpal5::presentation::set_prelit_colors(
            &mut lighting,
            Some(([0.5, 0.5, 0.5], [1.0, 1.0, 1.0])),
        );
        crate::openpal5::presentation::set_static_gloss_lift(
            &mut lighting,
            Some(prequel_static_gloss_lift([0.5, 0.5, 0.5], 0.8)),
        );

        apply_ambient_color(&mut lighting, [80, 155, 255], Some((0.8, 0.6)));
        apply_directional_color(&mut lighting, [216, 80, 0], Some((0.8, 0.6)));

        assert!((lighting.ambient[0] - (80.0 / 255.0) * 0.8).abs() < 1e-6);
        assert!((lighting.ambient[1] - (155.0 / 255.0) * 0.8).abs() < 1e-6);
        assert!((lighting.ambient[2] - 0.8).abs() < 1e-6);

        let updated_sun = lighting.sun.expect("sun light present");
        assert!((updated_sun.color[0] - (216.0 / 255.0) * 0.6).abs() < 1e-6);
        assert!((updated_sun.color[1] - (80.0 / 255.0) * 0.6).abs() < 1e-6);
        assert!((updated_sun.color[2] - 0.0).abs() < 1e-6);

        let (prelit_amb, prelit_sun) =
            crate::openpal5::presentation::prelit_colors(&lighting).expect("prelit colors present");
        assert!((prelit_amb[0] - 80.0 / 255.0).abs() < 1e-6);
        assert!((prelit_sun[0] - 216.0 / 255.0).abs() < 1e-6);
        let gloss_lift = crate::openpal5::presentation::static_gloss_lift(&lighting)
            .expect("gloss lift present");
        assert!((gloss_lift[0] - (80.0 / 255.0) * 0.2).abs() < 1e-6);
    }

    #[test]
    fn enable_prelight_toggles_between_zero_and_map_mix_without_touching_fog_or_prelit_colors() {
        let sun = radiance::scene::DirectionalLight::new(Vec3::new(0.0, 1.0, 0.0), [0.5, 0.5, 0.5]);
        let mut lighting = radiance::scene::SceneLighting::with_sun([0.4, 0.4, 0.4], vec![], sun);
        crate::openpal5::presentation::set_prelit_colors(
            &mut lighting,
            Some(([0.5, 0.5, 0.5], [1.0, 1.0, 1.0])),
        );
        lighting.fog = Some(radiance::scene::Fog::new([0.1, 0.2, 0.3], 100.0, 500.0));
        crate::openpal5::presentation::set_skin_ambient_mix(&mut lighting, Some(49.0));

        apply_enable_prelight(&mut lighting, false, 0.65);
        assert_eq!(
            crate::openpal5::presentation::skin_ambient_mix(&lighting),
            Some(0.0)
        );

        apply_enable_prelight(&mut lighting, true, 0.65);
        assert_eq!(
            crate::openpal5::presentation::skin_ambient_mix(&lighting),
            Some(0.65)
        );

        assert_eq!(
            crate::openpal5::presentation::prelit_colors(&lighting),
            Some(([0.5, 0.5, 0.5], [1.0, 1.0, 1.0]))
        );
        assert!(lighting.fog.is_some());
    }

    fn make_role_item(
        id: u32,
        autoplay: bool,
        attachments: Vec<fileformats::role_bin::RoleAttachment>,
    ) -> AssetItem {
        let mut unknown = [0u32; 17];
        unknown[1] = 1;
        unknown[7] = u32::from(autoplay);
        AssetItem {
            id,
            unknown,
            unknown_f32: [0.0; 2],
            attachments,
            file_path: Default::default(),
            folder_folder: Default::default(),
            empty_string: Default::default(),
            uv_animation_path: Default::default(),
        }
    }

    #[test]
    fn map_prop_mounts_static_socket_child_without_parent_clip0_or_child_autoplay() {
        // Mirrors PAL5Q shujuan_0_0.nod role 11109 (EXM_bangding, clip0=false)
        // mounting role 11896 (EXY_huoyanjiguan01, anim=0, autoplay=false) on [@1].
        let parent_def = make_role_item(
            11109,
            false,
            vec![fileformats::role_bin::RoleAttachment {
                mount: u32::from(b'1'),
                resource_id: 11896,
                animation_id: 0,
                kind: 1,
                offset: [0.0, 0.0, 0.0],
            }],
        );
        let child_def = make_role_item(11896, false, vec![]);

        let carrier = radiance::scene::CoreEntity::create("r11109".into(), true);
        let locator = radiance::scene::CoreEntity::create("[@1]".into(), true);
        locator.add_tag("[@1]");
        carrier.attach(locator.clone());

        let mut played = Vec::new();
        setup_map_prop_with(
            &parent_def,
            &carrier,
            true,
            0,
            &mut |_model, _clip| false,
            &mut |_entity, model, clip| {
                played.push((model, clip));
                Ok(())
            },
            &mut |model| {
                assert_eq!(model, 11896);
                Ok((
                    &child_def,
                    radiance::scene::CoreEntity::create("r11896".into(), true),
                ))
            },
        )
        .expect("static socketed prop should mount without parent clip 0");

        assert!(
            played.is_empty(),
            "neither parent nor non-autoplay child should play"
        );
        assert_eq!(locator.children().len(), 1);
        assert_eq!(locator.children()[0].name(), "r11896");
    }

    #[test]
    fn map_prop_mounts_negative_mount_attachment_to_carrier_root_and_plays_clip0() {
        // Mirrors PAL5Q battlemap_mingzhouDLC_0_0.nod role 21312 (jz_mingzhou_chuan05, clip0=true)
        // mounting role 12890 (EXL_MZCTKLH, anim=-1, offset=(0, 60, 70)) with mount=0xffffffff.
        let parent_def = make_role_item(
            21312,
            true,
            vec![fileformats::role_bin::RoleAttachment {
                mount: u32::MAX,
                resource_id: 12890,
                animation_id: -1,
                kind: 1,
                offset: [0.0, 60.0, 70.0],
            }],
        );
        let child_def = make_role_item(12890, true, vec![]);

        let carrier = radiance::scene::CoreEntity::create("r21312".into(), true);
        let mut played = Vec::new();
        setup_map_prop_with(
            &parent_def,
            &carrier,
            true,
            0,
            &mut |model, clip| model == 21312 && clip == 0,
            &mut |_entity, model, clip| {
                played.push((model, clip));
                Ok(())
            },
            &mut |model| {
                assert_eq!(model, 12890);
                Ok((
                    &child_def,
                    radiance::scene::CoreEntity::create("r12890".into(), true),
                ))
            },
        )
        .expect("negative mount should attach to carrier root");

        assert_eq!(played, vec![(21312, 0)]);
        assert_eq!(carrier.children().len(), 1);
        let attached = &carrier.children()[0];
        assert_eq!(attached.name(), "r12890");
        let pos = attached.transform().borrow().position();
        assert!((pos.x - 0.0).abs() < 1e-6);
        assert!((pos.y - 60.0).abs() < 1e-6);
        assert!((pos.z - 70.0).abs() < 1e-6);
    }

    #[test]
    fn map_prop_autoplays_standalone_clip0_and_mounts_recursive_child_attachments() {
        // Standalone animated NOD prop (e.g. mingzhou_0_0.nod willow role 5160, no kind==1 attachments).
        let willow = make_role_item(5160, true, vec![]);
        let willow_entity = radiance::scene::CoreEntity::create("r5160".into(), true);
        let mut played = Vec::new();
        setup_map_prop_with(
            &willow,
            &willow_entity,
            true,
            0,
            &mut |model, clip| model == 5160 && clip == 0,
            &mut |_entity, model, clip| {
                played.push((model, clip));
                Ok(())
            },
            &mut |_| unreachable!("no child attachments"),
        )
        .expect("standalone animated prop should play clip 0");
        assert_eq!(played, vec![(5160, 0)]);

        // Recursive kind==1 attachment: root -> [@1] mid -> [@2] leaf (with autoplay on leaf).
        let leaf_def = make_role_item(300, true, vec![]);
        let mid_def = make_role_item(
            200,
            true,
            vec![fileformats::role_bin::RoleAttachment {
                mount: u32::from(b'2'),
                resource_id: 300,
                animation_id: 0,
                kind: 1,
                offset: [1.0, 2.0, 3.0],
            }],
        );
        let root_def = make_role_item(
            100,
            true,
            vec![fileformats::role_bin::RoleAttachment {
                mount: u32::from(b'1'),
                resource_id: 200,
                animation_id: -1,
                kind: 1,
                offset: [0.0, 0.0, 0.0],
            }],
        );

        let root = radiance::scene::CoreEntity::create("root".into(), true);
        let root_slot = radiance::scene::CoreEntity::create("[@1]".into(), true);
        root_slot.add_tag("[@1]");
        root.attach(root_slot.clone());

        let mut recursive_played = Vec::new();
        setup_map_prop_with(
            &root_def,
            &root,
            true,
            0,
            &mut |model, clip| model == 100 && clip == 0,
            &mut |_entity, model, clip| {
                recursive_played.push((model, clip));
                Ok(())
            },
            &mut |model| match model {
                200 => {
                    let mid = radiance::scene::CoreEntity::create("mid".into(), true);
                    let mid_slot = radiance::scene::CoreEntity::create("[@2]".into(), true);
                    mid_slot.add_tag("[@2]");
                    mid.attach(mid_slot);
                    Ok((&mid_def, mid))
                }
                300 => Ok((
                    &leaf_def,
                    radiance::scene::CoreEntity::create("leaf".into(), true),
                )),
                other => anyhow::bail!("unexpected child {other}"),
            },
        )
        .expect("recursive kind==1 attachments should mount");

        assert_eq!(recursive_played, vec![(300, 0), (100, 0)]);
        assert_eq!(root_slot.children().len(), 1);
        let mid = &root_slot.children()[0];
        let mid_slot = find_tagged_entity(mid, "[@2]").expect("mid socket");
        assert_eq!(mid_slot.children().len(), 1);
        assert_eq!(mid_slot.children()[0].name(), "leaf");
    }
}
