use anyhow::{Context, Result, bail, ensure};
use crosscom::ComRc;
use fileformats::pal5::special_effect::{
    ModelEffectChild, ModelEffectRecord, ProjectileEffectRecord, indexed_model_effect_record,
    indexed_projectile_effect_record,
};
use radiance::{
    comdef::{IEntity, IEntityExt, IStaticMeshComponent, IUvAnimationComponent},
    components::{mesh::StaticMeshComponent, uv_anim::UvAnimationComponent},
    math::{Mat44, Transform, Vec3},
    rendering::{BlendMode, DepthMode, MaterialDef, ShaderProgram},
    scene::CoreEntity,
};
use shared::openpal5::asset_loader::AssetLoader;

use super::context::point_light::find_socket_anchor;

const MAX_PROJECTILE_SLOTS: usize = 16;

struct Effect(Vec<Child>, f32);

impl Effect {
    fn load_record(
        loader: &AssetLoader,
        actor: &ComRc<IEntity>,
        defer_translucent: bool,
        id: u32,
        record: ModelEffectRecord,
        attach_to_actor: bool,
    ) -> Result<Self> {
        ensure!(
            !record.children.is_empty(),
            "type-3 effect {id} has no model children (skipped {} non-model children)",
            record.skipped_children,
        );
        // Retail `SEManager::SetEventCallback` registers an empty no-op callback in both
        // PAL5 (`0x81eb50` via `0x81d4ba`) and PAL5Q (`0x851c00` via `0x85052a`), so
        // `record.trailing_events` has no runtime effect.
        if record.skipped_children > 0 {
            log::debug!(
                "PAL5: type-3 effect {id} playing {} model child(ren); skipped {} non-model child(ren)",
                record.children.len(),
                record.skipped_children,
            );
        }
        let children = record
            .children
            .into_iter()
            .map(|spec| Child::load(loader, actor, defer_translucent, spec, attach_to_actor))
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

pub(super) struct MountedModelEffect(MountedEffectKind);

enum MountedEffectKind {
    Model(MountedType3Effect),
    Projectile(Box<MountedProjectileEffect>),
}

struct MountedType3Effect {
    effect: Effect,
    mounts: Vec<(ComRc<IEntity>, ComRc<IEntity>)>,
    elapsed: f32,
}

struct MountedProjectileEffect {
    actor: ComRc<IEntity>,
    record: ProjectileEffectRecord,
    elapsed: f32,
    spawn_timer: f32,
    slots: Vec<ProjectileSlot>,
}

struct ProjectileSlot {
    mount: ComRc<IEntity>,
    effect: Effect,
    flight: Option<ProjectileFlight>,
}

#[derive(Clone, Copy, Debug)]
struct ProjectileFlight {
    position: Vec3,
    target: Vec3,
    direction: Vec3,
    speed: f32,
    acceleration: f32,
    age: f32,
    lingering: bool,
}

impl ProjectileFlight {
    fn launch(source: Vec3, target: Vec3, speed: f32, acceleration: f32) -> Self {
        let direction = normalized_or_z(Vec3::sub(&target, &source));
        Self {
            position: source,
            target,
            direction,
            speed,
            acceleration,
            age: 0.,
            lingering: false,
        }
    }

    /// Advance one tick following `Pal5.exe 0x66cca0` / `0x663a20` / `0x66e863..0x66eb6f`.
    /// Returns `false` when the projectile has arrived and retired.
    fn advance(&mut self, dt: f32, record: &ProjectileEffectRecord, target_now: Vec3) -> bool {
        if self.lingering {
            self.age += dt;
            return self.age <= record.linger_duration;
        }
        if record.homing {
            self.target = target_now;
            self.direction = normalized_or_z(Vec3::sub(&self.target, &self.position));
        }
        let move_dist = self.speed * dt;
        self.position = Vec3::new(
            self.position.x + self.direction.x * move_dist,
            self.position.y + self.direction.y * move_dist,
            self.position.z + self.direction.z * move_dist,
        );
        self.speed += self.acceleration * dt;
        self.age += dt;

        let step_abs = (self.speed * dt).abs();
        let remaining = Vec3::sub(&self.target, &self.position);
        let arrived = (remaining.x.abs() < step_abs
            && remaining.y.abs() < step_abs
            && remaining.z.abs() < step_abs)
            || Vec3::dot(&remaining, &self.direction) <= 0.
            || self.speed <= 0.;
        if arrived {
            if record.linger_on_hit && record.linger_duration > 0. {
                self.position = self.target;
                self.lingering = true;
                self.age = 0.;
                return true;
            }
            return false;
        }
        true
    }
}

impl MountedModelEffect {
    pub(super) fn load_scaled(
        loader: &AssetLoader,
        actor: &ComRc<IEntity>,
        defer_translucent: bool,
        table: &[u8],
        id: u32,
        scale: f32,
    ) -> Result<Self> {
        ensure!(
            scale.is_finite() && scale > 0.,
            "invalid effect scale {scale} for effect {id}"
        );
        if let Some(record) = indexed_model_effect_record(table, id) {
            return Ok(Self(MountedEffectKind::Model(
                MountedType3Effect::load_record(
                    loader,
                    actor,
                    defer_translucent,
                    id,
                    record,
                    scale,
                )?,
            )));
        }
        if let Some(record) = indexed_projectile_effect_record(table, id) {
            return Ok(Self(MountedEffectKind::Projectile(Box::new(
                MountedProjectileEffect::load_record(
                    loader,
                    actor,
                    defer_translucent,
                    table,
                    id,
                    record,
                    scale,
                )?,
            ))));
        }
        bail!("unsupported or malformed effect {id} (expected a v114 type-3 or type-1 record)")
    }

    pub(super) fn set_visible(&self, visible: bool) {
        match &self.0 {
            MountedEffectKind::Model(effect) => {
                for (_, mount) in &effect.mounts {
                    mount.set_visible(visible);
                }
            }
            MountedEffectKind::Projectile(effect) => {
                for slot in &effect.slots {
                    slot.mount.set_visible(visible);
                }
            }
        }
    }

    pub(super) fn advance(&mut self, dt: f32) -> bool {
        match &mut self.0 {
            MountedEffectKind::Model(effect) => effect.advance(dt),
            MountedEffectKind::Projectile(effect) => effect.advance(dt),
        }
    }

    #[cfg(test)]
    pub(super) fn for_test_mounts(mounts: Vec<(ComRc<IEntity>, ComRc<IEntity>)>) -> Self {
        Self(MountedEffectKind::Model(MountedType3Effect {
            effect: Effect(Vec::new(), 0.),
            mounts,
            elapsed: 0.,
        }))
    }
}

impl MountedType3Effect {
    fn load_record(
        loader: &AssetLoader,
        actor: &ComRc<IEntity>,
        defer_translucent: bool,
        id: u32,
        record: ModelEffectRecord,
        scale: f32,
    ) -> Result<Self> {
        let mut effect = Effect::load_record(loader, actor, defer_translucent, id, record, true)?;
        let mounts = effect
            .0
            .iter()
            .map(|child| {
                let mount = CoreEntity::create(String::new(), true);
                mount.set_name(&format!("pal5-npc-effect-{:p}", mount.ptr_value()));
                apply_mount_scale(&mount, scale);
                for instance in &child.instances {
                    mount.attach(instance.entity.clone());
                }
                child.anchor.attach(mount.clone());
                (child.anchor.clone(), mount)
            })
            .collect::<Vec<_>>();
        actor.update_world_transform(&Transform::new());
        sample_socket_mounts(&mounts);
        effect.update(0.);
        Ok(Self {
            effect,
            mounts,
            elapsed: 0.,
        })
    }

    fn advance(&mut self, dt: f32) -> bool {
        self.elapsed += dt.max(0.);
        if self.effect.1 > 0. && self.elapsed >= self.effect.1 {
            return false;
        }
        sample_socket_mounts(&self.mounts);
        self.effect.update(self.elapsed);
        true
    }
}

impl Drop for MountedType3Effect {
    fn drop(&mut self) {
        self.effect.stop();
        for (anchor, mount) in &self.mounts {
            anchor.inner::<CoreEntity>().detach_first(&mount.name());
        }
    }
}

impl MountedProjectileEffect {
    fn load_record(
        loader: &AssetLoader,
        actor: &ComRc<IEntity>,
        defer_translucent: bool,
        table: &[u8],
        id: u32,
        record: ProjectileEffectRecord,
        scale: f32,
    ) -> Result<Self> {
        ensure!(
            !record.is_particle,
            "type-1 particle projectile effect {id} is not supported"
        );
        ensure!(
            record.count_min > 0,
            "type-1 projectile effect {id} has zero spawn count"
        );
        let waves = if record.spawn_interval > 0. {
            (record.duration / record.spawn_interval).floor() as usize + 1
        } else {
            1
        };
        let pool_size = waves
            .saturating_mul(record.count_min as usize)
            .clamp(1, MAX_PROJECTILE_SLOTS);
        let mut slots = Vec::with_capacity(pool_size);
        for _ in 0..pool_size {
            let sub_record = indexed_model_effect_record(table, record.sub_effect_id)
                .with_context(|| {
                    format!(
                        "type-1 effect {id} references unsupported sub-effect {}",
                        record.sub_effect_id
                    )
                })?;
            let mount = CoreEntity::create(String::new(), true);
            mount.set_name(&format!("pal5-npc-projectile-{:p}", mount.ptr_value()));
            apply_mount_scale(&mount, scale);
            let effect = Effect::load_record(
                loader,
                &mount,
                defer_translucent,
                record.sub_effect_id,
                sub_record,
                false,
            )?;
            for child in &effect.0 {
                for instance in &child.instances {
                    mount.attach(instance.entity.clone());
                }
            }
            actor.attach(mount.clone());
            slots.push(ProjectileSlot {
                mount,
                effect,
                flight: None,
            });
        }
        actor.update_world_transform(&Transform::new());
        let mut mounted = Self {
            actor: actor.clone(),
            record,
            elapsed: 0.,
            spawn_timer: 0.,
            slots,
        };
        mounted.spawn_wave();
        Ok(mounted)
    }

    fn spawn_wave(&mut self) {
        let (source, target) = resolve_projectile_endpoints(&self.actor, &self.record);
        let mut spawned = 0u32;
        for slot in &mut self.slots {
            if spawned >= self.record.count_min {
                break;
            }
            if slot.flight.is_none() {
                let flight = ProjectileFlight::launch(
                    source,
                    target,
                    self.record.speed,
                    self.record.acceleration,
                );
                slot.mount.inner::<CoreEntity>().set_world_parent_snapshot(
                    projectile_world_transform(flight.position, flight.direction),
                );
                slot.effect.update(0.);
                slot.flight = Some(flight);
                spawned += 1;
            }
        }
    }

    fn advance(&mut self, dt: f32) -> bool {
        let dt = dt.max(0.);
        if self.elapsed <= self.record.duration {
            self.elapsed += dt;
            if self.spawn_timer > self.record.spawn_interval {
                self.spawn_timer = 0.;
                self.spawn_wave();
            } else {
                self.spawn_timer += dt;
            }
        }

        let (_, target_now) = resolve_projectile_endpoints(&self.actor, &self.record);
        let mut any_active = false;
        for slot in &mut self.slots {
            let Some(mut flight) = slot.flight else {
                continue;
            };
            if flight.advance(dt, &self.record, target_now) {
                slot.mount.inner::<CoreEntity>().set_world_parent_snapshot(
                    projectile_world_transform(flight.position, flight.direction),
                );
                slot.effect.update(flight.age);
                slot.flight = Some(flight);
                any_active = true;
            } else {
                slot.effect.stop();
                slot.flight = None;
            }
        }

        self.elapsed <= self.record.duration || any_active
    }
}

impl Drop for MountedProjectileEffect {
    fn drop(&mut self) {
        for slot in &mut self.slots {
            slot.effect.stop();
            slot.flight = None;
            self.actor
                .inner::<CoreEntity>()
                .detach_first(&slot.mount.name());
        }
    }
}

fn resolve_projectile_endpoints(
    actor: &ComRc<IEntity>,
    record: &ProjectileEffectRecord,
) -> (Vec3, Vec3) {
    let target_base = if record.target_use_socket {
        find_socket_anchor(actor, record.target_socket)
            .unwrap_or_else(|| actor.clone())
            .world_transform()
            .position()
    } else {
        actor.world_transform().position()
    };
    let [tx, ty, tz] = record.target_offset;
    let target = Vec3::add(&target_base, &Vec3::new(tx, ty, tz));

    let [sx, sy, sz] = record.source_offset;
    let source = if record.source_use_socket {
        let source_base = find_socket_anchor(actor, record.source_socket)
            .unwrap_or_else(|| actor.clone())
            .world_transform()
            .position();
        Vec3::add(&source_base, &Vec3::new(sx, sy, sz))
    } else {
        // Retail `Pal5.exe 0x66d706..0x66d750`: when source socket is disabled,
        // source starts at `destination + source_offset`.
        Vec3::add(&target, &Vec3::new(sx, sy, sz))
    };
    (source, target)
}

fn normalized_or_z(v: Vec3) -> Vec3 {
    let len = v.norm();
    if len > 1e-6 {
        Vec3::new(v.x / len, v.y / len, v.z / len)
    } else {
        Vec3::new(0., 0., 1.)
    }
}

/// Build a world transform at `position` with local `+Z` aligned along `direction`
/// (matching `Pal5.exe 0x6642e0`, which rotates `(0, 0, 1)` onto `dir`).
fn projectile_world_transform(position: Vec3, direction: Vec3) -> Transform {
    let forward = normalized_or_z(direction);
    let up_hint = if forward.y.abs() > 0.999 {
        Vec3::new(0., 0., 1.)
    } else {
        Vec3::UP
    };
    let right = normalized_or_z(Vec3::cross(&up_hint, &forward));
    let up = Vec3::cross(&forward, &right);
    let mut m = Mat44::new_identity();
    m[0][0] = right.x;
    m[1][0] = right.y;
    m[2][0] = right.z;
    m[0][1] = up.x;
    m[1][1] = up.y;
    m[2][1] = up.z;
    m[0][2] = forward.x;
    m[1][2] = forward.y;
    m[2][2] = forward.z;
    m[0][3] = position.x;
    m[1][3] = position.y;
    m[2][3] = position.z;
    let mut transform = Transform::new();
    transform.set_matrix(m);
    transform
}

fn apply_mount_scale(mount: &ComRc<IEntity>, scale: f32) {
    if (scale - 1.).abs() > f32::EPSILON {
        mount
            .transform()
            .borrow_mut()
            .scale_local(&Vec3::new(scale, scale, scale));
    }
}

fn sample_socket_mounts(mounts: &[(ComRc<IEntity>, ComRc<IEntity>)]) {
    for (anchor, mount) in mounts {
        mount
            .inner::<CoreEntity>()
            .set_world_parent_snapshot(anchor.world_transform());
    }
}

struct Child {
    spec: ModelEffectChild,
    anchor: ComRc<IEntity>,
    instances: Vec<Instance>,
}

impl Child {
    fn resolve_anchor(actor: &ComRc<IEntity>, socket: u8) -> Result<ComRc<IEntity>> {
        if matches!(socket, 0 | b'*') {
            return Ok(actor.clone());
        }
        find_socket_anchor(actor, socket)
            .with_context(|| format!("{} missing effect socket {socket}", actor.name()))
    }

    fn load(
        loader: &AssetLoader,
        actor: &ComRc<IEntity>,
        defer_translucent: bool,
        spec: ModelEffectChild,
        attach_to_actor: bool,
    ) -> Result<Self> {
        let anchor = if attach_to_actor {
            Self::resolve_anchor(actor, spec.socket)?
        } else {
            actor.clone()
        };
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
            .map(|_| Instance::load(loader, &spec, defer_translucent))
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
    fn load(
        loader: &AssetLoader,
        spec: &ModelEffectChild,
        defer_translucent: bool,
    ) -> Result<Self> {
        let entity = loader.load_socket_effect_model(spec.model_id.into())?;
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
        collect_static_meshes(&entity, &mut meshes);
        for mesh in &meshes {
            let mesh = mesh.inner::<StaticMeshComponent>();
            for index in 0..mesh.geometry_count() {
                let material = mesh.get_geometries()[index].material.clone();
                if let Some(material) =
                    effect_material_override(material, defer_translucent, spec.additive_blend)
                {
                    mesh.replace_material(index, material);
                }
            }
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
                uv.inner::<UvAnimationComponent>().restart();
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

fn effect_material_override(
    material: MaterialDef,
    defer_translucent: bool,
    additive: bool,
) -> Option<MaterialDef> {
    // Retail `SEManager::RenderShadow` (`Pal5Q.exe 0x676670`) only submits type-7
    // composite effects; type-3 / type-1 model effects never cast shadows.
    let had_shadow = material.params().casts_shadow;
    let material = if had_shadow {
        let mut params = *material.params();
        params.casts_shadow = false;
        material.with_params(params)
    } else {
        material
    };
    if defer_translucent {
        if let Some(deferred) = deferred_effect_material(material.clone(), additive) {
            return Some(deferred);
        }
    }
    had_shadow.then_some(material)
}

fn deferred_effect_material(material: MaterialDef, additive: bool) -> Option<MaterialDef> {
    // Map the retail regular queue onto Vulkan's post-water translucent pass.
    let depth = material.depth();
    if !matches!(
        material.program(),
        ShaderProgram::Pal4Effect | ShaderProgram::Pal5PrelitLit
    ) || !matches!(
        material.blend(),
        BlendMode::AlphaBlend | BlendMode::Additive
    ) || depth != DepthMode::TestOnlyLessEqual
    {
        return None;
    }

    let mut params = *material.params();
    params.after_water = true;
    let blend = if additive {
        BlendMode::Additive
    } else {
        BlendMode::AlphaBlend
    };
    Some(
        material
            .with_blend(blend)
            .with_depth(depth)
            .with_params(params),
    )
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deferred_regular_effect_uses_record_blend_and_authored_read_only_depth() {
        for (program, authored, additive, expected) in [
            (
                ShaderProgram::Pal5PrelitLit,
                BlendMode::Additive,
                false,
                BlendMode::AlphaBlend,
            ),
            (
                ShaderProgram::Pal4Effect,
                BlendMode::AlphaBlend,
                true,
                BlendMode::Additive,
            ),
        ] {
            let mut params = radiance::rendering::MaterialParams::default();
            params.casts_shadow = true;
            let material = MaterialDef::builder(program)
                .blend(authored)
                .depth(DepthMode::TestOnlyLessEqual)
                .params(params)
                .build();
            let deferred = effect_material_override(material, true, additive).unwrap();
            assert!(deferred.params().after_water);
            assert!(!deferred.params().casts_shadow);
            assert_eq!(deferred.blend(), expected);
            assert_eq!(deferred.depth(), DepthMode::TestOnlyLessEqual);
        }

        let mut shadow_params = radiance::rendering::MaterialParams::default();
        shadow_params.casts_shadow = true;
        let opaque = MaterialDef::builder(ShaderProgram::TexturedDynamicLit)
            .blend(BlendMode::Opaque)
            .params(shadow_params)
            .build();
        let non_deferred = effect_material_override(opaque, false, false).unwrap();
        assert!(!non_deferred.params().casts_shadow);
        assert!(!non_deferred.params().after_water);
    }

    #[test]
    fn deferred_pass_leaves_cutouts_and_depth_writing_effects_in_place() {
        for (blend, depth) in [
            (BlendMode::AlphaTest, DepthMode::TestOnlyLessEqual),
            (BlendMode::AlphaBlend, DepthMode::TestWriteLessEqual),
        ] {
            let material = MaterialDef::builder(ShaderProgram::Pal4Effect)
                .blend(blend)
                .depth(depth)
                .build();
            assert!(deferred_effect_material(material, false).is_none());
        }
    }

    #[test]
    fn mounted_effect_resolves_tagged_frames_without_known_bone_ids() {
        let actor = CoreEntity::create("actor".into(), true);
        let clump = CoreEntity::create("clump".into(), true);
        actor.attach(clump.clone());
        let wake = CoreEntity::create("wake frame".into(), true);
        wake.add_tag("[@1]suffix");
        clump.attach(wake.clone());
        let passenger = CoreEntity::create("passenger frame".into(), true);
        passenger.add_tag("[@3]");
        clump.attach(passenger.clone());

        assert_eq!(
            Child::resolve_anchor(&actor, b'1').unwrap().ptr_value(),
            wake.ptr_value()
        );
        assert_eq!(
            Child::resolve_anchor(&actor, b'3').unwrap().ptr_value(),
            passenger.ptr_value()
        );
        assert_eq!(
            Child::resolve_anchor(&actor, b'*').unwrap().ptr_value(),
            actor.ptr_value()
        );
        assert!(Child::resolve_anchor(&actor, b'2').is_err());
    }

    #[test]
    fn mounted_effect_holds_its_sample_through_later_actor_and_bone_updates() {
        let actor = CoreEntity::create("actor".into(), true);
        let bone = CoreEntity::create("bone".into(), true);
        let mount = CoreEntity::create("mount".into(), true);
        let model = CoreEntity::create("model".into(), true);
        actor.attach(bone.clone());
        bone.attach(mount.clone());
        mount.attach(model.clone());
        model
            .inner::<CoreEntity>()
            .set_world_translation_offset(Some(Vec3::new(0.0, -2.0, 0.0)));
        model
            .transform()
            .borrow_mut()
            .set_position(&Vec3::new(1.0, 0.0, 0.0));
        bone.transform()
            .borrow_mut()
            .set_position(&Vec3::new(3.0, 0.0, 0.0));
        let identity = Transform::new();
        actor.update_world_transform(&identity);
        let mounts = [(bone.clone(), mount)];
        sample_socket_mounts(&mounts);
        actor.update_world_transform(&identity);
        let before = model.world_transform();
        let pos = before.position();
        assert_eq!([pos.x, pos.y, pos.z], [4.0, -2.0, 0.0]);

        actor
            .transform()
            .borrow_mut()
            .set_position(&Vec3::new(10.0, 0.0, 0.0));
        bone.transform()
            .borrow_mut()
            .rotate_axis_angle_local(&Vec3::UP, std::f32::consts::FRAC_PI_2);
        actor.update_world_transform(&identity);
        assert_eq!(
            model.world_transform().matrix().floats(),
            before.matrix().floats()
        );

        sample_socket_mounts(&mounts);
        actor.update_world_transform(&identity);
        let after = model.world_transform().position();
        assert!((after.x - 13.0).abs() < 1e-5);
        assert_eq!(after.y, -2.0);
        assert!((after.z.abs() - 1.0).abs() < 1e-5);
    }

    fn pal5_581_record() -> ProjectileEffectRecord {
        ProjectileEffectRecord {
            sub_effect_id: 580,
            source_offset: [550.0, 200.0, 200.0],
            source_socket: b'2',
            source_use_socket: false,
            target_offset: [-300.0, -100.0, -90.0],
            target_socket: b'i',
            target_use_socket: true,
            duration: 0.20,
            linger_duration: 0.0,
            count_min: 1,
            count_variance: 0,
            spawn_interval: 0.10,
            spawn_interval_variance: 0.0,
            speed: 1840.0,
            speed_variance: 0.0,
            acceleration: -1220.0,
            acceleration_variance: 0.0,
            homing: false,
            is_particle: false,
            linger_on_hit: false,
        }
    }

    #[test]
    fn projectile_endpoints_resolve_target_socket_and_relative_source() {
        let actor = CoreEntity::create("actor".into(), true);
        let sock = CoreEntity::create("[@i] chest".into(), true);
        sock.transform()
            .borrow_mut()
            .set_position(&Vec3::new(10.0, 20.0, 30.0));
        actor.attach(sock);
        actor.update_world_transform(&Transform::new());

        let record = pal5_581_record();
        let (src, dst) = resolve_projectile_endpoints(&actor, &record);
        assert_eq!([dst.x, dst.y, dst.z], [-290.0, -80.0, -60.0]);
        assert_eq!([src.x, src.y, src.z], [260.0, 120.0, 140.0]);
    }

    #[test]
    fn projectile_flight_advances_with_accel_and_retires_on_arrival() {
        let record = pal5_581_record();
        let src = Vec3::new(550.0, 200.0, 200.0);
        let dst = Vec3::new(0.0, 0.0, 0.0);
        let mut flight = ProjectileFlight::launch(src, dst, record.speed, record.acceleration);
        let mut ticks = 0;
        while flight.advance(0.016, &record, dst) {
            ticks += 1;
            assert!(ticks < 100, "projectile should arrive within ~0.4s");
        }
        assert!(
            ticks >= 20 && ticks <= 30,
            "unexpected arrival tick count {ticks}"
        );
        assert!(flight.speed > 1000.0);
    }

    #[test]
    fn projectile_mount_spawns_waves_and_detaches_cleanly_on_drop() {
        let actor = CoreEntity::create("actor".into(), true);
        actor.update_world_transform(&Transform::new());
        let record = pal5_581_record();
        let mut slots = Vec::new();
        for i in 0..3 {
            let mount = CoreEntity::create(format!("pal5-npc-projectile-test-{i}"), true);
            actor.attach(mount.clone());
            slots.push(ProjectileSlot {
                mount,
                effect: Effect(Vec::new(), 0.35),
                flight: None,
            });
        }
        let mut mounted = MountedProjectileEffect {
            actor: actor.clone(),
            record,
            elapsed: 0.0,
            spawn_timer: 0.0,
            slots,
        };
        mounted.spawn_wave();
        assert_eq!(
            mounted.slots.iter().filter(|s| s.flight.is_some()).count(),
            1
        );
        assert_eq!(actor.children().len(), 3);

        // Advance past first spawn_interval (0.10s) to trigger wave 2.
        for _ in 0..10 {
            assert!(mounted.advance(0.016));
        }
        assert!(mounted.slots.iter().filter(|s| s.flight.is_some()).count() >= 2);

        // Dropping (as npc.StopSE does) must detach all projectile mounts.
        drop(mounted);
        assert!(actor.children().is_empty());
    }

    #[test]
    fn mount_scale_applies_uniform_local_scale_for_scaled_effects() {
        let mount = CoreEntity::create("pal5-npc-effect-scale".into(), true);
        let child = CoreEntity::create("child".into(), true);
        child
            .transform()
            .borrow_mut()
            .set_position(&Vec3::new(10.0, 20.0, 30.0));
        mount.attach(child.clone());
        apply_mount_scale(&mount, 0.5);
        mount.update_world_transform(&Transform::new());
        let pos = child.world_transform().position();
        assert!((pos.x - 5.0).abs() < 1e-4, "{pos:?}");
        assert!((pos.y - 10.0).abs() < 1e-4, "{pos:?}");
        assert!((pos.z - 15.0).abs() < 1e-4, "{pos:?}");
    }
}
