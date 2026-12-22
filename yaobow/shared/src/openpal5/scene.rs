use crosscom::ComRc;
use fileformats::{pal5::mapinfo::DEFAULT_VIS_LEN_SCALE, role_bin::AssetItem};
use radiance::{comdef::IScene, math::Vec3, scene::CoreScene};

use super::asset_loader::AssetLoader;
use super::grass::GrassPatchFade;
use super::ground::GroundCollision;
use super::lens_flare::LensFlare;
use super::particles::{ParticleTemplates, SpriteEmitter};
use super::weather::{Pal5Sun, Pal5WeatherSystem, WeatherKind};
use radiance::comdef::{IEntity, IEntityExt, ISceneExt};

pub const DEFAULT_VERTICAL_HALF_TAN: f32 = 0.375;
pub const DEFAULT_NEAR_CLIP: f32 = 10.0;

pub struct Pal5Scene {
    pub scene: ComRc<IScene>,
    ground_collision: Option<GroundCollision>,
    terrain_patches: Vec<fileformats::pal5::mp::MpPatch>,
    grass_fades: Vec<GrassPatchFade>,
    sun: Option<Pal5Sun>,
    lens_flare: Option<LensFlare>,
    weather: Option<Pal5WeatherSystem>,
    sprite_emitters: Vec<SpriteEmitter>,
}

impl Pal5Scene {
    pub fn set_grass_color(&self, rgb: [i32; 3]) {
        let mut lighting = self.scene.lighting().clone();
        lighting.grass_color = Some(rgb.map(|channel| channel as f32 / 255.0));
        self.scene.set_lighting(lighting);
    }

    pub fn load(asset_loader: &AssetLoader, scene_name: &str) -> anyhow::Result<Self> {
        Self::load_impl(asset_loader, scene_name, &mut |_, _| Ok(()))
    }

    /// Load authored collision alongside the map and initialize each placed prop.
    pub fn load_with_ground_and_prop_setup(
        asset_loader: &AssetLoader,
        scene_name: &str,
        mut setup_prop: impl FnMut(&AssetItem, &ComRc<IEntity>) -> anyhow::Result<()>,
    ) -> anyhow::Result<Self> {
        Self::load_impl(asset_loader, scene_name, &mut setup_prop)
    }

    fn load_impl(
        asset_loader: &AssetLoader,
        scene_name: &str,
        setup_prop: &mut dyn FnMut(&AssetItem, &ComRc<IEntity>) -> anyhow::Result<()>,
    ) -> anyhow::Result<Self> {
        let _upload_batch =
            radiance::rendering::UploadBatchGuard::new(&asset_loader.component_factory());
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
        let mut lens_flare = None;
        match asset_loader.load_map_env(scene_name) {
            Some(env) => {
                let dir = map_lighting
                    .as_ref()
                    .and_then(|map| map.direction)
                    .or_else(|| env.sun_direction())
                    .unwrap_or([0.3, 1.0, 0.3]);
                let prequel_harbor = asset_loader.game == crate::GameType::PAL5Q
                    && scene_name.eq_ignore_ascii_case("jiemian");
                let harbor_lighting = map_lighting.as_ref().filter(|_| prequel_harbor);
                let prequel_lighting = map_lighting
                    .as_ref()
                    .filter(|_| asset_loader.game == crate::GameType::PAL5Q);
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
                let fog_far: f32 = std::env::var("PAL5_FOG_FAR")
                    .ok()
                    .and_then(|s| s.parse().ok())
                    .unwrap_or(3600.0);
                let fog_start = env.fog_param_a * fog_far;
                let fog_end = env.fog_param_b * fog_far;
                let fog = if use_fog && fog_end > fog_start + 1.0 {
                    Some(radiance::scene::Fog::new(
                        [env.fog_color[0], env.fog_color[1], env.fog_color[2]],
                        fog_start,
                        fog_end,
                    ))
                } else {
                    None
                };

                let sun_shadows = asset_loader.sun_shadows_enabled(scene_name);
                let mut lighting = radiance::scene::SceneLighting::with_sun(ambient, vec![], sun)
                    .with_sun_shadows(sun_shadows);
                lighting.pal5_prelit_colors =
                    prequel_lighting.map(|_| (env.ambient, env.sun_color));
                if prequel_harbor {
                    lighting.pal5_skin_ambient_mix =
                        Some(asset_loader.prequel_title_skin_ambient_mix());
                }
                lighting.pal5_static_gloss_lift = harbor_lighting.map(|map| {
                    env.ambient
                        .map(|channel| channel * (1.0 - map.ambient_scale))
                });
                lighting.sun_shadow_direction =
                    env.shadow_direction().map(|[x, y, z]| Vec3::new(x, y, z));
                lighting.projected_sun_shadows = asset_loader.projected_sun_shadows(scene_name);
                lighting.fog = fog;
                if harbor_lighting.is_some() && !use_fog {
                    // The title's shadowed terrain and static gloss still use the
                    // 5000-unit camera's range with general distance fog disabled.
                    let start = env.fog_param_a * far as f32;
                    let end = env.fog_param_b * far as f32;
                    if end > start {
                        let [r, g, b, _] = env.fog_color;
                        lighting.pal5_shadowed_world_fog = Some(radiance::scene::Fog::new(
                            [r, g, b].map(|channel| channel * (255.0 * 0.00392)),
                            start,
                            end,
                        ));
                    }
                }
                if scene_name.eq_ignore_ascii_case("jiemian")
                    && asset_loader.light_scatter_enabled()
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
                    && (!prequel_harbor || asset_loader.harbor_glow_enabled())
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
                        scene.add_entity(skybox);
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
                        scene_name.eq_ignore_ascii_case("jiemian"),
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

        let mut loaded = 0usize;
        let mut skipped = 0usize;
        let mut failed = 0usize;
        let mut particle_templates = ParticleTemplates::new(asset_loader);
        let mut sprite_emitters = Vec::new();

        for node in &nod.nodes {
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
            if let Err(error) = setup_prop(asset, &model) {
                log::warn!(
                    "Pal5Scene '{scene_name}': could not initialize prop '{:?}' (role {}): {error:#}",
                    node.name,
                    node.asset_id
                );
            }
            scene.add_entity(model.clone());
            if particle_templates.load_embedded(&model, &clumps) || !asset.attachments.is_empty() {
                model.update_world_transform(&radiance::math::Transform::new());
            }
            particle_templates.attach_embedded(&scene, &model, node.id, &mut sprite_emitters);
            for (i, attachment) in asset.attachments.iter().enumerate() {
                if let Some(emitter) = particle_templates.attach(
                    &scene,
                    &model,
                    attachment,
                    node.id.wrapping_add(i as u32),
                ) {
                    sprite_emitters.push(emitter);
                }
            }
            loaded += 1;
        }

        log::info!(
            "Pal5Scene '{}': {} models loaded, {} skipped (non-model/unindexed), {} failed of {} nodes, {} sprite emitters",
            scene_name,
            loaded,
            skipped,
            failed,
            nod.nodes.len(),
            sprite_emitters.len(),
        );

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
            terrain_patches,
            ground_collision,
            grass_fades,
            sun: sun_model,
            lens_flare,
            weather: None,
            sprite_emitters,
        };
        if let Ok(kind_str) = std::env::var("PAL5_WEATHER") {
            if let Some(kind) = WeatherKind::from_env_str(&kind_str) {
                this.set_weather(asset_loader, kind, 215.0, 30.0, Vec3::new(0.0, 0.0, 0.0));
            }
        }
        Ok(this)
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
        if let Some(weather) = &mut self.weather {
            weather.update(dt, focus, cam_eye, cam_target);
        }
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

    pub fn npc_placement_height(&self, x: f32, z: f32) -> f32 {
        match &self.ground_collision {
            Some(ground) => ground.npc_placement_height(x, z),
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
