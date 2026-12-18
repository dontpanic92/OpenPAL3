use std::rc::Rc;

use common::store_ext::StoreExt2;
use crosscom::ComRc;
use mini_fs::MiniFs;
use radiance::comdef::{
    IArmatureComponent, IArmatureComponentExt, IComponent, IEntity, IEntityExt, IScene,
    ISkyboxComponent, IStaticMeshComponent,
};
use radiance::components::mesh::skinned_mesh::AnimKeyFrame;
use radiance::components::skybox::SkyboxComponent;
use radiance::math::{Mat44, Quaternion, Vec3};
use radiance::rendering::ComponentFactory;
use radiance::scene::{Bloom, CoreScene, DirectionalLight, Fog, ISceneExt, SceneLighting};
use shared::loaders::anm::load_anm;
use shared::openpal5::asset_loader::AssetLoader;

pub struct TitleScene {
    pub scene: ComRc<IScene>,
    camera_parent: Mat44,
    camera: Vec<AnimKeyFrame>,
    skybox: Option<ComRc<IEntity>>,
    pending_flights: Vec<(f32, ComRc<IEntity>)>,
    elapsed: f32,
}

struct CameraDff {
    parent: Mat44,
    local_position: Vec3,
}

impl TitleScene {
    pub fn load(vfs: Rc<MiniFs>, component_factory: Rc<dyn ComponentFactory>) -> Option<Self> {
        let loader = AssetLoader::new_for_title(component_factory, vfs.clone());
        let scene = CoreScene::create();
        if let Err(error) = load_title_model(
            &loader,
            &scene,
            "load/jiemian.dff",
            Some("load/jiemian.anm"),
            Vec3::new(100.0, 200.0, 300.0),
        ) {
            log::warn!("PAL5 title scene: base model unavailable: {error}");
            return None;
        }
        if let Err(error) = load_title_model(
            &loader,
            &scene,
            "load/jiemianyun.dff",
            Some("load/jiemianyun.anm"),
            Vec3::new(100.0, 210.0, 320.0),
        ) {
            log::warn!("PAL5 title scene: animated clouds unavailable: {error}");
        }
        if let Err(error) = load_title_model(
            &loader,
            &scene,
            "load/jiemiantexiao.dff",
            None,
            Vec3::new(410.0, 2090.0, -250.0),
        ) {
            log::warn!("PAL5 title scene: secondary effect unavailable: {error}");
        }
        let mut pending_flights = vec![];
        // Native title instances share the flight clip but have staggered starts and placements.
        for (position, yaw, scale, delay) in [
            (Vec3::new(-100., 1820., 1300.), -30f32, 1.2, 0.),
            (Vec3::new(620., 1540., 1600.), -60., 1., 1.6),
            (Vec3::new(550., 1550., 1600.), -60., 1., 4.2),
            (Vec3::new(-100., 1800., 1280.), -40., 1.2, 5.),
        ] {
            match load_title_flight(&loader, position, yaw, scale) {
                Ok(flight) if delay == 0. => scene.add_entity(flight),
                Ok(flight) => pending_flights.push((delay, flight)),
                Err(error) => log::warn!("PAL5 title flight unavailable: {error}"),
            }
        }
        let skybox = load_skybox(&loader, &scene)
            .map_err(|error| {
                log::warn!("PAL5 title scene: skybox unavailable: {error}");
            })
            .ok();
        let environment = vfs
            .exists(&"/Map/jiemian/envinfo.env")
            .then(|| loader.load_map_env("jiemian"))
            .flatten();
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
        lighting.fog = environment.as_ref().and_then(|env| {
            // Use the native scene's 5000-unit range, not the renderer's sky-dome far plane.
            let start = env.fog_param_a * 5000.;
            let end = env.fog_param_b * 5000.;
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

        let camera_dff = vfs
            .read_to_end("/Model/load/jiemianxiangji.dff")
            .ok()
            .and_then(|raw| {
                parse_camera_dff(&raw)
                    .map_err(|error| {
                        log::warn!("PAL5 title scene: camera DFF parse unavailable: {error}");
                    })
                    .ok()
            });
        let mut camera_parent = camera_dff
            .as_ref()
            .map(|camera| camera.parent.clone())
            .unwrap_or_else(Mat44::new_identity);
        camera_parent[0][3] += 100.0;
        camera_parent[1][3] += 200.0;
        camera_parent[2][3] += 300.0;
        let camera = load_anm(&vfs, "/Model/load/jiemianxiangji.anm")
            .map_err(|error| {
                log::warn!("PAL5 title scene: camera animation unavailable: {error}");
            })
            .ok()
            // The native RwCamera is attached to the clump root, not Camera01's child.
            .and_then(|tracks| tracks.into_iter().next())
            .unwrap_or_default();
        {
            let mut camera = scene.camera_mut();
            let aspect = camera.aspect();
            camera.set_fov43(title_camera_fov43(aspect));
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
        Some(Self {
            scene,
            camera_parent,
            camera,
            skybox,
            pending_flights,
            elapsed: 0.0,
        })
    }

    pub fn update(&mut self, delta_sec: f32) {
        self.elapsed += delta_sec;
        self.pending_flights.retain(|(delay, flight)| {
            if self.elapsed >= *delay {
                self.scene.add_entity(flight.clone());
                false
            } else {
                true
            }
        });
        if let Some(skybox) = &self.skybox {
            let radians = title_sky_yaw_delta(delta_sec);
            skybox
                .transform()
                .borrow_mut()
                .rotate_axis_angle(&Vec3::UP, radians);
        }
        let Some(last) = self.camera.last() else {
            return;
        };
        let duration = last.timestamp.max(0.001);
        let (left, right, fraction) = sample_track(&self.camera, self.elapsed % duration);
        let position = Vec3::new(
            left.position.x + (right.position.x - left.position.x) * fraction,
            left.position.y + (right.position.y - left.position.y) * fraction,
            left.position.z + (right.position.z - left.position.z) * fraction,
        );
        let rotation = Quaternion::slerp(&left.rotation, &right.rotation, fraction);
        let mut camera = self.scene.camera_mut();
        let aspect = camera.aspect();
        camera.set_fov43(title_camera_fov43(aspect));
        camera.transform_mut().set_matrix(Self::camera_matrix(
            self.camera_parent.clone(),
            position,
            rotation,
        ));
    }

    fn camera_matrix(parent: Mat44, position: Vec3, rotation: Quaternion) -> Mat44 {
        let mut local = rotation.to_rotate_matrix();
        local[0][3] = position.x;
        local[1][3] = position.y;
        local[2][3] = position.z;
        let mut world = Mat44::multiplied(&parent, &local);
        // RenderWare projects along +at with screen-right = -right.
        for row in 0..3 {
            world[row][0] = -world[row][0];
            world[row][2] = -world[row][2];
        }
        world
    }
}

fn title_sky_yaw_delta(delta_sec: f32) -> f32 {
    2.0_f32 * 0.1 * delta_sec * std::f32::consts::PI / 180.0
}

fn title_sun_direction(azimuth: f32, elevation: f32) -> Vec3 {
    let (azimuth, elevation) = (azimuth.to_radians(), elevation.to_radians());
    Vec3::new(
        -azimuth.sin() * elevation.cos(),
        elevation.sin(),
        -azimuth.cos() * elevation.cos(),
    )
}

fn title_camera_fov43(aspect: f32) -> f32 {
    let horizontal = 2.0 * 0.6_f32.atan();
    if aspect > 1.0 {
        horizontal * 4.0 / (3.0 * aspect)
    } else {
        horizontal
    }
}

fn parse_camera_dff(raw: &[u8]) -> anyhow::Result<CameraDff> {
    let root_type = read_u32(raw, 0)?;
    let root_size = read_u32(raw, 4)? as usize;
    if root_type != 0x10 {
        anyhow::bail!("camera DFF root is not a clump");
    }
    let root_end = 12usize
        .checked_add(root_size)
        .ok_or_else(|| anyhow::anyhow!("camera DFF root size overflow"))?;
    if root_end > raw.len() {
        anyhow::bail!("camera DFF clump is truncated");
    }

    let mut chunk = 12usize;
    while chunk + 12 <= root_end {
        let chunk_type = read_u32(raw, chunk)?;
        let chunk_size = read_u32(raw, chunk + 4)? as usize;
        let payload = chunk + 12;
        let end = payload
            .checked_add(chunk_size)
            .ok_or_else(|| anyhow::anyhow!("camera DFF chunk size overflow"))?;
        if end > root_end {
            anyhow::bail!("camera DFF chunk is truncated");
        }
        if chunk_type == 0x0e && chunk_size >= 12 {
            let struct_size = read_u32(raw, payload + 4)? as usize;
            let struct_payload = payload + 12;
            if read_u32(raw, payload)? == 1 && struct_size >= 60 {
                let frame_count = read_u32(raw, struct_payload)? as usize;
                if frame_count < 2 {
                    anyhow::bail!("camera DFF has no animated camera frame");
                }
                let root_offset = struct_payload + 4;
                let right = read_vec3(raw, root_offset)?;
                let up = read_vec3(raw, root_offset + 12)?;
                let at = read_vec3(raw, root_offset + 24)?;
                let position = read_vec3(raw, root_offset + 36)?;
                let mut matrix = Mat44::new_identity();
                for row in 0..3 {
                    matrix[row][0] = [right.x, right.y, right.z][row];
                    matrix[row][1] = [up.x, up.y, up.z][row];
                    matrix[row][2] = [at.x, at.y, at.z][row];
                }
                matrix[0][3] = position.x;
                matrix[1][3] = position.y;
                matrix[2][3] = position.z;
                let animated = root_offset + 2 * 56;
                let local_position = read_vec3(raw, animated + 36)?;
                return Ok(CameraDff {
                    parent: matrix,
                    local_position,
                });
            }
        }
        chunk = end;
    }
    anyhow::bail!("camera DFF has no frame list")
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

fn read_u32(raw: &[u8], offset: usize) -> anyhow::Result<u32> {
    Ok(u32::from_le_bytes(
        raw.get(offset..offset + 4)
            .ok_or_else(|| anyhow::anyhow!("camera DFF read beyond EOF"))?
            .try_into()?,
    ))
}

fn read_vec3(raw: &[u8], offset: usize) -> anyhow::Result<Vec3> {
    let component = |offset: usize| -> anyhow::Result<f32> {
        Ok(f32::from_le_bytes(
            raw.get(offset..offset + 4)
                .ok_or_else(|| anyhow::anyhow!("camera DFF read beyond EOF"))?
                .try_into()?,
        ))
    };
    Ok(Vec3::new(
        component(offset)?,
        component(offset + 4)?,
        component(offset + 8)?,
    ))
}

fn load_title_model(
    loader: &AssetLoader,
    scene: &ComRc<IScene>,
    model_path: &str,
    animation_path: Option<&str>,
    position: Vec3,
) -> anyhow::Result<()> {
    let entity = load_model(loader, scene, model_path, animation_path)?;
    model_root(&entity)?
        .transform()
        .borrow_mut()
        .set_position(&position);
    Ok(())
}

fn model_root(entity: &ComRc<IEntity>) -> anyhow::Result<ComRc<IEntity>> {
    entity
        .children()
        .into_iter()
        .next()
        .ok_or_else(|| anyhow::anyhow!("title model has no clump root"))
}

fn load_model(
    loader: &AssetLoader,
    scene: &ComRc<IScene>,
    model_path: &str,
    animation_path: Option<&str>,
) -> anyhow::Result<ComRc<IEntity>> {
    let entity = load_model_raw(loader, model_path, animation_path)?;
    scene.add_entity(entity.clone());
    Ok(entity)
}

fn load_model_raw(
    loader: &AssetLoader,
    model_path: &str,
    animation_path: Option<&str>,
) -> anyhow::Result<ComRc<IEntity>> {
    let entity = loader.load_model(model_path)?;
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
    Ok(entity)
}

fn load_title_crane(loader: &AssetLoader) -> anyhow::Result<ComRc<IEntity>> {
    let bird = load_model_raw(loader, "load/xianhe.dff", Some("load/xianhe.anm"))?;
    // Native attachment copies the locator, replacing the clump pivot.
    model_root(&bird)?
        .transform()
        .borrow_mut()
        .set_matrix(Mat44::new_identity());
    Ok(bird)
}

fn load_title_flight(
    loader: &AssetLoader,
    position: Vec3,
    yaw: f32,
    scale: f32,
) -> anyhow::Result<ComRc<IEntity>> {
    let flight = load_model_raw(loader, "load/feixing.dff", Some("load/feixing.anm"))?;
    model_root(&flight)?
        .transform()
        .borrow_mut()
        .rotate_axis_angle_local(&Vec3::UP, yaw.to_radians())
        .scale_local(&Vec3::new(scale, scale, scale))
        .set_position(&position);
    remove_rendering_geometry(&flight);
    for tag in [
        "[@1]cankao01",
        "[@2]cankao02",
        "[@3]cankao03",
        "[@4]cankao04",
        "[@6]cankao06",
        "[@7]cankao07",
        "[@7]cankao07",
    ] {
        let locator = find_flight_locator(&flight, tag)
            .ok_or_else(|| anyhow::anyhow!("missing title crane locator {tag}"))?;
        locator.attach(load_title_crane(loader)?);
    }
    Ok(flight)
}

fn find_flight_locator(entity: &ComRc<IEntity>, tag: &str) -> Option<ComRc<IEntity>> {
    if entity.has_tag(tag) {
        return Some(entity.clone());
    }
    entity
        .children()
        .into_iter()
        .find_map(|child| find_flight_locator(&child, tag))
}

fn remove_rendering_geometry(entity: &ComRc<IEntity>) {
    entity.remove_component(IStaticMeshComponent::uuid());
    for child in entity.children() {
        remove_rendering_geometry(&child);
    }
}

fn load_skybox(loader: &AssetLoader, scene: &ComRc<IScene>) -> anyhow::Result<ComRc<IEntity>> {
    let skybox = loader.load_model_fog_exempt("BuildingP5/yingdi/_skybox_jiemian.dff")?;
    model_root(&skybox)?
        .transform()
        .borrow_mut()
        // Native title sky pass re-centers the dome 1600 units below the eye.
        .set_position(&Vec3::new(0.0, -1600.0, 0.0));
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
            TitleScene::load(Rc::new(vfs), engine.rendering_component_factory()).unwrap();
        let fog = title.scene.lighting().fog.expect("native title fog");
        assert!((fog.start - 150.).abs() < 0.001);
        assert!((fog.end - 3600.).abs() < 0.001);
        for (actual, native) in fog.color.into_iter().zip([0.32928, 0.392, 0.59584]) {
            assert!((actual - native).abs() < 0.001);
        }
        let mut circle_materials = 0;
        let mut cloud_materials = 0;
        let mut gloss_materials = 0;
        let mut normal_materials = 0;
        for entity in title.scene.entities() {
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
                    ShaderProgram::Pal5TitleLit => {
                        gloss_materials += 1;
                        assert_eq!(geometry.material.params().ambient, [1., 1., 0.5, 32.]);
                        continue;
                    }
                    ShaderProgram::Pal5TitleNormalLit => {
                        normal_materials += 1;
                        assert_eq!(geometry.material.params().ambient, [1., 1., 0.3, 32.]);
                        continue;
                    }
                    ShaderProgram::TexturedDynamicLit | ShaderProgram::Pal5NormalLit => {
                        panic!("title material retained gameplay shading");
                    }
                    _ => continue,
                };
                assert_eq!(geometry.material.depth(), DepthMode::TestOnly);
                assert_eq!(geometry.material.cull(), expected_cull);
            }
        }
        assert!(circle_materials > 0 && cloud_materials > 0);
        // 41 landscape gloss materials plus six cloud-layer tree cards.
        assert_eq!(gloss_materials, 47);
        assert_eq!(normal_materials, 90);
        assert_eq!(title.pending_flights.len(), 3);
        for ((delay, flight), (expected_delay, position, basis_x)) in
            title.pending_flights.iter().zip([
                (
                    1.6,
                    [620., 1540., 1600.],
                    [0.5223819, -0.08774282, 0.8481853],
                ),
                (
                    4.2,
                    [550., 1550., 1600.],
                    [0.5223819, -0.08774282, 0.8481853],
                ),
                (
                    5.,
                    [-100., 1800., 1280.],
                    [0.9390264, -0.07815173, 0.7430654],
                ),
            ])
        {
            assert_eq!(*delay, expected_delay);
            let root = model_root(flight).unwrap();
            let transform = root.transform();
            let transform = transform.borrow();
            for axis in 0..3 {
                assert!((transform.matrix()[axis][3] - position[axis]).abs() < 0.001);
                assert!((transform.matrix()[axis][0] - basis_x[axis]).abs() < 0.00002);
            }
            for tag in [
                "[@1]cankao01",
                "[@2]cankao02",
                "[@3]cankao03",
                "[@4]cankao04",
                "[@6]cankao06",
                "[@7]cankao07",
            ] {
                let locator = find_flight_locator(flight, tag).unwrap();
                assert_eq!(
                    locator.children().len(),
                    if tag == "[@7]cankao07" { 2 } else { 1 }
                );
            }
        }
        engine.scene_manager().push_scene(title.scene.clone());
        // Original active-hierarchy samples, at the time recovered from its root keyframe.
        let native_time = 1.2571406;
        title.update(native_time);
        engine.update(native_time);
        for (tag, position) in [
            ("[@1]cankao01", [-764.37604, 1790.0314, 1385.2034]),
            ("[@4]cankao04", [-901.17426, 1786.5018, 1918.3625]),
            ("[@7]cankao07", [-553.81195, 1831.5947, 883.14844]),
        ] {
            let locator = title.scene.find_entity_by_tag(tag).unwrap();
            let bird = locator.children().into_iter().next().unwrap();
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
        for sample in 0..=260 {
            if sample > 0 {
                title.update(0.5);
                engine.update(0.5);
            }
            let expected_pending = if title.elapsed < 1.6 {
                3
            } else if title.elapsed < 4.2 {
                2
            } else if title.elapsed < 5. {
                1
            } else {
                0
            };
            assert_eq!(title.pending_flights.len(), expected_pending);
            let locator = title.scene.find_entity_by_tag("[@1]cankao01").unwrap();
            let bird = locator.children().into_iter().next().unwrap();
            let mesh_root = model_root(&bird).unwrap();
            let expected = locator.world_transform().matrix().clone();
            let actual = mesh_root.world_transform();
            for row in 0..4 {
                for column in 0..4 {
                    assert!((actual.matrix()[row][column] - expected[row][column]).abs() < 0.001);
                }
            }
            if let Ok(directory) = std::env::var("PAL5_TITLE_CAPTURE_DIR") {
                if sample % 20 != 0 && !(68..=94).contains(&sample) {
                    continue;
                }
                let frame = engine
                    .rendering_engine()
                    .borrow_mut()
                    .capture_last_frame()
                    .unwrap();
                image::save_buffer(
                    std::path::Path::new(&directory).join(format!(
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
        for aspect in [4.0 / 3.0, 16.0 / 10.0, 16.0 / 9.0] {
            let camera = radiance::scene::Camera::new_with_params(
                title_camera_fov43(aspect),
                aspect,
                10.0,
                5000.0,
            );
            assert!((camera.projection_matrix()[0][0] - 1.0 / 0.6).abs() < 1e-5);
            assert!((camera.projection_matrix()[1][1] - aspect / 0.6).abs() < 1e-5);
        }
    }
    #[test]
    fn title_sky_rot_is_two_tenths_degree_per_second() {
        let delta = title_sky_yaw_delta(1.0);
        assert!((delta.to_degrees() - 0.2).abs() < 1e-6);
    }

    #[test]
    fn parses_camera_dff_root_frame() {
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

        let mut frame_list_payload = Vec::new();
        frame_list_payload.extend_from_slice(&1u32.to_le_bytes());
        frame_list_payload.extend_from_slice(&(struct_payload.len() as u32).to_le_bytes());
        frame_list_payload.extend_from_slice(&0x1c02002du32.to_le_bytes());
        frame_list_payload.extend_from_slice(&struct_payload);
        let mut root_payload = Vec::new();
        root_payload.extend_from_slice(&0x0eu32.to_le_bytes());
        root_payload.extend_from_slice(&(frame_list_payload.len() as u32).to_le_bytes());
        root_payload.extend_from_slice(&0x1c02002du32.to_le_bytes());
        root_payload.extend_from_slice(&frame_list_payload);
        let mut raw = Vec::new();
        raw.extend_from_slice(&0x10u32.to_le_bytes());
        raw.extend_from_slice(&(root_payload.len() as u32).to_le_bytes());
        raw.extend_from_slice(&0x1c02002du32.to_le_bytes());
        raw.extend_from_slice(&root_payload);

        let matrix = parse_camera_dff(&raw).unwrap().parent;
        assert_eq!(
            [matrix[0][3], matrix[1][3], matrix[2][3]],
            [1102.0, 1335.0, 685.0]
        );
        assert_eq!(matrix[2][2], 1.0);
    }

    #[test]
    #[ignore = "requires PAL5_ASSET_PATH to point at a local PAL5 installation"]
    fn parses_installed_camera_parent_transform() {
        let root = std::env::var("PAL5_ASSET_PATH").expect("PAL5_ASSET_PATH");
        let raw = std::fs::read(std::path::Path::new(&root).join("Model/load/jiemianxiangji.dff"))
            .unwrap();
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
