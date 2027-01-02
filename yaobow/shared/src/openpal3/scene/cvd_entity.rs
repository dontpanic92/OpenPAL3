use crate::openpal3::comdef::ICvdModel;
use crate::openpal3::loaders::cvd_loader::{
    CvdFile, CvdMaterial, CvdModelNode, CvdPositionKeyFrames, CvdRotationKeyFrames,
    CvdScaleKeyFrames, CvdVertex, cvd_load_from_open_file,
};
use crate::openpal3::loaders::texture::{TextureKind, TextureRequest, TextureSource};
use crate::openpal3::presentation::Pal3PropMaterialDef;
use crosscom::ComRc;
use mini_fs::{MiniFs, StoreExt};
use radiance::comdef::{IComponentImpl, IEntity, IEntityExt};
use radiance::math::{Mat44, Quaternion, Transform, Vec2, Vec3};
use radiance::rendering::{
    BlendMode, ComponentFactory, MaterialDef, VertexBuffer, VertexComponents,
};
use radiance::scene::CoreEntity;
use radiance::scene::{SceneLightShading, SceneLighting};
use std::{
    cell::{Cell, RefCell},
    path::Path,
    rc::Rc,
};

pub fn create_entity_from_cvd_model<P: AsRef<Path>>(
    component_factory: Rc<dyn ComponentFactory>,
    vfs: &MiniFs,
    path: P,
    name: String,
    visible: bool,
) -> ComRc<IEntity> {
    try_create_entity_from_cvd_model(component_factory, vfs, path, name, visible).unwrap()
}

pub fn try_create_entity_from_cvd_model<P: AsRef<Path>>(
    component_factory: Rc<dyn ComponentFactory>,
    vfs: &MiniFs,
    path: P,
    name: String,
    visible: bool,
) -> anyhow::Result<ComRc<IEntity>> {
    let path = path.as_ref();
    create_cvd_entity_from_open_file(
        component_factory,
        TextureSource::new(vfs, None),
        path,
        vfs.open(path)?,
        name,
        visible,
    )
}

pub(in crate::openpal3) fn create_cvd_entity_from_open_file(
    component_factory: Rc<dyn ComponentFactory>,
    source: TextureSource<'_>,
    path: &Path,
    file: mini_fs::File,
    name: String,
    visible: bool,
) -> anyhow::Result<ComRc<IEntity>> {
    let cvd =
        cvd_load_from_open_file(source.vfs, path, file).map_err(|e| anyhow::anyhow!("{e}"))?;
    Ok(create_cvd_entity(
        component_factory,
        source,
        path,
        name,
        visible,
        &cvd,
    ))
}

pub fn create_entity_from_cvd_file(
    component_factory: Rc<dyn ComponentFactory>,
    vfs: &MiniFs,
    path: &Path,
    name: String,
    cvd: &CvdFile,
) -> ComRc<IEntity> {
    create_cvd_entity(
        component_factory,
        TextureSource::new(vfs, None),
        path,
        name,
        true,
        cvd,
    )
}

fn create_cvd_entity(
    component_factory: Rc<dyn ComponentFactory>,
    source: TextureSource<'_>,
    path: &Path,
    name: String,
    visible: bool,
    cvd: &CvdFile,
) -> ComRc<IEntity> {
    let entity = CoreEntity::create(name, visible);
    let mut mesh_component = CvdModelComponent::new(entity.clone(), component_factory.clone());
    mesh_component.script_box = cvd.script_box.clone();
    entity.add_component(
        ICvdModel::uuid(),
        crosscom::ComRc::from_object(mesh_component),
    );

    attach_cvd_nodes(&entity, component_factory, source, path, &cvd.models);

    entity
}

fn attach_cvd_nodes(
    root: &ComRc<IEntity>,
    component_factory: Rc<dyn ComponentFactory>,
    source: TextureSource<'_>,
    path: &Path,
    nodes: &[CvdModelNode],
) {
    // LoadCVDFile/LoadCVDFromStream (10010b92/10010c7b) flatten the file tree.
    // Every part's authored transform is relative to the model root.
    for node in nodes {
        root.attach(new_from_cvd_model_node(
            component_factory.clone(),
            source,
            path,
            node,
        ));
        if let Some(children) = &node.children {
            attach_cvd_nodes(root, component_factory.clone(), source, path, children);
        }
    }
}

fn new_from_cvd_model_node<P: AsRef<Path>>(
    component_factory: Rc<dyn ComponentFactory>,
    source: TextureSource<'_>,
    path: P,
    node: &CvdModelNode,
) -> ComRc<IEntity> {
    let mut scale_factor = 1.;
    let mut position_keyframes = None;
    let mut rotation_keyframes = None;
    let mut scale_keyframes = None;
    let mut mesh_timestamps = vec![];
    let mut meshes = vec![];
    let mut source_bounds = None;
    if let Some(model) = &node.model {
        position_keyframes = model.position_keyframes.clone();
        rotation_keyframes = model.rotation_keyframes.clone();
        scale_keyframes = model.scale_keyframes.clone();
        mesh_timestamps = model.mesh.unknown_data.clone();
        source_bounds = model.mesh.source_bounds();

        for material in &model.mesh.materials {
            if material.triangles.is_none() || model.mesh.frames.is_empty() {
                continue;
            }

            meshes.push(CvdMesh::new(
                &model.mesh.frames,
                material,
                load_texture(material, source, path.as_ref()),
            ));
        }

        scale_factor = model.scale_factor;
    }

    let entity = CoreEntity::create("cvd_obj".to_string(), true);

    let mesh_component = CvdModelComponent {
        entity: entity.clone(),
        component_factory: component_factory.clone(),
        position_keyframes,
        rotation_keyframes,
        scale_keyframes,
        scale_factor,
        mesh_timestamps,
        mesh_time: Cell::new(0.),
        playback_time: Cell::new(0.),
        playback: Cell::new(Playback::External),
        playback_rate: Cell::new(1.),
        lighting: Cell::new(CvdLighting::default()),
        lighting_context: RefCell::new(None),
        meshes,
        source_bounds,
        script_box: None,
    };

    mesh_component.setup_transform(entity.clone(), scale_factor);

    entity.add_component(
        ICvdModel::uuid(),
        crosscom::ComRc::from_object(mesh_component),
    );

    entity
}

fn load_texture<P: AsRef<Path>>(
    material: &CvdMaterial,
    source: TextureSource<'_>,
    model_path: P,
) -> MaterialDef {
    let mut model_dir = model_path.as_ref().to_owned();
    model_dir.pop();
    let texture = TextureRequest::relative_dds_first(&model_dir, Path::new(&material.texture_name));
    Pal3PropMaterialDef::from_texture(texture.load(source, TextureKind::Cvd, false).unwrap())
}

fn material_passes(material: MaterialDef, mode: u8) -> Vec<MaterialDef> {
    let opaque = material.clone().with_blend(BlendMode::Opaque);
    if mode != 1 {
        return vec![opaque];
    }

    // Native geom_t.gbf writes nearly opaque texels first. Its blended,
    // non-depth-writing pass then rejects those same texels with strict LESS.
    let mut params = *opaque.params();
    params.alpha_ref = 245. / 255.;
    vec![
        material
            .clone()
            .with_blend(BlendMode::AlphaTest)
            .with_params(params),
        material.with_blend(BlendMode::AlphaBlend),
    ]
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Playback {
    External,
    Loop,
    Once,
}

#[derive(Clone, Copy, PartialEq)]
struct CvdLighting {
    emissive_factor: f32,
    positions: [[f32; 4]; 2],
    colors: [[f32; 4]; 2],
    ambient: [[f32; 4]; 2],
    attenuation: [[f32; 4]; 2],
}

impl Default for CvdLighting {
    fn default() -> Self {
        Self {
            emissive_factor: 0.7,
            positions: [[0.; 4]; 2],
            colors: [[0.; 4]; 2],
            ambient: [[0.; 4]; 2],
            attenuation: [[1., 0., 0., 0.]; 2],
        }
    }
}

struct CvdSceneLighting {
    emissive_factor: f32,
    lights: Vec<SceneLightShading>,
}

struct CvdLightingContext {
    scene: Rc<CvdSceneLighting>,
    transforms: Vec<Rc<RefCell<Transform>>>,
}

impl CvdSceneLighting {
    fn new(lighting: &SceneLighting, cpk_name: &str, is_night: bool) -> Self {
        Self {
            emissive_factor: crate::openpal3::asset_manager::world_emissive_factor(
                cpk_name, is_night,
            ),
            lights: lighting
                .lights
                .iter()
                .map(|l| {
                    l.shading.unwrap_or(SceneLightShading {
                        position: l.position,
                        diffuse: l.color,
                        ambient: l.color,
                        specular: None,
                        attenuation: [1., 0., 0.],
                        affects_baked: false,
                    })
                })
                .collect(),
        }
    }

    fn select(&self, point: Vec3) -> CvdLighting {
        let mut result = CvdLighting {
            emissive_factor: self.emissive_factor,
            ..Default::default()
        };
        let selected = crate::openpal3::presentation::Pal3ScenePreparer::select_lights(
            point,
            self.lights.iter().copied(),
        );
        for (slot, light) in selected.into_iter().enumerate() {
            let Some(light) = light else { continue };
            let [a0, a1, a2] = light.attenuation;
            result.positions[slot] = [light.position.x, light.position.y, light.position.z, 1.];
            result.colors[slot] = [light.diffuse[0], light.diffuse[1], light.diffuse[2], 1.];
            result.ambient[slot] = [light.ambient[0], light.ambient[1], light.ambient[2], 1.];
            result.attenuation[slot] = [a0, a1, a2, 0.];
        }
        result
    }
}

pub struct CvdModelComponent {
    entity: ComRc<IEntity>,
    component_factory: Rc<dyn ComponentFactory>,
    position_keyframes: Option<CvdPositionKeyFrames>,
    rotation_keyframes: Option<CvdRotationKeyFrames>,
    scale_keyframes: Option<CvdScaleKeyFrames>,
    scale_factor: f32,
    mesh_timestamps: Vec<f32>,
    mesh_time: Cell<f32>,
    playback_time: Cell<f64>,
    playback: Cell<Playback>,
    playback_rate: Cell<f32>,
    lighting: Cell<CvdLighting>,
    lighting_context: RefCell<Option<CvdLightingContext>>,
    meshes: Vec<CvdMesh>,
    source_bounds: Option<([f32; 3], [f32; 3])>,
    script_box: Option<super::ScriptPathBox>,
}

ComObject_CvdModel!(super::CvdModelComponent);

impl IComponentImpl for CvdModelComponent {
    fn on_loading(&self) -> crosscom::Void {
        self.refresh_lighting();
        let mut objects = vec![];
        let frame = sample_mesh_frame(&self.mesh_timestamps, self.mesh_time.get());
        for mesh in &self.meshes {
            for material in &mesh.materials {
                let material = self.material_for_render(material);
                let object = match self.component_factory.try_create_render_object(
                    mesh.sampled_vertices(frame),
                    mesh.indices.clone(),
                    &material,
                    mesh.frames.len() > 1,
                ) {
                    Ok(object) => object,
                    Err(error) => {
                        log::warn!("load CVD mesh '{}': {error}", material.debug_name());
                        return;
                    }
                };
                objects.push(object);
            }
        }

        let component = self.component_factory.create_rendering_component(objects);
        self.entity
            .set_rendering_component(Some(Rc::new(component)));
    }

    fn on_unloading(&self) {}

    fn on_updating(&self, delta_sec: f32) -> crosscom::Void {
        let playback = self.playback.get();
        let duration = f64::from(self.duration());
        if playback == Playback::External
            || duration <= 0.
            || !delta_sec.is_finite()
            || delta_sec <= 0.
        {
            self.refresh_render_lighting();
            return;
        }
        let time =
            self.playback_time.get() + f64::from(delta_sec) * f64::from(self.playback_rate.get());
        let time = match playback {
            Playback::Loop => time % duration,
            Playback::Once => time.min(duration),
            Playback::External => unreachable!(),
        };
        self.playback_time.set(time);
        // Native Render (0x10011460) wraps mesh time even at a held endpoint;
        // transform tracks keep the once-only clock's final pose.
        let sample_time = time as f32;
        self.set_time(sample_time, sample_time % duration as f32);
    }
}

impl CvdModelComponent {
    pub fn new(entity: ComRc<IEntity>, component_factory: Rc<dyn ComponentFactory>) -> Self {
        Self {
            entity,
            component_factory: component_factory.clone(),
            position_keyframes: None,
            rotation_keyframes: None,
            scale_keyframes: None,
            scale_factor: 1.,
            mesh_timestamps: vec![],
            mesh_time: Cell::new(0.),
            playback_time: Cell::new(0.),
            playback: Cell::new(Playback::External),
            playback_rate: Cell::new(1.),
            lighting: Cell::new(CvdLighting::default()),
            lighting_context: RefCell::new(None),
            meshes: vec![],
            source_bounds: None,
            script_box: None,
        }
    }

    fn material_for_render(&self, material: &MaterialDef) -> MaterialDef {
        let mut params = *material.params();
        let lighting = self.lighting.get();
        params.emissive[3] = lighting.emissive_factor;
        params.light_positions = lighting.positions;
        params.light_colors = lighting.colors;
        params.light_ambient = lighting.ambient;
        params.light_attenuation = lighting.attenuation;
        material.clone().with_params(params)
    }

    fn refresh_lighting(&self) -> bool {
        let context = self.lighting_context.borrow();
        let Some(context) = context.as_ref() else {
            return false;
        };
        let mut min = [f32::INFINITY; 3];
        let mut max = [f32::NEG_INFINITY; 3];
        for (a, b) in self.meshes.iter().filter_map(|m| m.bounds) {
            for i in 0..3 {
                min[i] = min[i].min(a[i]);
                max[i] = max[i].max(b[i]);
            }
        }
        let center = if min[0].is_finite() {
            Vec3::new(
                (min[0] + max[0]) * 0.5,
                (min[1] + max[1]) * 0.5,
                (min[2] + max[2]) * 0.5,
            )
        } else {
            Vec3::new(0., 0., 0.)
        };
        let world = context
            .transforms
            .iter()
            .fold(Mat44::new_identity(), |world, transform| {
                Mat44::multiplied(&world, transform.borrow().matrix())
            });
        let lighting = context.scene.select(Vec3::crossed_mat(&center, &world));
        self.lighting.replace(lighting) != lighting
    }

    fn refresh_render_lighting(&self) {
        if self.refresh_lighting() && self.entity.get_rendering_component().is_some() {
            // Reuse the immutable material cache, replacing draws only when
            // the selected pair changes. Never mutate another node's material.
            self.on_loading();
        }
    }

    pub fn setup_transform(&self, entity: ComRc<IEntity>, scale_factor: f32) {
        if let Some(p) = self
            .position_keyframes
            .as_ref()
            .and_then(|frame| frame.frames.get(0))
            .and_then(|f| Some(f.position))
        {
            entity.transform().borrow_mut().translate_local(&p);
        }

        entity.transform().borrow_mut().scale_local(&Vec3::new(
            scale_factor,
            scale_factor,
            scale_factor,
        ));

        if let Some(q) = self
            .rotation_keyframes
            .as_ref()
            .and_then(|frame| frame.frames.get(0))
            .and_then(|f| Some(f.quaternion))
        {
            rotate_cvd(&mut entity.transform().borrow_mut(), &q);
        }

        if let Some(frame) = self
            .scale_keyframes
            .as_ref()
            .and_then(|frame| frame.frames.get(0))
        {
            let scale = frame.scale;
            let q2 = frame.quaternion;
            let mut q3 = q2;
            q3.inverse();

            let binding = entity.transform();
            let mut transform = binding.borrow_mut();
            rotate_cvd(&mut transform, &q2).scale_local(&scale);
            rotate_cvd(&mut transform, &q3);
        }
    }

    fn duration(&self) -> f32 {
        part_duration(
            self.position_keyframes.as_ref(),
            self.rotation_keyframes.as_ref(),
            self.scale_keyframes.as_ref(),
            &self.mesh_timestamps,
        )
    }

    fn set_time(&self, time: f32, mesh_time: f32) {
        let mut transform = Transform::new();
        if let Some(keys) = &self.position_keyframes {
            if let Some((a, b, t)) = sample_pair(&keys.frames, time, |k| k.timestamp) {
                transform.translate_local(&Vec3::lerp(&a.position, &b.position, t));
            }
        }
        transform.scale_local(&Vec3::new(
            self.scale_factor,
            self.scale_factor,
            self.scale_factor,
        ));
        if let Some(keys) = &self.rotation_keyframes {
            if let Some((a, b, t)) = sample_pair(&keys.frames, time, |k| k.timestamp) {
                rotate_cvd(&mut transform, &cvd_slerp(&a.quaternion, &b.quaternion, t));
            }
        }
        if let Some(keys) = &self.scale_keyframes {
            if let Some((a, b, t)) = sample_pair(&keys.frames, time, |k| k.timestamp) {
                let q = cvd_slerp(&a.quaternion, &b.quaternion, t);
                let mut inverse = q;
                inverse.inverse();
                rotate_cvd(&mut transform, &q).scale_local(&Vec3::lerp(&a.scale, &b.scale, t));
                rotate_cvd(&mut transform, &inverse);
            }
        }
        self.entity
            .transform()
            .borrow_mut()
            .set_matrix(*transform.matrix());
        if self.mesh_time.replace(mesh_time) == mesh_time {
            self.refresh_render_lighting();
            return;
        }
        if let Some(component) = self.entity.get_rendering_component() {
            let frame = sample_mesh_frame(&self.mesh_timestamps, mesh_time);
            let meshes = self
                .meshes
                .iter()
                .flat_map(|mesh| mesh.materials.iter().map(move |_| mesh));
            for (object, mesh) in component.render_objects().iter().zip(meshes) {
                if mesh.frames.len() > 1 {
                    object
                        .as_dyn()
                        .update_vertices(&|mut vertices| mesh.write_frame(&mut vertices, frame));
                }
            }
        }
        self.refresh_render_lighting();
    }
}

fn sample_mesh_frame(timestamps: &[f32], time: f32) -> (usize, usize, f32) {
    let upper = timestamps.partition_point(|&t| t <= time);
    if upper == 0 {
        return (0, 0, 0.);
    }
    let a = upper - 1;
    let Some(&next) = timestamps.get(upper) else {
        return (a, a, 0.);
    };
    (a, upper, (time - timestamps[a]) / (next - timestamps[a]))
}

fn rotate_cvd<'a>(transform: &'a mut Transform, q: &Quaternion) -> &'a mut Transform {
    let mut matrix = q.to_rotate_matrix();
    // Native GetMatrix (0x10026b60) also accepts unnormalized Slerp outputs.
    matrix[0][0] = 1. - 2. * (q.y * q.y + q.z * q.z);
    matrix[1][1] = 1. - 2. * (q.x * q.x + q.z * q.z);
    matrix[2][2] = 1. - 2. * (q.x * q.x + q.y * q.y);
    transform.set_matrix(Mat44::multiplied(transform.matrix(), &matrix));
    transform
}

fn cvd_slerp(a: &Quaternion, b: &Quaternion, t: f32) -> Quaternion {
    // gbQuaternion::Slerp (gbengine.dll 0x10026c40) uses a tighter linear
    // fallback than radiance's general-purpose slerp and does not normalize
    // that fallback. CVD rotation and scale tracks call it directly.
    let mut dot = a.x * b.x + a.y * b.y + a.z * b.z + a.w * b.w;
    let mut b = *b;
    if dot < 0. {
        dot = -dot;
        b = Quaternion::new(-b.x, -b.y, -b.z, -b.w);
    }

    let (a_weight, b_weight) = if 1. - dot > 1e-5 {
        let angle = dot.acos();
        let inverse_sin = 1. / angle.sin();
        (
            ((1. - t) * angle).sin() * inverse_sin,
            (t * angle).sin() * inverse_sin,
        )
    } else {
        (1. - t, t)
    };

    Quaternion::new(
        a.x * a_weight + b.x * b_weight,
        a.y * a_weight + b.y * b_weight,
        a.z * a_weight + b.z * b_weight,
        a.w * a_weight + b.w * b_weight,
    )
}

fn sample_pair<T>(keys: &[T], time: f32, timestamp: impl Fn(&T) -> f32) -> Option<(&T, &T, f32)> {
    let first = keys.first()?;
    // gbGeomNode's original track loader subtracts each track's first timestamp.
    let time = time + timestamp(first);
    let upper = keys.partition_point(|k| timestamp(k) <= time);
    if upper == 0 {
        return Some((first, first, 0.));
    }
    let a = &keys[upper - 1];
    let Some(b) = keys.get(upper) else {
        return Some((a, a, 0.));
    };
    let span = timestamp(b) - timestamp(a);
    Some((
        a,
        b,
        if span > 0. {
            (time - timestamp(a)) / span
        } else {
            0.
        },
    ))
}

fn track_duration<T>(keys: &[T], timestamp: impl Fn(&T) -> f32) -> f32 {
    keys.first()
        .zip(keys.last())
        .map(|(first, last)| timestamp(last) - timestamp(first))
        .unwrap_or(0.)
}

fn part_duration(
    position: Option<&CvdPositionKeyFrames>,
    rotation: Option<&CvdRotationKeyFrames>,
    scale: Option<&CvdScaleKeyFrames>,
    mesh: &[f32],
) -> f32 {
    [
        position.map(|k| track_duration(&k.frames, |k| k.timestamp)),
        rotation.map(|k| track_duration(&k.frames, |k| k.timestamp)),
        scale.map(|k| track_duration(&k.frames, |k| k.timestamp)),
    ]
    .into_iter()
    .flatten()
    .chain(mesh.iter().copied())
    .fold(0., f32::max)
}

/// Determine the playback span before constructing any preview entities.
pub fn embedded_animation_duration(file: &CvdFile) -> f32 {
    let mut pending = file.models.iter().collect::<Vec<_>>();
    let mut duration: f32 = 0.;
    while let Some(node) = pending.pop() {
        pending.extend(node.children.iter().flatten());
        if let Some(model) = &node.model {
            duration = duration.max(part_duration(
                model.position_keyframes.as_ref(),
                model.rotation_keyframes.as_ref(),
                model.scale_keyframes.as_ref(),
                &model.mesh.unknown_data,
            ));
        }
    }
    duration
}

pub(in super::super) fn animation_duration(entity: &ComRc<IEntity>) -> f32 {
    let own = entity
        .get_component(ICvdModel::uuid())
        .map(|c| c.inner::<CvdModelComponent>().duration())
        .unwrap_or(0.);
    entity
        .children()
        .iter()
        .map(animation_duration)
        .fold(own, f32::max)
}

pub fn set_animation_time(entity: &ComRc<IEntity>, time: f32) {
    // Keep the scene object's placement; only animate its CVD-local children.
    for child in entity.children() {
        if let Some(component) = child.get_component(ICvdModel::uuid()) {
            let component = component.inner::<CvdModelComponent>();
            component.playback.set(Playback::External);
            component.playback_time.set(f64::from(time));
            component.set_time(time, time);
        }
        set_animation_time(&child, time);
    }
}

pub(in super::super) fn restart_once(entity: &ComRc<IEntity>) -> Option<bool> {
    entity.get_component(ICvdModel::uuid())?;
    fn restart(entity: &ComRc<IEntity>) {
        for child in entity.children() {
            if let Some(component) = child.get_component(ICvdModel::uuid()) {
                let component = component.inner::<CvdModelComponent>();
                component.playback.set(Playback::Once);
                component.playback_rate.set(2.);
                component.playback_time.set(0.);
                component.set_time(0., 0.);
            }
            restart(&child);
        }
    }
    restart(entity);
    Some(animation_duration(entity) > 0.)
}

pub(in super::super) fn start_once(entity: &ComRc<IEntity>) {
    for child in entity.children() {
        if let Some(component) = child.get_component(ICvdModel::uuid()) {
            let component = component.inner::<CvdModelComponent>();
            component.playback.set(Playback::Once);
            component.playback_rate.set(1.);
            component.playback_time.set(0.);
            component.set_time(0., 0.);
        }
        start_once(&child);
    }
}

pub(in super::super) fn animation_finished(entity: &ComRc<IEntity>) -> bool {
    entity
        .get_component(ICvdModel::uuid())
        .is_none_or(|component| {
            let component = component.inner::<CvdModelComponent>();
            let duration = f64::from(component.duration());
            duration <= 0. || component.playback_time.get() >= duration
        })
        && entity.children().iter().all(animation_finished)
}

pub(super) fn configure_scene_playback(entity: &ComRc<IEntity>, node_type: u16, mode: i32) {
    // PAL3unpacked.exe 0x424052 startup pause table and 0x4242e4 loop limit.
    let playback = if matches!(
        node_type,
        1 | 2 | 4 | 6 | 12 | 14 | 19 | 23 | 26 | 29 | 32 | 41
    ) || (node_type == 17 && mode != 0)
    {
        Playback::External
    } else if node_type == 16 {
        Playback::Once
    } else {
        Playback::Loop
    };
    configure_playback(entity, playback);
}

fn configure_playback(entity: &ComRc<IEntity>, playback: Playback) {
    // The placement root is never animated. Every CVD child owns its clock
    // and wraps at its own duration, not the longest track in the subtree.
    for child in entity.children() {
        if let Some(component) = child.get_component(ICvdModel::uuid()) {
            component
                .inner::<CvdModelComponent>()
                .playback
                .set(playback);
        }
        configure_playback(&child, playback);
    }
}

pub(in crate::openpal3) fn configure_looping_playback(entity: &ComRc<IEntity>) {
    configure_playback(entity, Playback::Loop);
}

pub(super) fn configure_background_playback(entity: &ComRc<IEntity>) {
    configure_looping_playback(entity);
    set_background_rate(entity);
}

fn set_background_rate(entity: &ComRc<IEntity>) {
    if let Some(component) = entity.get_component(ICvdModel::uuid()) {
        // Original background Attach at 0x4200b8 sets TimeScale to 0.2.
        component
            .inner::<CvdModelComponent>()
            .playback_rate
            .set(0.2);
    }
    for child in entity.children() {
        set_background_rate(&child);
    }
}

pub(super) fn configure_scene_materials(
    entity: &ComRc<IEntity>,
    lighting: &SceneLighting,
    cpk_name: &str,
    is_night: bool,
) {
    configure_lighting(
        entity,
        Rc::new(CvdSceneLighting::new(lighting, cpk_name, is_night)),
        &[],
    );
}

fn configure_lighting(
    entity: &ComRc<IEntity>,
    scene: Rc<CvdSceneLighting>,
    parents: &[Rc<RefCell<Transform>>],
) {
    let mut transforms = parents.to_vec();
    transforms.push(entity.transform());
    if let Some(component) = entity.get_component(ICvdModel::uuid()) {
        let component = component.inner::<CvdModelComponent>();
        *component.lighting_context.borrow_mut() = Some(CvdLightingContext {
            scene: scene.clone(),
            transforms: transforms.clone(),
        });
        component.refresh_lighting();
    }
    for child in entity.children() {
        configure_lighting(&child, scene.clone(), &transforms);
    }
}

fn argb_color(color: u32) -> [f32; 4] {
    [
        ((color >> 16) & 255) as f32 / 255.,
        ((color >> 8) & 255) as f32 / 255.,
        (color & 255) as f32 / 255.,
        (color >> 24) as f32 / 255.,
    ]
}

/// Returns the load-time native box, without applying the entity's scene pose.
pub fn script_model_box(entity: &ComRc<IEntity>) -> Option<super::ScriptPathBox> {
    entity
        .get_component(ICvdModel::uuid())?
        .inner::<CvdModelComponent>()
        .script_box
        .clone()
}

pub(in crate::openpal3) fn model_bounds(entity: &ComRc<IEntity>) -> Option<(Vec3, Vec3)> {
    let mut bounds = vec![];
    if let Some(component) = entity.get_component(ICvdModel::uuid()) {
        bounds.extend(component.inner::<CvdModelComponent>().source_bounds);
    }
    for child in entity.children() {
        if let Some((min, max)) = model_bounds(&child) {
            bounds.push(radiance::math::transform_aabb(
                [min.x, min.y, min.z],
                [max.x, max.y, max.z],
                child.transform().borrow().matrix(),
            ));
        }
    }
    let mut min = Vec3::new(f32::INFINITY, f32::INFINITY, f32::INFINITY);
    let mut max = Vec3::new(f32::NEG_INFINITY, f32::NEG_INFINITY, f32::NEG_INFINITY);
    for (a, b) in &bounds {
        min = Vec3::new(min.x.min(a[0]), min.y.min(a[1]), min.z.min(a[2]));
        max = Vec3::new(max.x.max(b[0]), max.y.max(b[1]), max.z.max(b[2]));
    }
    (!bounds.is_empty()).then_some((min, max))
}

pub(in crate::openpal3) fn current_model_box(
    entity: &ComRc<IEntity>,
) -> Option<super::ScriptPathBox> {
    fn collect(
        entity: &ComRc<IEntity>,
        transform: Mat44,
        meshes: &mut Vec<super::ScriptMeshBounds>,
    ) {
        if let Some(component) = entity.get_component(ICvdModel::uuid())
            && let Some((min, max)) = component.inner::<CvdModelComponent>().source_bounds
        {
            meshes.push(super::ScriptMeshBounds {
                transform,
                min: Vec3::from(min),
                max: Vec3::from(max),
            });
        }
        for child in entity.children() {
            let frame = Mat44::multiplied(&transform, child.transform().borrow().matrix());
            collect(&child, frame, meshes);
        }
    }

    let root = Mat44::new_identity();
    let mut meshes = Vec::new();
    collect(entity, root, &mut meshes);
    if meshes.is_empty() {
        return None;
    }
    super::ScriptPathBox::from_mesh_bounds(root, &meshes)
        .inspect_err(|error| log::warn!("Cannot build current CVD model box: {error}"))
        .ok()
}

#[cfg(test)]
mod animation_tests {
    use super::*;
    use crate::openpal3::loaders::cvd_loader::CvdTriangle;
    use crate::openpal3::loaders::cvd_loader::cvd_load_from_file;
    use radiance::rendering::DepthMode;

    #[test]
    fn loaded_native_box_keeps_raw_axes_flat_topology_and_model_lifetime() {
        use fileformats::pal3::cvd as raw;
        use fileformats::rwbs::{Matrix44f, TexCoord};

        fn node(x: f32, children: Vec<raw::CvdModelNode>) -> raw::CvdModelNode {
            raw::CvdModelNode {
                model: Some(raw::CvdModel {
                    position_keyframes: Some(raw::CvdPositionKeyFrames {
                        version: 3,
                        frames: [x, x + 100.]
                            .into_iter()
                            .enumerate()
                            .map(|(i, x)| {
                                let mut unknown = [0.; 10];
                                unknown[1] = x;
                                raw::CvdPositionKeyFrame {
                                    timestamp: 10. + i as f32 * 10.,
                                    unknown,
                                }
                            })
                            .collect(),
                    }),
                    rotation_keyframes: Some(raw::CvdRotationKeyFrames {
                        version: 3,
                        frames: vec![raw::CvdRotationKeyFrame {
                            timestamp: 10.,
                            unknown: [0., 0., 0., 0., 1., 0., 0., 0., 0., 0.],
                        }],
                    }),
                    scale_keyframes: Some(raw::CvdScaleKeyFrames {
                        version: 3,
                        frames: vec![raw::CvdScaleKeyFrame {
                            timestamp: 10.,
                            unknown: [0., 1., 1., 1., 0., 0., 0., 1., 0., 0., 0., 0., 0., 0.],
                        }],
                    }),
                    scale_factor: 1.,
                    mesh: raw::CvdMesh {
                        frame_count: 2,
                        vertex_count: 2,
                        frames: [
                            [[-1., -2., -3.], [1., 2., 3.]],
                            [[-5., -6., -7.], [5., 6., 7.]],
                        ]
                        .map(|frame| {
                            frame
                                .map(|position| raw::CvdVertex {
                                    tex_coord: TexCoord { u: 0., v: 0. },
                                    normal: [0., 0., 1.],
                                    position,
                                })
                                .into_iter()
                                .collect()
                        })
                        .into_iter()
                        .collect(),
                        frame_extra: vec![0., 10.],
                        material_count: 0,
                        materials: vec![],
                    },
                    matrix: Matrix44f([0.; 16]),
                }),
                children,
            }
        }

        struct Fixture(std::path::PathBuf);
        impl Drop for Fixture {
            fn drop(&mut self) {
                let _ = std::fs::remove_file(self.0.join("fixture.cvd"));
                let _ = std::fs::remove_file(self.0.join("fixture.ani"));
                let _ = std::fs::remove_dir(&self.0);
            }
        }
        let fixture = Fixture(std::env::temp_dir().join(format!(
            "yaobow-cvd-box-{}-{}",
            std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)
                .unwrap().as_nanos()
        )));
        std::fs::create_dir(&fixture.0).unwrap();
        let write = |nodes| {
            let mut bytes = vec![];
            raw::write_cvd(
                &mut bytes,
                &raw::CvdFile {
                    version: raw::CvdVersion::V2,
                    models: nodes,
                },
            )
            .unwrap();
            std::fs::write(fixture.0.join("fixture.cvd"), bytes).unwrap();
        };
        let vfs = MiniFs::new(true).mount("/", mini_fs::LocalFs::new(&fixture.0));
        let load = || {
            create_entity_from_cvd_model(
                Rc::new(super::super::mechanism_tests::UnusedFactory),
                &vfs,
                "/fixture.cvd",
                "fixture".into(),
                true,
            )
        };
        write(vec![node(3., vec![])]);
        let first = load();
        let before = script_model_box(&first).unwrap();
        assert_eq!(
            [before.size.x, before.size.y, before.size.z],
            [10., 12., 14.]
        );
        assert_eq!(before.transform[0][3], 3.);
        first
            .transform()
            .borrow_mut()
            .translate_local(&Vec3::new(3000., 0., 0.));
        set_animation_time(&first, 7.);
        let held = script_model_box(&first).unwrap();
        assert_eq!(held.transform.floats(), before.transform.floats());
        assert_eq!([held.size.x, held.size.y, held.size.z], [10., 12., 14.]);

        write(vec![node(100., vec![node(3., vec![])])]);
        let replacement = load();
        assert_eq!(replacement.children().len(), 2);
        assert!(
            replacement
                .children()
                .iter()
                .all(|node| node.children().is_empty())
        );
        for time in [0., 5.] {
            set_animation_time(&replacement, time);
            let children = replacement.children();
            let parent = children[0].transform();
            let child = children[1].transform();
            assert_eq!(parent.borrow().position().x, 100. + time * 10.);
            assert_eq!(child.borrow().position().x, 3. + time * 10.);
        }
        let merged = script_model_box(&replacement).unwrap();
        assert_eq!(
            [merged.size.x, merged.size.y, merged.size.z],
            [107., 14., 12.]
        );
        assert_eq!(script_model_box(&first).unwrap().transform[0][3], 3.);
        let mut missing_track = node(3., vec![]);
        missing_track.model.as_mut().unwrap().rotation_keyframes = None;
        write(vec![missing_track]);
        let unsupported = load();
        assert!(script_model_box(&unsupported).is_none());
        assert!(model_bounds(&unsupported).is_some());
        write(vec![node(3., vec![])]);
        std::fs::write(fixture.0.join("fixture.ani"), [0]).unwrap();
        assert!(script_model_box(&load()).is_none());
    }

    #[test]
    fn oriented_scale_uses_the_same_native_rotation_handedness_as_rotation_tracks() {
        use fileformats::pal3::cvd as raw;
        use fileformats::rwbs::Matrix44f;

        let half = std::f32::consts::FRAC_1_SQRT_2;
        let (sin, cos) = std::f32::consts::FRAC_PI_8.sin_cos();
        let file = raw::CvdFile {
            version: raw::CvdVersion::V2,
            models: vec![raw::CvdModelNode {
                model: Some(raw::CvdModel {
                    position_keyframes: Some(raw::CvdPositionKeyFrames {
                        version: 3,
                        frames: vec![raw::CvdPositionKeyFrame {
                            timestamp: 0.,
                            unknown: [0., 5., 7., 11., 0., 0., 0., 0., 0., 0.],
                        }],
                    }),
                    rotation_keyframes: Some(raw::CvdRotationKeyFrames {
                        version: 3,
                        frames: vec![raw::CvdRotationKeyFrame {
                            timestamp: 0.,
                            unknown: [0., half, 0., 0., half, 0., 0., 0., 0., 0.],
                        }],
                    }),
                    scale_keyframes: Some(raw::CvdScaleKeyFrames {
                        version: 3,
                        frames: vec![raw::CvdScaleKeyFrame {
                            timestamp: 0.,
                            unknown: [0., 2., 3., 4., 0., 0., sin, cos, 0., 0., 0., 0., 0., 0.],
                        }],
                    }),
                    scale_factor: -1.,
                    mesh: raw::CvdMesh {
                        frame_count: 0,
                        vertex_count: 0,
                        frames: vec![],
                        frame_extra: vec![],
                        material_count: 0,
                        materials: vec![],
                    },
                    matrix: Matrix44f([0.; 16]),
                }),
                children: vec![],
            }],
        };
        let mut bytes = vec![];
        raw::write_cvd(&mut bytes, &file).unwrap();
        let mut files = mini_fs::RamFs::new();
        files.touch("fixture.cvd", bytes.as_slice());
        let vfs = MiniFs::new(true).mount("/", files);
        let file = cvd_load_from_file(&vfs, "/fixture.cvd").unwrap();
        let entity = new_from_cvd_model_node(
            Rc::new(super::super::mechanism_tests::UnusedFactory),
            TextureSource::new(&MiniFs::new(true), None),
            "fixture.cvd",
            &file.models[0],
        );
        let component = entity.get_component(ICvdModel::uuid()).unwrap();
        let component = component.inner::<CvdModelComponent>();
        // Original gbGeomNode::Update (1001109e..100110fa), executed locally.
        for time in [None, Some(0.), Some(5.)] {
            if let Some(time) = time {
                component.set_time(time, time);
            }
            for (point, expected) in [
                (Vec3::new(0., 0., 0.), [5., 11., -7.]),
                (Vec3::new(1., 0., 0.), [2.5, 11.5, -7.]),
                (Vec3::new(0., 1., 0.), [5., 11., -3.]),
                (Vec3::new(0., 0., 1.), [5.5, 8.5, -7.]),
            ] {
                let point = Vec3::crossed_mat(&point, entity.transform().borrow().matrix());
                for (actual, expected) in [point.x, point.y, point.z].into_iter().zip(expected) {
                    assert!(
                        (actual - expected).abs() < 0.00001,
                        "{actual} != {expected}"
                    );
                }
            }
        }
    }

    #[test]
    #[ignore = "requires PAL3_CVD_TRANSFORM_ORACLE and both games' local assets"]
    fn shipped_cvd_part_transforms_match_original_update() {
        use std::collections::HashMap;
        let cases: serde_json::Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_CVD_TRANSFORM_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        let mut archives = HashMap::new();
        let mut entities = HashMap::new();
        for case in cases.as_array().unwrap() {
            let game = case["game"].as_str().unwrap();
            let archive = case["archive"].as_str().unwrap();
            let asset = case["asset"].as_str().unwrap();
            let key = (game.to_owned(), archive.to_owned(), asset.to_owned());
            let entity = entities.entry(key).or_insert_with(|| {
                let vfs = archives
                    .entry((game.to_owned(), archive.to_owned()))
                    .or_insert_with(|| {
                        let env = if game == "Pal3" {
                            "PAL3_ASSET_PATH"
                        } else {
                            "PAL3A_ASSET_PATH"
                        };
                        let path = Path::new(&std::env::var(env).unwrap()).join(archive);
                        MiniFs::new(true).mount("/", packfs::cpk::CpkFs::new(&path).unwrap())
                    });
                create_entity_from_cvd_model(
                    Rc::new(super::super::mechanism_tests::UnusedFactory),
                    vfs,
                    Path::new("/").join(asset),
                    asset.to_owned(),
                    true,
                )
            });
            let index = case["node"].as_u64().unwrap() as usize;
            let node = entity.children()[index].clone();
            let time = case["time"].as_f64().unwrap() as f32;
            let component = node.get_component(ICvdModel::uuid()).unwrap();
            let component = component.inner::<CvdModelComponent>();
            for sampled in [false, true] {
                if sampled {
                    component.set_time(time, time);
                } else if time != 0. {
                    continue;
                }
                for (point, expected) in [
                    Vec3::new(0., 0., 0.),
                    Vec3::new(1., 0., 0.),
                    Vec3::new(0., 1., 0.),
                    Vec3::new(0., 0., 1.),
                ]
                .iter()
                .zip(case["points"].as_array().unwrap())
                {
                    let point = Vec3::crossed_mat(point, node.transform().borrow().matrix());
                    for (actual, expected) in [point.x, point.y, point.z]
                        .into_iter()
                        .zip(expected.as_array().unwrap())
                    {
                        let expected = expected.as_f64().unwrap() as f32;
                        assert!(
                            (actual - expected).abs() < 0.001,
                            "{game} {asset} part {index} t={time} sampled={sampled}: {actual} != {expected}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn model_bounds_keep_all_source_vertices_independently_of_material_draws() {
        use crate::openpal3::loaders::cvd_loader::{CvdMesh as SourceMesh, CvdModel};

        for material_draw in [true, false] {
            let frames = [
                [[0., 0., 0.], [10., 20., 30.], [-100., -3., 5.]],
                [[1., 2., 3.], [200., 40., -70.], [0., -20., 1.]],
            ]
            .map(|frame| {
                frame
                    .map(|[x, y, z]| CvdVertex {
                        position: Vec3::new(x, y, z),
                        normal: Vec3::new(0., 1., 0.),
                        tex_coord: Vec2::new(0., 0.),
                    })
                    .into_iter()
                    .collect()
            })
            .into_iter()
            .collect();
            let materials = if material_draw {
                vec![CvdMaterial {
                    unknown_byte: 0,
                    color1: 0xffffffff,
                    color2: 0xffffffff,
                    color3: 0,
                    color4: 0,
                    texture_name: "unused.tga".into(),
                    triangle_count: 1,
                    triangles: Some(vec![CvdTriangle { indices: [0; 3] }]),
                }]
            } else {
                vec![]
            };
            let node = CvdModelNode {
                model: Some(CvdModel {
                    unknown_byte: 1,
                    scale_factor: 1.,
                    position_keyframes: None,
                    rotation_keyframes: None,
                    scale_keyframes: None,
                    mesh: SourceMesh {
                        frame_count: 2,
                        vertex_count: 3,
                        frames,
                        unknown_data: vec![0., 1.],
                        material_count: materials.len() as u32,
                        materials,
                    },
                }),
                children: None,
            };
            let entity = new_from_cvd_model_node(
                Rc::new(super::super::mechanism_tests::UnusedFactory),
                TextureSource::new(&MiniFs::new(true), None),
                "fixture.cvd",
                &node,
            );
            for time in [0., 1.] {
                set_animation_time(&entity, time);
                let (min, max) = model_bounds(&entity).unwrap();
                assert_eq!([min.x, min.y, min.z], [-100., -20., -70.]);
                assert_eq!([max.x, max.y, max.z], [200., 40., 30.]);
            }
            if material_draw {
                let component = entity.get_component(ICvdModel::uuid()).unwrap();
                assert_eq!(
                    component.inner::<CvdModelComponent>().meshes[0].bounds,
                    Some(([0., 0., 0.], [1., 2., 3.]))
                );
            }
        }
    }

    #[test]
    fn native_rotation_does_not_shrink_nonunit_or_linear_fallback_quaternions() {
        let mut transform = Transform::new();
        rotate_cvd(&mut transform, &Quaternion::new(0., 0., 0., 0.9));
        let point = Vec3::crossed_mat(&Vec3::new(1., 2., 3.), transform.matrix());
        assert_eq!([point.x, point.y, point.z], [1., 2., 3.]);
        let q = cvd_slerp(
            &Quaternion::new(0., 0., 0., 1.),
            &Quaternion::new(0.004, 0., 0., 0.999992),
            0.5,
        );
        let mut transform = Transform::new();
        rotate_cvd(&mut transform, &q);
        let point = Vec3::crossed_mat(&Vec3::new(0., 1., 0.), transform.matrix());
        assert!((point.y - 0.999992).abs() < 1e-7);
        assert!((point.z - 0.003999984).abs() < 1e-7);
    }

    fn animated_mesh() -> CvdMesh {
        animated_mesh_with_colors([0xffffffff, 0xffffffff, 0xff0b0b0b, 0xff000000])
    }

    fn animated_mesh_with_colors(colors: [u32; 4]) -> CvdMesh {
        let frames = [0., 10.].map(|offset| {
            (0..3)
                .map(|i| CvdVertex {
                    position: Vec3::new(i as f32 + offset, 0., 0.),
                    normal: Vec3::new(0., 1. - offset / 5., 0.),
                    tex_coord: Vec2::new(i as f32 + offset / 10., offset / 5.),
                })
                .collect::<Vec<_>>()
        });
        CvdMesh::new(
            &frames,
            &CvdMaterial {
                unknown_byte: 1,
                color1: colors[0],
                color2: colors[1],
                color3: colors[2],
                color4: colors[3],
                texture_name: String::new(),
                triangle_count: 1,
                triangles: Some(vec![CvdTriangle { indices: [2, 0, 2] }]),
            },
            MaterialDef::builder(&crate::openpal3::presentation::PAL3_PROP_PROGRAM).build(),
        )
    }

    #[test]
    fn native_cvd_colors_keep_diffuse_alpha_separate_from_ambient_and_emission() {
        let mesh = animated_mesh_with_colors([0x80402010, 0x20191919, 0xff0b0b0b, 0x407f7f7f]);
        for material in &mesh.materials {
            assert_eq!(
                material.params().tint,
                [64. / 255., 32. / 255., 16. / 255., 128. / 255.]
            );
            assert_eq!(
                material.params().ambient,
                [25. / 255., 25. / 255., 25. / 255., 32. / 255.]
            );
            assert_eq!(&material.params().emissive[..3], &[127. / 255.; 3]);
        }
    }

    #[test]
    fn native_cvd_lights_rank_full_table_brightness_instead_of_nearest_distance() {
        use radiance::scene::SceneLight;
        let mut lights = vec![SceneLight::new(Vec3::new(1., 0., 0.), [0.1; 3]); 18];
        lights.push(SceneLight::with_range(
            Vec3::new(10000., 0., 0.),
            [0.9, 0.6, 0.3],
            [10., 20.],
        ));
        lights.push(SceneLight::new(Vec3::new(-10000., 0., 0.), [0.4; 3]));
        let scene = CvdSceneLighting::new(&SceneLighting::new([0.1; 3], lights), "m01", false);
        let selected = scene.select(Vec3::new(0., 0., 0.));
        assert_eq!(
            selected.positions,
            [[10000., 0., 0., 1.], [-10000., 0., 0., 1.]]
        );
        assert_eq!(selected.colors[0], [0.9, 0.6, 0.3, 1.]);
        assert_eq!(selected.ambient[0], selected.colors[0]);
    }

    #[test]
    fn native_cvd_scene_emission_policy_reaches_nested_materials() {
        let root = CoreEntity::create("placement".into(), true);
        let child = playback_node(2.);
        root.attach(child.clone());
        let component = child.get_component(ICvdModel::uuid()).unwrap();
        let component = component.inner::<CvdModelComponent>();
        for (cpk, night, expected) in [
            ("m01", false, 0.7),
            ("m01", true, 0.),
            ("M19", true, 0.7),
            ("m20", true, 0.7),
            ("m25", true, 0.7),
        ] {
            configure_scene_materials(&root, &SceneLighting::default(), cpk, night);
            for material in &component.meshes[0].materials {
                let material = component.material_for_render(material);
                assert_eq!(material.params().emissive[3], expected);
                assert_eq!(material.params().tint[3], 1.);
            }
        }
    }

    #[test]
    fn native_cvd_attenuation_reselects_lights_after_placement_moves_without_mutating_shared_draws()
    {
        use radiance::scene::SceneLight;
        let root = CoreEntity::create("placement".into(), true);
        root.transform()
            .borrow_mut()
            .set_position(&Vec3::new(5000., 0., 0.));
        let child = playback_node(2.);
        root.attach(child.clone());
        let mut lamp = SceneLight::new(Vec3::new(50., 0., 0.), [1.; 3]);
        lamp.shading = Some(SceneLightShading {
            position: lamp.position,
            diffuse: lamp.color,
            ambient: [0.; 3],
            specular: None,
            attenuation: [0.01, 1. / 100., 0.],
            affects_baked: false,
        });
        let scene = SceneLighting::new(
            [0.1; 3],
            vec![
                SceneLight::new(Vec3::new(1000., 0., 0.), [0.25; 3]),
                SceneLight::new(Vec3::new(-1000., 0., 0.), [0.2; 3]),
                lamp,
            ],
        );
        configure_scene_materials(&root, &scene, "m01", false);
        root.load();
        let before = child.get_rendering_component().unwrap();
        root.transform()
            .borrow_mut()
            .set_position(&Vec3::new(0., 0., 0.));
        root.update(0.);
        let after = child.get_rendering_component().unwrap();
        assert!(!Rc::ptr_eq(&before, &after));
        assert_eq!(after.render_objects().len(), 2);
        for (a, b) in before.render_objects().iter().zip(after.render_objects()) {
            assert_eq!(a.as_dyn().local_aabb(), b.as_dyn().local_aabb());
        }
        let component = child.get_component(ICvdModel::uuid()).unwrap();
        let component = component.inner::<CvdModelComponent>();
        let params = component.material_for_render(&component.meshes[0].materials[0]);
        assert_eq!(params.params().light_positions[0], [50., 0., 0., 1.]);
        assert_eq!(params.params().light_ambient[0], [0., 0., 0., 1.]);
        assert_eq!(params.params().light_attenuation[0], [0.01, 0.01, 0., 0.]);
        root.update(0.);
        assert!(Rc::ptr_eq(
            &after,
            &child.get_rendering_component().unwrap()
        ));
        root.unload();
    }

    #[test]
    #[ignore = "requires original game assets via PAL3_ASSET_PATH"]
    fn shipped_background_cvd_loads_and_animates_uvs_at_native_rate_in_both_games() {
        use crate::openpal3::loaders::{nav_loader::NavFile, scn_loader::ScnFile};
        use radiance::scene::{CoreScene, ISceneExt};
        let path = std::env::var("PAL3_ASSET_PATH").expect("PAL3_ASSET_PATH");
        let vfs = Rc::new(packfs::init_virtual_fs(Path::new(&path), None));
        for game in [crate::GameType::PAL3, crate::GameType::PAL3A] {
            let assets = Rc::new(crate::openpal3::asset_manager::AssetManager::new_for_game(
                Rc::new(super::super::mechanism_tests::UnusedFactory),
                vfs.clone(),
                game,
            ));
            let core = CoreScene::create();
            let scene = crate::openpal3::scene::ScnScene::new(
                core.clone(),
                &assets,
                "m01",
                "1",
                ScnFile {
                    cpk_name: "m01".into(),
                    scn_name: "1".into(),
                    scn_base_name: "1".into(),
                    scene_type: 2,
                    is_night: false,
                    skybox_id: 0,
                    roles: vec![],
                    nodes: vec![],
                },
                NavFile {
                    version: 1,
                    maps: vec![],
                    unknown2: vec![],
                },
            );
            scene.load_objects_for_test();
            let background = core
                .root_entities()
                .into_iter()
                .find(|e| e.name() == "BACKGROUND_CVD")
                .expect("background CVD alongside POL");
            background.load();
            let child = background.children()[0].clone();
            let component = child.get_component(ICvdModel::uuid()).unwrap();
            let component = component.inner::<CvdModelComponent>();
            let mesh = &component.meshes[0];
            let before = mesh.sampled_vertices(sample_mesh_frame(&component.mesh_timestamps, 0.));
            background.update(1.25);
            assert_eq!(component.mesh_time.get(), 0.25);
            let after = mesh.sampled_vertices(sample_mesh_frame(
                &component.mesh_timestamps,
                component.mesh_time.get(),
            ));
            assert!(
                (0..before.count()).any(|i| {
                    let a = before.tex_coord(i).unwrap();
                    let b = after.tex_coord(i).unwrap();
                    a.x != b.x || a.y != b.y
                }),
                "original 1.cvd must advance its UV-only animation"
            );
            for i in 0..before.count() {
                let a = before.position(i).unwrap();
                let b = after.position(i).unwrap();
                assert!(Vec3::sub(a, b).norm() < 0.0001);
            }
            background.unload();
        }
    }

    #[test]
    #[ignore = "requires original game assets via PAL3_ASSET_PATH"]
    fn shipped_m06_cvd_skips_empty_grey_slots_without_shifting_drawable_material_colors() {
        fn materials(
            entity: &ComRc<IEntity>,
            result: &mut Vec<radiance::rendering::MaterialParams>,
        ) {
            if let Some(component) = entity.get_component(ICvdModel::uuid()) {
                let component = component.inner::<CvdModelComponent>();
                result.extend(
                    component
                        .meshes
                        .iter()
                        .flat_map(|mesh| mesh.materials.iter())
                        .map(|m| *component.material_for_render(m).params()),
                );
            }
            for child in entity.children() {
                materials(&child, result);
            }
        }
        let path = std::env::var("PAL3_ASSET_PATH").expect("PAL3_ASSET_PATH");
        let vfs = Rc::new(packfs::init_virtual_fs(Path::new(&path), None));
        fn empty_grey_slots(nodes: &[CvdModelNode]) -> usize {
            nodes
                .iter()
                .map(|node| {
                    let own = node.model.as_ref().map_or(0, |model| {
                        model
                            .mesh
                            .materials
                            .iter()
                            .filter(|m| {
                                if m.color1 != 0xff7f7f7f {
                                    return false;
                                }
                                assert!(
                                    m.triangles.is_none(),
                                    "original grey slots are not drawable"
                                );
                                true
                            })
                            .count()
                    });
                    own + node
                        .children
                        .as_ref()
                        .map_or(0, |children| empty_grey_slots(children))
                })
                .sum()
        }
        let original = cvd_load_from_file(&vfs, "/scene/m06/2/_e.cvd").unwrap();
        assert_eq!(empty_grey_slots(&original.models), 15);
        for game in [crate::GameType::PAL3, crate::GameType::PAL3A] {
            let assets = crate::openpal3::asset_manager::AssetManager::new_for_game(
                Rc::new(super::super::mechanism_tests::UnusedFactory),
                vfs.clone(),
                game,
            );
            let entity = assets.load_scn_cvd("m06", "2", "_e.cvd", false, 1).unwrap();
            configure_scene_materials(&entity, &SceneLighting::default(), "m06", false);
            let mut params = vec![];
            materials(&entity, &mut params);
            assert_eq!(
                params.len(),
                9,
                "seven drawable materials include two transparent pairs"
            );
            for p in params {
                assert_eq!(p.tint, [1.; 4]);
                assert_eq!(p.ambient, [1.; 4]);
                assert_eq!(p.emissive, [0., 0., 0., 0.7]);
            }
        }
    }

    #[test]
    fn mesh_frames_follow_native_absolute_timestamps_and_final_clamp() {
        let times = [0., 1. / 6., 1. / 3.];
        assert_eq!(sample_mesh_frame(&times, 0.), (0, 1, 0.));
        assert_eq!(sample_mesh_frame(&times, 1. / 12.), (0, 1, 0.5));
        assert_eq!(sample_mesh_frame(&times, 1. / 6.), (1, 2, 0.));
        assert_eq!(sample_mesh_frame(&times, 1.), (2, 2, 0.));
        assert_eq!(sample_mesh_frame(&[2., 3., 5.], 4.), (1, 2, 0.5));
        assert_eq!(sample_mesh_frame(&times, -1.), (0, 0, 0.));
        assert_eq!(sample_mesh_frame(&[0., 0., 1.], 0.), (1, 2, 0.));
        assert_eq!(sample_mesh_frame(&[], 0.), (0, 0, 0.));
    }

    #[test]
    fn mesh_frames_reindex_and_blend_positions_and_uvs_but_copy_earlier_normals() {
        let mesh = animated_mesh();
        assert_eq!(mesh.indices, [0, 1, 0]);
        let vertices = mesh.sampled_vertices((0, 1, 0.25));
        assert_eq!(vertices.count(), 2);
        assert_eq!(vertices.position(0).unwrap().x, 4.5);
        assert_eq!(vertices.position(1).unwrap().x, 2.5);
        assert_eq!(vertices.tex_coord(0).unwrap().x, 2.25);
        assert_eq!(vertices.tex_coord(0).unwrap().y, 0.5);
        assert_eq!(vertices.normal(0).unwrap().y, 1.);
        assert_eq!(mesh.sampled_vertices((1, 1, 0.)).normal(0).unwrap().y, -1.);
        assert_eq!(mesh.bounds, Some(([0., 0., 0.], [12., 0., 0.])));
    }

    #[test]
    fn native_material_modes_separate_opaque_and_two_pass_transparency() {
        let base = MaterialDef::builder(&crate::openpal3::presentation::PAL3_PROP_PROGRAM).build();
        let opaque = material_passes(base.clone(), 0);
        assert_eq!(opaque.len(), 1);
        assert_eq!(opaque[0].blend(), BlendMode::Opaque);
        assert_eq!(opaque[0].params().alpha_ref, 0.);
        let transparent = material_passes(base, 1);
        assert_eq!(transparent.len(), 2);
        assert_eq!(transparent[0].blend(), BlendMode::AlphaTest);
        assert_eq!(transparent[0].depth(), DepthMode::TestWrite);
        assert_eq!(transparent[0].params().alpha_ref, 245. / 255.);
        assert_eq!(transparent[1].blend(), BlendMode::AlphaBlend);
        assert_eq!(transparent[1].depth(), DepthMode::TestOnly);
    }

    #[test]
    fn mesh_only_animation_updates_both_render_passes_and_loads_a_restored_pose() {
        let factory = Rc::new(super::super::mechanism_tests::UnusedFactory);
        let root = CoreEntity::create("placed object".into(), true);
        root.transform()
            .borrow_mut()
            .set_position(&Vec3::new(50., 60., 70.));
        let child = CoreEntity::create("animated mesh".into(), true);
        let mut component = CvdModelComponent::new(child.clone(), factory);
        component.mesh_timestamps = vec![0., 5.];
        component.meshes = vec![animated_mesh()];
        child.add_component(ICvdModel::uuid(), ComRc::from_object(component));
        root.attach(child.clone());
        assert_eq!(animation_duration(&root), 5.);
        set_animation_time(&root, 2.5);
        root.load();
        let rendering = child.get_rendering_component().unwrap();
        assert_eq!(rendering.render_objects().len(), 2);
        for object in rendering.render_objects() {
            assert_eq!(
                object.as_dyn().local_aabb(),
                Some(([5., 0., 0.], [7., 0., 0.]))
            );
        }
        for time in [5., 5., 10., 0.] {
            set_animation_time(&root, time);
            let offset = if time == 0. { 0. } else { 10. };
            for object in rendering.render_objects() {
                assert_eq!(
                    object.as_dyn().local_aabb(),
                    Some(([offset, 0., 0.], [offset + 2., 0., 0.]))
                );
            }
        }
        assert_eq!(root.transform().borrow().position().x, 50.);
        assert_eq!(root.transform().borrow().position().y, 60.);
        assert_eq!(root.transform().borrow().position().z, 70.);
        root.unload();
    }

    fn playback_node(duration: f32) -> ComRc<IEntity> {
        let entity = CoreEntity::create("animated node".into(), true);
        let mut component = CvdModelComponent::new(
            entity.clone(),
            Rc::new(super::super::mechanism_tests::UnusedFactory),
        );
        component.mesh_timestamps = vec![0., duration];
        component.meshes = vec![animated_mesh()];
        entity.add_component(ICvdModel::uuid(), ComRc::from_object(component));
        entity
    }

    fn assert_mesh_offset(entity: &ComRc<IEntity>, offset: f32) {
        for object in entity.get_rendering_component().unwrap().render_objects() {
            assert_eq!(
                object.as_dyn().local_aabb(),
                Some(([offset, 0., 0.], [offset + 2., 0., 0.]))
            );
        }
    }

    #[test]
    fn ambient_playback_wraps_each_node_independently_without_moving_placement() {
        let root = CoreEntity::create("placed object".into(), true);
        root.transform()
            .borrow_mut()
            .set_position(&Vec3::new(50., 60., 70.));
        let short = playback_node(2.);
        let long = playback_node(5.);
        short.attach(long.clone());
        root.attach(short.clone());
        configure_scene_playback(&root, 0, 0);
        root.load();
        root.update(2.5);
        assert_mesh_offset(&short, 2.5);
        assert_mesh_offset(&long, 5.);
        root.update(10.);
        assert_mesh_offset(&short, 2.5);
        assert_mesh_offset(&long, 5.);
        assert_eq!(root.transform().borrow().position().x, 50.);
        assert_eq!(root.transform().borrow().position().y, 60.);
        assert_eq!(root.transform().borrow().position().z, 70.);
        root.unload();
    }

    #[test]
    fn scripted_open_door_restarts_all_cvd_children_once_at_twice_native_speed() {
        let root = CoreEntity::create("door".into(), true);
        let short = playback_node(2.);
        let long = playback_node(5.);
        root.attach(short.clone());
        root.attach(long.clone());
        assert_eq!(restart_once(&root), None);
        root.add_component(
            ICvdModel::uuid(),
            ComRc::from_object(CvdModelComponent::new(
                root.clone(),
                Rc::new(super::super::mechanism_tests::UnusedFactory),
            )),
        );
        configure_scene_playback(&root, 4, 0);
        root.load();
        assert_eq!(restart_once(&root), Some(true));
        assert!(!animation_finished(&root));
        root.update(0.75);
        assert_mesh_offset(&short, 7.5);
        assert_mesh_offset(&long, 3.);
        assert!(!animation_finished(&root));
        root.update(1.75);
        assert!(animation_finished(&root));
        assert_eq!(
            short
                .get_component(ICvdModel::uuid())
                .unwrap()
                .inner::<CvdModelComponent>()
                .playback_time
                .get(),
            2.
        );
        assert_eq!(
            long.get_component(ICvdModel::uuid())
                .unwrap()
                .inner::<CvdModelComponent>()
                .playback_time
                .get(),
            5.
        );
        root.update(3.);
        assert!(animation_finished(&root));
        assert_eq!(restart_once(&root), Some(true));
        assert!(!animation_finished(&root));
        root.unload();
    }

    #[test]
    fn native_startup_pause_table_and_script_owned_poses_do_not_autoplay() {
        for (kind, mode) in [
            (1, 0),
            (2, 0),
            (4, 0),
            (6, 0),
            (12, 0),
            (14, 0),
            (17, 1),
            (19, 0),
            (23, 0),
            (26, 0),
            (29, 0),
            (32, 0),
            (41, 0),
        ] {
            let root = CoreEntity::create("placed object".into(), true);
            let child = playback_node(2.);
            root.attach(child.clone());
            configure_scene_playback(&root, kind, mode);
            root.load();
            root.update(1.);
            assert_mesh_offset(&child, 0.);
            set_animation_time(&root, 2.);
            root.update(10.);
            assert_mesh_offset(&child, 10.);
            root.unload();
        }

        let root = CoreEntity::create("placed object".into(), true);
        let child = playback_node(2.);
        root.attach(child.clone());
        configure_scene_playback(&root, 17, 0);
        root.load();
        root.update(1.);
        assert_mesh_offset(&child, 5.);
        set_animation_time(&root, 1.);
        root.update(10.);
        assert_mesh_offset(&child, 5.);
        root.unload();
    }

    #[test]
    fn startup_once_holds_transform_endpoint_but_wraps_mesh_until_externally_owned() {
        use crate::openpal3::loaders::cvd_loader::CvdPositionKeyFrame;
        let root = CoreEntity::create("placed object".into(), true);
        let child = playback_node(2.);
        let component = child.get_component(ICvdModel::uuid()).unwrap();
        let key = |timestamp, x| CvdPositionKeyFrame {
            timestamp,
            position: Vec3::new(x, 0., 0.),
            unknown1: 0.,
            unknown2: 0.,
            unknown3: 0.,
            unknown4: 0.,
            unknown5: 0.,
            unknown6: 0.,
            unknown7: 0.,
            unknown8: 0.,
            unknown9: 0.,
            unknown10: 0.,
        };
        let mut track_component = CvdModelComponent::new(
            CoreEntity::create("transform node".into(), true),
            Rc::new(super::super::mechanism_tests::UnusedFactory),
        );
        track_component.position_keyframes = Some(CvdPositionKeyFrames {
            version: 3,
            frames: vec![key(0., 0.), key(2., 20.)],
        });
        let transform_node = track_component.entity.clone();
        transform_node.add_component(ICvdModel::uuid(), ComRc::from_object(track_component));
        child.attach(transform_node.clone());
        root.attach(child.clone());
        configure_scene_playback(&root, 16, 0);
        root.load();
        root.update(1.);
        assert_mesh_offset(&child, 5.);
        assert_eq!(transform_node.transform().borrow().position().x, 10.);
        root.update(1.);
        assert_mesh_offset(&child, 0.);
        assert_eq!(transform_node.transform().borrow().position().x, 20.);
        root.update(5.);
        assert_mesh_offset(&child, 0.);
        assert_eq!(
            component.inner::<CvdModelComponent>().playback_time.get(),
            2.
        );
        set_animation_time(&root, 2.);
        root.update(5.);
        assert_mesh_offset(&child, 10.);
        assert_eq!(transform_node.transform().borrow().position().x, 20.);
        root.unload();
    }

    #[test]
    fn mechanism_tracks_normalize_time_and_clamp_at_endpoints() {
        let keys = [5., 6., 8.];
        assert_eq!(track_duration(&keys, |t| *t), 3.);
        assert_eq!(sample_pair(&keys, -1., |t| *t), Some((&5., &5., 0.)));
        assert_eq!(sample_pair(&keys, 2., |t| *t), Some((&6., &8., 0.5)));
        assert_eq!(sample_pair(&keys, 10., |t| *t), Some((&8., &8., 0.)));
        assert!(sample_pair::<f32>(&[], 0., |t| *t).is_none());
    }

    fn assert_quaternion_close(actual: Quaternion, expected: [f32; 4]) {
        let actual = [actual.x, actual.y, actual.z, actual.w];
        for (actual, expected) in actual.into_iter().zip(expected) {
            assert!((actual - expected).abs() < 2e-6, "{actual} != {expected}");
        }
    }

    #[test]
    fn cvd_slerp_matches_native_trigonometric_path() {
        let a = Quaternion::new(0.10259784, -0.20519568, 0.30779353, 0.9233805);
        let b = Quaternion::new(-0.27216554, 0.4082483, 0.5443311, 0.68041384);
        assert_quaternion_close(
            cvd_slerp(&a, &b, 0.37),
            [-0.04186401, 0.028156843, 0.43011978, 0.901361],
        );
    }

    #[test]
    fn cvd_slerp_preserves_native_linear_fallback() {
        let a = Quaternion::new(0., 0., 0., 1.);
        let b = Quaternion::new(0.004, 0., 0., 0.999992);
        let result = cvd_slerp(&a, &b, 0.25);
        assert_quaternion_close(result, [0.001, 0., 0., 0.999998]);
        assert!(result.x * result.x + result.w * result.w < 1.);

        // Native midpoint result for shipped M17/_A1.CVD scale track 2,
        // segment 5. This segment takes the linear fallback.
        let a = Quaternion::new(6.8251054e-9, -6.539721e-9, -0.0040366095, 0.99999183);
        let b = Quaternion::new(2.9920837e-8, -2.2871445e-8, -0.008368583, 0.9999649);
        assert_quaternion_close(
            cvd_slerp(&a, &b, 0.5),
            [1.8372988e-8, -1.4705595e-8, -0.0062025995, 0.99997836],
        );
    }
}

struct CvdMesh {
    materials: Vec<MaterialDef>,
    frames: Vec<VertexBuffer>,
    indices: Vec<u32>,
    bounds: Option<([f32; 3], [f32; 3])>,
}

impl CvdMesh {
    pub fn new(
        all_frames: &[Vec<CvdVertex>],
        cvd_material: &CvdMaterial,
        material: MaterialDef,
    ) -> Self {
        let components =
            VertexComponents::POSITION | VertexComponents::NORMAL | VertexComponents::TEXCOORD;

        let mut index_map = std::collections::HashMap::new();
        let mut reversed_index = vec![];
        let mut get_new_index = |index: u16| -> u32 {
            if index_map.contains_key(&index) {
                index_map[&index]
            } else {
                let new_index = reversed_index.len() as u32;
                reversed_index.push(index as usize);
                index_map.insert(index, new_index);
                new_index
            }
        };

        let mut indices: Vec<u32> = vec![];
        for t in cvd_material.triangles.as_ref().unwrap() {
            indices.push(get_new_index(t.indices[0]));
            indices.push(get_new_index(t.indices[1]));
            indices.push(get_new_index(t.indices[2]));
        }

        let frames = all_frames
            .iter()
            .map(|frame| {
                let mut vertices = VertexBuffer::new(components, reversed_index.len());
                for (i, &source) in reversed_index.iter().enumerate() {
                    let vert = &frame[source];
                    vertices.set_data(
                        i,
                        Some(&vert.position),
                        Some(&vert.normal),
                        None,
                        Some(&vert.tex_coord),
                        None,
                    );
                }
                vertices
            })
            .collect::<Vec<_>>();
        let bounds = frames.iter().filter_map(VertexBuffer::aabb_min_max).reduce(
            |(min, max), (next_min, next_max)| {
                (
                    std::array::from_fn(|i| min[i].min(next_min[i])),
                    std::array::from_fn(|i| max[i].max(next_max[i])),
                )
            },
        );

        CvdMesh {
            materials: {
                let mut params = *material.params();
                // Native D3DMATERIAL upload at 0x10012121. Shipped geometry
                // effects consume diffuse/ambient/emissive, not specular/power.
                params.tint = argb_color(cvd_material.color1);
                params.ambient = argb_color(cvd_material.color2);
                params.emissive = argb_color(cvd_material.color4);
                material_passes(material.with_params(params), cvd_material.unknown_byte)
            },
            frames,
            indices,
            bounds,
        }
    }

    fn sampled_vertices(&self, frame: (usize, usize, f32)) -> VertexBuffer {
        let mut vertices = self.frames[frame.0].clone();
        if frame.0 != frame.1 {
            self.write_frame(&mut vertices, frame);
        }
        vertices
    }

    fn write_frame(&self, vertices: &mut VertexBuffer, (a, b, weight): (usize, usize, f32)) {
        let (a, b) = (&self.frames[a], &self.frames[b]);
        for i in 0..vertices.count() {
            let position = Vec3::lerp(a.position(i).unwrap(), b.position(i).unwrap(), weight);
            let (uv_a, uv_b) = (a.tex_coord(i).unwrap(), b.tex_coord(i).unwrap());
            let uv = Vec2::new(
                uv_a.x * (1. - weight) + uv_b.x * weight,
                uv_a.y * (1. - weight) + uv_b.y * weight,
            );
            // gbengine.dll 0x10012e1d copies the earlier frame's normal.
            vertices.set_component(i, VertexComponents::POSITION, |p: &mut Vec3| *p = position);
            vertices.set_component(i, VertexComponents::NORMAL, |n: &mut Vec3| {
                *n = *a.normal(i).unwrap()
            });
            vertices.set_component(i, VertexComponents::TEXCOORD, |t: &mut Vec2| *t = uv);
        }
    }
}
