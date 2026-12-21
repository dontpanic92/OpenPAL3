use std::{cell::RefCell, rc::Rc};

use crosscom::ComRc;
use radiance::{
    comdef::{IComponent, IComponentImpl, IEntity, IEntityExt},
    math::{Mat44, Vec3},
};

use super::{comdef::IPal4HefHookGeometry, effect_particles::transform_windows_eft_point};

pub(crate) const HEF_BONE_TAG: &str = "pal4_hef_bone:";

pub(crate) struct HefHookGeometry {
    pub(crate) positions: Box<[Vec3]>,
    pub(crate) skin: Option<HefHookSkin>,
}

pub(crate) struct HefHookSkin {
    pub(crate) clump: usize,
    pub(crate) binds: Box<[Mat44]>,
    pub(crate) indices: Vec<[u8; 4]>,
    pub(crate) weights: Vec<[f32; 4]>,
}

pub(super) struct HefVertexSource {
    geometry: Rc<HefHookGeometry>,
    bones: Vec<Option<ComRc<IEntity>>>,
    projections: Vec<Mat44>,
}

impl HefVertexSource {
    pub(super) fn bind(model: &ComRc<IEntity>, hook: &ComRc<IEntity>) -> Option<Self> {
        let geometry = Pal4HefHookGeometry::get(hook).filter(|g| !g.positions.is_empty())?;
        let mut bones = Vec::new();
        if let Some(skin) = &geometry.skin {
            bones.resize(skin.binds.len(), None);
            Self::find_bones(model, &format!("{HEF_BONE_TAG}{}:", skin.clump), &mut bones);
            if skin.indices.len() != geometry.positions.len()
                || skin.weights.len() != geometry.positions.len()
                || skin.indices.iter().any(|ids| {
                    used_slots(*ids).any(|slot| {
                        bones
                            .get(usize::from(ids[slot]))
                            .is_none_or(Option::is_none)
                    })
                })
            {
                return None;
            }
        }
        let projections = vec![Mat44::new_identity(); bones.len()];
        Some(Self {
            geometry,
            bones,
            projections,
        })
    }

    fn find_bones(entity: &ComRc<IEntity>, prefix: &str, bones: &mut [Option<ComRc<IEntity>>]) {
        for tag in entity.tags() {
            if let Some(index) = tag
                .strip_prefix(prefix)
                .and_then(|s| s.parse::<usize>().ok())
                && let Some(bone) = bones.get_mut(index)
            {
                *bone = Some(entity.clone());
            }
        }
        for child in entity.children() {
            Self::find_bones(&child, prefix, bones);
        }
    }

    pub(super) fn refresh(&mut self, static_frame: Option<&Mat44>, pool: &mut Vec<Vec3>) {
        pool.clear();
        if let Some(skin) = &self.geometry.skin {
            for ((output, bone), bind) in self
                .projections
                .iter_mut()
                .zip(&self.bones)
                .zip(&skin.binds)
            {
                if let Some(bone) = bone {
                    *output = Mat44::multiplied(bone.world_transform().matrix(), bind);
                }
            }
            pool.extend(
                self.geometry
                    .positions
                    .iter()
                    .zip(&skin.indices)
                    .zip(&skin.weights)
                    .map(|((&p, &ids), &weights)| skin_vertex(p, ids, weights, &self.projections)),
            );
        } else if let Some(frame) = static_frame {
            pool.extend(
                self.geometry
                    .positions
                    .iter()
                    .map(|&v| transform_windows_eft_point(frame, v)),
            );
        } else {
            pool.extend_from_slice(&self.geometry.positions);
        }
    }
}

fn used_slots(ids: [u8; 4]) -> impl Iterator<Item = usize> {
    // The upper three native slots treat index zero as absent.
    (0..4)
        .rev()
        .filter(move |&slot| slot == 0 || ids[slot] != 0)
}

fn skin_vertex(p: Vec3, ids: [u8; 4], weights: [f32; 4], projections: &[Mat44]) -> Vec3 {
    used_slots(ids).fold(Vec3::new_zeros(), |sum, slot| {
        let world = transform_windows_eft_point(&projections[usize::from(ids[slot])], p);
        Vec3::add(&sum, &Vec3::scalar_mul(weights[slot], &world))
    })
}

pub(crate) struct Pal4HefHookGeometry {
    geometry: RefCell<Option<Rc<HefHookGeometry>>>,
}

ComObject_Pal4HefHookGeometry!(super::Pal4HefHookGeometry);

impl super::comdef::IPal4HefHookGeometryImpl for Pal4HefHookGeometry {}

impl IComponentImpl for Pal4HefHookGeometry {
    fn on_loading(&self) {}
    fn on_updating(&self, _: f32) {}
    fn on_unloading(&self) {}
}

impl Pal4HefHookGeometry {
    pub(crate) fn set(hook: &ComRc<IEntity>, geometry: Option<HefHookGeometry>) {
        let geometry = geometry.map(Rc::new);
        if let Some(component) = hook.get_component(IPal4HefHookGeometry::uuid()) {
            *component.inner::<Self>().geometry.borrow_mut() = geometry;
        } else {
            let component = ComRc::<IPal4HefHookGeometry>::from_object(Self {
                geometry: RefCell::new(geometry),
            });
            hook.add_component(
                IPal4HefHookGeometry::uuid(),
                component.query_interface::<IComponent>().unwrap(),
            );
        }
    }

    fn get(hook: &ComRc<IEntity>) -> Option<Rc<HefHookGeometry>> {
        hook.get_component(IPal4HefHookGeometry::uuid())?
            .inner::<Self>()
            .geometry
            .borrow()
            .clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use radiance::{math::Transform, scene::CoreEntity};

    #[test]
    fn skinned_hook_pool_keeps_native_slot_order_and_follows_bone_frames() {
        let model = CoreEntity::create("model".into(), true);
        let hook = CoreEntity::create("hook".into(), true);
        model.attach(hook.clone());
        let bones = [67108864.0, 4.0, -67108864.0, 4.0].map(|x| {
            let bone = CoreEntity::create("bone".into(), true);
            bone.set_position(x, 0.0, 0.0);
            model.attach(bone.clone());
            bone
        });
        for (i, bone) in bones.iter().enumerate() {
            bone.add_tag(&format!("{HEF_BONE_TAG}1:{i}"));
        }
        let unrelated = CoreEntity::create("different clump".into(), true);
        unrelated.add_tag(&format!("{HEF_BONE_TAG}0:0"));
        model.attach(unrelated);
        Pal4HefHookGeometry::set(
            &hook,
            Some(HefHookGeometry {
                positions: Box::new([Vec3::new_zeros(); 2]),
                skin: Some(HefHookSkin {
                    clump: 1,
                    binds: Box::new([Mat44::new_identity(); 4]),
                    indices: vec![[0, 1, 2, 3], [0, 0, 0, 0]],
                    weights: vec![[0.25; 4]; 2],
                }),
            }),
        );
        model.update_world_transform(&Transform::new());
        let mut source = HefVertexSource::bind(&model, &hook).unwrap();
        let mut emitter = Mat44::new_identity();
        emitter[0][3] = 100.0;
        let mut pool = Vec::new();
        source.refresh(Some(&emitter), &mut pool);
        assert_eq!([pool[0].x, pool[1].x], [2.0, 16777216.0]);

        bones[3].set_position(4.0, 16.0, 0.0);
        model.update_world_transform(&Transform::new());
        source.refresh(None, &mut pool);
        assert_eq!([pool[0].y, pool[1].y], [4.0, 0.0]);
    }
}
