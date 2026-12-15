use std::collections::HashMap;

use crosscom::ComRc;
use radiance::{
    comdef::{
        IArmatureComponent, IArmatureComponentExt, IEntity, IEntityExt, IHAnimBoneComponent,
        IHAnimBoneComponentExt, IScene, ISceneExt,
    },
    components::mesh::skinned_mesh::AnimationState,
    math::Vec3,
};

use super::asset_loader::AssetLoader;

const SWDHC_HEAD_BONE_ID: u32 = 5400;

pub struct Swd5Role {
    pub entity: ComRc<IEntity>,
    pub armature: Option<ComRc<IArmatureComponent>>,
    pub hair_armature: Option<ComRc<IArmatureComponent>>,
    pub face_entity: Option<ComRc<IEntity>>,
    pub head_bone: Option<ComRc<IEntity>>,
    pub position: Vec3,
    pub direction_deg: f32,
    pub visible: bool,
    pub motion_looping: bool,
}

impl Swd5Role {
    fn apply_transform(&self) {
        self.entity
            .transform()
            .borrow_mut()
            .set_position(&self.position)
            .look_at(&Vec3::new(
                self.position.x,
                self.position.y,
                self.position.z + 1.,
            ))
            .rotate_axis_angle_local(&Vec3::UP, self.direction_deg.to_radians());
    }

    fn sync_face_to_head_bone(&self) {
        if let (Some(face), Some(head_bone)) = (self.face_entity.as_ref(), self.head_bone.as_ref())
        {
            let m = *head_bone.world_transform().matrix();
            face.transform().borrow_mut().set_matrix(m);
        }
    }
}

enum CameraAnim {
    ViewLerp {
        start: [f32; 3],
        target: [f32; 3],
        elapsed: f32,
        duration: f32,
    },
    Rotate {
        target_dx: f32,
        target_dy: f32,
        deg_per_sec: f32,
    },
}

pub struct Swd5Scene {
    pub scene: ComRc<IScene>,
    pub camera_look_at: Vec3,
    pub camera_position: Vec3,
    camera_dx: f32,
    camera_dy: f32,
    camera_dis: f32,
    camera_anim: Option<CameraAnim>,
    roles: HashMap<i32, Swd5Role>,
}

impl Swd5Scene {
    pub fn load(asset_loader: &AssetLoader, map_id: i32) -> anyhow::Result<Self> {
        let fld = asset_loader.load_fld(map_id)?;
        let map = asset_loader.load_map(fld.map_file.to_string())?;
        let scene = asset_loader.load_scene_dff(&map.model_chunk.model_file.to_string())?;
        scene.camera_mut().set_fov43(60_f32.to_radians());

        Ok(Self {
            scene,
            camera_look_at: Vec3::new(0., 0., 0.),
            camera_position: Vec3::new(0., 0., 0.),
            camera_dx: 0.,
            camera_dy: 0.,
            camera_dis: 15.,
            camera_anim: None,
            roles: HashMap::new(),
        })
    }

    pub fn update(&mut self, delta_sec: f32) {
        for role in self.roles.values() {
            role.sync_face_to_head_bone();
        }

        let anim = match self.camera_anim.take() {
            Some(a) => a,
            None => return,
        };

        match anim {
            CameraAnim::ViewLerp {
                start,
                target,
                mut elapsed,
                duration,
            } => {
                elapsed += delta_sec;
                let t = if duration <= 0. {
                    1.
                } else {
                    (elapsed / duration).clamp(0., 1.)
                };
                let dx = start[0] + (target[0] - start[0]) * t;
                let dy = start[1] + (target[1] - start[1]) * t;
                let dis = start[2] + (target[2] - start[2]) * t;
                self.set_camera_delta(dx, dy, dis);
                if t < 1. {
                    self.camera_anim = Some(CameraAnim::ViewLerp {
                        start,
                        target,
                        elapsed,
                        duration,
                    });
                }
            }
            CameraAnim::Rotate {
                target_dx,
                target_dy,
                deg_per_sec,
            } => {
                let step = deg_per_sec.abs() * delta_sec;
                let next_dx = move_toward(self.camera_dx, target_dx, step);
                let next_dy = move_toward(self.camera_dy, target_dy, step);
                let dis = self.camera_dis;
                self.set_camera_delta(next_dx, next_dy, dis);
                let done = (next_dx - target_dx).abs() < 1e-3 && (next_dy - target_dy).abs() < 1e-3;
                if !done {
                    self.camera_anim = Some(CameraAnim::Rotate {
                        target_dx,
                        target_dy,
                        deg_per_sec,
                    });
                }
            }
        }
    }

    pub fn is_camera_running(&self) -> bool {
        self.camera_anim.is_some()
    }

    pub fn finish_camera_anim(&mut self) {
        if let Some(anim) = self.camera_anim.take() {
            match anim {
                CameraAnim::ViewLerp { target, .. } => {
                    self.set_camera_delta(target[0], target[1], target[2]);
                }
                CameraAnim::Rotate {
                    target_dx,
                    target_dy,
                    ..
                } => {
                    let dis = self.camera_dis;
                    self.set_camera_delta(target_dx, target_dy, dis);
                }
            }
        }
    }

    pub fn start_camera_view(&mut self, dx: f32, dy: f32, dis: f32, time: f32) {
        if time <= 0. {
            self.camera_anim = None;
            self.set_camera_delta(dx, dy, dis);
        } else {
            self.camera_anim = Some(CameraAnim::ViewLerp {
                start: [self.camera_dx, self.camera_dy, self.camera_dis],
                target: [dx, dy, dis],
                elapsed: 0.,
                duration: time,
            });
        }
    }

    pub fn start_camera_rot(&mut self, target_dx: f32, target_dy: f32, speed: f32) {
        if speed == 0. {
            self.camera_anim = None;
            let dis = self.camera_dis;
            self.set_camera_delta(target_dx, target_dy, dis);
            return;
        }
        // SWD5/SWDHC passes small per-frame angular increments (e.g. -0.03 deg/tick at ~60fps).
        // Scale to degrees/sec with a sensible floor so slow cutscenes remain responsive.
        let deg_per_sec = (speed.abs() * 60.).max(1.5);
        self.camera_anim = Some(CameraAnim::Rotate {
            target_dx,
            target_dy,
            deg_per_sec,
        });
    }

    pub fn set_camera_delta(&mut self, dx: f32, dy: f32, dz: f32) {
        self.camera_dx = dx;
        self.camera_dy = dy;
        self.camera_dis = dz;
        {
            let mut c = self.scene.camera_mut();
            c.transform_mut()
                .set_position(&self.camera_look_at)
                .look_at(&Vec3::new(
                    self.camera_look_at.x,
                    self.camera_look_at.y,
                    self.camera_look_at.z + 1.,
                ))
                .rotate_axis_angle_local(&Vec3::UP, -dx.to_radians())
                .rotate_axis_angle_local(&Vec3::EAST, -dy.to_radians())
                .translate_local(&Vec3::new(0., 0., dz));
        };

        self.camera_position = self.scene.camera().transform().position();
    }

    pub fn set_camera_lookat(&mut self, x: f32, y: f32, z: f32) {
        self.camera_look_at = Vec3::new(x, y, z);
        {
            let mut c = self.scene.camera_mut();
            c.transform_mut().look_at(&self.camera_look_at);
        };
    }

    pub fn set_camera_pos(&mut self, x: f32, y: f32, z: f32) {
        self.camera_position = Vec3::new(x, y, z);
        {
            let mut c = self.scene.camera_mut();
            c.transform_mut()
                .set_position(&self.camera_position)
                .look_at(&self.camera_look_at);
        };
    }

    pub fn spawn_or_move_role(&mut self, asset_loader: &AssetLoader, role_id: i32, pos: Vec3) {
        if let Some(role) = self.roles.get_mut(&role_id) {
            role.position = pos;
            role.apply_transform();
            return;
        }

        match asset_loader.load_role_dff(role_id) {
            Ok(entity) => {
                let armature = find_armature(&entity);
                let head_bone = armature
                    .as_ref()
                    .and_then(|a| find_bone_by_id(a, SWDHC_HEAD_BONE_ID));

                let hair_armature = asset_loader.load_role_hair_dff(role_id).and_then(|hair| {
                    let hair_arm = find_armature(&hair);
                    entity.attach(hair);
                    hair_arm
                });

                let face_entity = asset_loader.load_role_face_dff(role_id).map(|face| {
                    // SWDHC face DFFs bake the head bone's rest rotation into
                    // `frame[0]` and a 180-degree X flip into `frame[2]` so
                    // the face renders upright facing +Z standalone. When
                    // driven by the body's animated head bone (`5400`),
                    // replace `frame[0]`'s transform with a 180-degree X flip
                    // to cancel `frame[2]`'s rest flip while preserving head
                    // bone alignment.
                    let mut flip_x = radiance::math::Mat44::new_identity();
                    flip_x.floats_mut()[1][1] = -1.;
                    flip_x.floats_mut()[2][2] = -1.;
                    for child in face.children() {
                        child.transform().borrow_mut().set_matrix(flip_x.clone());
                    }
                    entity.attach(face.clone());
                    face
                });

                entity.set_visible(true);
                let role = Swd5Role {
                    entity: entity.clone(),
                    armature,
                    hair_armature,
                    face_entity,
                    head_bone,
                    position: pos,
                    direction_deg: 0.,
                    visible: true,
                    motion_looping: true,
                };
                role.apply_transform();
                role.sync_face_to_head_bone();
                self.scene.add_entity(entity);
                self.roles.insert(role_id, role);
            }
            Err(e) => {
                log::warn!("Failed to load role {} model: {}", role_id, e);
            }
        }
    }

    pub fn set_role_motion(&mut self, asset_loader: &AssetLoader, role_id: i32, motion_id: i32) {
        let role = match self.roles.get_mut(&role_id) {
            Some(r) => r,
            None => return,
        };
        let armature = match role.armature.as_ref() {
            Some(a) => a,
            None => return,
        };
        match asset_loader.load_role_motion(role_id, motion_id) {
            Ok((keyframes, looping)) => {
                if let Some(hair_armature) = role.hair_armature.as_ref() {
                    let (hair_keys, hair_loop) = asset_loader
                        .load_role_hair_motion(role_id, motion_id)
                        .unwrap_or_else(|| (keyframes.clone(), looping));
                    hair_armature.set_animation(hair_keys, vec![]);
                    hair_armature.set_looping(hair_loop);
                }
                armature.set_animation(keyframes, vec![]);
                armature.set_looping(looping);
                role.motion_looping = looping;
            }
            Err(e) => {
                log::warn!(
                    "Failed to load motion {} for role {}: {}",
                    motion_id,
                    role_id,
                    e
                );
            }
        }
    }

    pub fn is_role_motion_playing(&self, role_id: i32) -> bool {
        let role = match self.roles.get(&role_id) {
            Some(r) => r,
            None => return false,
        };
        if role.motion_looping {
            return false;
        }
        match role.armature.as_ref() {
            Some(armature) => armature.animation_state() == AnimationState::Playing,
            None => false,
        }
    }

    pub fn set_role_dir(&mut self, role_id: i32, dir_deg: f32) {
        if let Some(role) = self.roles.get_mut(&role_id) {
            role.direction_deg = dir_deg;
            role.apply_transform();
        }
    }

    pub fn set_role_visible(&mut self, role_id: i32, visible: bool) {
        if let Some(role) = self.roles.get_mut(&role_id) {
            role.visible = visible;
            role.entity.set_visible(visible);
        }
    }
}

fn find_armature(entity: &ComRc<IEntity>) -> Option<ComRc<IArmatureComponent>> {
    if let Some(a) = entity
        .get_component(IArmatureComponent::uuid())
        .and_then(|c| c.query_interface::<IArmatureComponent>())
    {
        return Some(a);
    }
    for child in entity.children() {
        if let Some(a) = find_armature(&child) {
            return Some(a);
        }
    }
    None
}

fn find_bone_by_id(armature: &ComRc<IArmatureComponent>, bone_id: u32) -> Option<ComRc<IEntity>> {
    for bone in armature.bones() {
        if let Some(comp) = bone
            .get_component(IHAnimBoneComponent::uuid())
            .and_then(|c| c.query_interface::<IHAnimBoneComponent>())
        {
            if comp.bone_id() == bone_id {
                return Some(bone);
            }
        }
    }
    None
}

fn move_toward(current: f32, target: f32, max_delta: f32) -> f32 {
    let diff = target - current;
    if diff.abs() <= max_delta {
        target
    } else {
        current + diff.signum() * max_delta
    }
}
