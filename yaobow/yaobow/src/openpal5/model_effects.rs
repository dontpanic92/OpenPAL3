use anyhow::{Context, Result, ensure};
use common::store_ext::StoreExt2;
use crosscom::ComRc;
use fileformats::pal5::special_effect::{ModelEffectChild, indexed_model_effect_record};
use radiance::{
    comdef::{
        IArmatureComponent, IEntity, IEntityExt, IStaticMeshComponent, IUvAnimationComponent,
    },
    components::{
        mesh::{StaticMeshComponent, skinned_mesh::ArmatureComponent},
        uv_anim::UvAnimationComponent,
    },
    math::{Mat44, Transform, Vec3},
    rendering::{BlendMode, DepthMode, ShaderProgram},
    scene::CoreEntity,
};
use shared::openpal5::asset_loader::AssetLoader;

use super::context::point_light::find_socket_anchor;

const PREQUEL_TITLE_SHIP: i32 = 13581;

#[cfg(all(test, windows))]
struct ShipEffects {
    wake: [Effect; 2],
    passengers: Option<Effect>,
    elapsed: f32,
}

#[cfg(all(test, windows))]
impl ShipEffects {
    pub(super) fn load(
        loader: &AssetLoader,
        ship: &ComRc<IEntity>,
        wake: [u32; 2],
        passenger: Option<u32>,
    ) -> Result<Self> {
        let table = loader.vfs().read_to_end("/Config/SETable.tb")?;
        let load = |id| {
            Effect::load(loader, ship, PREQUEL_TITLE_SHIP, &table, id)
                .with_context(|| format!("effect {id}"))
        };
        let mut effects = Self {
            wake: [load(wake[0])?, load(wake[1])?],
            passengers: passenger.map(load).transpose()?,
            elapsed: 0.,
        };
        for effect in effects.wake.iter().chain(effects.passengers.iter()) {
            for child in &effect.0 {
                for instance in &child.instances {
                    child.anchor.attach(instance.entity.clone());
                }
            }
        }
        effects.update(false, 0.);
        Ok(effects)
    }

    pub(super) fn restart(&mut self, sailing: bool) {
        self.elapsed = 0.;
        for effect in self.wake.iter_mut().chain(self.passengers.iter_mut()) {
            effect.stop();
        }
        self.update(sailing, 0.);
    }

    pub(super) fn update(&mut self, sailing: bool, dt: f32) {
        self.elapsed += dt.max(0.);
        self.wake[usize::from(sailing)].update(self.elapsed);
        if let Some(passengers) = &mut self.passengers {
            passengers.update(self.elapsed);
        }
    }
}

struct Effect(Vec<Child>, f32);

impl Effect {
    fn load(
        loader: &AssetLoader,
        actor: &ComRc<IEntity>,
        actor_model: i32,
        table: &[u8],
        id: u32,
    ) -> Result<Self> {
        let record = indexed_model_effect_record(table, id)
            .context("unsupported or malformed effect (expected a model-only type-3 record)")?;
        ensure!(!record.children.is_empty(), "empty model effect");
        let children = record
            .children
            .into_iter()
            .map(|spec| Child::load(loader, actor, actor_model, spec))
            .collect::<Result<_>>()?;
        Ok(Self(children, record.duration))
    }

    fn stop(&mut self) {
        for child in &mut self.0 {
            for instance in &mut child.instances {
                instance.hide();
            }
        }
    }

    fn update(&mut self, elapsed: f32) {
        for child in &mut self.0 {
            let elapsed = elapsed - child.spec.start_delay;
            if elapsed < 0. {
                continue;
            }
            let count = child.instances.len();
            let newest = if child.spec.repeat_interval > 0. {
                (elapsed / child.spec.repeat_interval).floor() as usize
            } else {
                0
            };
            for (slot, instance) in child.instances.iter_mut().enumerate() {
                let behind = (newest % count + count - slot) % count;
                let Some(spawn) = newest.checked_sub(behind) else {
                    continue;
                };
                let age = elapsed - spawn as f32 * child.spec.repeat_interval;
                if child.spec.duration > 0. && age >= child.spec.duration {
                    instance.hide();
                } else {
                    instance.show(&child.spec, spawn, age);
                }
            }
        }
    }
}

pub(super) struct MountedModelEffect {
    pub(super) id: u32,
    effect: Effect,
    mounts: Vec<(ComRc<IEntity>, ComRc<IEntity>)>,
    elapsed: f32,
}

impl MountedModelEffect {
    pub(super) fn load(
        loader: &AssetLoader,
        actor: &ComRc<IEntity>,
        actor_model: i32,
        table: &[u8],
        id: u32,
    ) -> Result<Self> {
        let mut effect = Effect::load(loader, actor, actor_model, table, id)?;
        let mounts = effect
            .0
            .iter()
            .map(|child| {
                let mount = CoreEntity::create(String::new(), true);
                mount.set_name(&format!("pal5-npc-effect-{:p}", mount.ptr_value()));
                for instance in &child.instances {
                    mount.attach(instance.entity.clone());
                }
                child.anchor.attach(mount.clone());
                (child.anchor.clone(), mount)
            })
            .collect();
        effect.update(0.);
        Ok(Self {
            id,
            effect,
            mounts,
            elapsed: 0.,
        })
    }

    pub(super) fn advance(&mut self, dt: f32) -> bool {
        self.elapsed += dt.max(0.);
        if self.effect.1 > 0. && self.elapsed >= self.effect.1 {
            return false;
        }
        self.effect.update(self.elapsed);
        true
    }
}

impl Drop for MountedModelEffect {
    fn drop(&mut self) {
        self.effect.stop();
        for (anchor, mount) in &self.mounts {
            anchor.inner::<CoreEntity>().detach_first(&mount.name());
        }
    }
}

struct Child {
    spec: ModelEffectChild,
    anchor: ComRc<IEntity>,
    instances: Vec<Instance>,
}

impl Child {
    fn load(
        loader: &AssetLoader,
        actor: &ComRc<IEntity>,
        actor_model: i32,
        spec: ModelEffectChild,
    ) -> Result<Self> {
        // The socket labels are `prt` user data in this clump, rather than frame names.
        let harbor_bone = match (actor_model, spec.socket) {
            (PREQUEL_TITLE_SHIP, b'1') => Some(2),
            (PREQUEL_TITLE_SHIP, b'3') => Some(3),
            _ => None,
        };
        let anchor = if let Some(bone) = harbor_bone {
            actor
                .get_component(IArmatureComponent::uuid())
                .and_then(|component| component.query_interface::<IArmatureComponent>())
                .and_then(|armature| {
                    armature
                        .inner::<ArmatureComponent>()
                        .frame_for_bone_id(bone)
                })
        } else if matches!(spec.socket, 0 | b'*') {
            Some(actor.clone())
        } else {
            find_socket_anchor(actor, spec.socket)
        }
        .with_context(|| format!("{} missing effect socket {}", actor.name(), spec.socket))?;
        ensure!(
            [spec.start_delay, spec.repeat_interval, spec.duration]
                .into_iter()
                .all(|time| time.is_finite() && time >= 0.),
            "invalid timing"
        );
        let count = if spec.repeat_interval > 0. {
            (spec.duration / spec.repeat_interval).ceil() as usize
        } else {
            1
        };
        ensure!(
            (1..=4).contains(&count),
            "unsupported model effect overlap: {count}"
        );
        let instances = (0..count)
            .map(|_| Instance::load(loader, &spec, harbor_bone == Some(2)))
            .collect::<Result<_>>()?;
        Ok(Self {
            spec,
            anchor,
            instances,
        })
    }
}

struct Instance {
    entity: ComRc<IEntity>,
    base_basis: Transform,
    colored_meshes: Vec<ComRc<IStaticMeshComponent>>,
    spawn: Option<usize>,
    color: Option<[u8; 4]>,
}

impl Instance {
    fn load(loader: &AssetLoader, spec: &ModelEffectChild, wake: bool) -> Result<Self> {
        let entity = loader.load_socket_effect_model(spec.model_id.into(), wake)?;
        let roots = entity.children();
        let [clump] = roots.as_slice() else {
            anyhow::bail!("expected one clump in effect model {}", spec.model_id);
        };
        let root_transform = clump.transform();
        let mut root_transform = root_transform.borrow_mut();
        // The socket sets the origin, while the keyed pose starts from the DFF basis.
        let mut base_basis = root_transform.clone();
        base_basis.set_position(&Vec3::new(0., 0., 0.));
        root_transform.set_matrix(Mat44::new_identity());
        drop(root_transform);
        if spec.offset != [0.; 3] {
            let [x, y, z] = spec.offset;
            entity
                .inner::<CoreEntity>()
                .set_world_translation_offset(Some(Vec3::new(x, y, z)));
        }
        entity.set_visible(false);
        entity.set_enabled(false);
        let mut meshes = Vec::new();
        let keyed_color = spec.keys().any(|key| key.argb != u32::MAX);
        if keyed_color || wake {
            collect_static_meshes(&entity, &mut meshes);
        }
        if wake {
            let mut changed = false;
            for mesh in &meshes {
                let mesh = mesh.inner::<StaticMeshComponent>();
                for index in 0..mesh.geometry_count() {
                    let mut material = mesh.get_geometries()[index].material.clone();
                    if !matches!(
                        material.program(),
                        ShaderProgram::Pal4Effect | ShaderProgram::Pal5PrelitLit
                    ) {
                        continue;
                    }
                    let mut params = *material.params();
                    material = material.with_blend(if spec.additive_blend {
                        BlendMode::Additive
                    } else {
                        BlendMode::AlphaBlend
                    });
                    params.after_water = true;
                    mesh.replace_material(
                        index,
                        material
                            .with_depth(DepthMode::TestOnlyLessEqual)
                            .with_params(params),
                    );
                    changed = true;
                }
            }
            ensure!(
                changed,
                "no translucent wake meshes for model {}",
                spec.model_id
            );
        }
        if keyed_color {
            ensure!(
                !meshes.is_empty()
                    && meshes.iter().all(|mesh| mesh
                        .inner::<StaticMeshComponent>()
                        .supports_color_override()),
                "no tintable meshes for model {}",
                spec.model_id
            );
        }
        Ok(Self {
            entity,
            base_basis,
            colored_meshes: if keyed_color { meshes } else { Vec::new() },
            spawn: None,
            color: None,
        })
    }

    fn hide(&mut self) {
        if self.spawn.take().is_some() {
            self.entity.set_visible(false);
            self.entity.set_enabled(false);
        }
    }

    fn show(&mut self, spec: &ModelEffectChild, spawn: usize, age: f32) {
        let spawning = self.spawn != Some(spawn);
        if spawning {
            if let Some(uv) = self
                .entity
                .get_component(IUvAnimationComponent::uuid())
                .and_then(|component| component.query_interface::<IUvAnimationComponent>())
            {
                let uv = uv.inner::<UvAnimationComponent>();
                if spec.model_id == 13570 {
                    // The retail sailing wake starts at key zero even when its
                    // first model update has a nonzero delta.
                    uv.restart_on_spawn();
                } else {
                    uv.restart();
                }
            }
            self.entity.set_enabled(true);
            self.entity.set_visible(true);
            self.spawn = Some(spawn);
        }
        let (from, to, t) = spec.key_segment(age);
        let [z, x, y] = lerp(from.rotation, to.rotation, t).map(f32::to_radians);
        let [sx, sy, sz] = if spec.hold_scale {
            spec.start.scale
        } else {
            lerp(from.scale, to.scale, t)
        };
        let [tx, ty, tz] = if spec.hold_translation {
            spec.start.translation
        } else {
            lerp(from.translation, to.translation, t)
        };
        let mut pose = self.base_basis.clone();
        let translation = Vec3::new(tx, ty, tz);
        // Socket updates reapply translation on the restored clump basis before
        // the keyed rotation and scale. The spawn path applies it last.
        if !spawning {
            pose.translate_local(&translation);
        }
        // Retail takes each rotation axis from the already-rotated model basis.
        pose.rotate_axis_angle_local(&Vec3::BACK, z)
            .rotate_axis_angle_local(&Vec3::EAST, x)
            .rotate_axis_angle_local(&Vec3::UP, y)
            .scale_local(&Vec3::new(sx, sy, sz));
        if spawning {
            pose.translate_local(&translation);
        }
        self.entity
            .transform()
            .borrow_mut()
            .set_matrix(*pose.matrix());

        if !self.colored_meshes.is_empty() {
            let color = spec.color_at(age);
            if self.color != Some(color) {
                for mesh in &self.colored_meshes {
                    if !mesh
                        .inner::<StaticMeshComponent>()
                        .set_color_override(Some(color))
                    {
                        log::warn!("PAL5: cannot tint effect model {}", spec.model_id);
                    }
                }
                self.color = Some(color);
            }
        }
    }
}

fn collect_static_meshes(entity: &ComRc<IEntity>, meshes: &mut Vec<ComRc<IStaticMeshComponent>>) {
    if let Some(mesh) = entity
        .get_component(IStaticMeshComponent::uuid())
        .and_then(|component| component.query_interface::<IStaticMeshComponent>())
    {
        meshes.push(mesh);
    }
    for child in entity.children() {
        collect_static_meshes(&child, meshes);
    }
}

fn lerp<const N: usize>(a: [f32; N], b: [f32; N], t: f32) -> [f32; N] {
    std::array::from_fn(|i| a[i] + (b[i] - a[i]) * t)
}

#[cfg(all(test, windows))]
pub(super) fn assert_installed_playback(
    loader: &AssetLoader,
    cases: impl IntoIterator<Item = (ComRc<IEntity>, [u32; 2], Option<u32>)>,
) {
    use radiance::rendering::CullMode;

    let active = |effect: &Effect| {
        effect
            .0
            .iter()
            .flat_map(|child| &child.instances)
            .filter(|instance| instance.entity.visible())
            .count()
    };
    for (index, (ship, wakes, passenger)) in cases.into_iter().enumerate() {
        if index == 0 {
            let table = loader.vfs().read_to_end("/Config/SETable.tb").unwrap();
            let mut first =
                MountedModelEffect::load(loader, &ship, PREQUEL_TITLE_SHIP, &table, wakes[0])
                    .unwrap();
            let second =
                MountedModelEffect::load(loader, &ship, PREQUEL_TITLE_SHIP, &table, wakes[1])
                    .unwrap();
            assert_eq!(active(&first.effect), 1);
            assert!(first.advance(1.4));
            assert_eq!(active(&first.effect), 2);
            let (anchor, first_mount) = first.mounts[0].clone();
            let (_, second_mount) = &second.mounts[0];
            drop(first);
            assert!(!first_mount.children().iter().any(|child| child.visible()));
            let has_mount = |mount: &ComRc<IEntity>| {
                anchor
                    .children()
                    .iter()
                    .any(|child| child.ptr_value() == mount.ptr_value())
            };
            assert!(!has_mount(&first_mount));
            assert!(has_mount(second_mount));
        }
        let mut effects = ShipEffects::load(loader, &ship, wakes, passenger).unwrap();
        ship.load();
        let passenger_models = |effects: &ShipEffects| {
            effects
                .passengers
                .as_ref()
                .map(|p| p.0.iter().map(|c| c.spec.model_id).collect::<Vec<_>>())
                .unwrap_or_default()
        };
        let models = passenger_models(&effects);
        assert_eq!(!models.is_empty(), passenger.is_some());
        assert_eq!(active(&effects.wake[0]), 1);
        assert_eq!(active(&effects.wake[1]), 0);
        if let Some(bandit) = effects
            .passengers
            .iter()
            .flat_map(|effect| &effect.0)
            .find(|child| child.spec.model_id == 13591)
        {
            let spawn = bandit.instances[0].entity.transform().borrow().position();
            let expected = Vec3::new(2.7, 0., -2.7 * 3_f32.sqrt());
            assert!(Vec3::sub(&spawn, &expected).norm() < 0.001);
        }
        effects.update(false, 1.4);
        assert_eq!(active(&effects.wake[0]), 2);
        if let Some(passengers) = &effects.passengers {
            for child in &passengers.0 {
                let transform = child.instances[0].entity.transform();
                let transform = transform.borrow();
                if child.spec.model_id == 13593 {
                    let expected = Vec3::new(200., 0., 0.);
                    assert!(Vec3::sub(&transform.position(), &expected).norm() < 0.001);
                } else if child.spec.model_id == 13591 {
                    let expected = Vec3::new(0., 0., -20.);
                    let actual = transform.position();
                    assert!(
                        Vec3::sub(&actual, &expected).norm() < 0.001,
                        "13591 offset {actual:?} should use the authored clump basis before the keyed roll and scale"
                    );
                }
                let matrix = transform.matrix();
                for (i, start) in child.spec.start.scale.into_iter().enumerate() {
                    let axis = Vec3::new(matrix[0][i], matrix[1][i], matrix[2][i]);
                    assert!((axis.norm() - start).abs() < 0.001);
                }
            }
        }
        let oldest = &effects.wake[0].0[0].instances[0];
        assert!(oldest.color.unwrap()[3] >= 38);
        assert!(oldest.colored_meshes.iter().any(|mesh| {
            mesh.inner::<StaticMeshComponent>()
                .get_geometries()
                .iter()
                .any(|geometry| {
                    geometry.material.blend() == BlendMode::AlphaBlend
                        && geometry.material.program() == ShaderProgram::Pal5PrelitLit
                        && geometry.material.depth() == DepthMode::TestOnlyLessEqual
                        && geometry.material.params().after_water
                        && geometry.vertices.normal(0).is_some()
                        && geometry.material.textures().iter().any(|texture| {
                            texture.name().ends_with("EXL_MZCLH") && texture.is_loaded()
                        })
                })
        }));
        assert!(
            oldest.colored_meshes.iter().all(|mesh| {
                mesh.inner::<StaticMeshComponent>().color_override() == oldest.color
            })
        );
        let assert_world_offset = |child: &Child, drop: f32| {
            let effect = child.instances[0].entity.world_transform().position();
            let socket = child.anchor.world_transform().position();
            let error = Vec3::sub(&Vec3::sub(&effect, &socket), &Vec3::new(0., -drop, 0.));
            assert!(
                error.norm() < 0.1,
                "unexpected world-space offset: {error:?}"
            );
        };
        ship.transform()
            .borrow_mut()
            .rotate_axis_angle(&Vec3::EAST, 0.5);
        ship.update_world_transform(&Transform::new());
        assert_world_offset(&effects.wake[0].0[0], 15.);
        effects.update(false, 2.2);
        assert_eq!(active(&effects.wake[0]), 3);
        effects.restart(true);
        assert_eq!(active(&effects.wake[0]), 0);
        assert_eq!(active(&effects.wake[1]), 1);
        let sailing = &effects.wake[1].0[0];
        let wake_transform = sailing.instances[0].entity.transform();
        let wake_transform = wake_transform.borrow();
        let matrix = wake_transform.matrix();
        assert!(matrix[0][0].abs() < 0.001 && (matrix[2][0] + 1.).abs() < 0.001);
        assert!(
            (matrix[1][1] - 1.).abs() < 0.001,
            "wake turns without rolling"
        );
        assert!(
            sailing.instances[0]
                .entity
                .get_component(IUvAnimationComponent::uuid())
                .is_some(),
            "installed sailing wake must use its sibling UVA"
        );
        let mut meshes = Vec::new();
        collect_static_meshes(&sailing.instances[0].entity, &mut meshes);
        let mut draws = 0;
        for mesh in meshes {
            for geometry in mesh.inner::<StaticMeshComponent>().get_geometries().iter() {
                if geometry.material.program() == ShaderProgram::Pal4Effect {
                    assert_eq!(geometry.material.blend(), BlendMode::Additive);
                    assert_eq!(geometry.material.cull(), CullMode::None);
                    assert_eq!(geometry.material.depth(), DepthMode::TestOnlyLessEqual);
                    assert!(geometry.material.params().after_water);
                    draws += 1;
                }
            }
        }
        assert!(draws > 0, "sailing wake should have prelit effect draws");
        ship.update_world_transform(&Transform::new());
        assert_world_offset(sailing, 45.);
        assert_eq!(passenger_models(&effects), models);
        assert_eq!(effects.passengers.as_ref().map_or(0, active), models.len());
        if index == 0 {
            assert_sailing_wake_uv(&sailing.instances[0].entity);
        }

        #[cfg(all(test, windows))]
        fn assert_sailing_wake_uv(wake: &ComRc<IEntity>) {
            let assert_draw_uv = |expected_u: f32| {
                let mut entities = vec![wake.clone()];
                let mut draws = 0;
                while let Some(entity) = entities.pop() {
                    entities.extend(entity.children());
                    if let Some(rendering) = entity.get_rendering_component() {
                        for object in rendering.render_objects() {
                            let material = object.as_vulkan().unwrap().material();
                            if material.debug_name() == "[C$*)]SADSADQWE" {
                                let params = material.params();
                                assert_eq!(params.uv_scale, [1., 1.]);
                                assert_eq!(params.uv_offset[1], 0.);
                                assert!(
                                    (params.uv_offset[0] - expected_u).abs() < 0.000_1,
                                    "sailing wake draw U: {:?}, expected {expected_u}",
                                    params.uv_offset
                                );
                                draws += 1;
                            }
                        }
                    }
                }
                assert!(draws > 0, "missing the sampled sailing wake material");
            };

            // The cast-4 run starts on a 41.943 ms model update, but phase is zero.
            wake.update(0.041_943_04);
            assert_draw_uv(0.);
            // At title time 52.000877, the cached matrix represents the phase before
            // that frame's 10.486 ms increment; the interpolator has already advanced.
            wake.update(7.644_053_5);
            assert_draw_uv(-4.046_851_6);
            wake.update(0.010_485_76);
            assert_draw_uv(-4.052_403);
        }
        effects.restart(false);
        assert_eq!(active(&effects.wake[0]), 1);
        assert_eq!(active(&effects.wake[1]), 0);
        assert_eq!(effects.wake[0].0[0].instances[0].color.unwrap()[3], 0);
    }
}
