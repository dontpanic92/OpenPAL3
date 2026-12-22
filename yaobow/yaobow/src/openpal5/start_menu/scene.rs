use std::rc::Rc;

use anyhow::Context;
use common::store_ext::StoreExt2;
use crosscom::ComRc;
use fileformats::pal5::mapinfo::DEFAULT_VIS_LEN_SCALE;
use fileformats::pal5::special_effect::{ModelEffectChild, TitleLensCue, indexed_model_effect};
use fileformats::role_bin::AssetItem;
use mini_fs::MiniFs;
use radiance::comdef::{
    IArmatureComponent, IArmatureComponentExt, IComponent, IEntity, IEntityExt, IScene,
    ISkinnedMeshComponent, ISkyboxComponent, IStaticMeshComponent,
};
use radiance::components::mesh::StaticMeshComponent;
use radiance::components::mesh::skinned_mesh::{AnimKeyFrame, SkinnedMeshComponent};
use radiance::components::skybox::SkyboxComponent;
use radiance::math::{Mat44, Quaternion, Vec3};
use radiance::rendering::{ComponentFactory, RenderingEngine};
use radiance::scene::{
    Bloom, CoreScene, DirectionalLight, Fog, ISceneExt, Pal5UnshadowedLighting, SceneLighting,
};
use shared::GameType;
use shared::loaders::anm::load_anm;
use shared::loaders::dff::frame_transform;
use shared::openpal5::asset_loader::AssetLoader;
use shared::openpal5::ground::GroundCollision;
use shared::openpal5::scene::{DEFAULT_NEAR_CLIP, DEFAULT_VERTICAL_HALF_TAN, Pal5Scene};

use super::flash::{TITLE_MAIN, TITLE_OPENING, title_composite};

const PAL5_TITLE_ORIGIN: [f32; 3] = [100., 200., 300.];
const PAL5_TITLE_SKY: u32 = 2023;
const INITIAL_EFFECT_STEP: f32 = 0.1;
const MODEL_EFFECT_START_EPSILON: f32 = 0.0001;

pub struct TitleScene {
    pub scene: ComRc<IScene>,
    camera_parent: Mat44,
    camera: Vec<AnimKeyFrame>,
    skybox: Option<ComRc<IEntity>>,
    sky_rotation: i32,
    model_effects: Vec<TimedBackdropModel>,
    lens_cues: [Vec<TitleLensCue>; 2],
    effect_clock: Option<(bool, f32)>,
    elapsed: f32,
    prequel: Option<PrequelBackdrop>,
}

struct PrequelBackdrop {
    map: Pal5Scene,
    camera_tracks: Vec<Vec<AnimKeyFrame>>,
}

struct CameraDff {
    parent: Mat44,
    local_position: Vec3,
}

#[derive(Clone, Copy)]
struct ModelEffectTiming {
    delay: f32,
    duration: f32,
    repeat: f32,
}

impl ModelEffectTiming {
    fn from_child(child: &ModelEffectChild) -> anyhow::Result<Self> {
        let timing = Self {
            delay: child.start_delay,
            duration: child.duration,
            repeat: child.repeat_interval,
        };
        anyhow::ensure!(
            [timing.delay, timing.duration, timing.repeat]
                .into_iter()
                .all(|time| time.is_finite() && time >= 0.0)
                && (timing.repeat == 0.0
                    || (timing.duration > 0.0 && timing.duration <= timing.repeat)),
            "invalid or overlapping title model timing on role {}",
            child.model_id
        );
        Ok(timing)
    }

    fn is_timed(self) -> bool {
        self.delay > 0.0 || self.duration > 0.0 || self.repeat > 0.0
    }

    fn active_start(self, age: f32) -> Option<f32> {
        let due = if self.repeat > 0.0 {
            let cycle = ((age - self.delay) / self.repeat).floor().max(0.0);
            let due = self.delay + cycle * self.repeat;
            if cycle > 0.0 && age - due <= MODEL_EFFECT_START_EPSILON {
                self.delay + (cycle - 1.0) * self.repeat
            } else {
                due
            }
        } else {
            self.delay
        };
        let local_age = age - due;
        (local_age > MODEL_EFFECT_START_EPSILON
            && (self.duration == 0.0 || local_age < self.duration))
            .then_some(due)
    }
}

struct TimedBackdropModel {
    phases: [bool; 2],
    spec: ModelEffectChild,
    timing: ModelEffectTiming,
    entity: ComRc<IEntity>,
    active_start: Option<f32>,
    colored_meshes: Vec<BackdropColorMesh>,
    color: Option<[u8; 4]>,
}

impl TimedBackdropModel {
    fn update(&mut self, main: bool, age: f32, restarted: bool) {
        let start = self.phases[usize::from(main)]
            .then(|| self.timing.active_start(age))
            .flatten();
        if restarted || start != self.active_start {
            self.entity.set_enabled(start.is_some());
            self.entity.set_visible(start.is_some());
            if let Some(start) = start {
                restart_model_animation(&self.entity);
                self.entity.update(age - start);
            }
            self.active_start = start;
        }
        if let Some(start) = start
            && !self.colored_meshes.is_empty()
        {
            let color = self.spec.color_at(age - start);
            if self.color != Some(color) {
                for mesh in &self.colored_meshes {
                    if !mesh.set_color(color) {
                        log::warn!("PAL5 title: cannot tint model {}", self.spec.model_id);
                    }
                }
                self.color = Some(color);
            }
        }
    }
}

enum BackdropColorMesh {
    Static(ComRc<IStaticMeshComponent>),
    Skinned(ComRc<ISkinnedMeshComponent>),
}

impl BackdropColorMesh {
    fn collect(entity: &ComRc<IEntity>, meshes: &mut Vec<Self>) {
        if let Some(mesh) = entity
            .get_component(IStaticMeshComponent::uuid())
            .and_then(|component| component.query_interface::<IStaticMeshComponent>())
        {
            meshes.push(Self::Static(mesh));
        }
        if let Some(mesh) = entity
            .get_component(ISkinnedMeshComponent::uuid())
            .and_then(|component| component.query_interface::<ISkinnedMeshComponent>())
        {
            meshes.push(Self::Skinned(mesh));
        }
        for child in entity.children() {
            Self::collect(&child, meshes);
        }
    }

    fn set_color(&self, color: [u8; 4]) -> bool {
        match self {
            Self::Static(mesh) => mesh
                .inner::<StaticMeshComponent>()
                .set_color_override(Some(color)),
            Self::Skinned(mesh) => mesh
                .inner::<SkinnedMeshComponent>()
                .set_color_override(Some(color)),
        }
    }
}

fn restart_model_animation(entity: &ComRc<IEntity>) {
    if let Some(armature) = entity
        .get_component(IArmatureComponent::uuid())
        .and_then(|component| component.query_interface::<IArmatureComponent>())
    {
        armature.stop();
        armature.play();
    }
    for child in entity.children() {
        restart_model_animation(&child);
    }
}

impl TitleScene {
    pub(super) fn harbor_ground(&self) -> Option<Rc<GroundCollision>> {
        self.prequel.as_ref()?.map.ground_collision.clone()
    }

    pub fn load(
        vfs: Rc<MiniFs>,
        component_factory: Rc<dyn ComponentFactory>,
        game: GameType,
    ) -> Option<Self> {
        if game == GameType::PAL5Q {
            return Self::load_prequel(vfs, component_factory)
                .map_err(|error| log::warn!("PAL5Q title scene unavailable: {error:#}"))
                .ok();
        }
        Self::load_pal5(vfs, component_factory)
            .map_err(|error| log::warn!("PAL5 title scene unavailable: {error:#}"))
            .ok()
    }

    fn load_pal5(
        vfs: Rc<MiniFs>,
        component_factory: Rc<dyn ComponentFactory>,
    ) -> anyhow::Result<Self> {
        let table = vfs.read_to_end("/Config/SETable.tb")?;
        let opening = title_composite(&table, TITLE_OPENING)?;
        let main = title_composite(&table, TITLE_MAIN)?;
        let loader = AssetLoader::new(component_factory, vfs, GameType::PAL5);
        let scene = CoreScene::create();
        let mut model_effects = vec![];
        let mut landscape_phases = [false; 2];
        let mut seen = std::collections::HashSet::new();
        for &id in opening.model_effects.iter().chain(&main.model_effects) {
            if !seen.insert(id) {
                continue;
            }
            let phases = [
                opening.model_effects.contains(&id),
                main.model_effects.contains(&id),
            ];
            let children = indexed_model_effect(&table, id)
                .with_context(|| format!("invalid PAL5 title backdrop {id}"))?;
            for child in children {
                let role = u32::from(child.model_id);
                let timing = ModelEffectTiming::from_child(&child)?;
                match load_backdrop_child(&loader, &child, timing.is_timed()) {
                    Ok((entity, colored_meshes)) => {
                        if role == 7001 {
                            for (has_landscape, in_phase) in landscape_phases.iter_mut().zip(phases)
                            {
                                *has_landscape |= in_phase;
                            }
                        }
                        if !timing.is_timed() && phases == [true; 2] && colored_meshes.is_empty() {
                            scene.add_entity(entity);
                            continue;
                        }
                        entity.set_visible(false);
                        entity.set_enabled(false);
                        scene.add_entity(entity.clone());
                        model_effects.push(TimedBackdropModel {
                            phases,
                            spec: child,
                            timing,
                            entity,
                            active_start: None,
                            colored_meshes,
                            color: None,
                        });
                    }
                    Err(error) if role == 7001 || phases != [true; 2] => {
                        return Err(error.context(format!("PAL5 title backdrop {id}, role {role}")));
                    }
                    Err(error) => log::warn!("PAL5 title backdrop {id}, role {role}: {error:#}"),
                }
            }
        }
        anyhow::ensure!(
            landscape_phases == [true; 2],
            "PAL5 title backdrop is missing the landscape in a phase"
        );
        let map_name = loader.map_name(9999).unwrap_or("jiemian");
        let environment = loader.load_map_env(map_name);
        let map_lighting = loader.load_map_lighting(map_name);
        let sky_rotation = map_lighting
            .as_ref()
            .and_then(|map| map.sky_rotation)
            .unwrap_or(2);
        let sky_role = environment
            .as_ref()
            .map_or(Some(PAL5_TITLE_SKY), |env| env.skybox_asset_id());
        let skybox = sky_role.and_then(|role| {
            let height = environment.as_ref().and_then(|env| env.skybox_height);
            load_skybox(&loader, &scene, role, height)
                .map_err(|error| log::warn!("PAL5 title scene: skybox unavailable: {error}"))
                .ok()
        });
        let ambient = environment
            .as_ref()
            .map(|env| env.ambient)
            .unwrap_or([0.470588, 0.470588, 0.470588]);
        let sun_color = environment
            .as_ref()
            .map(|env| env.sun_color)
            .unwrap_or([0.729412, 0.694118, 0.717647]);
        let mut lighting = SceneLighting::with_sun(
            ambient,
            vec![],
            DirectionalLight::new(
                title_sun_direction(
                    environment
                        .as_ref()
                        .map_or(192.0, |env| env.sun_azimuth_deg),
                    environment
                        .as_ref()
                        .map_or(37.0, |env| env.sun_elevation_deg),
                ),
                sun_color,
            ),
        )
        .with_sun_shadows(false);
        lighting.pal5_unshadowed = Some(Pal5UnshadowedLighting {
            gloss_specular: map_lighting.map_or(0.0, |map| map.gloss_specular),
            skin_ambient_scale: 0.8,
        });
        lighting.fog = environment.as_ref().and_then(|env| {
            // Use the native scene's 5000-unit range, not the renderer's sky-dome far plane.
            let start = env.fog_param_a * DEFAULT_VIS_LEN_SCALE as f32;
            let end = env.fog_param_b * DEFAULT_VIS_LEN_SCALE as f32;
            (end > start).then_some(Fog::new(
                [env.fog_color[0], env.fog_color[1], env.fog_color[2]],
                start,
                end,
            ))
        });
        lighting.bloom = environment
            .and_then(|env| env.bloom)
            .map(|bloom| Bloom::new(bloom.threshold, bloom.blend_color, bloom.blur_iterations))
            .or_else(|| {
                Some(Bloom::new(
                    [0.12549, 0.12549, 0.12549],
                    [0.05098, 0.05098, 0.05098],
                    1,
                ))
            });
        scene.set_lighting(lighting);

        let camera_dff = role_camera(&loader, main.camera_role)
            .map_err(|error| log::warn!("PAL5 title scene: camera DFF unavailable: {error:#}"))
            .ok();
        let mut camera_parent = camera_dff
            .as_ref()
            .map(|camera| camera.parent.clone())
            .unwrap_or_else(Mat44::new_identity);
        for (row, origin) in PAL5_TITLE_ORIGIN.into_iter().enumerate() {
            camera_parent[row][3] += origin;
        }
        let camera = role_animation(&loader, main.camera_role, main.camera_clip)
            .map_err(|error| {
                log::warn!("PAL5 title scene: camera animation unavailable: {error}");
            })
            .ok()
            // The native RwCamera is attached to the clump root, not Camera01's child.
            .and_then(|tracks| tracks.into_iter().next())
            .unwrap_or_default();
        {
            let mut camera = scene.camera_mut();
            camera.set_perspective_vertical_half_tan(DEFAULT_VERTICAL_HALF_TAN);
            camera.set_clip_planes(DEFAULT_NEAR_CLIP, DEFAULT_VIS_LEN_SCALE as f32);
            let first = camera_parent.clone();
            camera.transform_mut().set_matrix(Self::camera_matrix(
                first,
                Vec3::new_zeros(),
                Quaternion::new(0.0, 0.0, 0.0, 1.0),
            ));
        }
        log::info!(
            "PAL5 title scene loaded (camera keyframes: {})",
            camera.len()
        );
        if let (Some(first), Some(last)) = (camera.first(), camera.last()) {
            let matrix = Self::camera_matrix(camera_parent.clone(), first.position, first.rotation);
            log::info!(
                "PAL5 title camera: first {:?} rot {:?} forward [{:.4}, {:.4}, {:.4}] @ {}, last {:?} @ {}",
                first.position,
                first.rotation,
                -matrix[0][2],
                -matrix[1][2],
                -matrix[2][2],
                first.timestamp,
                last.position,
                last.timestamp,
            );
            let settled = sample_track(&camera, 10.012);
            let settled_rotation =
                Quaternion::slerp(&settled.0.rotation, &settled.1.rotation, settled.2);
            let settled_world =
                Self::camera_matrix(camera_parent.clone(), settled.0.position, settled_rotation);
            log::info!(
                "PAL5 title camera settled eye [{:.3}, {:.3}, {:.3}] at10s forward [{:.4}, {:.4}, {:.4}]",
                settled_world[0][3],
                settled_world[1][3],
                settled_world[2][3],
                -settled_world[0][2],
                -settled_world[1][2],
                -settled_world[2][2],
            );
        }

        if let Some(first) = camera.first() {
            let world = Self::camera_matrix(camera_parent.clone(), first.position, first.rotation);
            log::info!(
                "PAL5 title camera parent [{:.3}, {:.3}, {:.3}], initial world [{:.3}, {:.3}, {:.3}]",
                camera_parent[0][3],
                camera_parent[1][3],
                camera_parent[2][3],
                world[0][3],
                world[1][3],
                world[2][3],
            );
        }
        Ok(Self {
            scene,
            camera_parent,
            camera,
            skybox,
            sky_rotation,
            model_effects,
            lens_cues: [opening.lens_cues, main.lens_cues],
            effect_clock: None,
            elapsed: 0.0,
            prequel: None,
        })
    }

    fn load_prequel(
        vfs: Rc<MiniFs>,
        component_factory: Rc<dyn ComponentFactory>,
    ) -> anyhow::Result<Self> {
        let loader = AssetLoader::new(component_factory, vfs.clone(), GameType::PAL5Q);
        let map_name = loader
            .map_name(9999)
            .ok_or_else(|| anyhow::anyhow!("map 9999 is missing from MapInfo.ini"))?;
        let table = vfs.read_to_end("/Config/SETable.tb")?;
        let opening = title_composite(&table, TITLE_OPENING)?;
        let camera_effect = title_composite(&table, TITLE_MAIN)?;
        let (camera_parent, camera_tracks) = prequel_camera_rig(
            role_camera(&loader, camera_effect.camera_role)?,
            role_animation(
                &loader,
                camera_effect.camera_role,
                camera_effect.camera_clip,
            )?,
        )?;
        let map = Pal5Scene::load_with_ground_and_prop_setup(&loader, map_name, |role, prop| {
            if loader.animation_path(role.id as i32, 0).is_some()
                && role
                    .attachments
                    .iter()
                    .any(|attachment| attachment.kind == 1)
            {
                animate_socketed_prop(&loader, prop, role, SocketedPropSource::Map)?;
            }
            Ok(())
        })?;
        // The retail effect copies only the animated frame into the main camera.
        let scene = map.scene.clone();
        let skybox = scene
            .entities()
            .into_iter()
            .find(|entity| entity.get_component(ISkyboxComponent::uuid()).is_some());
        let sky_rotation = loader
            .load_map_lighting(map_name)
            .and_then(|map| map.sky_rotation)
            .unwrap_or(2);
        let mut title = Self {
            scene,
            camera_parent,
            camera: Vec::new(),
            skybox,
            sky_rotation,
            model_effects: Vec::new(),
            lens_cues: [opening.lens_cues, camera_effect.lens_cues],
            effect_clock: None,
            elapsed: 0.0,
            prequel: Some(PrequelBackdrop { map, camera_tracks }),
        };
        title.update(0.0);
        let camera = title.scene.camera();
        log::info!(
            "PAL5Q title map 9999 ({map_name}): eye {:?}, vertical view window {:.4}, clip {:.2}..{:.2}, general fog off",
            camera.transform().position(),
            camera.projection_matrix()[1][1].abs().recip(),
            camera.near_clip(),
            camera.far_clip(),
        );
        drop(camera);
        Ok(title)
    }

    pub fn update(&mut self, delta_sec: f32) {
        self.elapsed += delta_sec;
        if let Some(prequel) = &mut self.prequel {
            let transform =
                prequel_camera_matrix(&self.camera_parent, &prequel.camera_tracks, self.elapsed);
            let eye = Vec3::new(transform[0][3], transform[1][3], transform[2][3]);
            prequel.map.update_grass(delta_sec, eye);
            self.scene
                .camera_mut()
                .transform_mut()
                .set_matrix(transform);
            return;
        }
        self.advance_sky(delta_sec);
        let Some(last) = self.camera.last() else {
            return;
        };
        let duration = last.timestamp.max(0.001);
        let (position, rotation) = sample_camera(&self.camera, self.elapsed % duration);
        let mut camera = self.scene.camera_mut();
        camera.transform_mut().set_matrix(Self::camera_matrix(
            self.camera_parent.clone(),
            position,
            rotation,
        ));
    }

    pub(super) fn update_effects(&mut self, main: bool, delta_sec: f32) {
        let (age, restarted) = match self.effect_clock {
            Some((was_main, age)) if was_main == main => (age + delta_sec.max(0.0), false),
            _ => (INITIAL_EFFECT_STEP, true),
        };
        self.effect_clock = Some((main, age));
        self.scene.camera_mut().set_perspective_vertical_half_tan(
            DEFAULT_VERTICAL_HALF_TAN * lens_multiplier(&self.lens_cues[usize::from(main)], age),
        );
        for model in &mut self.model_effects {
            model.update(main, age, restarted);
        }
    }

    pub fn update_camera_effects(&mut self, delta_sec: f32, engine: &mut dyn RenderingEngine) {
        if let Some(prequel) = &mut self.prequel {
            prequel.map.update_camera_effects(delta_sec, engine);
        }
    }

    pub fn advance_sky(&self, delta_sec: f32) {
        if let Some(skybox) = &self.skybox {
            skybox
                .transform()
                .borrow_mut()
                .rotate_axis_angle(&Vec3::UP, title_sky_yaw_delta(self.sky_rotation, delta_sec));
        }
    }

    pub fn advance_water_time(&self, delta_sec: f32) {
        let scene = self.scene.inner::<CoreScene>();
        // The retail water manager ticks even while the harbor is hidden.
        scene.set_water_time(scene.water_time().map_or(0.0, |time| time + delta_sec));
    }

    fn camera_matrix(parent: Mat44, position: Vec3, rotation: Quaternion) -> Mat44 {
        let mut local = rotation.to_rotate_matrix();
        local[0][3] = position.x;
        local[1][3] = position.y;
        local[2][3] = position.z;
        renderware_camera_basis(Mat44::multiplied(&parent, &local))
    }
}

fn role_camera(loader: &AssetLoader, role: u32) -> anyhow::Result<CameraDff> {
    let (_, path) = loader.role_model_asset(role)?;
    let raw = loader
        .vfs()
        .read_to_end(format!("/Model/{}", path.replace('\\', "/")))?;
    parse_camera_dff(&raw)
}

fn role_animation(
    loader: &AssetLoader,
    role: u32,
    clip: i32,
) -> anyhow::Result<Vec<Vec<AnimKeyFrame>>> {
    let clip = loader
        .animation_path(role as i32, clip)
        .with_context(|| format!("role {role} has no clip {clip}"))?;
    load_anm(loader.vfs(), format!("/Model/{clip}"))
}

fn prequel_camera_rig(
    camera: CameraDff,
    tracks: Vec<Vec<AnimKeyFrame>>,
) -> anyhow::Result<(Mat44, Vec<Vec<AnimKeyFrame>>)> {
    // The effect copies the pose of the camera under the three animated HAnim frames.
    anyhow::ensure!(
        tracks.len() == 3 && tracks.iter().all(|track| !track.is_empty()),
        "unexpected Prequel title camera rig"
    );
    let mut parent = camera.parent;
    parent[0][3] += 7316.0;
    parent[1][3] -= 27.0;
    parent[2][3] += 4275.0;
    Ok((parent, tracks))
}

fn prequel_camera_matrix(parent: &Mat44, tracks: &[Vec<AnimKeyFrame>], elapsed: f32) -> Mat44 {
    let duration = tracks[1].last().unwrap().timestamp.max(0.001);
    let time = elapsed % duration;
    let world = tracks.iter().fold(parent.clone(), |parent, track| {
        let (position, rotation) = sample_camera(track, time);
        let mut local = rotation.to_rotate_matrix();
        local[0][3] = position.x;
        local[1][3] = position.y;
        local[2][3] = position.z;
        Mat44::multiplied(&parent, &local)
    });
    renderware_camera_basis(world)
}

fn renderware_camera_basis(mut world: Mat44) -> Mat44 {
    // RenderWare projects along +at with screen-right = -right.
    for row in 0..3 {
        world[row][0] = -world[row][0];
        world[row][2] = -world[row][2];
    }
    world
}

fn sample_camera(track: &[AnimKeyFrame], timestamp: f32) -> (Vec3, Quaternion) {
    let (left, right, fraction) = sample_track(track, timestamp);
    (
        Vec3::new(
            left.position.x + (right.position.x - left.position.x) * fraction,
            left.position.y + (right.position.y - left.position.y) * fraction,
            left.position.z + (right.position.z - left.position.z) * fraction,
        ),
        Quaternion::slerp(&left.rotation, &right.rotation, fraction),
    )
}

fn title_sky_yaw_delta(rotation: i32, delta_sec: f32) -> f32 {
    (rotation as f32 * 0.1).to_radians() * delta_sec
}

fn title_sun_direction(azimuth: f32, elevation: f32) -> Vec3 {
    let (azimuth, elevation) = (azimuth.to_radians(), elevation.to_radians());
    Vec3::new(
        -azimuth.sin() * elevation.cos(),
        elevation.sin(),
        -azimuth.cos() * elevation.cos(),
    )
}

fn lens_multiplier(cues: &[TitleLensCue], age: f32) -> f32 {
    cues.iter()
        .rfind(|cue| cue.time <= age)
        .map_or(1.0, |cue| cue.multiplier)
}

fn parse_camera_dff(raw: &[u8]) -> anyhow::Result<CameraDff> {
    let clumps = fileformats::rwbs::read_dff(raw)?;
    let (clump, frame) = clumps
        .iter()
        .find_map(|clump| Some((clump, *clump.camera_frames.first()?)))
        .ok_or_else(|| anyhow::anyhow!("camera DFF has no camera"))?;
    let root = clump
        .frames
        .first()
        .ok_or_else(|| anyhow::anyhow!("camera DFF has no rig root"))?;
    let frame = clump
        .frames
        .get(frame as usize)
        .ok_or_else(|| anyhow::anyhow!("camera DFF has an invalid camera frame index"))?;
    Ok(CameraDff {
        parent: frame_transform(root),
        local_position: Vec3::new(frame.pos.x, frame.pos.y, frame.pos.z),
    })
}

fn load_backdrop_child(
    loader: &AssetLoader,
    child: &ModelEffectChild,
    timed: bool,
) -> anyhow::Result<(ComRc<IEntity>, Vec<BackdropColorMesh>)> {
    let role = u32::from(child.model_id);
    let (definition, model_path) = loader.role_model_asset(role)?;
    let keyed_color = child.keys().any(|key| key.argb != u32::MAX);
    let entity = if keyed_color {
        loader.load_unlit_title_effect_model(role)?
    } else {
        loader.load_model(&model_path)?
    };
    let [x, y, z] = child.offset;
    let [dx, dy, dz] = child.start.translation;
    let [sx, sy, sz] = child.start.scale;
    let [ox, oy, oz] = PAL5_TITLE_ORIGIN;
    let position = Vec3::new(ox + x + dx, oy + y + dy, oz + z + dz);
    model_root(&entity)?
        .transform()
        .borrow_mut()
        .rotate_axis_angle_local(&Vec3::UP, child.start.rotation[2].to_radians())
        .scale_local(&Vec3::new(sx, sy, sz))
        .set_position(&position);
    if timed
        && definition
            .attachments
            .iter()
            .any(|attachment| attachment.kind == 1)
    {
        animate_socketed_prop(loader, &entity, definition, SocketedPropSource::Effect)?;
    } else {
        let animation_path = loader
            .animation_path(role as i32, 0)
            .or((role == 8000).then_some("load/jiemianyun.anm"));
        play_model_animation(loader, &entity, &model_path, animation_path);
    }
    let mut colored_meshes = vec![];
    if keyed_color {
        BackdropColorMesh::collect(&entity, &mut colored_meshes);
        anyhow::ensure!(
            !colored_meshes.is_empty()
                && colored_meshes
                    .iter()
                    .all(|mesh| mesh.set_color(child.color_at(0.))),
            "no tintable meshes on role {role}"
        );
    }
    Ok((entity, colored_meshes))
}

fn model_root(entity: &ComRc<IEntity>) -> anyhow::Result<ComRc<IEntity>> {
    entity
        .children()
        .into_iter()
        .next()
        .ok_or_else(|| anyhow::anyhow!("title model has no clump root"))
}

fn play_model_animation(
    loader: &AssetLoader,
    entity: &ComRc<IEntity>,
    model_path: &str,
    animation_path: Option<&str>,
) {
    if let Some(animation_path) = animation_path {
        let path = format!("/Model/{animation_path}");
        if let Ok(keyframes) = load_anm(loader.vfs(), &path) {
            let track_count = keyframes.len();
            let duration = keyframes
                .iter()
                .filter_map(|track| track.last())
                .map(|frame| frame.timestamp)
                .fold(0.0f32, f32::max);
            if let Some(component) = entity
                .get_component(IArmatureComponent::uuid())
                .and_then(|component| component.query_interface::<IArmatureComponent>())
            {
                component.set_animation(keyframes, vec![]);
                component.set_looping(true);
                component.play();
                log::info!(
                    "PAL5 title animation {animation_path}: {track_count} tracks, {duration:.3}s, looping"
                );
            } else {
                log::warn!("PAL5 title model {model_path} has no armature for {animation_path}");
            }
        } else {
            log::warn!("PAL5 title model animation unavailable: {path}");
        }
    }
}

fn find_flight_locator(
    entity: &ComRc<IEntity>,
    matches_tag: &impl Fn(&str) -> bool,
) -> Option<ComRc<IEntity>> {
    if entity.tags().iter().any(|tag| matches_tag(tag)) {
        return Some(entity.clone());
    }
    entity
        .children()
        .into_iter()
        .find_map(|child| find_flight_locator(&child, matches_tag))
}

enum SocketedPropSource {
    Map,
    Effect,
}

fn animate_socketed_prop(
    loader: &AssetLoader,
    carrier: &ComRc<IEntity>,
    definition: &AssetItem,
    source: SocketedPropSource,
) -> anyhow::Result<()> {
    let role = definition.id;
    let play = |entity: &ComRc<IEntity>, model: u32, clip: i32| -> anyhow::Result<()> {
        let frames = role_animation(loader, model, clip)?;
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
    let mounted = definition
        .attachments
        .iter()
        .filter(|attachment| attachment.kind == 1)
        .map(|attachment| {
            let slot = char::from(u8::try_from(attachment.mount)?);
            let tag = format!("[@{slot}]");
            let locator = find_flight_locator(carrier, &|name| name.starts_with(&tag))
                .with_context(|| format!("missing locator {tag} on role {role}"))?;
            let child = loader.load_attachment_model(attachment.resource_id)?;
            child.transform().borrow_mut().set_position(&Vec3::new(
                attachment.offset[0],
                attachment.offset[1],
                attachment.offset[2],
            ));
            match source {
                SocketedPropSource::Effect => play(&child, attachment.resource_id, 0)?,
                SocketedPropSource::Map if attachment.animation_id >= 0 => {
                    let (child_role, _) = loader.role_model_asset(attachment.resource_id)?;
                    if child_role.autoplays_attached_model() {
                        play(&child, attachment.resource_id, attachment.animation_id)?;
                    }
                }
                SocketedPropSource::Map => {}
            }
            Ok((locator, child))
        })
        .collect::<anyhow::Result<Vec<_>>>()?;
    play(carrier, role, 0)?;
    match source {
        SocketedPropSource::Effect => remove_rendering_geometry(carrier),
        SocketedPropSource::Map => {
            // Hide the socket helpers, not any unrelated geometry on the prop.
            for (locator, _) in &mounted {
                remove_rendering_geometry(locator);
            }
        }
    }
    for (locator, child) in mounted {
        locator.attach(child);
    }
    Ok(())
}

fn remove_rendering_geometry(entity: &ComRc<IEntity>) {
    entity.remove_component(IStaticMeshComponent::uuid());
    for child in entity.children() {
        remove_rendering_geometry(&child);
    }
}

fn load_skybox(
    loader: &AssetLoader,
    scene: &ComRc<IScene>,
    role: u32,
    height: Option<i32>,
) -> anyhow::Result<ComRc<IEntity>> {
    let (_, path) = loader.role_model_asset(role)?;
    let skybox = loader.load_model_fog_exempt(&path)?;
    model_root(&skybox)?
        .transform()
        .borrow_mut()
        .set_position(&Vec3::new(0.0, height.unwrap_or(-1600) as f32, 0.0));
    let component = SkyboxComponent::create(skybox.clone());
    skybox.add_component(
        ISkyboxComponent::uuid(),
        component.query_interface::<IComponent>().unwrap(),
    );
    scene.add_entity(skybox.clone());
    Ok(skybox)
}

fn sample_track(track: &[AnimKeyFrame], timestamp: f32) -> (&AnimKeyFrame, &AnimKeyFrame, f32) {
    if track.len() < 2 {
        let frame = &track[0];
        return (frame, frame, 0.0);
    }
    for pair in track.windows(2) {
        if timestamp <= pair[1].timestamp {
            let duration = (pair[1].timestamp - pair[0].timestamp).max(0.001);
            let fraction = ((timestamp - pair[0].timestamp) / duration).clamp(0.0, 1.0);
            return (&pair[0], &pair[1], fraction);
        }
    }
    let last = track.last().unwrap();
    (last, last, 0.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn camera_matrix_converts_renderware_axes_without_moving_eye() {
        let matrix = TitleScene::camera_matrix(
            Mat44::new_identity(),
            Vec3::new(1.0, 2.0, 3.0),
            Quaternion::new(0.0, 0.0, 0.0, 1.0),
        );
        assert_eq!(matrix[0][0], -1.0);
        assert_eq!(matrix[1][1], 1.0);
        assert_eq!(matrix[2][2], -1.0);
        assert_eq!([matrix[0][3], matrix[1][3], matrix[2][3]], [1.0, 2.0, 3.0]);
    }

    #[test]
    fn title_camera_keeps_native_view_window_on_resize() {
        let mut camera = radiance::scene::Camera::new();
        camera.set_perspective_vertical_half_tan(DEFAULT_VERTICAL_HALF_TAN);
        for aspect in [4.0 / 3.0, 16.0 / 10.0, 16.0 / 9.0] {
            camera.set_aspect(aspect);
            assert!((camera.projection_matrix()[0][0].recip() - 0.375 * aspect).abs() < 1e-5);
            assert!((camera.projection_matrix()[1][1].recip() - 0.375).abs() < 1e-5);
        }
    }

    #[test]
    fn lens_cues_apply_at_authored_times_and_can_restore_default() {
        let cues = [
            TitleLensCue {
                time: 0.5,
                multiplier: 1.25,
            },
            TitleLensCue {
                time: 2.0,
                multiplier: 1.0,
            },
        ];
        assert_eq!(lens_multiplier(&cues, 0.49), 1.0);
        assert_eq!(lens_multiplier(&cues, 0.5), 1.25);
        assert_eq!(lens_multiplier(&cues, 1.99), 1.25);
        assert_eq!(lens_multiplier(&cues, 2.0), 1.0);
    }

    #[test]
    fn timed_backdrop_waits_retires_and_repeats_on_the_effect_clock() {
        let timing = ModelEffectTiming {
            delay: 0.5,
            duration: 1.0,
            repeat: 2.0,
        };
        assert_eq!(timing.active_start(0.5), None);
        assert_eq!(timing.active_start(0.5002), Some(0.5));
        assert_eq!(timing.active_start(1.5), None);
        assert_eq!(timing.active_start(2.5), None);
        assert_eq!(timing.active_start(2.5002), Some(2.5));
        assert_eq!(timing.active_start(7.5), None);
        assert_eq!(timing.active_start(8.7), Some(8.5));
        assert_eq!(
            ModelEffectTiming {
                repeat: 0.0,
                ..timing
            }
            .active_start(2.5002),
            None
        );
    }
    #[test]
    fn title_sky_rot_is_two_tenths_degree_per_second() {
        let delta = title_sky_yaw_delta(2, 1.0);
        assert_eq!(title_sky_yaw_delta(0, 3.0), 0.0);
        assert!((title_sky_yaw_delta(-3, 2.0).to_degrees() + 0.6).abs() < 1e-6);
        assert!((delta.to_degrees() - 0.2).abs() < 1e-6);
    }

    #[test]
    fn parses_camera_dff_root_frame() {
        use fileformats::rwbs::ChunkType;

        fn chunk(ty: ChunkType, payload: &[u8]) -> Vec<u8> {
            let mut raw = ty.0.to_le_bytes().to_vec();
            raw.extend((payload.len() as u32).to_le_bytes());
            raw.extend(0x1c02002du32.to_le_bytes());
            raw.extend(payload);
            raw
        }

        let mut struct_payload = Vec::new();
        struct_payload.extend_from_slice(&3u32.to_le_bytes());
        for value in [
            1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 1102.0, 1335.0, 685.0,
        ] {
            struct_payload.extend_from_slice(&(value as f32).to_le_bytes());
        }
        struct_payload.extend_from_slice(&u32::MAX.to_le_bytes());
        struct_payload.extend_from_slice(&0u32.to_le_bytes());
        for (parent, position) in [(0i32, [0.0, 0.0, 0.0]), (1, [0.696, 8.115, -0.260])] {
            for value in [
                1.0,
                0.0,
                0.0,
                0.0,
                1.0,
                0.0,
                0.0,
                0.0,
                1.0,
                position[0],
                position[1],
                position[2],
            ] {
                struct_payload.extend_from_slice(&(value as f32).to_le_bytes());
            }
            struct_payload.extend_from_slice(&parent.to_le_bytes());
            struct_payload.extend_from_slice(&0u32.to_le_bytes());
        }

        let mut frames = chunk(ChunkType::STRUCT, &struct_payload);
        for _ in 0..3 {
            frames.extend(chunk(ChunkType::EXTENSION, &[]));
        }
        let mut clump = chunk(ChunkType::STRUCT, &[0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0]);
        clump.extend(chunk(ChunkType::FRAME_LIST, &frames));
        clump.extend(chunk(
            ChunkType::GEOMETRY_LIST,
            &chunk(ChunkType::STRUCT, &0u32.to_le_bytes()),
        ));
        clump.extend(chunk(ChunkType::STRUCT, &2u32.to_le_bytes()));
        clump.extend(chunk(ChunkType::CAMERA, &[]));
        clump.extend(chunk(ChunkType::EXTENSION, &[]));
        let raw = chunk(ChunkType::CLUMP, &clump);

        let camera = parse_camera_dff(&raw).unwrap();
        let matrix = camera.parent;
        assert_eq!(
            [matrix[0][3], matrix[1][3], matrix[2][3]],
            [1102.0, 1335.0, 685.0]
        );
        assert_eq!(matrix[2][2], 1.0);
        let pos = camera.local_position;
        assert_eq!([pos.x, pos.y, pos.z], [0.696, 8.115, -0.260]);
    }
}
