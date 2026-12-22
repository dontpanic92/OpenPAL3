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
        let map = Pal5Scene::load_with_prop_setup(&loader, map_name, |role, prop| {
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

#[cfg(test)]
fn camera_track_distance(track: &[AnimKeyFrame], expected: Vec3) -> f32 {
    track
        .first()
        .map(|frame| {
            let dx = frame.position.x - expected.x;
            let dy = frame.position.y - expected.y;
            let dz = frame.position.z - expected.z;
            dx * dx + dy * dy + dz * dz
        })
        .unwrap_or(f32::MAX)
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
    use fileformats::pal5::env::EnvFile;
    use fileformats::rwbs::extension::Extension;
    use fileformats::rwbs::{read_dff, uva::UvAnimDict};

    #[test]
    #[ignore = "requires PAL5Q_ASSET_PATH with a local PAL5Q installation"]
    fn installed_prequel_title_camera_tracks_the_harbor() {
        let root = std::env::var("PAL5Q_ASSET_PATH").unwrap();
        let vfs = super::super::create_menu_vfs(&root, GameType::PAL5Q);
        let table = vfs.read_to_end("/Config/SETable.tb").unwrap();
        let effect = title_composite(&table, TITLE_MAIN).unwrap();
        assert_eq!((effect.camera_role, effect.camera_clip), (13528, 0));
        let camera = "/Model/Effect/Camera/CAMW_BTHM_matou";
        let (parent, tracks) = prequel_camera_rig(
            parse_camera_dff(&vfs.read_to_end(format!("{camera}.dff")).unwrap()).unwrap(),
            load_anm(&vfs, format!("{camera}.anm")).unwrap(),
        )
        .unwrap();
        let initial = prequel_camera_matrix(&parent, &tracks, 0.0);
        for (row, expected) in [7754.71, 258.50, 2848.58].into_iter().enumerate() {
            assert!((initial[row][3] - expected).abs() < 0.1);
        }
        assert!((tracks[1].last().unwrap().timestamp - 66.667).abs() < 0.001);
        for (row, expected) in [0.21191, 0.20348, 0.95587].into_iter().enumerate() {
            assert!((-initial[row][2] - expected).abs() < 0.001);
        }
        for (time, forward) in [
            (8.0, [0.20545, 0.20348, 0.95728]),
            (14.0, [0.18245, 0.20348, 0.96193]),
        ] {
            let pose = prequel_camera_matrix(&parent, &tracks, time);
            for (row, expected) in forward.into_iter().enumerate() {
                assert!((-pose[row][2] - expected).abs() < 0.001);
                assert!((pose[row][3] - initial[row][3]).abs() < 0.1);
            }
        }
        let env = EnvFile::read(&vfs.read_to_end("/Map/jiemian/envinfo.env").unwrap()).unwrap();
        assert_eq!(env.skybox_asset_id(), Some(28001));
        let bloom = env.bloom.expect("Prequel harbor Glow");
        assert_eq!(bloom.blur_iterations, 5);
        assert_eq!(bloom.blend_color, [170., 102., 11.].map(|n| n / 255.));
        assert_eq!(bloom.threshold, [13. / 255.; 3]);
        assert!(vfs.exists(&"/Model/BuildingP5W/sky/_skybox_mingzhouhh.dff"));
        for (x, z) in [(0, 0), (0, 1), (1, 0), (1, 1)] {
            assert!(vfs.exists(&format!("/Map/jiemian/jiemian_{x}_{z}.mp")));
        }
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "requires PAL5Q_ASSET_PATH, Vulkan and OpenAL"]
    fn installed_prequel_bank_wall_uses_baked_gloss_and_authored_shadow_direction() {
        use radiance::components::mesh::StaticMeshComponent;
        use radiance::rendering::ShaderProgram;

        let root = std::env::var("PAL5Q_ASSET_PATH").expect("PAL5Q_ASSET_PATH");
        let vfs = super::super::create_menu_vfs(&root, GameType::PAL5Q);
        let mut platform = radiance::application::Platform::new();
        let engine = radiance::radiance::create_radiance_engine(&mut platform, Default::default())
            .expect("hidden rendering engine");
        let loader = AssetLoader::new(
            engine.rendering_component_factory(),
            Rc::new(vfs),
            GameType::PAL5Q,
        );
        let opening = Pal5Scene::load(&loader, "sn_mingzhou").unwrap();
        {
            let lighting = opening.scene.lighting();
            let shadow = lighting
                .sun_shadow_direction
                .expect("authored bank shadow direction");
            let sun = lighting.sun.unwrap().direction;
            for (actual, expected) in [shadow.x, shadow.y, shadow.z]
                .into_iter()
                .zip([0.1932074, 0.9702957, -0.1455922])
            {
                assert!((actual - expected).abs() < 0.00001);
            }
            assert!((sun.y - 0.7660444).abs() < 0.00001);
        }
        let bank = opening
            .scene
            .entities()
            .into_iter()
            .find(|entity| {
                entity
                    .name()
                    .to_ascii_lowercase()
                    .ends_with("/sn_mingzhou_qianzhuang.dff")
            })
            .expect("Mingzhou bank NOD prop");
        let mut pending = vec![bank];
        let mut matched_wall = false;
        while let Some(entity) = pending.pop() {
            pending.extend(entity.children());
            if let Some(mesh) = entity.get_component(IStaticMeshComponent::uuid()) {
                for geometry in mesh.inner::<StaticMeshComponent>().get_geometries().iter() {
                    if geometry.vertices.count() == 5146
                        && geometry
                            .material
                            .textures()
                            .iter()
                            .any(|texture| texture.name().eq_ignore_ascii_case("sn_xh_qz_qiang01"))
                    {
                        assert_eq!(
                            geometry.material.program(),
                            ShaderProgram::Pal5PrelitGloss,
                            "{}",
                            entity.name()
                        );
                        matched_wall = true;
                    }
                }
            }
        }
        assert!(matched_wall, "Mingzhou bank wall not found");
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "requires PAL5Q_ASSET_PATH, Vulkan and OpenAL"]
    fn installed_prequel_title_loads_camera_gulls_and_water() {
        use radiance::components::mesh::skinned_mesh::AnimationState;

        use crate::openpal5::profile::{TEST_PROFILE_DIR, retail_cycle_fixture};

        let _ = simple_logger::SimpleLogger::new()
            .with_level(log::LevelFilter::Warn)
            .init();
        let root = std::env::var("PAL5Q_ASSET_PATH").expect("PAL5Q_ASSET_PATH");
        let vfs = super::super::create_menu_vfs(&root, GameType::PAL5Q);
        let mut platform = radiance::application::Platform::new();
        let engine = radiance::radiance::create_radiance_engine(&mut platform, Default::default())
            .expect("hidden title rendering engine");
        let profile_root = std::env::temp_dir().join(format!(
            "yaobow-pal5q-harbor-profile-{}",
            std::process::id()
        ));
        std::fs::create_dir(&profile_root).unwrap();
        let save_dir = profile_root.join("Save");
        std::fs::create_dir(&save_dir).unwrap();
        let retail_profile = save_dir.join("global.sav");
        std::fs::write(&retail_profile, retail_cycle_fixture(2)).unwrap();
        let previous_profile = TEST_PROFILE_DIR.replace(Some(profile_root.clone()));
        let vfs = Rc::new(vfs);
        let mut title = TitleScene::load(
            vfs.clone(),
            engine.rendering_component_factory(),
            GameType::PAL5Q,
        )
        .unwrap();
        let mut harbor = super::super::harbor::HarborScript::load(
            &engine,
            vfs.clone(),
            title.scene.clone(),
            profile_root.to_str().unwrap(),
        )
        .unwrap();
        TEST_PROFILE_DIR.set(previous_profile);
        std::fs::remove_file(retail_profile).unwrap();
        std::fs::remove_dir(save_dir).unwrap();
        std::fs::remove_dir(profile_root).unwrap();
        let cast_positions = [
            [8092., 3445.],
            [7864., 3153.],
            [7936., 3107.],
            [7985., 3122.],
            [7760., 3202.],
            [7679., 3217.],
            [8133., 3470.],
        ];
        let positions: Vec<_> = title
            .scene
            .entities()
            .iter()
            .map(|entity| {
                let p = entity.transform().borrow().position();
                [p.x, p.z]
            })
            .collect();
        assert!(cast_positions.iter().any(|point| positions.contains(point)));
        assert!(
            !positions.contains(&[7384., 3364.]),
            "an imported later cycle must not stage the first-cycle dock worker"
        );
        harbor.assert_installed_callbacks();
        let loader = AssetLoader::new(engine.rendering_component_factory(), vfs, GameType::PAL5Q);
        crate::openpal5::model_effects::assert_installed_playback(
            &loader,
            [(
                loader.load_role_model(13581).unwrap(),
                [3922, 3921],
                Some(3944),
            )],
        );
        let sky = model_root(title.skybox.as_ref().unwrap()).unwrap();
        let offset = sky.transform().borrow().position();
        assert_eq!([offset.x, offset.y, offset.z], [0.0, -500.0, 0.0]);
        assert!(title.scene.lighting().fog.is_none());
        let fog = title
            .scene
            .lighting()
            .pal5_shadowed_world_fog
            .expect("shadowed harbor world fog");
        assert_eq!((fog.start, fog.end), (1100., 5000.));
        for (actual, native) in fog.color.into_iter().zip([0.47824, 0.30576, 0.42336]) {
            assert!((actual - native).abs() < 0.00001);
        }
        {
            let lighting = title.scene.lighting();
            let sun = lighting.sun.unwrap();
            let shadow = lighting
                .sun_shadow_direction
                .expect("separate retail harbor shadow direction");
            for (actual, expected) in [shadow.x, shadow.y, shadow.z].into_iter().zip([
                0.4731468,
                std::f32::consts::FRAC_1_SQRT_2,
                0.52548275,
            ]) {
                assert!((actual - expected).abs() < 0.00001);
            }
            for (actual, expected) in lighting
                .ambient
                .into_iter()
                .chain(sun.color)
                .zip([0.527059, 0.476863, 0.307451, 0.927843, 0.846274, 0.601569])
            {
                assert!((actual - expected).abs() < 0.00001);
            }
            let (prelit_ambient, prelit_sun) = lighting
                .pal5_prelit_colors
                .expect("unscaled RenderWare harbor colors");
            for (actual, expected) in prelit_ambient
                .into_iter()
                .chain(prelit_sun)
                .zip([0.658824, 0.596078, 0.384314, 0.713726, 0.650980, 0.462745])
            {
                assert!((actual - expected).abs() < 0.00001);
            }
            // Retail static gloss negates its incoming-light vertex constant c11.
            for (actual, incoming) in [sun.direction.x, sun.direction.y, sun.direction.z]
                .into_iter()
                .zip([-0.59080726, -0.46947157, -0.65615797])
            {
                assert!((actual + incoming).abs() < 0.00001);
            }
        }
        for (main, vertical) in [(false, 0.6375), (true, 0.80625)] {
            title.update_effects(main, 1.0);
            for aspect in [4.0 / 3.0, 16.0 / 9.0] {
                title.scene.camera_mut().set_aspect(aspect);
                let camera = title.scene.camera();
                let matrix = camera.projection_matrix();
                assert!((matrix[1][1].abs().recip() - vertical).abs() < 0.0001);
                assert!((matrix[0][0].abs().recip() - vertical * aspect).abs() < 0.0001);
                assert_eq!(camera.near_clip(), 10.0);
                assert_eq!(camera.far_clip(), 5000.0);
            }
        }
        let pier = title
            .scene
            .entities()
            .into_iter()
            .find(|entity| {
                entity
                    .name()
                    .to_ascii_lowercase()
                    .ends_with("/jz_mingzhou_matou.dff")
            })
            .expect("Prequel title pier");
        let mut pier_entities = vec![pier];
        let mut has_static_gloss = false;
        while let Some(entity) = pier_entities.pop() {
            pier_entities.extend(entity.children());
            if let Some(mesh) = entity.get_component(IStaticMeshComponent::uuid()) {
                has_static_gloss |= mesh
                    .inner::<radiance::components::mesh::StaticMeshComponent>()
                    .get_geometries()
                    .iter()
                    .any(|geometry| {
                        geometry.material.program()
                            == radiance::rendering::ShaderProgram::StaticVertexGloss
                    });
            }
        }
        assert!(has_static_gloss, "Prequel pier must use static gloss");
        let water = title
            .scene
            .entities()
            .into_iter()
            .find(|entity| entity.name() == "PAL5_WATER_0_132")
            .unwrap();
        let mesh = water.get_component(IStaticMeshComponent::uuid()).unwrap();
        let geometry = mesh
            .inner::<radiance::components::mesh::StaticMeshComponent>()
            .get_geometries();
        let positions = geometry[0].vertices.to_position_vec();
        let bounds = |coordinate: fn(&Vec3) -> f32| {
            positions
                .iter()
                .map(coordinate)
                .fold([f32::INFINITY, f32::NEG_INFINITY], |[min, max], value| {
                    [min.min(value), max.max(value)]
                })
        };
        for (actual, expected) in bounds(|p| p.x)
            .into_iter()
            .chain(bounds(|p| p.z))
            .zip([-10125.0, 10125.0, -8100.0, 8100.0])
        {
            assert!((actual - expected).abs() < 0.01, "{actual} != {expected}");
        }
        let material = &geometry[0].material;
        let textures = material.textures();
        assert_eq!(textures[0].name(), "/Texture/shader/wavesbump0.tga");
        assert_eq!(textures[1].name(), "/Texture/shader/mask9.dds");
        assert!(textures.iter().all(|texture| texture.is_loaded()));
        assert_eq!(&material.params().emissive[..3], &[3.8, 1.6, 1.6]);

        let carrier = title
            .scene
            .entities()
            .into_iter()
            .find(|entity| entity.name().ends_with("/EXY_HJ_hoqx01.dff"))
            .unwrap();
        let nod = loader.load_map_nod(loader.map_name(9999).unwrap()).unwrap();
        let placement = nod
            .nodes
            .iter()
            .find(|node| node.asset_id == 13122)
            .unwrap();
        let position = carrier.transform().borrow().position();
        assert_eq!([position.x, position.y, position.z], placement.position);
        let birds: Vec<_> = loader.index[&placement.asset_id]
            .attachments
            .iter()
            .filter(|attachment| attachment.kind == 1)
            .map(|attachment| {
                let slot = char::from(u8::try_from(attachment.mount).unwrap());
                let tag = format!("[@{slot}]");
                let locator =
                    find_flight_locator(&carrier, &|name| name.starts_with(&tag)).unwrap();
                let (_, path) = loader.role_model_asset(attachment.resource_id).unwrap();
                let path = format!("/Model/{}", path.replace('\\', "/"));
                let bird = locator
                    .children()
                    .into_iter()
                    .find(|child| child.name() == path)
                    .unwrap();
                let armature = bird
                    .get_component(IArmatureComponent::uuid())
                    .unwrap()
                    .query_interface::<IArmatureComponent>()
                    .unwrap();
                assert_eq!(armature.animation_state(), AnimationState::Playing);
                bird
            })
            .collect();
        assert_eq!(birds.len(), 9);
        let mut helpers = vec![carrier];
        while let Some(entity) = helpers.pop() {
            if birds
                .iter()
                .any(|bird| bird.ptr_value() == entity.ptr_value())
            {
                continue;
            }
            assert!(
                entity.get_component(IStaticMeshComponent::uuid()).is_none(),
                "visible carrier helper: {}",
                entity.name()
            );
            helpers.extend(entity.children());
        }
        title.scene.load();
        title.scene.update(0.01);
        for bird in &birds {
            use radiance::rendering::{BlendMode, CullMode, DepthMode, ShaderProgram};

            let mut entities = vec![bird.clone()];
            let mut draws = 0;
            while let Some(entity) = entities.pop() {
                entities.extend(entity.children());
                if let Some(rendering) = entity.get_rendering_component() {
                    for object in rendering.render_objects() {
                        let material = object.as_vulkan().unwrap().material();
                        assert_eq!(material.key().cull, CullMode::None, "{}", bird.name());
                        assert_eq!(material.key().blend, BlendMode::AlphaBlend);
                        assert_eq!(material.key().depth, DepthMode::TestWriteLessEqual);
                        assert_eq!(material.params().alpha_ref, 199.5 / 255.0);
                        assert_eq!(material.key().program, ShaderProgram::Pal5SkinLit);
                        assert_eq!(material.params().pal5_skin_alpha_split, None);
                        draws += 1;
                    }
                }
            }
            assert!(draws > 0, "{} has no render objects", bird.name());
        }
        let initial: Vec<_> = birds
            .iter()
            .map(|bird| bird.world_transform().position())
            .collect();
        title.scene.update(0.5);
        for (bird, initial) in birds.iter().zip(initial) {
            assert!(Vec3::sub(&bird.world_transform().position(), &initial).norm2() > 0.001);
        }
        title.scene.unload();
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "requires PAL5_ASSET_PATH, Vulkan and OpenAL; renders only to a hidden owned window"]
    fn installed_title_lighting_and_crane_formations_match_original() {
        let root = std::env::var("PAL5_ASSET_PATH").expect("PAL5_ASSET_PATH");
        let vfs = crate::openpal5::start_menu::create_menu_vfs(&root, shared::GameType::PAL5);
        let mut platform = radiance::application::Platform::new();
        let engine = radiance::radiance::create_radiance_engine(&mut platform, Default::default())
            .expect("hidden title rendering engine");
        super::super::verify_installed_menu_uploads(&vfs, engine.rendering_component_factory());
        let mut title =
            TitleScene::load_pal5(Rc::new(vfs), engine.rendering_component_factory()).unwrap();
        let fog = title.scene.lighting().fog.expect("native title fog");
        let sky = model_root(title.skybox.as_ref().expect("map-authored title sky")).unwrap();
        assert_eq!(sky.transform().borrow().position().y, -1600.);
        assert_eq!(title.sky_rotation, 2);
        assert!((fog.start - 150.).abs() < 0.001);
        assert!((fog.end - 3600.).abs() < 0.001);
        for (actual, native) in fog.color.into_iter().zip([0.32928, 0.392, 0.59584]) {
            assert!((actual - native).abs() < 0.001);
        }
        let mut circle_materials = 0;
        let mut cloud_materials = 0;
        let mut gloss_materials = 0;
        let mut prelit_gloss_materials = 0;
        let mut normal_materials = 0;
        assert_eq!(
            title
                .scene
                .lighting()
                .pal5_unshadowed
                .unwrap()
                .gloss_specular,
            0.5
        );
        for entity in title.scene.visible_entities() {
            let Some(component) = entity.get_component(IStaticMeshComponent::uuid()) else {
                continue;
            };
            for geometry in component
                .inner::<radiance::components::mesh::StaticMeshComponent>()
                .get_geometries()
                .iter()
            {
                use radiance::rendering::{CullMode, DepthMode, ShaderProgram};
                let expected_cull = match geometry.material.program() {
                    ShaderProgram::TexturedDualUv => {
                        circle_materials += 1;
                        CullMode::None
                    }
                    ShaderProgram::Pal4Effect => {
                        cloud_materials += 1;
                        CullMode::Back
                    }
                    ShaderProgram::StaticVertexGloss => {
                        gloss_materials += 1;
                        assert_eq!(geometry.material.depth(), DepthMode::TestWriteLessEqual);
                        continue;
                    }
                    ShaderProgram::Pal5PrelitGloss => {
                        prelit_gloss_materials += 1;
                        assert_eq!(geometry.material.depth(), DepthMode::TestOnlyLessEqual);
                        assert_eq!(geometry.material.cull(), CullMode::Back);
                        assert_eq!(geometry.material.params().alpha_ref, 49.5 / 255.);
                        continue;
                    }
                    ShaderProgram::Pal5RigidNormalLit => {
                        normal_materials += 1;
                        let [specular, exponent, ..] = geometry.material.params().ambient;
                        assert!((specular - 0.3).abs() < 0.00001);
                        assert_eq!(exponent, 32.);
                        continue;
                    }
                    ShaderProgram::TexturedDynamicLit | ShaderProgram::Pal5NormalLit => {
                        panic!("title material retained gameplay shading");
                    }
                    _ => continue,
                };
                assert!(matches!(
                    geometry.material.depth(),
                    DepthMode::TestOnly | DepthMode::TestOnlyLessEqual
                ));
                assert_eq!(geometry.material.cull(), expected_cull);
            }
        }
        assert!(circle_materials > 0);
        assert_eq!(cloud_materials, 13);
        assert_eq!(gloss_materials, 41);
        assert_eq!(prelit_gloss_materials, 6);
        assert_eq!(normal_materials, 90);
        let is_crane = |model: &&TimedBackdropModel| model.spec.model_id == 7003;
        assert_eq!(title.model_effects.iter().filter(is_crane).count(), 4);
        for model in title.model_effects.iter().filter(is_crane) {
            for tag in [
                "[@1]cankao01",
                "[@2]cankao02",
                "[@3]cankao03",
                "[@4]cankao04",
                "[@6]cankao06",
                "[@7]cankao07",
            ] {
                let locator = find_flight_locator(&model.entity, &|name| name == tag).unwrap();
                assert_eq!(
                    locator.children().len(),
                    if tag == "[@7]cankao07" { 2 } else { 1 }
                );
            }
        }
        engine.scene_manager().push_scene(title.scene.clone());
        let early = title
            .model_effects
            .iter()
            .filter(is_crane)
            .min_by(|a, b| a.timing.delay.total_cmp(&b.timing.delay))
            .unwrap();
        let carrier = early.entity.clone();
        let early = early.timing;
        let carrier_active = || {
            assert_eq!(carrier.visible(), carrier.enabled());
            carrier.visible()
        };
        title.update_effects(false, 0.0);
        assert!(!carrier_active());
        title.update_effects(false, early.delay);
        assert!(carrier_active());
        title.update_effects(true, 0.0);
        assert!(!carrier_active());
        {
            let camera = title.scene.camera();
            assert!((camera.projection_matrix()[1][1].recip() - 0.375).abs() < 0.0001);
            assert_eq!((camera.near_clip(), camera.far_clip()), (10.0, 5000.0));
        }

        // Original active-hierarchy samples, at the time recovered from its root keyframe.
        let native_time = 1.2571406;
        let spawn_overshoot = 0.001;
        title.update_effects(true, early.delay + spawn_overshoot - INITIAL_EFFECT_STEP);
        assert!(carrier_active());
        title.update(native_time);
        engine.update(native_time - spawn_overshoot);
        for (tag, position) in [
            ("[@1]cankao01", [-764.37604, 1790.0314, 1385.2034]),
            ("[@4]cankao04", [-901.17426, 1786.5018, 1918.3625]),
            ("[@7]cankao07", [-553.81195, 1831.5947, 883.14844]),
        ] {
            let locator = find_flight_locator(&carrier, &|name| name == tag).unwrap();
            let bird = locator.children().into_iter().next().unwrap();
            let mut entities = vec![bird.clone()];
            let mut draws = 0;
            while let Some(entity) = entities.pop() {
                entities.extend(entity.children());
                if let Some(rendering) = entity.get_rendering_component() {
                    for object in rendering.render_objects() {
                        use radiance::rendering::{CullMode, DepthMode, ShaderProgram};
                        let material = object.as_vulkan().unwrap().material();
                        assert_eq!(material.key().program, ShaderProgram::Pal5SkinLit);
                        assert_eq!(material.key().cull, CullMode::None);
                        assert_eq!(material.key().depth, DepthMode::TestWriteLessEqual);
                        assert_eq!(material.params().alpha_ref, 199.5 / 255.);
                        draws += 1;
                    }
                }
            }
            assert_eq!(draws, 1, "{tag} crane");
            let world = model_root(&bird).unwrap().world_transform();
            for axis in 0..3 {
                assert!(
                    (world.matrix()[axis][3] - position[axis]).abs() < 0.05,
                    "{tag}: {:?} != {position:?}",
                    world.matrix()
                );
            }
            for (row, values) in [
                [0.50158924, 0.0047705336, 1.0901381],
                [0.10849133, 1.1938194, -0.05514278],
                [-1.0847367, 0.121607274, 0.4985718],
            ]
            .into_iter()
            .enumerate()
            {
                for (column, expected) in values.into_iter().enumerate() {
                    assert!((world.matrix()[row][column] - expected).abs() < 0.0002);
                }
            }
        }
        title.update_effects(true, native_time - spawn_overshoot);
        let mut saw_expiry = false;
        let mut saw_repeat = false;
        let capture_dir = std::env::var_os("PAL5_TITLE_CAPTURE_DIR");
        for sample in 0..=260 {
            if sample > 0 {
                title.update_effects(true, 0.5);
                title.update(0.5);
                if capture_dir.is_some() {
                    engine.update(0.5);
                } else {
                    title.scene.update(0.5);
                }
            }
            let age = early.delay + native_time + sample as f32 * 0.5;
            let present = carrier_active();
            if age >= early.delay + early.duration && age < early.delay + early.repeat {
                assert!(!present, "first flight did not retire at effect age {age}");
                saw_expiry = true;
            } else if age > early.delay + early.repeat + MODEL_EFFECT_START_EPSILON
                && age < early.delay + early.repeat + early.duration
            {
                assert!(present, "second flight did not spawn at effect age {age}");
                saw_repeat = true;
            }
            for model in title
                .model_effects
                .iter()
                .filter(is_crane)
                .filter(|model| model.entity.visible())
            {
                let locator =
                    find_flight_locator(&model.entity, &|name| name == "[@1]cankao01").unwrap();
                let bird = locator.children().into_iter().next().unwrap();
                let mesh_root = model_root(&bird).unwrap();
                let expected = locator.world_transform().matrix().clone();
                let actual = mesh_root.world_transform();
                for row in 0..4 {
                    for column in 0..4 {
                        assert!(
                            (actual.matrix()[row][column] - expected[row][column]).abs() < 0.001
                        );
                    }
                }
            }
            if let Some(directory) = &capture_dir {
                if sample % 20 != 0 && !(68..=94).contains(&sample) {
                    continue;
                }
                let frame = engine
                    .rendering_engine()
                    .borrow_mut()
                    .capture_last_frame()
                    .unwrap();
                image::save_buffer(
                    std::path::Path::new(directory).join(format!(
                        "scene-{:06.2}.png",
                        native_time + sample as f32 * 0.5
                    )),
                    &frame.rgba,
                    frame.width,
                    frame.height,
                    image::ColorType::Rgba8,
                )
                .unwrap();
            }
        }
        assert!(saw_expiry && saw_repeat);

        let wave = |title: &TitleScene, timed| {
            title
                .model_effects
                .iter()
                .position(|model| model.spec.model_id == 10356 && model.timing.is_timed() == timed)
                .expect("authored main-phase wave layer")
        };
        let steady = wave(&title, false);
        let pulsing = wave(&title, true);
        let timing = title.model_effects[pulsing].timing;
        title.update_effects(false, 0.);
        assert!(!title.model_effects[steady].entity.visible());
        assert!(!title.model_effects[pulsing].entity.visible());
        title.update_effects(true, 0.);
        assert!(title.model_effects[steady].entity.visible());
        assert_eq!(
            title.model_effects[steady].color,
            Some([255, 255, 255, 155])
        );
        assert!(!title.model_effects[pulsing].entity.visible());
        title.update_effects(
            true,
            timing.delay + timing.duration / 2. - INITIAL_EFFECT_STEP,
        );
        let crest = &title.model_effects[pulsing];
        assert!(crest.entity.visible());
        let [r, g, b, alpha] = crest.color.unwrap();
        assert_eq!([r, g, b], [255; 3]);
        assert!(alpha.abs_diff(155) <= 1);
        assert!(crest.colored_meshes.iter().any(|mesh| match mesh {
            BackdropColorMesh::Skinned(mesh) => {
                mesh.inner::<SkinnedMeshComponent>().color_override() == crest.color
            }
            BackdropColorMesh::Static(_) => false,
        }));
        title.update_effects(true, timing.repeat - timing.duration / 2. + 0.01);
        assert_eq!(
            title.model_effects[pulsing].active_start,
            Some(timing.delay + timing.repeat)
        );
        assert!(title.model_effects[pulsing].color.unwrap()[3] < 2);
    }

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

    #[test]
    #[ignore = "requires PAL5_ASSET_PATH to point at a local PAL5 installation"]
    fn parses_installed_camera_dff_parent_transform() {
        let root = std::env::var("PAL5_ASSET_PATH").expect("PAL5_ASSET_PATH");
        let vfs = crate::openpal5::start_menu::create_menu_vfs(&root, shared::GameType::PAL5);
        let raw = vfs.read_to_end("/Model/load/jiemianxiangji.dff").unwrap();
        let matrix = parse_camera_dff(&raw).unwrap().parent;
        let position = [matrix[0][3], matrix[1][3], matrix[2][3]];
        assert!((position[0] - 1102.632).abs() < 0.01);
        assert!((position[1] - 1335.218).abs() < 0.01);
        assert!((position[2] - 685.831).abs() < 0.01);
    }

    #[test]
    #[ignore = "requires PAL5_ASSET_PATH to point at a local PAL5 installation"]
    fn installed_title_environment_matches_original_lighting() {
        let root = std::env::var("PAL5_ASSET_PATH").expect("PAL5_ASSET_PATH");
        let vfs = crate::openpal5::start_menu::create_menu_vfs(&root, shared::GameType::PAL5);
        let environment =
            EnvFile::read(&vfs.read_to_end("/Map/jiemian/envinfo.env").unwrap()).unwrap();
        assert_eq!(environment.skybox_asset_id(), Some(2023));
        assert_eq!(environment.skybox_height, Some(-1600));
        assert!((environment.ambient[0] - 0.470588).abs() < 0.001);
        assert!((environment.sun_color[0] - 0.729412).abs() < 0.001);
        let sun = title_sun_direction(environment.sun_azimuth_deg, environment.sun_elevation_deg);
        for (actual, expected) in [
            (sun.x, 0.16604574),
            (sun.y, 0.60181499),
            (sun.z, 0.78118348),
        ] {
            assert!((actual - expected).abs() < 1e-5);
        }
        let bloom = environment.bloom.expect("jiemian bloom");
        assert_eq!(bloom.blur_iterations, 1);
        assert!((bloom.blend_color[0] - 0.05098).abs() < 0.001);
        assert!((bloom.threshold[0] - 0.12549).abs() < 0.001);
    }

    #[test]
    #[ignore = "requires PAL5_ASSET_PATH to point at a local PAL5 installation"]
    fn installed_title_circle_retains_both_uv_channels_and_mask_animation() {
        use shared::loaders::{Pal5TextureResolver, TextureResolver};

        let root = std::env::var("PAL5_ASSET_PATH").expect("PAL5_ASSET_PATH");
        let vfs = crate::openpal5::start_menu::create_menu_vfs(&root, shared::GameType::PAL5);
        let dff = read_dff(&vfs.read_to_end("/Model/load/jiemiantexiao.dff").unwrap()).unwrap();
        let geometry = &dff[0].geometries[0];
        assert_eq!(geometry.texcoord_sets.len(), 2);
        let material = &geometry.materials[0];
        assert_eq!(material.texture.as_ref().unwrap().name, "saomiaoguang");
        assert_eq!(
            material.dual_uv_texture.as_ref().unwrap().name,
            "xingxiangtu"
        );
        assert_eq!(material.dual_uv_blend, Some([2, 2]));
        assert!(material.lightmap.is_none());
        assert!(material.userdata_name.is_some());
        let circle = Pal5TextureResolver
            .resolve_texture(
                &vfs,
                std::path::Path::new("/Model/load/jiemiantexiao.dff"),
                "xingxiangtu",
            )
            .expect("title circle resolves outside the title's own texture directory");
        assert_eq!(
            circle,
            vfs.read_to_end("/Texture/Effect/Environment/xingxiangtu.dds")
                .unwrap()
        );
    }

    #[test]
    #[ignore = "requires PAL5_ASSET_PATH to point at a local PAL5 installation"]
    fn installed_title_animations_share_original_camera_duration() {
        let root = std::env::var("PAL5_ASSET_PATH").expect("PAL5_ASSET_PATH");
        let vfs = crate::openpal5::start_menu::create_menu_vfs(&root, shared::GameType::PAL5);
        for (path, expected_tracks) in [
            ("/Model/load/jiemian.anm", 17),
            ("/Model/load/jiemianyun.anm", 17),
            ("/Model/load/jiemianxiangji.anm", 2),
        ] {
            let tracks = load_anm(&vfs, path).unwrap();
            assert!(!tracks.is_empty(), "{path} has no tracks");
            assert_eq!(tracks.len(), expected_tracks, "{path} track count");
            let duration = tracks
                .iter()
                .filter_map(|track| track.last())
                .map(|frame| frame.timestamp)
                .fold(0.0f32, f32::max);
            assert!((duration - 116.66667).abs() < 0.01, "{path}: {duration}");
        }
    }

    #[test]
    #[ignore = "diagnostic for a local PAL5 install; requires PAL5_ASSET_PATH"]
    fn reports_installed_title_model_animation_bindings() {
        let root = std::env::var("PAL5_ASSET_PATH").expect("PAL5_ASSET_PATH");
        let vfs = crate::openpal5::start_menu::create_menu_vfs(&root, shared::GameType::PAL5);
        for stem in ["jiemian", "jiemianyun", "jiemiantexiao"] {
            let dff_path = format!("/Model/load/{stem}.dff");
            let chunks = read_dff(&vfs.read_to_end(&dff_path).unwrap()).unwrap();
            let clump = &chunks[0];
            let names: Vec<_> = clump
                .frames
                .iter()
                .enumerate()
                .map(|(index, frame)| {
                    (
                        index,
                        frame.name().unwrap_or_default(),
                        frame.parent,
                        frame.hanim_plugin().map(|plugin| plugin.header.id),
                    )
                })
                .collect();
            eprintln!(
                "{stem}: frames={}, atomics={}, geometries={}, hierarchy={names:?}",
                clump.frames.len(),
                clump.atomics.len(),
                clump.geometries.len()
            );
            let materials: Vec<_> = clump
                .geometries
                .iter()
                .flat_map(|geometry| &geometry.materials)
                .map(|material| {
                    (
                        material.color >> 24,
                        material
                            .texture
                            .as_ref()
                            .map(|texture| (texture.name.clone(), texture.mask_name.clone())),
                        material.userdata_name.clone(),
                    )
                })
                .collect();
            eprintln!("{stem} materials={materials:?}");
            let atomics: Vec<_> = clump
                .atomics
                .iter()
                .map(|atomic| {
                    let frame = &clump.frames[atomic.frame as usize];
                    let prt = frame.extensions().iter().find_map(|extension| {
                        let Extension::UserDataPlugin(plugin) = extension else {
                            return None;
                        };
                        plugin
                            .data()
                            .get("prt")
                            .and_then(|values| values.first())
                            .and_then(|value| value.get_string())
                    });
                    (atomic.frame, atomic.geometry, prt)
                })
                .collect();
            eprintln!("{stem} atomic bindings={atomics:?}");
            if let Ok(tracks) = load_anm(&vfs, format!("/Model/load/{stem}.anm")) {
                let durations: Vec<_> = tracks
                    .iter()
                    .map(|track| track.last().map(|frame| frame.timestamp).unwrap_or(0.0))
                    .collect();
                eprintln!(
                    "{stem}.anm: tracks={}, durations={durations:?}",
                    tracks.len()
                );
            }
            let uva_path = format!("/Model/load/{stem}.uva");
            if let Ok(bytes) = vfs.read_to_end(&uva_path) {
                let dict = UvAnimDict::read_from_bytes(&bytes).unwrap();
                let animations: Vec<_> = dict
                    .animations
                    .iter()
                    .map(|anim| {
                        (
                            anim.name.clone(),
                            anim.duration,
                            anim.num_frames,
                            anim.raw_keyframes
                                .chunks_exact(4)
                                .map(|bytes| f32::from_le_bytes(bytes.try_into().unwrap()))
                                .collect::<Vec<_>>(),
                        )
                    })
                    .collect();
                eprintln!("{stem}.uva: {animations:?}");
            }
        }
        let feixing = read_dff(&vfs.read_to_end("/Model/load/feixing.dff").unwrap()).unwrap();
        let prts: Vec<_> = feixing[0]
            .frames
            .iter()
            .filter_map(|frame| {
                frame.extensions().iter().find_map(|extension| {
                    let Extension::UserDataPlugin(plugin) = extension else {
                        return None;
                    };
                    let values = plugin.data().get("prt")?;
                    values.first().and_then(|value| value.get_string())
                })
            })
            .collect();
        eprintln!("feixing prt tags={prts:?}");
        let raw = vfs.read_to_end("/Model/load/jiemianxiangji.dff").unwrap();
        let camera_dff = parse_camera_dff(&raw).unwrap();
        let tracks = load_anm(&vfs, "/Model/load/jiemianxiangji.anm").unwrap();
        let keys: Vec<_> = tracks
            .iter()
            .map(|track| {
                (
                    track.len(),
                    track.last().map(|frame| frame.timestamp).unwrap_or(0.0),
                    track.first().map(|frame| frame.position).unwrap(),
                )
            })
            .collect();
        eprintln!(
            "jiemianxiangji local_camera={:?}, tracks={keys:?}",
            camera_dff.local_position
        );
        let selected = tracks
            .iter()
            .min_by(|left, right| {
                camera_track_distance(left, camera_dff.local_position)
                    .total_cmp(&camera_track_distance(right, camera_dff.local_position))
            })
            .unwrap();
        assert!(
            camera_track_distance(selected, camera_dff.local_position) < 0.001,
            "no ANM track begins at the camera DFF local position"
        );
    }

    #[test]
    #[ignore = "requires PAL5_ASSET_PATH to point at a local PAL5 installation"]
    fn installed_title_uv_animations_bind_to_dff_materials() {
        let root = std::env::var("PAL5_ASSET_PATH").expect("PAL5_ASSET_PATH");
        let vfs = crate::openpal5::start_menu::create_menu_vfs(&root, shared::GameType::PAL5);
        for stem in ["jiemianyun", "jiemiantexiao"] {
            let clumps =
                read_dff(&vfs.read_to_end(format!("/Model/load/{stem}.dff")).unwrap()).unwrap();
            let dict = UvAnimDict::read_from_bytes(
                &vfs.read_to_end(format!("/Model/load/{stem}.uva")).unwrap(),
            )
            .unwrap();
            assert!(!dict.animations.is_empty(), "{stem}");
            for animation in &dict.animations {
                assert!(
                    clumps
                        .iter()
                        .flat_map(|clump| &clump.geometries)
                        .any(|geometry| {
                            geometry.materials.iter().any(|material| {
                                material.userdata_name.as_deref() == Some(animation.name.as_str())
                            })
                        }),
                    "{stem}: no material binds UV animation {}",
                    animation.name,
                );
            }
        }
    }

    #[test]
    #[ignore = "diagnostic for a local PAL5 install; requires PAL5_ASSET_PATH"]
    fn reports_title_geometry_in_world_space() {
        let root = std::env::var("PAL5_ASSET_PATH").expect("PAL5_ASSET_PATH");
        let vfs = crate::openpal5::start_menu::create_menu_vfs(&root, shared::GameType::PAL5);
        let chunks = read_dff(&vfs.read_to_end("/Model/load/jiemian.dff").unwrap()).unwrap();
        let clump = &chunks[0];
        let mut matrices = Vec::new();
        for frame in &clump.frames {
            let mut local = Mat44::new_identity();
            for row in 0..3 {
                local[row][0] = [frame.right.x, frame.right.y, frame.right.z][row];
                local[row][1] = [frame.up.x, frame.up.y, frame.up.z][row];
                local[row][2] = [frame.at.x, frame.at.y, frame.at.z][row];
                local[row][3] = [frame.pos.x, frame.pos.y, frame.pos.z][row];
            }
            if frame.parent < 0 {
                local[0][3] = 100.0;
                local[1][3] = 200.0;
                local[2][3] = 300.0;
                matrices.push(local);
            } else {
                matrices.push(Mat44::multiplied(&matrices[frame.parent as usize], &local));
            }
        }
        let camera_raw = vfs.read_to_end("/Model/load/jiemianxiangji.dff").unwrap();
        let mut camera_parent = parse_camera_dff(&camera_raw).unwrap().parent;
        camera_parent[0][3] += 100.0;
        camera_parent[1][3] += 200.0;
        camera_parent[2][3] += 300.0;
        let tracks = load_anm(&vfs, "/Model/load/jiemianxiangji.anm").unwrap();
        let camera_track = &tracks[0];
        let camera_frame = camera_track.first().unwrap();
        let camera =
            TitleScene::camera_matrix(camera_parent, camera_frame.position, camera_frame.rotation);
        let eye = Vec3::new(camera[0][3], camera[1][3], camera[2][3]);
        let forward = Vec3::new(-camera[0][2], -camera[1][2], -camera[2][2]);
        for (index, atomic) in clump.atomics.iter().enumerate() {
            let geometry = &clump.geometries[atomic.geometry as usize];
            let sphere = &geometry.morph_targets[0];
            let point = Vec3::new(
                sphere.bounding_sphere_x,
                sphere.bounding_sphere_y,
                sphere.bounding_sphere_z,
            );
            let world_matrix = &matrices[atomic.frame as usize];
            let world = Vec3::new(
                world_matrix[0][0] * point.x
                    + world_matrix[0][1] * point.y
                    + world_matrix[0][2] * point.z
                    + world_matrix[0][3],
                world_matrix[1][0] * point.x
                    + world_matrix[1][1] * point.y
                    + world_matrix[1][2] * point.z
                    + world_matrix[1][3],
                world_matrix[2][0] * point.x
                    + world_matrix[2][1] * point.y
                    + world_matrix[2][2] * point.z
                    + world_matrix[2][3],
            );
            let to = Vec3::sub(&world, &eye);
            let dot = Vec3::dot(&forward, &Vec3::normalized(&to));
            eprintln!(
                "atomic={index} frame={} sphere={world:?} radius={} camera_dist={:.2} forward_dot={dot:.3}",
                atomic.frame,
                sphere.radius,
                (to.x * to.x + to.y * to.y + to.z * to.z).sqrt()
            );
            assert!(dot > 0.0, "atomic {index} is behind the title camera");
        }
    }
}
